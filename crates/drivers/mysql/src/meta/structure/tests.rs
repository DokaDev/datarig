use super::*;
use crate::engine::{Greeting, family_of};
use datarig_core::engine::Version;
use datarig_core::sql::dialect::{DollarQuotes, MySqlMode};

const MY: MySqlMode = MySqlMode {
    ansi_quotes: false,
    no_backslash_escapes: false,
    dollar_quotes: DollarQuotes::NotRead,
    ignore_space: false,
    foreign_charset: false,
    no_auto_value_on_zero: false,
};

fn parse_my(json: &str) -> Result<TableStructure, DbError> {
    parse(json, family_of(false), Dialect::MySql(MY), "shop", "items")
}

/// A table as MySQL 8.4 describes it: the document's lists in the server's own (unsorted)
/// order.
const ITEMS: &str = r#"{"kind":"BASE TABLE","checks_listed":1,"column_privilege":true,"rows":42,"bytes":131072,"trigger_privilege":true,
  "columns":[
    {"position":3,"name":"name","type":"varchar(100)","data_type":"varchar","nullable":"NO","default":"it's","extra":"","generation":""},
    {"position":1,"name":"id","type":"bigint unsigned","data_type":"bigint","nullable":"NO","default":null,"extra":"auto_increment","generation":""},
    {"position":2,"name":"pa","type":"int","data_type":"int","nullable":"YES","default":null,"extra":"","generation":""},
    {"position":4,"name":"qty","type":"int","data_type":"int","nullable":"NO","default":"0","extra":"","generation":""},
    {"position":5,"name":"price","type":"decimal(10,2)","data_type":"decimal","nullable":"YES","default":"1.5","extra":"DEFAULT_GENERATED","generation":""},
    {"position":6,"name":"created","type":"timestamp(3)","data_type":"timestamp","nullable":"NO","default":"CURRENT_TIMESTAMP(3)","extra":"DEFAULT_GENERATED on update CURRENT_TIMESTAMP(3)","generation":""},
    {"position":7,"name":"twice","type":"int","data_type":"int","nullable":"YES","default":null,"extra":"STORED GENERATED","generation":"(`qty` * 2)"},
    {"position":8,"name":"low","type":"varchar(100)","data_type":"varchar","nullable":"YES","default":null,"extra":"VIRTUAL GENERATED","generation":"lower(`name`)"},
    {"position":9,"name":"body","type":"text","data_type":"text","nullable":"YES","default":null,"extra":"","generation":""}],
  "indexes":[
    {"name":"ix_desc","seq":2,"column":"name","expression":null,"sub_part":null,"collation":"A","non_unique":1,"type":"BTREE"},
    {"name":"PRIMARY","seq":1,"column":"id","expression":null,"sub_part":null,"collation":"A","non_unique":0,"type":"BTREE"},
    {"name":"ix_desc","seq":1,"column":"qty","expression":null,"sub_part":null,"collation":"D","non_unique":1,"type":"BTREE"},
    {"name":"ix_fn","seq":1,"column":null,"expression":"upper(`name`)","sub_part":null,"collation":"A","non_unique":0,"type":"BTREE"},
    {"name":"ix_prefix","seq":1,"column":"body","expression":null,"sub_part":10,"collation":"A","non_unique":1,"type":"BTREE"},
    {"name":"ft_body","seq":1,"column":"body","expression":null,"sub_part":null,"collation":null,"non_unique":1,"type":"FULLTEXT"},
    {"name":"uq_name","seq":1,"column":"name","expression":null,"sub_part":null,"collation":"A","non_unique":0,"type":"BTREE"}],
  "foreign_keys":[
    {"name":"fk_parent","position":2,"column":"name","ref_schema":"datarig","ref_table":"parent","ref_column":"b"},
    {"name":"fk_parent","position":1,"column":"pa","ref_schema":"datarig","ref_table":"parent","ref_column":"a"}],
  "foreign_key_rules":[{"name":"fk_parent","on_delete":"CASCADE","on_update":"NO ACTION"}],
  "checks":[
    {"name":"ck_qty","clause":"(`qty` >= 0)","enforced":"YES"},
    {"name":"ck_loose","clause":"((`price` < 1000) and (`name` <> _utf8mb4'`qty`'))","enforced":"NO"}],
  "triggers":[
    {"name":"items_bi","timing":"BEFORE","event":"INSERT","orientation":"ROW","statement":"SET NEW.qty = NEW.qty + 0"},
    {"name":"items_au","timing":"AFTER","event":"UPDATE","orientation":"ROW","statement":"BEGIN SET @x = 1; END"}]}"#;

#[test]
fn a_table_reads_as_the_model_in_the_servers_order() {
    let s = parse_my(ITEMS).unwrap();
    assert_eq!((s.kind, s.stats()), (RelationKind::Table, None), "the listing has the estimates");
    let names: Vec<&str> = s.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "pa", "name", "qty", "price", "created", "twice", "low", "body"]);
    let indexes: Vec<&str> = s.indexes.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(indexes, ["PRIMARY", "ft_body", "ix_desc", "ix_fn", "ix_prefix", "uq_name"]);
    let checks: Vec<&str> = s.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(checks, ["ck_loose", "ck_qty"]);
    let triggers: Vec<&str> = s.triggers.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(triggers, ["items_bi", "items_au"], "in firing order");
    assert!(s.hidden.is_empty());
}

#[test]
fn columns_have_their_enum_labels_and_collation() {
    let json = r#"{"kind":"BASE TABLE","checks_listed":1,"column_privilege":true,"trigger_privilege":true,"columns":[
      {"position":1,"name":"st","type":"enum('new','it''s')","data_type":"enum","nullable":"YES","default":null,"extra":"","generation":"","charset":"utf8mb4","collation":"utf8mb4_0900_ai_ci"},
      {"position":2,"name":"code","type":"varchar(8)","data_type":"varchar","nullable":"YES","default":null,"extra":"","generation":"","charset":"latin1","collation":"latin1_bin"},
      {"position":3,"name":"raw","type":"varchar(8)","data_type":"varchar","nullable":"YES","default":null,"extra":"","generation":"","charset":"utf8mb4","collation":"utf8mb4_0900_bin"},
      {"position":6,"name":"nopad","type":"varchar(8)","data_type":"varchar","nullable":"YES","default":null,"extra":"","generation":"","charset":"utf8mb4","collation":"UTF8MB4_NOPAD_BIN"},
      {"position":4,"name":"n","type":"int","data_type":"int","nullable":"YES","default":null,"extra":"","generation":"","charset":null,"collation":null},
      {"position":5,"name":"f","type":"set('a','b')","data_type":"set","nullable":"YES","default":null,"extra":"","generation":""}]}"#;
    let s = parse_my(json).unwrap();
    let c = |name: &str, charset: &str, deterministic| {
        Some(Collation { name: name.into(), charset: Some(charset.into()), deterministic })
    };
    let got: Vec<(&str, Vec<&str>, Option<Collation>)> = s
        .columns
        .iter()
        .map(|x| (x.name.as_str(), x.enum_labels.iter().map(String::as_str).collect(), x.collation.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("st", vec!["new", "it's"], c("utf8mb4_0900_ai_ci", "utf8mb4", false)),
            ("code", vec![], c("latin1_bin", "latin1", false)),
            ("raw", vec![], c("utf8mb4_0900_bin", "utf8mb4", true)),
            ("n", vec![], None),
            ("f", vec![], None),
            ("nopad", vec![], c("UTF8MB4_NOPAD_BIN", "utf8mb4", true)),
        ]
    );
}

#[test]
fn columns_say_how_they_are_filled() {
    let s = parse_my(ITEMS).unwrap();
    let fills: Vec<(&str, &ColumnFill, Option<&str>, bool)> =
        s.columns.iter().map(|c| (c.name.as_str(), &c.fill, c.default.as_deref(), c.not_null)).collect();
    assert_eq!(
        fills,
        [
            ("id", &ColumnFill::AutoIncrement, None, true),
            ("pa", &ColumnFill::Default, None, false),
            ("name", &ColumnFill::Default, Some("'it''s'"), true),
            ("qty", &ColumnFill::Default, Some("0"), true),
            ("price", &ColumnFill::Default, Some("(1.5)"), false),
            ("created", &ColumnFill::Default, Some("CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)"), true),
            ("twice", &ColumnFill::Stored("`qty` * 2".into()), None, false),
            ("low", &ColumnFill::Virtual("lower(`name`)".into()), None, false),
            ("body", &ColumnFill::Default, None, false),
        ]
    );
    assert_eq!(s.columns[0].type_name, "bigint unsigned");
}

#[test]
fn defaults_are_written_as_sql() {
    let my = Dialect::MySql(MY);
    let plain = Dialect::MySql(MySqlMode { no_backslash_escapes: true, ..MY });
    let def = |v: Option<&str>, ty: &str, extra: &str, mariadb: bool, d: Dialect| {
        default_text(v.map(str::to_string), ty, extra, family_of(mariadb), d)
    };
    assert_eq!(def(Some(r"a\b"), "varchar", "", false, my).as_deref(), Some(r"'a\\b'"));
    assert_eq!(def(Some(r"a\b"), "varchar", "", false, plain).as_deref(), Some(r"'a\b'"));
    assert_eq!(def(Some("b'101'"), "bit", "", false, my).as_deref(), Some("b'101'"));
    assert_eq!(def(Some("0x6162"), "varbinary", "", false, my).as_deref(), Some("0x6162"));
    assert_eq!(def(Some("0x6162"), "varchar", "", false, my).as_deref(), Some("'0x6162'"), "a string");
    assert_eq!(def(Some("2024"), "year", "", false, my).as_deref(), Some("'2024'"));
    assert_eq!(def(Some("rand()"), "double", "DEFAULT_GENERATED", false, my).as_deref(), Some("(rand())"));
    // Before MySQL 8.0.13 `CURRENT_TIMESTAMP` is not marked.
    assert_eq!(def(Some("CURRENT_TIMESTAMP"), "datetime", "", false, my).as_deref(), Some("CURRENT_TIMESTAMP"));
    assert_eq!(def(Some("CURRENT_TIMESTAMP"), "varchar", "", false, my).as_deref(), Some("'CURRENT_TIMESTAMP'"));
    // No default but an `ON UPDATE`.
    assert_eq!(
        def(None, "timestamp", "on update CURRENT_TIMESTAMP", false, my).as_deref(),
        Some("NULL ON UPDATE CURRENT_TIMESTAMP")
    );
    // MariaDB writes its defaults as SQL already, `NULL` for none.
    assert_eq!(def(Some("'x'"), "varchar", "", true, my).as_deref(), Some("'x'"));
    assert_eq!(def(Some("NULL"), "varchar", "", true, my), None);
    assert_eq!(
        def(Some("current_timestamp()"), "timestamp", "on update current_timestamp()", true, my).as_deref(),
        Some("current_timestamp() ON UPDATE current_timestamp()")
    );
    // MariaDB lists the next word after a comma: it is not part of the timestamp.
    assert_eq!(
        def(Some("current_timestamp(3)"), "timestamp", "on update current_timestamp(3), INVISIBLE", true, my)
            .as_deref(),
        Some("current_timestamp(3) ON UPDATE current_timestamp(3)")
    );
}

/// MariaDB separates a column's attributes with a comma: a generated column that is also
/// invisible (a system-versioned table's `ROW START`, too) is still read as generated.
#[test]
fn mariadb_attributes_after_a_comma_are_read() {
    let raw = |extra: &str| {
        serde_json::from_value::<super::RawColumn>(serde_json::json!({
            "position": 1, "name": "g", "type": "int(11)", "data_type": "int", "nullable": "YES",
            "default": null, "extra": extra, "generation": "`a` + 1",
        }))
        .unwrap()
    };
    let my = Dialect::MySql(MY);
    let fill = |extra: &str| super::column(raw(extra), family_of(true), my).fill;
    assert_eq!(fill("VIRTUAL GENERATED, INVISIBLE"), ColumnFill::Virtual("`a` + 1".into()));
    assert_eq!(fill("STORED GENERATED, INVISIBLE"), ColumnFill::Stored("`a` + 1".into()));
    assert_eq!(fill("VIRTUAL GENERATED"), ColumnFill::Virtual("`a` + 1".into()));
}

/// A column `SELECT *` leaves out says so in `EXTRA`: MySQL 8.0.23+ separates its words with
/// spaces, MariaDB with a comma. Only the whole word marks it.
#[test]
fn invisible_columns_are_marked() {
    let raw = |extra: &str| {
        serde_json::from_value::<super::RawColumn>(serde_json::json!({
            "position": 1, "name": "c", "type": "int", "data_type": "int", "nullable": "NO",
            "default": null, "extra": extra, "generation": "",
        }))
        .unwrap()
    };
    let my = Dialect::MySql(MY);
    for mariadb in [false, true] {
        let col = |extra: &str| super::column(raw(extra), family_of(mariadb), my);
        for extra in
            ["INVISIBLE", "auto_increment INVISIBLE", "auto_increment, INVISIBLE", "DEFAULT_GENERATED INVISIBLE"]
        {
            assert!(col(extra).invisible, "{extra:?}, MariaDB {mariadb}");
        }
        for extra in ["", "auto_increment", "INVISIBLES", "VISIBLE"] {
            assert!(!col(extra).invisible, "{extra:?}, MariaDB {mariadb}");
        }
        assert_eq!(col("auto_increment, INVISIBLE").fill, ColumnFill::AutoIncrement);
    }
    // The table read as a whole: no column of `ITEMS` is invisible.
    assert!(parse_my(ITEMS).unwrap().columns.iter().all(|c| !c.invisible));
}

#[test]
fn indexes_keep_prefixes_order_and_expressions() {
    let s = parse_my(ITEMS).unwrap();
    let x = |name: &str| s.indexes.iter().find(|x| x.name == name).unwrap();
    let desc = x("ix_desc");
    assert_eq!(desc.keys(), ["qty DESC", "name"]);
    assert_eq!(desc.key_columns, [Some("qty".to_string()), Some("name".to_string())]);
    assert_eq!(desc.definition, "CREATE INDEX ix_desc ON shop.items (qty DESC, name)");
    let prefix = x("ix_prefix");
    assert_eq!(
        (prefix.columns.as_slice(), prefix.key_columns.as_slice()),
        (["body(10)".to_string()].as_slice(), [Some("body".to_string())].as_slice())
    );
    let f = x("ix_fn");
    assert_eq!(
        (f.columns.as_slice(), f.key_columns.as_slice()),
        (["(upper(`name`))".to_string()].as_slice(), [None].as_slice())
    );
    assert!(f.unique && !f.constraint, "a unique key on an expression is an index only");
    assert_eq!(f.definition, "CREATE UNIQUE INDEX ix_fn ON shop.items ((upper(`name`)))");
    let ft = x("ft_body");
    assert_eq!((ft.method.as_str(), ft.unique), ("FULLTEXT", false));
    assert_eq!(ft.definition, "CREATE FULLTEXT INDEX ft_body ON shop.items (body)");
    let pk = x("PRIMARY");
    assert!(pk.primary && pk.unique && pk.constraint);
    assert_eq!(pk.definition, "ALTER TABLE shop.items ADD PRIMARY KEY (id)");
    assert_eq!(
        s.primary_key,
        Some(KeyConstraint {
            name: "PRIMARY".into(),
            columns: vec!["id".into()],
            definition: "PRIMARY KEY (id)".into()
        })
    );
    assert_eq!(
        s.unique_constraints,
        [KeyConstraint {
            name: "uq_name".into(),
            columns: vec!["name".into()],
            definition: "UNIQUE KEY uq_name (name)".into()
        }]
    );
    assert!(x("uq_name").constraint);
}

#[test]
fn a_foreign_key_names_the_database_it_references() {
    let s = parse_my(ITEMS).unwrap();
    assert_eq!(
        s.foreign_keys,
        [ForeignKey {
            name: "fk_parent".into(),
            columns: vec!["pa".into(), "name".into()],
            ref_schema: "datarig".into(),
            ref_table: "parent".into(),
            ref_columns: vec!["a".into(), "b".into()],
            on_delete: FkAction::Cascade,
            on_update: FkAction::NoAction,
            definition:
                "CONSTRAINT fk_parent FOREIGN KEY (pa, name) REFERENCES datarig.parent (a, b) ON DELETE CASCADE".into(),
        }]
    );
    assert_eq!(
        ["NO ACTION", "RESTRICT", "CASCADE", "SET NULL", "SET DEFAULT"].map(|r| fk_action("fk", r).unwrap()),
        [FkAction::NoAction, FkAction::Restrict, FkAction::Cascade, FkAction::SetNull, FkAction::SetDefault]
    );
}

#[test]
fn checks_read_their_columns_and_say_when_not_enforced() {
    let s = parse_my(ITEMS).unwrap();
    let qty = &s.checks[1];
    assert_eq!((qty.expression.as_str(), qty.columns.as_slice()), ("`qty` >= 0", ["qty".to_string()].as_slice()));
    assert_eq!(qty.definition, "CONSTRAINT ck_qty CHECK (`qty` >= 0)");
    assert!(qty.enforced());
    let loose = &s.checks[0];
    // A name inside a string literal is no column it reads; the order is the table's.
    assert_eq!(loose.columns, ["name", "price"]);
    assert_eq!(loose.expression, "(`price` < 1000) and (`name` <> _utf8mb4'`qty`')");
    assert!(loose.definition.ends_with(" /*!80016 NOT ENFORCED */"), "{}", loose.definition);
    assert!(!loose.enforced());
    assert_eq!(unwrapped("(a) or (b)"), "(a) or (b)");
    assert_eq!(unwrapped("(`a)` > 0)"), "`a)` > 0");
    assert_eq!(quoted_names("`a``b` + `c`"), ["a`b", "c"]);
}

#[test]
fn triggers_have_no_function_and_keep_their_statement() {
    let s = parse_my(ITEMS).unwrap();
    let t = &s.triggers[0];
    assert_eq!(
        (t.timing, t.events.as_slice(), t.for_each_row, t.function.as_str(), t.enabled),
        (TriggerTiming::Before, [TriggerEvent::Insert].as_slice(), true, "", true)
    );
    assert_eq!(
        t.definition,
        "CREATE TRIGGER items_bi BEFORE INSERT ON shop.items FOR EACH ROW SET NEW.qty = NEW.qty + 0"
    );
    assert_eq!(
        s.triggers[1].definition,
        "CREATE TRIGGER items_au AFTER UPDATE ON shop.items FOR EACH ROW BEGIN SET @x = 1; END"
    );
    // A timing or event the model has no words for fails the read, it is not left out.
    let odd = ITEMS.replace(r#""timing":"BEFORE""#, r#""timing":"INSTEAD""#);
    assert!(matches!(parse_my(&odd), Err(DbError::Server(m)) if m.contains("items_bi")));
}

#[test]
fn triggers_the_user_may_not_see_are_unknown_not_none() {
    let none = r#"{"kind":"BASE TABLE","checks_listed":1,"column_privilege":true,"rows":0,"bytes":16384,"trigger_privilege":0}"#;
    let s = parse_my(none).unwrap();
    assert_eq!(s.hidden, [StructureGroup::Triggers]);
    assert!(s.triggers.is_empty() && s.columns.is_empty());
    let granted = parse_my(&none.replace(r#""trigger_privilege":0"#, r#""trigger_privilege":true"#)).unwrap();
    assert!(granted.hidden.is_empty(), "with the privilege an empty list is none");
    // Triggers listed are known, whatever the grants say.
    let listed = ITEMS.replace(r#""trigger_privilege":true"#, r#""trigger_privilege":false"#);
    assert!(parse_my(&listed).unwrap().hidden.is_empty());
    // A view has no triggers on MySQL: nothing to hide.
    let view = r#"{"kind":"VIEW","checks_listed":1,"column_privilege":true,"rows":null,"bytes":null,"trigger_privilege":false}"#;
    let v = parse_my(view).unwrap();
    assert_eq!(
        (v.kind, v.estimated_rows, v.total_bytes, v.hidden.as_slice()),
        (RelationKind::View, None, None, [].as_slice())
    );
}

#[test]
fn columns_of_a_table_granted_by_column_only_are_unknown() {
    let partial = ITEMS.replace(r#""column_privilege":true"#, r#""column_privilege":0"#);
    let s = parse_my(&partial).unwrap();
    assert_eq!(s.hidden, [StructureGroup::Columns], "a grant of single columns lists only those");
    // The columns listed are still the table's.
    assert_eq!(s.columns.len(), parse_my(ITEMS).unwrap().columns.len());
    // A view is not edited: nothing to hide.
    let view = r#"{"kind":"VIEW","checks_listed":1,"column_privilege":false,"rows":null,"bytes":null,"trigger_privilege":false}"#;
    assert!(parse_my(view).unwrap().hidden.is_empty());
}

#[test]
fn kinds_of_tables_are_an_allowlist() {
    let doc = |kind: &str| {
        format!(
            r#"{{"kind":"{kind}","checks_listed":1,"column_privilege":true,"rows":5,"bytes":0,"trigger_privilege":true}}"#
        )
    };
    assert_eq!(parse_my(&doc("BASE TABLE")).unwrap().kind, RelationKind::Table);
    assert_eq!(parse_my(&doc("SYSTEM VERSIONED")).unwrap().kind, RelationKind::Table);
    assert_eq!(parse_my(&doc("SYSTEM VIEW")), Err(DbError::NotSupported));
    assert_eq!(parse_my(&doc("SEQUENCE")), Err(DbError::NotSupported));
    assert!(matches!(parse_my("{}"), Err(DbError::Server(m)) if m.starts_with("table structure:")));
}

#[test]
fn names_are_quoted_as_mysql_reads_them() {
    let s = parse(
        r#"{"kind":"BASE TABLE","checks_listed":1,"column_privilege":true,"rows":0,"bytes":0,"trigger_privilege":true,
        "indexes":[{"name":"by key","seq":1,"column":"select","expression":null,"sub_part":null,"collation":"A","non_unique":1,"type":"HASH"}]}"#,
        family_of(false),
        Dialect::MySql(MY),
        "my db",
        "t`1",
    )
    .unwrap();
    assert_eq!(s.indexes[0].definition, "CREATE INDEX `by key` ON `my db`.`t``1` (`select`) USING HASH");
}

#[test]
fn the_statement_asks_only_for_what_the_server_has() {
    let my = |(a, b, c)| Greeting { mariadb: false, handshake: Version::new(a, b, c) };
    let sql = statement(my((8, 4, 6)), Dialect::MySql(MY), "it's", "t");
    assert!(sql.contains("x.EXPRESSION") && sql.contains("tc.ENFORCED"));
    assert!(sql.contains(r"t.TABLE_SCHEMA = 'it''s' AND t.TABLE_NAME = 't'"), "{sql}");
    assert!(!sql.contains("CARDINALITY"), "it can open the table");
    // Every catalog table is filtered by the names themselves, never by the outer row or a join
    // (MariaDB would open every table of the server to read it).
    assert!(sql.contains(r"c.TABLE_SCHEMA = 'it''s' AND c.TABLE_NAME = 't'"), "{sql}");
    assert!(sql.contains(r"r.CONSTRAINT_SCHEMA = 'it''s' AND r.TABLE_NAME = 't'"), "{sql}");
    assert!(sql.contains(r"tc.TABLE_SCHEMA = 'it''s' AND tc.TABLE_NAME = 't'"), "{sql}");
    let outer = sql.matches("t.TABLE_SCHEMA").count() + sql.matches("t.TABLE_NAME").count();
    assert_eq!(outer, 2, "only the outer table names itself: {sql}");
    // MariaDB and MySQL before 8.0.14 cannot name the outer table inside a derived table.
    assert!(!sql.contains("FROM ("), "no derived table: {sql}");
    let old = statement(my((8, 0, 12)), Dialect::MySql(MY), "s", "t");
    assert!(!old.contains("x.EXPRESSION") && !old.contains("CHECK_CONSTRAINTS"));
    let mid = statement(my((8, 0, 15)), Dialect::MySql(MY), "s", "t");
    assert!(mid.contains("x.EXPRESSION") && !mid.contains("CHECK_CONSTRAINTS"));
    let maria = statement(Greeting { mariadb: true, handshake: Version::new(11, 4, 2) }, Dialect::MySql(MY), "s", "t");
    assert!(!maria.contains("x.EXPRESSION") && maria.contains("cc.TABLE_NAME = 't'"));
    let plain = statement(my((8, 4, 6)), Dialect::MySql(MySqlMode { no_backslash_escapes: true, ..MY }), r"a\b", "t");
    assert!(plain.contains(r"t.TABLE_SCHEMA = 'a\b'"), "{plain}");
    // A schema grant's pattern escapes with a backslash, written as the session reads it.
    assert!(plain.contains(r"ESCAPE '\'") && sql.contains(r"ESCAPE '\\'"), "{plain}");
    // `partial_revokes` is read where the server has it.
    assert!(sql.contains("@@GLOBAL.partial_revokes") && !maria.contains("partial_revokes"));
    assert!(!old.contains("partial_revokes"), "MySQL before 8.0.16 has none");
}

#[test]
fn a_read_the_server_stopped_or_gave_up_says_so() {
    let server = |code| {
        mysql_async::Error::Server(mysql_async::ServerError { code, message: "m".into(), state: "HY000".into() })
    };
    assert_eq!(super::super::read_error(&server(1205)), DbError::Locked);
    assert_eq!(super::super::read_error(&server(1969)), DbError::Server("ERROR 1969 (HY000): m".into()));
    assert!(matches!(super::super::read_error(&server(1142)), DbError::Server(m) if m.starts_with("ERROR 1142")));
}

/// A document of one table with `parts` (`"columns": …` and so on) besides its kind.
fn doc(parts: serde_json::Value) -> String {
    let mut d = serde_json::json!({"kind": "BASE TABLE", "checks_listed":1,"checks_listed": 1, "column_privilege": true, "rows": 7, "bytes": 16384, "trigger_privilege": true});
    if let (Some(d), Some(p)) = (d.as_object_mut(), parts.as_object()) {
        d.extend(p.clone());
    }
    d.to_string()
}

fn col(
    position: u32,
    name: &str,
    data_type: &str,
    default: Option<&str>,
    extra: &str,
    generation: &str,
) -> serde_json::Value {
    serde_json::json!({"position": position, "name": name, "type": data_type, "data_type": data_type,
        "nullable": "YES", "default": default, "extra": extra, "generation": generation})
}

fn key(
    name: &str,
    seq: u32,
    column: Option<&str>,
    expression: Option<&str>,
    sub_part: Option<u32>,
    unique: bool,
    method: &str,
) -> serde_json::Value {
    serde_json::json!({"name": name, "seq": seq, "column": column, "expression": expression, "sub_part": sub_part,
        "collation": "A", "non_unique": if unique { 0 } else { 1 }, "type": method})
}

/// MySQL writes the expressions it keeps (a check's condition, a generated column's, a
/// functional key's, an expression default) with one level of string escaping, MariaDB as they
/// are: on MySQL the text is unescaped once, so that it is SQL again.
#[test]
fn expressions_are_unescaped_once_on_mysql() {
    let json = doc(serde_json::json!({
        "columns": [
            col(1, "s", "varchar", Some(r"concat(_utf8mb4\'a\',_utf8mb4\'\\\'b\')"), "DEFAULT_GENERATED", ""),
            col(2, "g", "varchar", None, "VIRTUAL GENERATED", r"concat(`s`,_utf8mb4\'x\\\'y\')"),
            col(3, "QtY", "int", None, "", ""),
        ],
        "indexes": [key("fx", 1, None, Some(r"concat(`s`,_utf8mb4\'q\\\'r\')"), None, false, "BTREE")],
        "checks": [{"name": "ck", "clause": r"((`s` <> _utf8mb4\'a\\\'b\\\\c\') and (`qty` > 0))", "enforced": "YES"}],
    }));
    let s = parse_my(&json).unwrap();
    assert_eq!(s.columns[0].default.as_deref(), Some(r"(concat(_utf8mb4'a',_utf8mb4'\'b'))"));
    assert_eq!(s.columns[1].fill, ColumnFill::Virtual(r"concat(`s`,_utf8mb4'x\'y')".into()));
    assert_eq!(s.indexes[0].columns, [r"(concat(`s`,_utf8mb4'q\'r'))"]);
    assert_eq!(s.checks[0].expression, r"(`s` <> _utf8mb4'a\'b\\c') and (`qty` > 0)");
    // Every column the condition reads, past the literal, by the table's name for it.
    assert_eq!(s.checks[0].columns, ["s", "QtY"]);
    // MariaDB's text is SQL already.
    let plain = doc(serde_json::json!({"checks": [{"name": "ck", "clause": r"(`s` <> 'a\\b')", "enforced": "YES"}]}));
    assert_eq!(
        parse(&plain, family_of(true), Dialect::MySql(MY), "shop", "items").unwrap().checks[0].expression,
        r"`s` <> 'a\\b'"
    );
    assert_eq!(parse_my(&plain).unwrap().checks[0].expression, r"`s` <> 'a\b'");
}

/// A session whose facts know no version reads the statement of its greeting's number when its
/// greeting and version line name one engine, as one that knows it does; on MySQL that number
/// decides which newer parts the read names, on MariaDB it decides none. When the greeting names
/// the other engine, the session reads the statement of the engine its line names, at the
/// number the line starts with: the one a session straight to such a server reads, or with no
/// number every part the engine has.
#[test]
fn an_unknown_version_reads_the_greetings_form_and_another_engine_the_lines() {
    use crate::engine::tests::structure_version_rows;
    use crate::engine::{SessionNames, structure_version};
    use datarig_core::engine::EngineId;
    let d = Dialect::MySql(MY);
    let maria = statement(Greeting { mariadb: true, handshake: Version::new(11, 4, 13) }, d, "s", "t");
    let mut unknown = 0;
    for (g, f, _) in structure_version_rows() {
        let at = statement_at(SessionNames::of(&f).family(), structure_version(&f), d, "s", "t");
        let line = f.version_text.as_deref().and_then(Version::parse);
        // The engine and number read: the greeting's, or the line's when it names the other engine.
        let (mariadb, v) = match (f.reports_disagree(), line) {
            (false, _) => (g.mariadb, Some(g.handshake)),
            (true, line) => (f.engine() == EngineId::MariaDb, line),
        };
        assert_ne!(f.reports_disagree(), g.mariadb == mariadb, "{f:?}");
        if let Some(v) = v {
            assert_eq!(at, statement(Greeting { mariadb, handshake: v }, d, "s", "t"), "{f:?}");
        }
        let parts = ["x.EXPRESSION", "CHECK_CONSTRAINTS", "tc.ENFORCED", "@@GLOBAL.partial_revokes"]
            .map(|part| at.contains(part));
        let want = match (mariadb, v) {
            (true, _) => {
                // One statement on every version of MariaDB.
                assert_eq!(at, maria, "{f:?}");
                [false, true, false, false]
            }
            (false, None) => [true, true, true, true],
            (false, Some(v)) if v >= Version::new(8, 0, 16) => [true, true, true, true],
            (false, Some(v)) if v >= Version::new(8, 0, 13) => [true, false, false, false],
            (false, Some(_)) => [false, false, false, false],
        };
        assert_eq!(parts, want, "{f:?}");
        unknown += usize::from(!matches!(f.version, datarig_core::engine::Fact::Known(_)));
    }
    assert_eq!(unknown, 11, "every unknown version is read");
}

/// Reading a table's estimates opens the table when the server has none cached: the structure
/// does not ask for them, and has none of its own (the schema's listing has them).
#[test]
fn the_estimates_are_not_read_with_the_structure() {
    let sql = statement(Greeting { mariadb: false, handshake: Version::new(8, 4, 6) }, Dialect::MySql(MY), "s", "t");
    assert!(!sql.contains("TABLE_ROWS") && !sql.contains("DATA_LENGTH") && !sql.contains("INDEX_LENGTH"), "{sql}");
    let s = parse_my(&doc(serde_json::json!({}))).unwrap();
    assert_eq!((s.estimated_rows, s.total_bytes, s.stats()), (None, None, None));
}

/// A spatial key has no prefix of its own (the server says 32): it is not written as one.
#[test]
fn a_spatial_key_has_no_prefix() {
    let s = parse_my(&doc(serde_json::json!({"indexes": [key("sp", 1, Some("g"), None, Some(32), false, "SPATIAL")]})))
        .unwrap();
    assert_eq!(s.indexes[0].columns, ["g"]);
    assert_eq!(s.indexes[0].definition, "CREATE SPATIAL INDEX sp ON shop.items (g)");
}

/// A unique key on a column's prefix makes only the prefix unique: no unique constraint on the
/// column, which is not marked unique.
#[test]
fn a_unique_prefix_key_is_an_index_only() {
    let json = doc(serde_json::json!({
        "columns": [col(1, "b", "text", None, "", "")],
        "indexes": [key("uq_pre", 1, Some("b"), None, Some(10), true, "BTREE")],
    }));
    let s = parse_my(&json).unwrap();
    assert!(s.unique_constraints.is_empty(), "{:?}", s.unique_constraints);
    let x = &s.indexes[0];
    assert!(x.unique && !x.constraint);
    assert_eq!(x.definition, "CREATE UNIQUE INDEX uq_pre ON shop.items (b(10))");
    assert!(!s.marks("b").unique);
}

/// `EXTRA` lists more than the `ON UPDATE` timestamp (`INVISIBLE`, `DEFAULT_GENERATED`): only
/// the timestamp is the column's. An invisible index says so in its definition.
#[test]
fn extra_gives_only_what_belongs_to_each_part() {
    let json = doc(serde_json::json!({
        "columns": [
            col(1, "ts", "timestamp", Some("CURRENT_TIMESTAMP"), "DEFAULT_GENERATED on update CURRENT_TIMESTAMP INVISIBLE", ""),
            col(2, "t3", "timestamp", None, "on update CURRENT_TIMESTAMP(3) INVISIBLE", ""),
            col(3, "n", "int", Some("1"), "INVISIBLE", ""),
        ],
        "indexes": [{"name": "inv", "seq": 1, "column": "n", "expression": null, "sub_part": null, "collation": "A",
            "non_unique": 1, "type": "BTREE", "visible": "NO"}],
    }));
    let s = parse_my(&json).unwrap();
    let defaults: Vec<Option<&str>> = s.columns.iter().map(|c| c.default.as_deref()).collect();
    assert_eq!(
        defaults,
        [Some("CURRENT_TIMESTAMP ON UPDATE CURRENT_TIMESTAMP"), Some("NULL ON UPDATE CURRENT_TIMESTAMP(3)"), Some("1")]
    );
    assert_eq!(s.indexes[0].definition, "CREATE INDEX inv ON shop.items (n) INVISIBLE");
}

/// A check's condition names a column in its own case (MySQL's column names are not case
/// sensitive): it is still that column.
#[test]
fn check_columns_match_names_in_any_case() {
    let json = doc(serde_json::json!({
        "columns": [col(1, "QtY", "int", None, "", ""), col(2, "Price", "int", None, "", "")],
        "checks": [{"name": "ck", "clause": "((`qty` > 0) and (`PRICE` > 0))", "enforced": "YES"}],
    }));
    assert_eq!(parse_my(&json).unwrap().checks[0].columns, ["QtY", "Price"]);
}

/// MariaDB hides a trigger's text from a user without the `TRIGGER` privilege and names the trigger all
/// the same: it is known, and its definition is empty.
#[test]
fn a_trigger_whose_text_is_hidden_is_listed() {
    let json = doc(serde_json::json!({"triggers": [{"name": "bi", "timing": "BEFORE", "event": "INSERT",
        "orientation": "ROW", "statement": null, "order": 1}], "trigger_privilege": 0}));
    let s = parse_my(&json).unwrap();
    assert_eq!(s.triggers.len(), 1);
    assert_eq!((s.triggers[0].name.as_str(), s.triggers[0].definition.as_str()), ("bi", ""));
    assert!(s.hidden.is_empty(), "{:?}", s.hidden);
}

/// Triggers are in the order they fire: by timing and event, then their order among those.
#[test]
fn triggers_are_in_firing_order() {
    let t = |name: &str, timing: &str, event: &str, order: u32| {
        serde_json::json!({"name": name, "timing": timing, "event": event, "orientation": "ROW",
            "statement": "SET @x = 1", "order": order})
    };
    let json = doc(serde_json::json!({"triggers": [
        t("a_after_delete", "AFTER", "DELETE", 1),
        t("b_before_update_2", "BEFORE", "UPDATE", 2),
        t("c_before_insert", "BEFORE", "INSERT", 1),
        t("d_before_update_1", "BEFORE", "UPDATE", 1),
        t("e_after_insert", "AFTER", "INSERT", 1),
    ]}));
    let names: Vec<String> = parse_my(&json).unwrap().triggers.into_iter().map(|t| t.name).collect();
    assert_eq!(
        names,
        ["c_before_insert", "d_before_update_1", "b_before_update_2", "e_after_insert", "a_after_delete"]
    );
}

/// A foreign key rule the model has no words for fails the read: it is not taken for
/// `NO ACTION`.
#[test]
fn an_unknown_foreign_key_rule_fails_the_read() {
    let fk = |rule: &str| {
        doc(serde_json::json!({"foreign_keys": [{"name": "fk", "position": 1, "column": "a", "ref_schema": "s",
            "ref_table": "p", "ref_column": "a"}],
            "foreign_key_rules": [{"name": "fk", "on_delete": rule, "on_update": "NO ACTION"}]}))
    };
    assert!(parse_my(&fk("CASCADE")).is_ok());
    assert!(matches!(parse_my(&fk("SET SOMETHING")), Err(DbError::Server(m)) if m.contains("SET SOMETHING")));
}

/// The privilege tables name a grantee `'user'@'host'`, and a user name may hold an `@`: the
/// host is after the last one.
#[test]
fn the_grantee_is_split_at_the_last_at_sign() {
    let sql = statement(Greeting { mariadb: false, handshake: Version::new(8, 4, 6) }, Dialect::MySql(MY), "s", "t");
    assert!(!sql.contains("SUBSTRING_INDEX(CURRENT_USER(), '@', 1)"), "{sql}");
    assert!(sql.contains("SUBSTRING_INDEX(CURRENT_USER(), '@', -1)"), "{sql}");
}

/// A read the server stops at the session's time limit keeps the server's own words, which say
/// what happened.
#[test]
fn a_read_past_the_time_limit_keeps_the_servers_message() {
    let e = mysql_async::Error::Server(mysql_async::ServerError {
        code: 3024,
        message: "Query execution was interrupted, maximum statement execution time exceeded".into(),
        state: "HY000".into(),
    });
    assert_eq!(
        super::super::read_error(&e),
        DbError::Server(
            "ERROR 3024 (HY000): Query execution was interrupted, maximum statement execution time exceeded".into()
        )
    );
}

/// Read at a version the server's could not be told to be: a form without the checks'
/// catalogue (MySQL before 8.0.16) may miss CHECK constraints and count a global grant a partial
/// revoke took back, so both groups are marked; a form with it, MariaDB's and a view are not.
#[test]
fn a_form_without_checks_marks_what_it_may_miss() {
    let marked = |mariadb: bool, v: Version, s: &mut TableStructure| {
        mark_version_unsure(s, &family_of(mariadb).structure(v));
        s.version_unsure.clone()
    };
    let (old, new) = (Version::new(8, 0, 15), Version::new(8, 0, 16));
    let mut s = parse_my(ITEMS).unwrap();
    assert_eq!(marked(false, old, &mut s), [StructureGroup::CheckConstraints, StructureGroup::Columns]);
    let mut s = parse_my(ITEMS).unwrap();
    assert!(marked(false, new, &mut s).is_empty());
    let mut s = parse_my(ITEMS).unwrap();
    assert!(marked(true, old, &mut s).is_empty(), "MariaDB lists its checks at any version");
    // Columns already unknown for the user's grants: said once, as that.
    let mut s = parse_my(ITEMS).unwrap();
    s.hidden.push(StructureGroup::Columns);
    assert_eq!(marked(false, old, &mut s), [StructureGroup::CheckConstraints]);
    let mut s = parse_my(ITEMS).unwrap();
    s.kind = RelationKind::View;
    assert!(marked(false, old, &mut s).is_empty(), "a view has neither");
}

/// MariaDB keeps constraints from a user: a key comes without its rules, no check comes at all. What
/// `SHOW CREATE TABLE` says is put in; without it the groups are unknown, never empty.
#[test]
fn constraints_kept_from_the_user_are_read_elsewhere_or_unknown() {
    let key = |position: u32| {
        serde_json::json!({"name": "f", "position": position, "column": "id", "ref_schema": "shop",
            "ref_table": "items", "ref_column": "id"})
    };
    let kept = doc(serde_json::json!({"checks_listed": 0, "foreign_keys": [key(1)]}));
    let model = |raw: Raw| model(raw, family_of(true), Dialect::MySql(MY), "shop", "items").unwrap();
    let raw = document(&kept).unwrap();
    assert!(raw.keeps_constraints());
    let s = model(raw);
    assert_eq!(s.hidden, [StructureGroup::ForeignKeys, StructureGroup::CheckConstraints]);
    assert!(s.foreign_keys.is_empty() && s.checks.is_empty());

    let shown = |name: &str| Shown {
        checks: vec![show_create::ShownCheck { name: "c".into(), of_column: false, clause: "`id` > 0".into() }],
        rules: vec![show_create::ShownRules {
            name: name.into(),
            on_delete: "CASCADE".into(),
            on_update: "RESTRICT".into(),
        }],
    };
    let mut raw = document(&kept).unwrap();
    raw.take(shown("f"));
    assert!(!raw.keeps_constraints());
    let s = model(raw);
    assert!(s.hidden.is_empty(), "{:?}", s.hidden);
    assert_eq!((s.foreign_keys[0].on_delete, s.foreign_keys[0].on_update), (FkAction::Cascade, FkAction::Restrict));
    assert_eq!(s.checks[0].definition, "CONSTRAINT c CHECK (`id` > 0)");
    // A key the second statement does not have (made or dropped in between): unknown.
    let mut raw = document(&kept).unwrap();
    raw.take(shown("other"));
    assert_eq!(model(raw).hidden, [StructureGroup::ForeignKeys]);

    // A key whose rules alone are shown, and one shown without its first column.
    let rules = |name: &str| serde_json::json!({"name": name, "on_delete": "CASCADE", "on_update": "CASCADE"});
    let named = doc(serde_json::json!({"foreign_keys": [key(1)], "foreign_key_rules": [rules("f"), rules("g")]}));
    assert_eq!(model(document(&named).unwrap()).hidden, [StructureGroup::ForeignKeys]);
    let part = doc(serde_json::json!({"foreign_keys": [key(2)], "foreign_key_rules": [rules("f")]}));
    assert_eq!(model(document(&part).unwrap()).hidden, [StructureGroup::ForeignKeys]);

    // Every check is listed: none is none, and nothing else is asked. A view has none.
    assert!(!document(&doc(serde_json::json!({}))).unwrap().keeps_constraints());
    assert!(!document(&doc(serde_json::json!({"kind": "VIEW", "checks_listed": 0}))).unwrap().keeps_constraints());
}

/// MariaDB takes a virtual column of the time or a random number: only an expression known to give the same at
/// each read is read as what is stored.
#[test]
fn a_virtual_column_that_changes_by_itself_is_told() {
    let d = Dialect::MariaDb(datarig_core::sql::dialect::MySqlMode::default());
    for e in [
        "`a` + 1",
        "(`a` + `b`) * 2",
        "lcase(`name`)",
        "concat(`a`,'now()')",
        "case when (`a` in (1,2)) then 1 end",
        "`rand`",
    ] {
        assert!(steady(e, d), "{e}");
    }
    for e in [
        "current_timestamp()",
        "now()",
        "rand()",
        "`a` + rand()",
        "uuid()",
        "current_date",
        "concat(`a`,user())",
        "of_the_user(`a`)",
        "@v",
    ] {
        assert!(!steady(e, d), "{e}");
    }
}
