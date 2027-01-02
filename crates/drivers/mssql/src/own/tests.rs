use super::no_rows;

#[test]
fn a_whole_table_is_asked_for_without_a_row() {
    for (sql, table) in [
        ("SELECT * FROM [dbo].[t]", "[dbo].[t]"),
        ("select *\nfrom dbo . t", "dbo.t"),
        ("SELECT * FROM [a ]] b.c].[FROM]", "[a ]] b.c].[FROM]"),
    ] {
        assert_eq!(no_rows(sql), Some(format!("SELECT TOP (0) * FROM {table}")), "{sql}");
    }
}

/// Where `TOP (0)` could mean another thing, or an error, the statement stays as it is.
#[test]
fn any_other_statement_stays_as_it_is() {
    for sql in [
        "SELECT a FROM t",
        "SELECT TOP (5) * FROM t",
        "SELECT * FROM t WHERE a = 1",
        "SELECT * FROM t AS x",
        "SELECT * FROM t, u",
        "SELECT * FROM t UNION ALL SELECT * FROM u",
        "SELECT * FROM t ORDER BY a OFFSET 0 ROWS",
        "SELECT * FROM f(1)",
        "SELECT * FROM",
        "SELECT * FROM t;",
    ] {
        assert_eq!(no_rows(sql), None, "{sql}");
    }
}
