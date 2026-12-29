use super::*;

fn column(name: &str, type_name: &str, nullable: bool) -> Column {
    Column { name: name.into(), type_name: type_name.into(), nullable, ..Column::default() }
}

fn orders() -> TableParts {
    let mut id = column("id", "int", false);
    id.identity = Some(("10".into(), "5".into()));
    let mut code = column("code", "nvarchar(20)", false);
    code.collation = Some("Latin1_General_CS_AS".into());
    code.default = Some(("(N'x')".into(), "zz_orders_code".into()));
    let mut note = column("note", "varchar(max)", true);
    note.sparse = true;
    let mut half = column("half", "decimal(16,6)", true);
    half.computed = Some(("([total]/(2))".into(), true));
    let mut virt = column("upper_code", "nvarchar(20)", true);
    virt.computed = Some(("(upper([code]))".into(), false));
    let mut guid = column("g", "uniqueidentifier", false);
    guid.rowguidcol = true;
    let mut from = column("valid_from", "datetime2(7)", false);
    from.period = Some(true);
    from.hidden = true;
    let mut to = column("valid_to", "datetime2(7)", false);
    to.period = Some(false);
    to.hidden = true;
    let pk = IndexRow {
        name: "zz_orders_pk".into(),
        kind: "CLUSTERED".into(),
        unique: true,
        primary: true,
        keys: vec![("id".into(), false)],
        ..IndexRow::default()
    };
    let unique = IndexRow {
        name: "zz_orders_code".into(),
        kind: "NONCLUSTERED".into(),
        unique: true,
        unique_constraint: true,
        keys: vec![("code".into(), true)],
        ..IndexRow::default()
    };
    let ix = IndexRow {
        name: "zz_orders_note".into(),
        kind: "NONCLUSTERED".into(),
        keys: vec![("code".into(), false)],
        include: vec!["note".into()],
        filter: Some("([note] IS NOT NULL)".into()),
        disabled: true,
        ..IndexRow::default()
    };
    TableParts {
        schema: "zz s".into(),
        name: "zz_orders".into(),
        kind: TableKind { refused: None, history: Some(("zz s".into(), "zz_orders_history".into())) },
        columns: vec![id, code, note, half, virt, guid, from, to],
        indexes: vec![ix, pk, unique],
        checks: vec![
            CheckConstraint {
                name: "zz_orders_g".into(),
                expression: "([g]<>'00000000-0000-0000-0000-000000000000')".into(),
                columns: vec!["g".into()],
                of_column: false,
                definition: "CHECK ([g]<>'00000000-0000-0000-0000-000000000000')".into(),
            },
            CheckConstraint {
                name: "zz_orders_off".into(),
                expression: "([id]>(0))".into(),
                columns: vec!["id".into()],
                of_column: false,
                definition: format!("CHECK ([id]>(0)) {}", CheckConstraint::MSSQL_DISABLED),
            },
        ],
        foreign_keys: vec![ForeignKey {
            name: "zz_orders_self".into(),
            columns: vec!["id".into()],
            ref_schema: "zz s".into(),
            ref_table: "zz_orders".into(),
            ref_columns: vec!["id".into()],
            on_delete: Default::default(),
            on_update: Default::default(),
            definition: "FOREIGN KEY ([id]) REFERENCES [zz s].[zz_orders] ([id])".into(),
        }],
        disabled_foreign_keys: vec!["zz_orders_self".into()],
        triggers: vec![
            (
                "zz_t".into(),
                Some("CREATE TRIGGER [zz s].zz_t ON [zz s].zz_orders AFTER INSERT AS SET NOCOUNT ON;\r\n".into()),
                true,
            ),
            (
                "zz_off".into(),
                Some("CREATE TRIGGER [zz s].zz_off ON [zz s].zz_orders AFTER DELETE AS SET NOCOUNT ON;".into()),
                false,
            ),
        ],
    }
}

#[test]
fn a_tables_ddl_is_written_from_its_parts() {
    let golden = "-- Written by datarig from the catalogue
-- Not included: rows, permissions, storage (filegroups, partitions, compression, fill factor), statistics, extended properties

CREATE TABLE [zz s].[zz_orders] (
    [id] int IDENTITY(10, 5) NOT NULL,
    [code] nvarchar(20) COLLATE Latin1_General_CS_AS NOT NULL CONSTRAINT [zz_orders_code] DEFAULT (N'x'),
    [note] varchar(max) SPARSE NULL,
    [half] AS ([total]/(2)) PERSISTED,
    [upper_code] AS (upper([code])),
    [g] uniqueidentifier ROWGUIDCOL NOT NULL,
    [valid_from] datetime2(7) GENERATED ALWAYS AS ROW START HIDDEN NOT NULL,
    [valid_to] datetime2(7) GENERATED ALWAYS AS ROW END HIDDEN NOT NULL,
    PERIOD FOR SYSTEM_TIME ([valid_from], [valid_to]),
    CONSTRAINT [zz_orders_pk] PRIMARY KEY CLUSTERED ([id]),
    CONSTRAINT [zz_orders_code] UNIQUE NONCLUSTERED ([code] DESC),
    CONSTRAINT [zz_orders_g] CHECK ([g]<>'00000000-0000-0000-0000-000000000000'),
    CONSTRAINT [zz_orders_off] CHECK ([id]>(0)),
    CONSTRAINT [zz_orders_self] FOREIGN KEY ([id]) REFERENCES [zz s].[zz_orders] ([id])
) WITH (SYSTEM_VERSIONING = ON (HISTORY_TABLE = [zz s].[zz_orders_history]));
GO

ALTER TABLE [zz s].[zz_orders] NOCHECK CONSTRAINT [zz_orders_off];
GO

ALTER TABLE [zz s].[zz_orders] NOCHECK CONSTRAINT [zz_orders_self];
GO

CREATE NONCLUSTERED INDEX [zz_orders_note] ON [zz s].[zz_orders] ([code]) INCLUDE ([note]) WHERE ([note] IS NOT NULL);
GO

ALTER INDEX [zz_orders_note] ON [zz s].[zz_orders] DISABLE;
GO

CREATE TRIGGER [zz s].zz_t ON [zz s].zz_orders AFTER INSERT AS SET NOCOUNT ON;
GO

CREATE TRIGGER [zz s].zz_off ON [zz s].zz_orders AFTER DELETE AS SET NOCOUNT ON;
GO

DISABLE TRIGGER [zz s].[zz_off] ON [zz s].[zz_orders];
GO
";
    assert_eq!(write_table(&orders()).unwrap(), golden);
}

#[test]
fn a_persisted_computed_column_keeps_its_not_null() {
    let mut c = column("half", "decimal(16,6)", false);
    c.computed = Some(("([t]/(2))".into(), true));
    assert_eq!(column_line(&c), "[half] AS ([t]/(2)) PERSISTED NOT NULL");
}

#[test]
fn a_table_whose_trigger_text_is_not_given_has_no_ddl() {
    let mut t = orders();
    t.triggers.push(("zz_secret".into(), None, true));
    assert_eq!(write_table(&t), Err(DbError::DefinitionNotGiven));
}

#[test]
fn a_modules_text_says_the_settings_it_was_made_under_that_differ() {
    assert_eq!(module_text("\nCREATE VIEW v AS SELECT 1\r\n", true, true), "CREATE VIEW v AS SELECT 1\nGO\n");
    assert_eq!(
        module_text("CREATE PROCEDURE p AS SELECT \"x\"", false, false),
        "-- Made under SET ANSI_NULLS OFF\n\
         -- Made under SET QUOTED_IDENTIFIER OFF: its double-quoted text is strings\n\
         CREATE PROCEDURE p AS SELECT \"x\"\nGO\n"
    );
}

/// What is shown for a name that is not valid UTF-16 is another name, and the statement with it
/// would run.
#[test]
fn a_table_with_a_name_that_is_not_utf16_has_no_ddl() {
    let shown = datarig_core::driver::not_utf16(&[0x63, 0, 0x3D, 0xD8]);
    let refused = Err(DbError::KindUnsupported(NOT_UTF16_KIND.into()));
    let mut t = orders();
    t.columns.push(column(&shown, "nvarchar(20)", true));
    assert_eq!(write_table(&t), refused);
    let mut t = orders();
    t.name = shown;
    assert_eq!(write_table(&t), refused);
    let mut t = orders();
    t.columns.push(column("c\u{FFFD}", "nvarchar(20)", true));
    assert!(write_table(&t).is_ok(), "a name the server holds");
}

#[test]
fn a_typed_name_is_read_as_sql_server_reads_names() {
    let parts = typed_name;
    assert_eq!(parts("orders"), Ok((None, vec!["orders".to_string()])));
    assert_eq!(parts("[my schema].[a]]b]"), Ok((None, vec!["my schema".to_string(), "a]b".to_string()])));
    assert_eq!(parts("\"s\".t"), Ok((None, vec!["s".to_string(), "t".to_string()])));
    assert_eq!(parts("proc dbo.p"), Ok((Some(Wanted::Procedure), vec!["dbo".to_string(), "p".to_string()])));
    assert_eq!(parts("function f"), Ok((Some(Wanted::Function), vec!["f".to_string()])));
    assert_eq!(parts("shop.dbo.t").map(|(_, p)| p.len()), Ok(3));
    for bad in ["", "a.", ".a", "a b", "'a'", "a..b"] {
        assert_eq!(parts(bad), Err(DbError::NotAName), "{bad:?}");
    }
}

#[test]
fn a_table_with_an_index_of_a_kind_the_writer_does_not_write_has_no_ddl() {
    for kind in ["XML", "SPATIAL", "NONCLUSTERED HASH", "JSON"] {
        let mut t = orders();
        t.indexes.push(IndexRow { name: "zz_x".into(), kind: kind.into(), ..IndexRow::default() });
        assert_eq!(write_table(&t), Err(DbError::KindUnsupported(format!("{kind} index"))), "{kind}");
    }
}
