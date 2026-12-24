//! What the values of a JSON file become in a real table (#1109): each is there as the file has it, or was
//! refused; a missing key gives the default; and what an export writes as JSON goes back in.

use super::run::{Imports, text};
use datarig_core::driver::{ImportError, ImportFailure, ImportPlan};
use datarig_core::edit::format;
use datarig_core::export::stream::{RowSink as _, TextWriter};
use datarig_core::export::{Column, Format, Kind};
use datarig_core::import::json::Objects;
use datarig_core::import::{Checker, Found, Mapping, Statement, Statements, Target, Unfit};
use std::sync::Arc;

/// What becomes of a value.
#[derive(Clone, Copy, Debug)]
pub enum Want {
    /// It is in the table, and a result shows it so.
    Is(&'static str),
    Null,
    /// The checks refuse it: no value of the type.
    No,
    /// The checks refuse an array or an object there.
    Nested,
    /// The checks refuse an element of the array.
    Element,
    /// The server refuses it, or would store another value.
    Else,
}

/// What an import of the JSON file `file` into table `name` is held to, its statements and what was found.
async fn ready(im: &Imports<'_>, name: &str, file: &str) -> (ImportPlan, Vec<Statement>, Found) {
    let f = im.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
    let sql = format(f.place.format);
    let target = Target::new(im.table(name), &f.structure, &f.columns, &*sql).unwrap().beside(&f.beside);
    let mut keys = Objects::new(file.as_bytes(), Default::default());
    assert!(keys.by_ref().all(|o| o.is_ok()), "{file}");
    let mapping = Mapping::by_name(keys.keys(), &target).unwrap();
    let mut checker = Checker::new(f.place.dialect, &*sql, &target, &mapping, f.place.most_bytes).unwrap();
    let mut statements = Statements::new(&checker, &target);
    let mut all = Vec::new();
    for o in Objects::new(file.as_bytes(), Default::default()) {
        if let Some(line) = checker.object(&o.unwrap_or_else(|_| unreachable!())) {
            all.extend(statements.push(line));
        }
    }
    all.extend(statements.end());
    let found = checker.found;
    let filled = mapping.pairs().map(|(i, _)| i).collect();
    (ImportPlan { filled, place: f.place, beside: f.beside, target: Arc::new(target), key: None }, all, found)
}

/// Imports the JSON file `file` into table `name`; every value must pass the checks.
pub async fn import(im: &Imports<'_>, name: &str, file: &str) -> Result<u64, ImportFailure> {
    let (plan, statements, found) = ready(im, name, file).await;
    assert_eq!(found.problems, []);
    im.run(plan, &statements).await
}

/// The problems the checks find in the JSON file `file` for table `name`: the row, the column and why.
pub async fn problems(im: &Imports<'_>, name: &str, file: &str) -> Vec<(u64, usize, Unfit)> {
    let found = ready(im, name, file).await.2;
    found.problems.into_iter().map(|p| (p.row, p.column.unwrap(), p.why)).collect()
}

async fn shown(im: &Imports<'_>, name: &str) -> Vec<Vec<Option<String>>> {
    im.sql(&format!("SELECT * FROM {} ORDER BY n", im.named(name))).await
}

/// Each value of `cases` (a type, and raw JSON with what becomes of it) in a table of its type.
pub async fn values_are_kept(im: &Imports<'_>, prefix: &str, cases: &[(&str, &[(&str, Want)])]) {
    let mut wrong = Vec::new();
    for (i, (ty, values)) in cases.iter().enumerate() {
        let name = format!("{prefix}v{i}");
        let t = im.named(&name);
        im.sql(&format!("CREATE TABLE {t} (n int NOT NULL PRIMARY KEY, v {ty})")).await;
        // Those that go in, in one import.
        let good: Vec<_> = values.iter().filter(|(_, w)| matches!(w, Want::Is(_) | Want::Null)).collect();
        let file: String =
            good.iter().enumerate().map(|(n, (raw, _))| format!("{{\"n\":{n},\"v\":{raw}}}\n")).collect();
        if !good.is_empty() {
            let (plan, statements, found) = ready(im, &name, &file).await;
            if !found.problems.is_empty() {
                wrong.push(format!("{ty}: refused: {:?}", found.problems));
            }
            if let Err(e) = im.run(plan, &statements).await {
                wrong.push(format!("{ty}: {e:?}"));
            }
            for (row, (raw, want)) in shown(im, &name).await.iter().zip(&good) {
                let want = if let Want::Is(t) = want { text(t) } else { None };
                if row[1] != want {
                    wrong.push(format!("{ty} {raw}: stored as {:?}", row[1]));
                }
            }
            im.sql(&format!("DELETE FROM {t}")).await;
        }
        for (raw, want) in values.iter().filter(|(_, w)| !matches!(w, Want::Is(_) | Want::Null)) {
            let (plan, statements, found) = ready(im, &name, &format!("{{\"n\":1,\"v\":{raw}}}")).await;
            let why = found.problems.first().map(|p| &p.why);
            let ran = if why.is_none() { Some(im.run(plan, &statements).await) } else { None };
            let right = match want {
                Want::No => matches!(why, Some(Unfit::Invalid(_) | Unfit::BitsAsNumber)),
                Want::Nested => why == Some(&Unfit::Nested),
                Want::Element => why == Some(&Unfit::Element),
                _ => matches!(&ran, Some(Err(e)) if matches!(e.why, ImportError::StoredElse(_) | ImportError::Db(_))),
            };
            if !right {
                wrong.push(format!("{ty} {raw}: {want:?} expected: {why:?} {ran:?}"));
            }
            if im.rows_in(&name).await != 0 {
                wrong.push(format!("{ty} {raw}: refused, and in the table"));
            }
        }
        im.sql(&format!("DROP TABLE {t}")).await;
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// A key that some objects lack gives those rows the column's default, beside rows that have NULL there.
/// `now`: a type and a default that the server works out.
pub async fn missing_keys_are_defaults(im: &Imports<'_>, prefix: &str, now: &str) {
    let name = format!("{prefix}missing");
    im.sql(&format!(
        "CREATE TABLE {} (n int NOT NULL PRIMARY KEY, d int DEFAULT 7, s varchar(9) DEFAULT 'it''s', w varchar(9), t {now})",
        im.named(&name)
    ))
    .await;
    let file = "[{\"n\":1,\"d\":1,\"s\":\"a\",\"w\":\"b\",\"t\":null},{\"n\":2},{\"n\":3,\"d\":null,\"s\":null},{\"n\":4,\"s\":\"c\"}]";
    let (plan, statements, found) = ready(im, &name, file).await;
    assert_eq!((statements.len(), found.problem_count, found.nulls), (1, 0, 3));
    assert_eq!(found.missing, [(1, 2), (2, 1), (3, 3), (4, 3)]);
    assert_eq!(im.run(plan, &statements).await, Ok(4));
    let rows = shown(im, &name).await;
    let some = |r: &[Option<&str>]| r.iter().map(|v| v.map(String::from)).collect::<Vec<_>>();
    assert_eq!(rows[0], some(&[Some("1"), Some("1"), Some("a"), Some("b"), None]));
    assert_eq!(rows[1][..4], some(&[Some("2"), Some("7"), Some("it's"), None]));
    assert_eq!(rows[2][..4], some(&[Some("3"), None, None, None]));
    assert_eq!(rows[3][..4], some(&[Some("4"), Some("7"), Some("c"), None]));
    assert!(rows[1..].iter().all(|r| r[4].is_some()), "{rows:?}");
}

/// Values made on the server (a type and SQL expressions of it) are the same in a second table after an
/// export as JSON and as JSON Lines.
pub async fn an_export_comes_back(im: &Imports<'_>, prefix: &str, cases: &[(&str, &[&str])]) {
    let mut wrong = Vec::new();
    for (i, (ty, values)) in cases.iter().enumerate() {
        let (from, to) = (format!("{prefix}x{i}"), format!("{prefix}y{i}"));
        for name in [&from, &to] {
            im.sql(&format!("CREATE TABLE {} (n int NOT NULL PRIMARY KEY, v {ty})", im.named(name))).await;
        }
        for (n, value) in values.iter().chain(&["NULL"]).enumerate() {
            im.sql(&format!("INSERT INTO {} (n, v) VALUES ({n}, {value})", im.named(&from))).await;
        }
        let rows = shown(im, &from).await;
        let facts = im.facts(&from).await.unwrap();
        let columns: Vec<_> =
            facts.columns.iter().map(|c| Column { name: &c.name, kind: Kind::of_column(c) }).collect();
        let cells: Vec<Vec<Option<&str>>> = rows.iter().map(|r| r.iter().map(Option::as_deref).collect()).collect();
        for form in [Format::Json, Format::JsonLines] {
            let mut file = Vec::new();
            let mut w = TextWriter::new(form, &columns, &mut file);
            w.begin().unwrap();
            w.rows(&cells).unwrap();
            w.end().unwrap();
            let file = String::from_utf8(file).unwrap();
            let (plan, statements, found) = ready(im, &to, &file).await;
            if let Some(p) = found.problems.first() {
                wrong.push(format!("{ty}: {p:?} in {file}"));
                continue;
            }
            if let Err(e) = im.run(plan, &statements).await {
                wrong.push(format!("{ty}: {e:?}"));
            }
            // JSON Lines have no blanks of their own, so a type that keeps the text has none then.
            let bare = |v: &Option<String>| v.as_ref().map(|t| t.split([' ', '\n']).collect::<String>());
            let same = |a: &[Option<String>], b: &[Option<String>]| {
                if ty.starts_with("json") { bare(&a[1]) == bare(&b[1]) } else { a == b }
            };
            for (a, b) in rows.iter().zip(&shown(im, &to).await).filter(|(a, b)| !same(a, b)) {
                wrong.push(format!("{ty}: exported {a:?}, back as {b:?}"));
            }
            im.sql(&format!("DELETE FROM {}", im.named(&to))).await;
        }
        for name in [&from, &to] {
            im.sql(&format!("DROP TABLE {}", im.named(name))).await;
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Values made on the server (a type and SQL expressions of it) and exported go into a second table as the same
/// values, whatever the time zone of the session that imports them: from a delimited file, from JSON and from JSON
/// Lines. `changed`: a value of a type that does not keep it as it is.
pub async fn an_export_at_another_offset_comes_back(
    sessions: &[Imports<'_>],
    prefix: &str,
    cases: &[(&str, &[&str])],
    changed: (&str, &str),
) {
    let mut wrong = Vec::new();
    // Everything is read in the first one: a range is shown at the session's offset.
    let im = &sessions[0];
    for (i, (ty, values)) in cases.iter().enumerate() {
        let (from, to) = (format!("{prefix}p{i}"), format!("{prefix}q{i}"));
        for name in [&from, &to] {
            im.sql(&format!("CREATE TABLE {} (n int NOT NULL PRIMARY KEY, v {ty})", im.named(name))).await;
        }
        for (n, value) in values.iter().enumerate() {
            im.sql(&format!("INSERT INTO {} (n, v) VALUES ({n}, {value})", im.named(&from))).await;
        }
        let rows = shown(im, &from).await;
        let facts = im.facts(&from).await.unwrap();
        let columns: Vec<_> =
            facts.columns.iter().map(|c| Column { name: &c.name, kind: Kind::of_column(c) }).collect();
        let cells: Vec<Vec<Option<&str>>> = rows.iter().map(|r| r.iter().map(Option::as_deref).collect()).collect();
        for (n, other) in sessions.iter().enumerate() {
            for form in [None, Some(Format::Json), Some(Format::JsonLines)] {
                let which = format!("{ty} {form:?} in session {n}");
                let result = if let Some(form) = form {
                    let mut file = Vec::new();
                    let mut w = TextWriter::new(form, &columns, &mut file);
                    w.begin().unwrap();
                    w.rows(&cells).unwrap();
                    w.end().unwrap();
                    let (plan, statements, found) = ready(other, &to, &String::from_utf8(file).unwrap()).await;
                    assert!(found.problems.is_empty(), "{which}: {:?}", found.problems);
                    other.run(plan, &statements).await
                } else {
                    other.import(&to, &rows).await
                };
                let back = shown(im, &to).await;
                if let Err(e) = result {
                    wrong.push(format!("{which}: {e:?}"));
                } else if back != rows {
                    wrong.push(format!("{which}: exported {rows:?}, back as {back:?}"));
                }
                im.sql(&format!("DELETE FROM {}", im.named(&to))).await;
            }
        }
    }
    let (ty, value) = changed;
    let name = format!("{prefix}changed");
    im.sql(&format!("CREATE TABLE {} (n int NOT NULL PRIMARY KEY, v {ty})", im.named(&name))).await;
    let e = im.import(&name, &[vec![text(1), Some(value.into())]]).await.expect_err("it is stored as another value");
    assert!(matches!(e.why, ImportError::StoredElse(_)), "{e:?}");
    assert_eq!(im.rows_in(&name).await, 0);
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
}
