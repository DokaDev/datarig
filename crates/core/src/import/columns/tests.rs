use super::*;
use crate::driver::structure::{StructureColumn, Trigger, TriggerEvent, TriggerTiming};
use crate::driver::{EditFormat, ValueKind};
use crate::edit::format;

fn formats() -> [EditFormat; 5] {
    use EditFormat::{MariaDb, Mssql, MySql, Postgres, Sqlite};
    [Postgres, MySql(Default::default()), MariaDb, Sqlite, Mssql]
}

fn col(name: &str) -> StructureColumn {
    StructureColumn {
        name: name.into(),
        type_name: "bigint".into(),
        not_null: false,
        default: None,
        fill: ColumnFill::Default,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    }
}

fn needed(name: &str) -> StructureColumn {
    StructureColumn { not_null: true, ..col(name) }
}

fn filled(name: &str, fill: ColumnFill) -> StructureColumn {
    StructureColumn { fill, ..needed(name) }
}

fn structure(columns: Vec<StructureColumn>) -> TableStructure {
    TableStructure { columns, ..TableStructure::new(RelationKind::Table) }
}

fn read_of(s: &TableStructure) -> Vec<ColumnMeta> {
    s.columns.iter().map(|c| ColumnMeta::new(c.name.clone(), c.type_name.clone(), ValueKind::Integer, None)).collect()
}

fn table() -> TableRef {
    TableRef { schema: "app".into(), name: "t".into() }
}

fn target(columns: Vec<StructureColumn>) -> Target {
    let s = structure(columns);
    Target::new(table(), &s, &read_of(&s), &*format(EditFormat::Postgres)).unwrap()
}

fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

/// The file's column of each column of the table.
fn from(m: &Mapping, t: &Target) -> Vec<Option<usize>> {
    (0..t.columns.len()).map(|i| m.from(i)).collect()
}

#[test]
fn a_names_column_goes_where_its_name_is() {
    let t = target(vec![col("id"), col("Name"), col("note"), col("other")]);
    let m = Mapping::by_name(&names(&["note", "ID", "Name", "extra", " id"]), &t).unwrap();
    // The very name, or one in another case; nothing similar.
    assert_eq!(from(&m, &t), [Some(1), Some(2), Some(0), None]);
    assert_eq!(m.unused(), [3, 4]);
    assert_eq!(m.pairs().collect::<Vec<_>>(), [(0, 1), (1, 2), (2, 0)]);
    // Letters of any script.
    let t = target(vec![col("\u{c9}tat")]);
    assert_eq!(from(&Mapping::by_name(&names(&["\u{e9}tat"]), &t).unwrap(), &t), [Some(0)]);
}

#[test]
fn a_name_that_could_mean_two_columns_is_never_chosen() {
    let t = target(vec![col("a"), col("id")]);
    // Twice in the file: refused, also when they differ in case only.
    for twice in [["id", "x", "id"], ["ID", "x", "Id"]] {
        let e = Mapping::by_name(&names(&twice), &t).unwrap_err();
        assert_eq!(e, SameName { column: 1, from: vec![0, 2] }, "{twice:?}");
    }
    // The very name wins over one in another case.
    assert_eq!(from(&Mapping::by_name(&names(&["ID", "id"]), &t).unwrap(), &t), [None, Some(1)]);
    // Twice, but no column of the table: only left out.
    assert_eq!(Mapping::by_name(&names(&["", "id", ""]), &t).unwrap().unused(), [0, 2]);
    // Two of the table's differ in case only: each by its very name, else neither.
    let t = target(vec![col("Id"), col("id")]);
    assert_eq!(from(&Mapping::by_name(&names(&["id", "Id"]), &t).unwrap(), &t), [Some(1), Some(0)]);
    assert_eq!(from(&Mapping::by_name(&names(&["ID"]), &t).unwrap(), &t), [None, None]);
    // `Id` is taken by its very name, so `ID` can only be the other.
    assert_eq!(from(&Mapping::by_name(&names(&["ID", "Id"]), &t).unwrap(), &t), [Some(1), Some(0)]);
}

#[test]
fn without_names_the_places_must_be_sure() {
    let t = target(vec![col("a"), filled("sum", ColumnFill::Stored("a + 1".into())), col("b")]);
    // As many as the table: the one the table computes is left out.
    let m = Mapping::by_place(3, &t);
    assert_eq!((from(&m, &t), m.unused()), (vec![Some(0), None, Some(2)], vec![1]));
    // As many as a file can fill.
    let m = Mapping::by_place(2, &t);
    assert_eq!((from(&m, &t), m.unused()), (vec![Some(0), None, Some(1)], vec![]));
    // Fewer or more: not known which.
    for width in [1, 4] {
        assert_eq!(Mapping::by_place(width, &t).pairs().count(), 0, "{width}");
        assert_eq!(Mapping::by_place(width, &t).unused().len(), width);
    }
}

#[test]
fn a_column_of_the_file_goes_to_one_place() {
    let t = target(vec![col("a"), col("b"), filled("sum", ColumnFill::Virtual("a".into()))]);
    let mut m = Mapping::by_name(&names(&["a", "b"]), &t).unwrap();
    assert!(m.set(1, Some(0), &t));
    assert_eq!((from(&m, &t), m.unused()), (vec![None, Some(0), None], vec![1]), "taken from the other");
    assert!(m.set(1, None, &t));
    assert_eq!(m.pairs().count(), 0);
    let before = m.clone();
    // One the table computes, one it does not have, one the file does not have.
    for (column, k) in [(2, Some(0)), (2, None), (3, Some(0)), (0, Some(2))] {
        assert!(!m.set(column, k, &t), "{column} from {k:?}");
        assert_eq!(m, before);
    }
}

#[test]
fn a_column_that_needs_a_value_is_missing_until_it_gets_one() {
    let with_default = StructureColumn { default: Some("now()".into()), ..needed("made") };
    let columns = vec![
        needed("a"),
        col("b"),
        with_default,
        filled("id", ColumnFill::IdentityAlways),
        filled("no", ColumnFill::AutoIncrement),
        filled("sum", ColumnFill::Stored("a".into())),
        filled("version", ColumnFill::ServerSet),
        needed("c"),
    ];
    let t = target(columns);
    let mut m = Mapping::by_name(&names(&["c", "sum", "version", "id"]), &t).unwrap();
    assert_eq!(m.missing(&t), [0]);
    assert_eq!(m.unused(), [1, 2], "what the table sets is not taken from the file");
    assert_eq!(m.from(3), Some(3), "a number may be given");
    assert!(m.set(0, Some(0), &t));
    assert_eq!(m.missing(&t), [7], "moved away from the other");
    assert_eq!(t.columns.iter().map(TargetColumn::numbered).filter(|n| *n).count(), 2);
}

#[test]
fn only_a_table_as_it_was_read_is_a_target() {
    let pg = format(EditFormat::Postgres);
    let s = structure(vec![col("a"), col("b")]);
    let new = |s: &TableStructure, read: &[ColumnMeta]| Target::new(table(), s, read, &*pg).map(|t| t.columns.len());
    assert_eq!(new(&s, &read_of(&s)), Ok(2));
    let partitioned = TableStructure { kind: RelationKind::PartitionedTable, ..s.clone() };
    assert_eq!(new(&partitioned, &read_of(&s)), Ok(2));
    for kind in [RelationKind::View, RelationKind::MaterializedView, RelationKind::ForeignTable] {
        let s = TableStructure { kind, ..s.clone() };
        assert_eq!(new(&s, &read_of(&s)), Err(NotATarget::Kind(kind)));
    }
    // A result with other columns than the read named.
    for other in
        [vec![col("a"), col("c")], vec![col("a")], vec![col("a"), col("b"), col("c")], vec![col("b"), col("a")]]
    {
        assert_eq!(new(&s, &read_of(&structure(other))), Err(NotATarget::Changed));
    }
    let computed = structure(vec![filled("sum", ColumnFill::Stored("1".into()))]);
    assert_eq!(new(&computed, &read_of(&computed)), Err(NotATarget::NoColumn));
    assert_eq!(new(&structure(vec![]), &[]), Err(NotATarget::NoColumn));
}

fn triggered(columns: Vec<StructureColumn>) -> TableStructure {
    let trigger = Trigger {
        name: "tr".into(),
        timing: TriggerTiming::After,
        events: vec![TriggerEvent::Insert],
        for_each_row: true,
        function: String::new(),
        enabled: true,
        update_columns: Vec::new(),
        condition: None,
        definition: String::new(),
    };
    TableStructure { triggers: vec![trigger], ..structure(columns) }
}

#[test]
fn triggers_are_refused_where_an_edit_refuses_them() {
    let s = triggered(vec![col("a")]);
    for f in formats() {
        let sql = format(f);
        let got = Target::new(table(), &s, &read_of(&s), &*sql).map(|_| ());
        let want = if sql.refuses_triggers() { Err(NotATarget::Triggers) } else { Ok(()) };
        assert_eq!(got, want, "{f:?}");
    }
}

#[test]
fn a_table_changed_since_is_told_from_the_same_one() {
    let columns = || vec![needed("a"), col("b")];
    let t = target(columns());
    let pg = format(EditFormat::Postgres);
    assert!(t.still(&structure(columns()), &*pg));
    let b = |b: StructureColumn| vec![needed("a"), b];
    for changed in [
        vec![needed("a"), col("b"), col("c")],
        vec![needed("a"), col("b"), needed("c")],
        vec![needed("a")],
        vec![col("b"), needed("a")],
        b(col("c")),
        b(needed("b")),
        b(StructureColumn { type_name: "smallint".into(), ..col("b") }),
        b(StructureColumn { default: Some("1".into()), ..col("b") }),
        b(StructureColumn { fill: ColumnFill::Stored("1".into()), ..col("b") }),
    ] {
        assert!(!t.still(&structure(changed.clone()), &*pg), "{changed:?}");
    }
    // Another relation of that name, and a trigger where one refuses the import.
    let view = TableStructure { kind: RelationKind::View, ..structure(columns()) };
    assert!(!t.still(&view, &*pg));
    let partitioned = TableStructure { kind: RelationKind::PartitionedTable, ..structure(columns()) };
    assert!(!t.still(&partitioned, &*pg));
    for f in formats() {
        let sql = format(f);
        assert!(!t.still(&triggered(columns()), &*sql), "{f:?}");
        if sql.refuses_triggers() {
            continue;
        }
        // One that was there is the same one only as long as nothing of it changed.
        let one = triggered(columns());
        let t = Target::new(table(), &one, &read_of(&one), &*sql).unwrap();
        assert!(t.still(&one, &*sql) && !t.still(&structure(columns()), &*sql), "{f:?}");
        let changes: [fn(&mut Trigger); 3] =
            [|t| t.enabled = false, |t| t.name = "other".into(), |t| t.definition = "other".into()];
        for change in changes {
            let mut other = one.clone();
            change(&mut other.triggers[0]);
            assert!(!t.still(&other, &*sql), "{f:?} {:?}", other.triggers);
            assert!(t.same_columns(&other));
        }
        let hidden = TableStructure { hidden: vec![StructureGroup::Triggers], ..structure(columns()) };
        assert!(!t.still(&hidden, &*sql), "{f:?}");
    }
}

#[test]
fn the_read_names_every_column_and_returns_no_row() {
    let hidden = StructureColumn { invisible: true, ..col("order") };
    let s = structure(vec![col("Id"), hidden]);
    let got: Vec<String> = formats().iter().map(|f| Target::read(&table(), &s, &*format(*f))).collect();
    assert_eq!(
        got,
        [
            r#"SELECT "Id", "order" FROM "app"."t" WHERE 1 = 0"#,
            "SELECT `Id`, `order` FROM `app`.`t` WHERE 1 = 0",
            "SELECT `Id`, `order` FROM `app`.`t` WHERE 1 = 0",
            r#"SELECT "Id", "order" FROM "app"."t" WHERE 1 = 0"#,
            "SELECT [Id], [order] FROM [app].[t] WHERE 1 = 0",
        ]
    );
}

/// Keys that turn up late: what was chosen stays, a new one goes into the free column of its name, and one
/// from before that was taken out stays out.
#[test]
fn new_columns_of_a_file_go_where_nothing_was_chosen() {
    let t = target(vec![col("a"), col("b"), col("c"), col("d"), col("e")]);
    let mut m = Mapping::by_name(&names(&["a", "b", "x"]), &t).unwrap();
    assert!(m.set(1, None, &t) && m.set(2, Some(2), &t));
    m.grow(&names(&["a", "b", "x", "c", "D", "y", "e", "E"]), &t);
    // `c` is filled already; of `e` and `E` the very name is the column's.
    assert_eq!(from(&m, &t), [Some(0), None, Some(2), Some(4), Some(6)]);
    assert_eq!((m.width(), m.unused()), (8, vec![1, 3, 5, 7]));
    let mut m = Mapping::by_name(&names(&["a"]), &t).unwrap();
    m.grow(&names(&["a", "B", "b ", "E", "e", "É"]), &t);
    assert_eq!(from(&m, &t), [Some(0), Some(1), None, None, Some(4)]);
    // Two that differ in case only: neither is chosen.
    let t = target(vec![col("a"), col("name")]);
    let mut m = Mapping::by_name(&names(&["a"]), &t).unwrap();
    m.grow(&names(&["a", "NAME", "Name"]), &t);
    assert_eq!(from(&m, &t), [Some(0), None]);
}

#[test]
fn only_a_key_that_holds_for_every_row_is_compared() {
    let index = |columns: &[Option<&str>]| Index {
        name: "k".into(),
        columns: Vec::new(),
        options: Vec::new(),
        include: Vec::new(),
        key_columns: columns.iter().map(|c| c.map(str::to_string)).collect(),
        include_columns: Vec::new(),
        unique: true,
        method: "btree".into(),
        predicate: None,
        primary: false,
        constraint: false,
        valid: true,
        definition: String::new(),
    };
    let s = |indexes: Vec<Index>| TableStructure { indexes, ..structure(vec![col("a"), col("b"), col("c")]) };
    let (a, b, c) = (Some("a"), Some("b"), Some("c"));
    let t = target(vec![col("a"), col("b"), col("c")]);
    let all = Mapping::by_place(3, &t);
    let of = |s: &TableStructure| t.keys_filled(s, &Beside::default(), &all);
    let is = |indexes: Vec<Index>, want: &[&[usize]]| assert_eq!(of(&s(indexes)), want);
    is(vec![index(&[b]), index(&[c, a])], &[&[1], &[2, 0]]);
    // The same key twice, and one that has another in it.
    is(vec![index(&[a, b]), index(&[b, a]), index(&[c]), index(&[c, b])], &[&[0, 1], &[2]]);
    is(vec![Index { unique: false, ..index(&[a]) }], &[]);
    is(vec![Index { valid: false, ..index(&[a]) }], &[]);
    is(vec![Index { predicate: Some("a > 0".into()), ..index(&[a]) }], &[]);
    // An expression, a column the table has under no such name.
    is(vec![index(&[a, None])], &[]);
    is(vec![index(&[Some("d")])], &[]);
    // A column the file does not fill.
    let mut part = all.clone();
    assert!(part.set(1, None, &t));
    let two = s(vec![index(&[a, b]), index(&[c])]);
    assert_eq!(t.keys_filled(&two, &Beside::default(), &part), [[2]]);
    // A primary key has an index, but the one the rows are stored by.
    let primary = crate::driver::structure::KeyConstraint {
        name: "p".into(),
        columns: vec!["a".into()],
        definition: String::new(),
    };
    let mut keyed = TableStructure { primary_key: Some(primary), ..s(vec![]) };
    assert_eq!(of(&keyed), [[0]; 0]);
    keyed.storage_key = true;
    assert_eq!(of(&keyed), [[0]]);
    // What a trigger makes of the rows is not known.
    let trigger = |events: Vec<TriggerEvent>, enabled: bool| Trigger {
        name: "g".into(),
        timing: TriggerTiming::Before,
        events,
        for_each_row: true,
        function: String::new(),
        enabled,
        update_columns: Vec::new(),
        condition: None,
        definition: String::new(),
    };
    let with = |t: Trigger| TableStructure { triggers: vec![t], ..keyed.clone() };
    assert_eq!(of(&with(trigger(vec![TriggerEvent::Update], true))), [[0]]);
    assert_eq!(of(&with(trigger(vec![TriggerEvent::Insert], false))), [[0]]);
    let fires = with(trigger(vec![TriggerEvent::Update, TriggerEvent::Insert], true));
    assert_eq!(of(&fires), [[0]; 0]);
    let replica = Beside { replica_only: vec!["g".into()], ..Beside::default() };
    assert_eq!(t.keys_filled(&fires, &replica, &all), [[0]; 0], "a session may say that it replicates");
    let below = |enabled| Beside {
        partitions: vec![crate::driver::PartitionTrigger {
            partition: "p".into(),
            name: "g".into(),
            own: true,
            enabled,
            definition: String::new(),
        }],
        ..Beside::default()
    };
    assert_eq!(t.keys_filled(&keyed, &below(true), &all), [[0]; 0]);
    assert_eq!(t.keys_filled(&keyed, &below(false), &all), [[0]; 0], "off, or for replicated rows only");
    keyed.hidden.push(StructureGroup::Triggers);
    assert_eq!(of(&keyed), [[0]; 0]);
}
