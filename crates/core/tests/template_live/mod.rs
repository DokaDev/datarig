//! The explorer's statements to fill in (`datarig_core::sql::template`) on a real server, for the
//! live tests of every driver: one that is not filled in, or only in part, is refused and changes no
//! row; filled in, each does what it says.

use datarig_core::driver::structure::TableStructure;
use datarig_core::driver::{Cell, DbError};
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::template::{Statement, qualified_name, template};

type Rows = Vec<Vec<Cell>>;

/// The parts of `sql` around its places, and the places.
fn places(sql: &str) -> (Vec<&str>, Vec<&str>) {
    let (mut around, mut places, mut rest) = (Vec::new(), Vec::new(), sql);
    while let Some(at) = rest.find('<') {
        let end = at + rest[at..].find('>').expect("a place ends") + 1;
        around.push(&rest[..at]);
        places.push(&rest[at..end]);
        rest = &rest[end..];
    }
    around.push(rest);
    (around, places)
}

/// `sql` with each place as `how` says for it: 0 filled in, 1 left as it is, 2 and 3 left with its
/// value before or after it.
fn written(sql: &str, values: &[&str], how: &[usize]) -> String {
    let (around, places) = places(sql);
    assert_eq!(places.len(), values.len(), "a value for each place: {sql}");
    let mut out = around[0].to_string();
    for (i, (place, value)) in places.iter().zip(values).enumerate() {
        match how[i] {
            0 => out.push_str(value),
            1 => out.push_str(place),
            2 => out.push_str(&format!("{value} {place}")),
            _ => out.push_str(&format!("{place} {value}")),
        }
        out.push_str(around[i + 1]);
    }
    out
}

/// Every way to leave a place of `sql` in.
fn unfinished(sql: &str, values: &[&str]) -> Vec<String> {
    (1..4usize.pow(values.len() as u32))
        .map(|n| {
            let how: Vec<usize> = (0..values.len()).map(|i| n / 4usize.pow(i as u32) % 4).collect();
            written(sql, values, &how)
        })
        .collect()
}

/// The templates of table `schema.name` (structure `t`), which has the columns `id` (a number the
/// user gives, the primary key when it has one), `name` (text) and `n` (a number), and no rows of
/// its own to keep. `run` sends one statement and answers its rows, or the server's error.
pub async fn change_no_row_until_filled_in(
    d: Dialect,
    schema: &str,
    name: &str,
    t: &TableStructure,
    mut run: impl AsyncFnMut(String) -> Result<Rows, DbError>,
) {
    let table = qualified_name(d, schema, name);
    let read = format!("SELECT id, name, n FROM {table} ORDER BY id");
    let ids = |rows: &Rows| rows.iter().map(|r| r[0].clone().unwrap()).collect::<Vec<_>>();
    // The row the filled-in `UPDATE` and `DELETE` find: by the key, else by a condition.
    let row = if t.primary_key.is_some() { "1" } else { "id = 1" };
    for (s, values, left) in [
        (Statement::Insert, vec!["3", "'c'", "7"], vec!["1", "2", "3"]),
        (Statement::Update, vec!["'z'", "7", row], vec!["1", "2"]),
        (Statement::Delete, vec![row], vec!["2"]),
    ] {
        // Without a key, `id` is a column to set like the others.
        let values = match (s, t.primary_key.is_some()) {
            (Statement::Update, false) => vec!["1", "'z'", "7", row],
            _ => values,
        };
        run(format!("DELETE FROM {table}")).await.expect("emptied");
        for (id, name) in [(1, "a"), (2, "b")] {
            run(format!("INSERT INTO {table} (id, name, n) VALUES ({id}, '{name}', {id})")).await.expect("a row");
        }
        let before = run(read.clone()).await.expect("the rows");
        assert_eq!(before.len(), 2);
        let sql = template(d, s, schema, name, t).unwrap_or_else(|e| panic!("{d:?} {s:?}: {e:?}"));
        for sql in unfinished(&sql, &values) {
            let answer = run(sql.clone()).await;
            assert!(answer.is_err(), "{d:?}: the server takes it: {sql}");
            assert_eq!(run(read.clone()).await.expect("the session goes on"), before, "{d:?}: {sql}");
        }
        let sql = written(&sql, &values, &vec![0; values.len()]);
        run(sql.clone()).await.unwrap_or_else(|e| panic!("{d:?}: filled in, it runs: {sql}: {e:?}"));
        let after = run(read.clone()).await.expect("the rows");
        assert_eq!(ids(&after), left, "{d:?}: {sql}");
        if s == Statement::Update {
            assert_eq!(after[0][1].as_deref(), Some("z"), "{d:?}: {sql}");
            assert_eq!(after[1], before[1], "{d:?}: the other row is as it was: {sql}");
        }
        let select = template(d, Statement::Select, schema, name, t).expect("a SELECT");
        let shown = run(select.clone()).await.unwrap_or_else(|e| panic!("{d:?}: {select}: {e:?}"));
        assert_eq!((shown.len(), shown[0].len()), (after.len(), 3), "{d:?}: {select}");
    }
}
