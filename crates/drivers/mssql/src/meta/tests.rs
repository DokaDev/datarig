use super::structure::IndexRow;
use super::*;

#[test]
fn a_type_is_written_with_its_length_precision_or_digits() {
    let t = |name: &str, base: &str, len: i32, p: i32, s: i32| type_text(name, base, len, p, s, false);
    assert_eq!(t("int", "int", 4, 10, 0), "int");
    assert_eq!(t("nvarchar", "nvarchar", 100, 0, 0), "nvarchar(50)");
    assert_eq!(t("nvarchar", "nvarchar", -1, 0, 0), "nvarchar(max)");
    assert_eq!(t("nchar", "nchar", 20, 0, 0), "nchar(10)");
    assert_eq!(t("varchar", "varchar", 30, 0, 0), "varchar(30)");
    assert_eq!(t("varbinary", "varbinary", -1, 0, 0), "varbinary(max)");
    assert_eq!(t("binary", "binary", 16, 0, 0), "binary(16)");
    assert_eq!(t("decimal", "decimal", 9, 12, 2), "decimal(12,2)");
    assert_eq!(t("numeric", "numeric", 5, 5, 0), "numeric(5,0)");
    assert_eq!(t("datetime2", "datetime2", 7, 23, 3), "datetime2(3)");
    assert_eq!(t("time", "time", 5, 16, 7), "time(7)");
    assert_eq!(t("datetimeoffset", "datetimeoffset", 10, 34, 7), "datetimeoffset(7)");
    assert_eq!(t("float", "float", 8, 53, 0), "float");
    assert_eq!(t("geography", "geography", -1, 0, 0), "geography");
    // A type of the user's carries its length itself.
    assert_eq!(type_text("dbo.code", "nvarchar", 20, 0, 0, true), "dbo.code");
}

fn index(kind: &str) -> IndexRow {
    IndexRow { name: "ix".into(), kind: kind.into(), ..IndexRow::default() }
}

#[test]
fn an_index_is_written_as_its_own_statement_or_its_constraint() {
    let mut ix = index("NONCLUSTERED");
    ix.keys = vec![("a".into(), false), ("b]c".into(), true)];
    ix.include = vec!["d".into()];
    ix.filter = Some("([a]>(1))".into());
    assert_eq!(
        ix.statement("s", "t"),
        "CREATE NONCLUSTERED INDEX [ix] ON [s].[t] ([a], [b]]c] DESC) INCLUDE ([d]) WHERE ([a]>(1))"
    );
    ix.unique = true;
    ix.unique_constraint = true;
    assert_eq!(ix.statement("s", "t"), "CONSTRAINT [ix] UNIQUE NONCLUSTERED ([a], [b]]c] DESC)");
    ix.primary = true;
    ix.kind = "CLUSTERED".into();
    assert_eq!(ix.constraint().as_deref(), Some("PRIMARY KEY CLUSTERED ([a], [b]]c] DESC)"));

    // A clustered columnstore stores every column and names none; a nonclustered one names its.
    assert_eq!(
        index("CLUSTERED COLUMNSTORE").statement("s", "t"),
        "CREATE CLUSTERED COLUMNSTORE INDEX [ix] ON [s].[t]"
    );
    let mut ncci = index("NONCLUSTERED COLUMNSTORE");
    ncci.include = vec!["a".into(), "b".into()];
    assert_eq!(ncci.statement("s", "t"), "CREATE NONCLUSTERED COLUMNSTORE INDEX [ix] ON [s].[t] ([a], [b])");
}

#[test]
fn the_metadata_session_answers_the_trees_reads_and_no_statement() {
    use datarig_core::driver::{PagingMode, TxRule};
    for cmd in [
        DbCommand::LoadSchemas,
        DbCommand::LoadObjects { schema: "dbo".into() },
        DbCommand::LoadCatalog,
        DbCommand::LoadKeys,
        DbCommand::LoadDatabases,
        DbCommand::LoadStructure { schema: "dbo".into(), table: "t".into() },
        DbCommand::LoadTableKeys { id: 1, schema: "dbo".into(), table: "t".into() },
        DbCommand::LoadDdl {
            id: 1,
            object: datarig_core::driver::ddl::DdlObject::Named { name: "t".into(), schema: None },
        },
    ] {
        assert!(serves(&cmd), "{cmd:?}");
    }
    let run = DbCommand::Execute {
        id: 1,
        statements: vec!["SELECT 1".into()],
        paging: PagingMode::Hold,
        tx: TxRule::Auto,
        max_rows: None,
    };
    assert!(!serves(&run));
}

#[test]
fn a_read_a_lock_stays_in_the_way_of_is_sent_again_after_each_pause_then_gives_up() {
    let pauses: Vec<Option<Duration>> = (1..=5).map(|tries| pause_before_next(tries, true)).collect();
    let ms = |n| Some(Duration::from_millis(n));
    assert_eq!(pauses, vec![ms(50), ms(150), ms(400), None, None]);
    assert!(LOCKED_PAUSES.iter().sum::<Duration>() < Duration::from_secs(1));
}

#[test]
fn a_read_that_failed_otherwise_is_never_sent_again() {
    for tries in 1..=5 {
        assert_eq!(pause_before_next(tries, false), None, "try {tries}");
    }
    // Only the server's "lock request time out" is a lock in the way.
    assert!(!lock_in_the_way(&tiberius::error::Error::Protocol("cut".into())));
    let reset = tiberius::error::Error::Io { kind: std::io::ErrorKind::ConnectionReset, message: "reset".into() };
    assert!(!lock_in_the_way(&reset));
}
