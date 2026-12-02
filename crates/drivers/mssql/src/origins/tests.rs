use super::*;
use datarig_core::driver::ValueKind;

fn named(column: &str) -> Option<ColumnOrigin> {
    Some(ColumnOrigin::Named { schema: "dbo".into(), table: "t".into(), column: column.into() })
}

fn meta(name: &str) -> ColumnMeta {
    ColumnMeta::new(name.into(), "int".into(), ValueKind::Integer, None)
}

/// A description gives a result its origins when it names the same columns in the same order;
/// otherwise (another count or name of columns) none.
#[test]
fn origins_are_given_only_to_the_columns_described() {
    let d = Described { columns: vec![("id".into(), named("id")), ("x".into(), None), ("n".into(), named("name"))] };
    let mut cols = vec![meta("id"), meta("x"), meta("n")];
    d.attach(&mut cols);
    let got: Vec<Option<ColumnOrigin>> = cols.iter().map(|c| c.origin.clone()).collect();
    assert_eq!(got, vec![named("id"), None, named("name")]);
    for mut other in [vec![meta("id"), meta("x")], vec![meta("id"), meta("y"), meta("n")]] {
        d.attach(&mut other);
        assert!(other.iter().all(|c| c.origin.is_none()));
    }
}

/// A statement is described only when it reads one table.
#[test]
fn only_a_read_of_one_table_is_described() {
    assert!(wanted("SELECT * FROM [dbo].[t]"));
    assert!(wanted("SELECT TOP 10 id, name AS n FROM dbo.t WHERE id > 1 ORDER BY id"));
    assert!(wanted("SELECT * FROM [dbo].[t] ORDER BY (SELECT NULL) OFFSET 0 ROWS FETCH NEXT 5 ROWS ONLY"));
    for sql in [
        "SELECT * FROM [shop].[dbo].[t]",
        "SELECT * FROM dbo.t WITH (NOLOCK)",
        "SELECT * FROM dbo.t a JOIN dbo.u b ON a.id = b.id",
        "SELECT 1",
        "UPDATE dbo.t SET a = 1",
        "SELECT * INTO dbo.u FROM dbo.t",
    ] {
        assert!(!wanted(sql), "{sql}");
    }
}
