use super::*;
use datarig_core::driver::keys::KeyMarks;
use datarig_core::relations::{self, Card, Node};

/// Column `number` (`name`) of table `table` (`shop.<tname>`), nullable, of no collation.
fn col(table: u32, tname: &str, number: i16, name: &str) -> ColumnRow {
    ColumnRow {
        table,
        schema: "shop".into(),
        name: tname.into(),
        number,
        column: name.into(),
        generated: Generated::No,
        view: false,
        not_null: false,
        collation: Collation::None,
        partition_of: None,
    }
}

fn not_null(mut c: ColumnRow) -> ColumnRow {
    c.not_null = true;
    c
}

fn collated(mut c: ColumnRow, collation: &str) -> ColumnRow {
    c.collation = Collation::Named(collation.into());
    c
}

fn index(table: u32, primary: bool, columns: &[i16], key_columns: i16) -> IndexRow {
    IndexRow { table, primary, columns: columns.to_vec(), key_columns, comparable: true }
}

fn fk(table: u32, columns: &[i16], name: &str, target: u32, target_columns: &[i16]) -> ForeignRow {
    ForeignRow {
        table,
        columns: columns.to_vec(),
        name: name.into(),
        target,
        target_columns: target_columns.to_vec(),
        validated: true,
        enforced: true,
        types: vec![Some("int4".into()); columns.len()],
        target_types: vec![Some("int4".into()); target_columns.len()],
    }
}

#[test]
fn the_state_follows_what_the_server_checks() {
    assert_eq!(link_state(true, true), LinkState::Enforced);
    assert_eq!(link_state(false, true), LinkState::NotValidated);
    // PostgreSQL 18 marks a key that is not enforced as not validated too.
    assert_eq!(link_state(false, false), LinkState::NotEnforced);
    assert_eq!(link_state(true, false), LinkState::NotEnforced);
}

/// The marks are what they were before the links were read: every index column (an `INCLUDE`d
/// one too, and those of an index that does not compare as its columns do) and every foreign
/// key column.
#[test]
fn marks_stay_as_they_were() {
    let columns = vec![
        not_null(col(10, "a", 1, "id")),
        col(10, "a", 2, "code"),
        col(10, "a", 3, "extra"),
        col(10, "a", 4, "note"),
        col(20, "b", 1, "a_id"),
        col(20, "b", 2, "late"),
    ];
    let mut invalid = index(20, false, &[2], 1);
    invalid.comparable = false;
    let indexes = vec![index(10, true, &[1], 1), index(10, false, &[2, 3], 1), invalid];
    let k = catalog(columns, indexes, vec![fk(20, &[1], "b_a_id_fkey", 10, &[1])]);
    let m = |t: &str, c: &str| k.marks_by_name("shop", t, c);
    let (pk, fk_, uq) = (
        KeyMarks { pk: true, ..KeyMarks::default() },
        KeyMarks { fk: true, ..KeyMarks::default() },
        KeyMarks { unique: true, ..KeyMarks::default() },
    );
    assert_eq!(
        [m("a", "id"), m("a", "code"), m("a", "extra"), m("a", "note"), m("b", "a_id"), m("b", "late")],
        [pk, uq, uq, KeyMarks::default(), fk_, uq]
    );
}

/// Key sets keep the index's order, leave `INCLUDE`d columns and indexes that do not compare as
/// their columns do (not valid, another collation or operator class) out, and a view has none.
#[test]
fn key_sets_are_the_comparable_keys_in_their_order() {
    let mut view = col(30, "v", 1, "id");
    view.view = true;
    let columns = vec![
        col(10, "a", 1, "x"),
        col(10, "a", 2, "y"),
        col(10, "a", 3, "z"),
        col(20, "b", 1, "id"),
        col(20, "b", 2, "code"),
        view,
    ];
    let mut invalid = index(20, false, &[2], 1);
    invalid.comparable = false;
    let indexes = vec![index(10, true, &[3, 1], 2), index(10, false, &[2, 3, 1], 1), invalid];
    let k = catalog(columns, indexes, Vec::new());
    let sets = |id: u32| k.table(id).unwrap().key_sets.clone();
    assert_eq!(sets(10), Some(KeySets { primary: Some(vec![3, 1]), unique: vec![vec![2]] }));
    assert_eq!(sets(20), Some(KeySets::default()), "no key: that index makes none");
    assert_eq!(sets(30), None, "a view");
}

/// A primary key whose index compares otherwise than its columns (`COLLATE "C"` on a case-blind
/// column) gives no primary key set, so a link on it is "many" on the child side; its columns
/// are still marked.
#[test]
fn a_key_that_compares_otherwise_is_marked_but_no_key_set() {
    let columns = vec![
        not_null(collated(col(10, "acct", 1, "code"), "zz_ci")),
        not_null(collated(col(20, "child", 1, "code"), "zz_ci")),
    ];
    let mut binary = index(20, true, &[1], 1);
    binary.comparable = false;
    let indexes = vec![index(10, true, &[1], 1), binary];
    let k = catalog(columns, indexes, vec![fk(20, &[1], "child_code_fkey", 10, &[1])]);
    assert_eq!(k.table(20).unwrap().key_sets, Some(KeySets::default()));
    assert_eq!(k.marks_by_name("shop", "child", "code"), KeyMarks { pk: true, fk: true, unique: false });
    let g = relations::build(&k).unwrap();
    let m = g.edges()[0].multiplicity;
    assert_eq!((m.parent, m.child, m.unknown.child_keys), (Card::One, Card::Many, false));
}

#[test]
fn columns_keep_null_collation_and_partition() {
    let mut part = not_null(col(11, "p1", 1, "id"));
    part.partition_of = Some(10);
    let columns = vec![
        not_null(col(10, "p", 1, "id")),
        collated(col(10, "p", 2, "name"), "default"),
        collated(col(10, "p", 3, "code"), "\"C\""),
        collated(col(10, "p", 4, "other"), "shop.\"de-x-icu\""),
        part,
    ];
    let k = catalog(columns, Vec::new(), Vec::new());
    let p = k.table(10).unwrap();
    let got: Vec<(Option<bool>, Option<Collation>)> =
        p.columns.values().map(|c| (c.not_null, c.collation.clone())).collect();
    let named = |n: &str| Some(Collation::Named(n.into()));
    assert_eq!(
        got,
        [
            (Some(true), Some(Collation::None)),
            (Some(false), named("default")),
            (Some(false), named("\"C\"")),
            (Some(false), named("shop.\"de-x-icu\"")),
        ]
    );
    assert_eq!((p.partition_of, k.table(11).unwrap().partition_of), (None, Some(10)));
    assert!(k.every_table(), "pg_catalog lists every table");
    assert_eq!(k.links(), &Links::Read(Vec::new()), "read, and none: not `NotRead`");
}

/// Each foreign key is one link by ids, its column pairs in the key's order (not the tables'),
/// with its name and state.
#[test]
fn foreign_keys_are_links_by_id() {
    let columns = vec![
        col(10, "a", 1, "x"),
        col(10, "a", 2, "y"),
        col(20, "b", 1, "y"),
        col(20, "b", 2, "x"),
        col(20, "b", 3, "parent"),
    ];
    let mut not_valid = fk(20, &[3], "b_parent_fkey", 20, &[1]);
    not_valid.validated = false;
    let mut not_enforced = fk(20, &[1], "b_ext_fkey", 99, &[4]);
    (not_enforced.validated, not_enforced.enforced) = (false, false);
    let k = catalog(columns, Vec::new(), vec![fk(20, &[2, 1], "b_xy_fkey", 10, &[1, 2]), not_valid, not_enforced]);
    let link = |name: &str, table, columns: &[i16], target, target_columns: &[i16], state| Link {
        name: Some(name.into()),
        table,
        columns: columns.to_vec(),
        target: LinkTarget::Id { table: target, columns: target_columns.to_vec() },
        state,
        types: TypesAlike::BOTH,
    };
    assert_eq!(
        k.links(),
        &Links::Read(vec![
            link("b_xy_fkey", 20, &[2, 1], 10, &[1, 2], LinkState::Enforced),
            link("b_parent_fkey", 20, &[3], 20, &[1], LinkState::NotValidated),
            link("b_ext_fkey", 20, &[1], 99, &[4], LinkState::NotEnforced),
        ])
    );
}

/// The graph of a catalogue read this way: a NOT NULL link to a primary key is "one" on the
/// parent side; a link on the child's unique key is "zero or one" on the child side only when
/// both columns have the same collation; a partition's copy of its partitioned table's key
/// counts once, on the folded node.
#[test]
fn the_graph_reads_multiplicity_and_folds_partitions() {
    let mut columns = vec![
        not_null(collated(col(10, "users", 1, "email"), "default")),
        not_null(collated(col(20, "profile", 1, "email"), "default")),
        not_null(collated(col(30, "badge", 1, "email"), "\"C\"")),
        not_null(collated(col(40, "orders", 1, "user_email"), "default")),
    ];
    let mut part = not_null(collated(col(41, "orders_1", 1, "user_email"), "default"));
    part.partition_of = Some(40);
    columns.push(part);
    let indexes = vec![index(10, true, &[1], 1), index(20, true, &[1], 1), index(30, true, &[1], 1)];
    let foreign = vec![
        fk(20, &[1], "profile_email_fkey", 10, &[1]),
        fk(30, &[1], "badge_email_fkey", 10, &[1]),
        fk(40, &[1], "orders_user_email_fkey", 10, &[1]),
        fk(41, &[1], "orders_user_email_fkey", 10, &[1]),
    ];
    let k = catalog(columns, indexes, foreign);
    let g = relations::build(&k).unwrap();
    let cards: Vec<(Node, Card, Card)> =
        g.edges().iter().map(|e| (e.from, e.multiplicity.parent, e.multiplicity.child)).collect();
    assert_eq!(
        cards,
        [
            (Node::Table(20), Card::One, Card::ZeroOrOne),
            (Node::Table(30), Card::One, Card::Many),
            (Node::Table(40), Card::One, Card::Many),
        ]
    );
    assert_eq!(g.partitions(40), [41]);
    assert_eq!(g.neighbourhood(10).incoming.len(), 3);
}

/// Which way a key between two types is followed: both, only to the row referenced, only to
/// the rows that reference, or neither (every pair not known).
#[test]
fn types_compare_alike_each_way() {
    let ways = |parent, child| {
        let t = alike(parent, child, true);
        (t.referenced, t.referencing)
    };
    for (parent, child) in [
        ("text", "varchar"),
        ("varchar", "text"),
        ("bpchar", "bpchar"),
        ("int4", "int8"),
        ("int8", "int2"),
        ("numeric", "int8"),
        ("float8", "int4"),
        ("cidr", "inet"),
        ("varbit", "bit"),
        ("citext", "citext"),
        ("16999", "16999"),
    ] {
        assert_eq!(ways(parent, child), (true, true), "{parent} <- {child}");
    }
    for (parent, child) in [
        ("bpchar", "text"),
        ("text", "citext"),
        ("varchar", "name"),
        ("name", "varchar"),
        ("float4", "float8"),
        ("float8", "int8"),
        ("timestamp", "date"),
        ("macaddr8", "macaddr"),
    ] {
        assert_eq!(ways(parent, child), (true, false), "{parent} <- {child}");
    }
    assert_eq!(ways("macaddr", "macaddr8"), (false, true));
    for (parent, child) in [
        ("text", "bpchar"),
        ("name", "bpchar"),
        ("float8", "float4"),
        ("float4", "int4"),
        ("float4", "numeric"),
        ("timestamptz", "date"),
        ("timestamptz", "timestamp"),
        ("16999", "17000"),
    ] {
        assert_eq!(ways(parent, child), (false, false), "{parent} <- {child}");
    }
    // A value the filter would cut is there only while the key is not checked.
    assert_eq!(ways("date", "timestamp"), (true, true));
    assert_eq!(alike("date", "timestamp", false), TypesAlike { referenced: false, referencing: true });
    assert_eq!(ways("name", "text"), (true, false));
    assert_eq!(alike("name", "text", false), TypesAlike::NEITHER);
    // One pair of columns takes the whole key; a type not read is not known.
    let mut f = fk(20, &[1, 2], "k", 10, &[1, 2]);
    assert_eq!(types_alike(&f), TypesAlike::BOTH);
    (f.target_types[1], f.types[1]) = (Some("bpchar".into()), Some("text".into()));
    assert_eq!(types_alike(&f), TypesAlike { referenced: true, referencing: false });
    f.types[0] = None;
    assert_eq!(types_alike(&f), TypesAlike::NEITHER);
    f.types.clear();
    assert_eq!(types_alike(&f), TypesAlike::NEITHER);
}

/// A filter on a `name` column with another collation than `"C"` writes its value as a `text`,
/// which finds what the key joins only where the collation is deterministic, and from a `name` or
/// a `text`: a longer `varchar` is cut by the key's check and not by the filter. The columns such a
/// filter is on are marked; `"C"`, either kind of collation record, is not.
#[test]
fn a_name_column_of_another_collation_is_filtered_as_text_where_equality_is_bytewise() {
    let named = |ty: &str| Some(ty.to_string());
    let mut f = fk(20, &[1], "k", 10, &[1]);
    let of = |parent: Collation, child: Collation| {
        move |t: u32, _: i16| Some(if t == 10 { parent.clone() } else { child.clone() })
    };
    let bytewise = || Collation::PgDeterministic("\"POSIX\"".into());
    let blind = || Collation::Named("s.ci".into());
    let c = || Collation::PgDeterministic("\"C\"".into());
    (f.target_types[0], f.types[0]) = (named("name"), named("name"));
    assert_eq!(link_types(&f, of(bytewise(), bytewise())), TypesAlike::BOTH);
    assert_eq!(link_types(&f, of(bytewise(), c())), TypesAlike::BOTH);
    let to_blind = link_types(&f, of(blind(), c()));
    assert!(!to_blind.referenced && to_blind.referencing, "the parent's is not filtered, the child's is");
    assert!(!link_types(&f, |_, _| None).referenced, "not read");
    (f.target_types[0], f.types[0]) = (named("name"), named("text"));
    assert!(link_types(&f, of(bytewise(), Collation::None)).referenced);
    (f.target_types[0], f.types[0]) = (named("name"), named("varchar"));
    assert!(!link_types(&f, of(bytewise(), Collation::None)).referenced, "cut by the check, not by the filter");
    assert_eq!(link_types(&f, of(c(), bytewise())), types_alike(&f));
    assert_eq!(link_types(&f, of(Collation::Named("\"C\"".into()), bytewise())), types_alike(&f));
    // Through the catalogue: the `name` columns of another collation, and only they, are marked.
    let columns = vec![collated(col(10, "p", 1, "v"), "\"POSIX\""), collated(col(20, "c", 1, "v"), "\"C\"")];
    let mut f = fk(20, &[1], "k", 10, &[1]);
    (f.target_types[0], f.types[0]) = (named("name"), named("name"));
    let keys = catalog(columns, vec![index(10, false, &[1], 1)], vec![f]);
    let marked = |id: u32| keys.table(id).unwrap().columns[&1].name_collated;
    assert_eq!((marked(10), marked(20)), (true, false));
}
