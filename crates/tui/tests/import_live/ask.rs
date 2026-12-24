//! Whether a row's key is there already: what the question says, and what the key's index does.

use super::run::Imports;
use super::*;
use datarig_core::import::answered;

/// Texts at the end of a `varchar(20)`, and such as another character set has none of or takes for others.
const EDGES: &[&str] = &[
    "b0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12",
    "0x414244",
    "2026-01-03",
    "2025-01-02",
    "12:00:00",
    "03:04:05.500",
    "2026-01-02 03:04:05.5",
    "2026-01-03 03:04:05",
    "12345678901234567890",
    "123456789012345678901",
    "1234567890123456789 ",
    "12345678901234567890 ",
    "1234567890123456789\\",
    "12345678901234567890\\",
    "1234567890123456789'",
    "ab\n",
    "ab\r\n",
    "ab\r",
    "\\n",
    "\\'",
    "ab\\",
    "ab\0",
    "\0",
    "\u{142}",
    "l",
    "L",
    "?",
    "\u{221e}",
    "8",
    "\u{fffd}",
    "\u{2019}",
    "\u{130}",
    "i",
    "I",
    "\u{131}",
    "\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}",
    "\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}\u{ac00}",
];

/// How many rows the tests ask for at a time: fewer than there are, so that the questions are several.
const AT_ONCE: usize = 150;

/// A text the checks take for a column: the row, and its value as SQL.
struct Taken {
    text: &'static str,
    line: Line,
    value: String,
}

fn rows_of<'a>(all: &'a [Taken], which: &[usize]) -> Vec<&'a Taken> {
    which.iter().map(|k| &all[*k]).collect()
}

impl Live<'_> {
    /// For a key of each of `types`: a row is said to be there just when the key's index refuses it for one that is,
    /// for every two of the texts the checks take. What is not so, in words; and the types that are not asked for.
    pub async fn asking_says_what_the_index_does(
        &mut self,
        prefix: &str,
        types: &[&str],
    ) -> (Vec<String>, Vec<String>) {
        let (mut wrong, mut not_asked) = (Vec::new(), Vec::new());
        for (i, ty) in types.iter().enumerate() {
            let name = format!("{prefix}{i}");
            let t = self.table(&name);
            let of = self.sql.table(&t);
            self.query.must(&format!("CREATE TABLE {of} (n int, v {ty} NOT NULL PRIMARY KEY)")).await;
            let target = self.import_into(t.clone()).await;
            let v = target.columns[1].column.clone();
            if !self.sql.asks_for(&v) {
                not_asked.push(ty.to_string());
                self.drop(&name).await;
                continue;
            }
            let sql = format(self.server.format);
            let new = || Checker::new(self.server.d, &*sql, &target, &Mapping::by_place(2, &target), None).unwrap();
            let mut all = Vec::new();
            for text in TEXTS.iter().chain(ALIKE).chain(EDGES) {
                let mut c = new();
                let values = vec![Some("1".to_string()), Some(text.to_string())];
                if let Some(line) = c.line(&Row { number: 1, line: 1, values }) {
                    all.push(Taken { text, line, value: c.found.first.take().unwrap().remove(1).1 });
                }
            }
            let checker = new();
            let statement = |of: &[&Taken]| {
                let mut s = Statements::new(&checker, &target);
                let mut all: Vec<String> = of.iter().filter_map(|t| s.push(t.line.clone())).map(|s| s.sql).collect();
                all.extend(s.end().map(|s| s.sql));
                all
            };
            // What the server cannot be asked for ends an import before a row goes in: no row can have it.
            let mut can_be = Vec::new();
            for taken in all {
                let key = [vec![taken.value.clone()]];
                let sql = self.sql.ask(&t, target.kind, &[&v], &key).expect("a question");
                if self.query.run(&sql[0]).await.is_ok() {
                    can_be.push(taken);
                } else {
                    assert!(self.query.run(&statement(&[&taken])[0]).await.is_err(), "{ty}: {:?}", taken.text);
                }
            }
            let all = can_be;
            // By the index: each text is the first of its kind, or the same as an earlier one. `None`: no row can have it.
            // The first of every kind so far is in the table.
            let (mut firsts, mut kind) = (Vec::<usize>::new(), Vec::new());
            for (i, t) in all.iter().enumerate() {
                if self.query.run(&statement(&[t])[0]).await.is_ok() {
                    firsts.push(i);
                    kind.push(Some(i));
                    continue;
                }
                // Refused for one of them, or with none of them there: half of them at a time.
                let mut among = firsts.clone();
                while among.len() > 1 {
                    let half = among.split_off(among.len() / 2);
                    if !self.refused_beside(&of, &statement(&rows_of(&all, &among)), &statement(&[t])[0]).await {
                        among = half;
                    }
                }
                let same = match among.first() {
                    Some(k) if !self.refused_beside(&of, &[], &statement(&[t])[0]).await => {
                        assert!(self.refused_beside(&of, &statement(&[&all[*k]]), &statement(&[t])[0]).await, "{ty}");
                        Some(*k)
                    }
                    _ => None,
                };
                kind.push(same);
                self.query.must(&format!("DELETE FROM {of}")).await;
                for sql in statement(&rows_of(&all, &firsts)) {
                    self.query.must(&sql).await;
                }
            }
            assert!(firsts.len() > 1, "{ty}: no two texts to compare");
            let mssql = self.server.format == EditFormat::Mssql;
            self.query.must(if mssql { "BEGIN TRANSACTION" } else { "BEGIN" }).await;
            let mut asked = 0;
            // Half of the kinds are there each time, by a bit of their number, and then the others: of every two kinds
            // one is there once without the other.
            let bits = usize::BITS - (firsts.len() - 1).leading_zeros();
            for (bit, set) in (0..bits).flat_map(|bit| [(bit, 0), (bit, 1)]) {
                let half = firsts.iter().enumerate().filter(|(n, _)| n >> bit & 1 == set);
                let half: Vec<usize> = half.map(|(_, k)| *k).collect();
                self.query.must(&format!("DELETE FROM {of}")).await;
                for sql in statement(&rows_of(&all, &half)) {
                    self.query.must(&sql).await;
                }
                for (at, part) in all.chunks(AT_ONCE).enumerate() {
                    let rows: Vec<Vec<String>> = part.iter().map(|t| vec![t.value.clone()]).collect();
                    let said = self.said(&t, target.kind, &[&v], &rows).await;
                    for (i, (t, said)) in part.iter().zip(said).enumerate() {
                        let same = kind[at * AT_ONCE + i].filter(|k| half.contains(k));
                        asked += 1;
                        if said != same.is_some() {
                            let same = same.map(|k| all[k].text);
                            wrong
                                .push(format!("{ty}: {:?}: said {said}, there is {same:?} (bit {bit}, {set})", t.text));
                        }
                    }
                }
            }
            self.query.must(if mssql { "COMMIT TRANSACTION" } else { "COMMIT" }).await;
            println!("{ty}: {} texts, {} kinds, {asked} answers", all.len(), firsts.len());
            self.drop(&name).await;
        }
        (wrong, not_asked)
    }

    /// Whether the statement `later` is refused in table `of` with only the rows of `there` in it.
    async fn refused_beside(&mut self, of: &str, there: &[String], later: &str) -> bool {
        self.query.must(&format!("DELETE FROM {of}")).await;
        for sql in there {
            self.query.must(sql).await;
        }
        self.query.run(later).await.is_err()
    }

    async fn said(
        &mut self,
        t: &TableRef,
        kind: RelationKind,
        key: &[&TableColumn],
        rows: &[Vec<String>],
    ) -> Vec<bool> {
        let mut answers = Vec::new();
        for sql in self.sql.ask(t, kind, key, rows).expect("a question") {
            answers.extend(self.query.must(&sql).await);
        }
        answered(&answers, rows.len()).unwrap_or_else(|| panic!("no answer for each row: {answers:?}"))
    }
}

impl Imports<'_> {
    /// The keys of table `name` for a file that fills columns `filled` of it: each by its columns, or why it is not asked
    /// for.
    pub async fn asked_keys(&self, name: &str, filled: &[usize]) -> Vec<String> {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*sql).unwrap();
        let mut m = Mapping::by_place(target.columns.len(), &target);
        for i in (0..target.columns.len()).filter(|i| !filled.contains(i)) {
            m.set(i, None, &target);
        }
        let shown = |k: datarig_core::import::KeyToAsk| match k.columns {
            Ok(c) => c.iter().map(|c| target.columns[*c].name()).collect::<Vec<_>>().join(","),
            Err(why) => format!("{why:?}"),
        };
        let mut keys: Vec<String> =
            target.keys_to_ask(&f.structure, &f.beside, &m, &*sql).into_iter().map(shown).collect();
        keys.sort();
        keys
    }

    /// Whether table `name` has the key of each of `rows` in its columns `key`, asked in a session of the import's.
    pub async fn there(&self, name: &str, key: &[usize], rows: &[Vec<Option<String>>]) -> Vec<bool> {
        let f = self.facts(name).await.unwrap_or_else(|e| panic!("{name}: {e:?}"));
        let sql = format(f.place.format);
        let target = Target::new(self.table(name), &f.structure, &f.columns, &*sql).unwrap();
        let mapping = Mapping::by_place(target.columns.len(), &target);
        let values = |r: &Vec<Option<String>>| {
            let mut c = Checker::new(f.place.dialect, &*sql, &target, &mapping, None).unwrap();
            assert!(c.line(&Row { number: 1, line: 1, values: r.clone() }).is_some(), "{r:?}: {:?}", c.found.problems);
            let first = c.found.first.unwrap();
            key.iter().map(|k| first.iter().find(|(c, _)| c == k).unwrap().1.clone()).collect()
        };
        let rows: Vec<Vec<String>> = rows.iter().map(values).collect();
        let columns: Vec<&TableColumn> = key.iter().map(|k| &target.columns[*k].column).collect();
        let (mut session, mut answers) = (self.session().await, Vec::new());
        for q in sql.ask(&target.table, target.kind, &columns, &rows).expect("a question") {
            answers.extend(session.must(&q).await);
        }
        answered(&answers, rows.len()).expect("an answer for each row")
    }
}
