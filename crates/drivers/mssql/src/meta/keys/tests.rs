use super::*;
use datarig_core::driver::keys::KeyMarks;
use datarig_core::relations::{self, Card, Node, Stub};

/// Column `number` (`name`) of table `table` (`dbo.<tname>`), nullable, of no collation.
fn col(table: i32, tname: &str, number: i16, name: &str) -> ListedColumn {
    ListedColumn {
        object: table,
        schema: "dbo".into(),
        table: tname.into(),
        view: false,
        column: Some((number, name.into(), "int".into())),
        generated: Generated::No,
        not_null: false,
        collation: None,
    }
}

fn not_null(mut c: ListedColumn) -> ListedColumn {
    c.not_null = true;
    c
}

fn collated(mut c: ListedColumn, collation: &str) -> ListedColumn {
    c.collation = Some(collation.into());
    c
}

fn index(table: i32, primary: bool, columns: &[i16]) -> IndexRow {
    IndexRow { table, primary, disabled: false, columns: columns.to_vec() }
}

fn fk(table: i32, columns: &[i16], name: &str, target: i32, target_columns: &[i16]) -> ForeignRow {
    ForeignRow {
        name: name.into(),
        table,
        columns: columns.to_vec(),
        target,
        target_columns: target_columns.to_vec(),
        disabled: false,
        not_trusted: false,
    }
}

#[test]
fn the_state_follows_what_the_server_checks() {
    assert_eq!(link_state(false, false), LinkState::Enforced);
    assert_eq!(link_state(false, true), LinkState::NotTrusted);
    // A disabled key is never trusted either.
    assert_eq!(link_state(true, true), LinkState::Disabled);
    assert_eq!(link_state(true, false), LinkState::Disabled);
}

/// The marks are what they were before the links were read: every key column of a primary key
/// or unique index (a disabled one too) and every foreign key column; a table's id is its
/// `object_id`.
#[test]
fn marks_stay_as_they_were() {
    let columns = vec![
        not_null(col(500, "a", 1, "id")),
        col(500, "a", 2, "code"),
        col(500, "a", 3, "extra"),
        col(500, "a", 4, "note"),
        col(700, "b", 1, "a_id"),
        col(700, "b", 2, "late"),
    ];
    let mut disabled = index(700, false, &[2]);
    disabled.disabled = true;
    let indexes = vec![index(500, true, &[1]), index(500, false, &[2, 3]), disabled];
    let k = catalog(columns, indexes, vec![fk(700, &[1], "b_a", 500, &[1])]);
    let m = |t: &str, c: &str| k.marks_by_name("dbo", t, c);
    let (pk, fk_, uq) = (
        KeyMarks { pk: true, ..KeyMarks::default() },
        KeyMarks { fk: true, ..KeyMarks::default() },
        KeyMarks { unique: true, ..KeyMarks::default() },
    );
    assert_eq!(
        [m("a", "id"), m("a", "code"), m("a", "extra"), m("a", "note"), m("b", "a_id"), m("b", "late")],
        [pk, uq, uq, KeyMarks::default(), fk_, uq]
    );
    assert_eq!((k.table_id("dbo", "a"), k.table_id("dbo", "b")), (Some(500), Some(700)));
    assert!(!k.every_table(), "the server shows only the tables the user can see");
}

/// Key sets keep the key's order, leave disabled indexes out, and a view has none; a table
/// whose columns the user may not see is still a table.
#[test]
fn key_sets_are_the_kept_keys_in_their_order() {
    let mut view = col(30, "v", 1, "id");
    view.view = true;
    let mut hidden = col(40, "h", 1, "x");
    hidden.column = None;
    let columns = vec![
        col(10, "a", 1, "x"),
        col(10, "a", 2, "y"),
        col(10, "a", 3, "z"),
        col(20, "b", 1, "id"),
        col(20, "b", 2, "code"),
        view,
        hidden,
    ];
    let mut disabled = index(20, false, &[2]);
    disabled.disabled = true;
    let indexes = vec![index(10, true, &[3, 1]), index(10, false, &[2]), disabled, index(30, false, &[1])];
    let k = catalog(columns, indexes, Vec::new());
    let sets = |id: u32| k.table(id).unwrap().key_sets.clone();
    assert_eq!(sets(10), Some(KeySets { primary: Some(vec![3, 1]), unique: vec![vec![2]] }));
    assert_eq!(sets(20), Some(KeySets::default()), "no key: the disabled index makes none");
    assert_eq!(sets(30), None, "a view");
    assert_eq!(sets(40), Some(KeySets::default()));
    assert!(k.table(40).unwrap().columns.is_empty());
}

#[test]
fn columns_keep_null_and_collation() {
    let columns = vec![
        not_null(col(10, "p", 1, "id")),
        collated(col(10, "p", 2, "name"), "SQL_Latin1_General_CP1_CI_AS"),
        not_null(collated(col(10, "p", 3, "code"), "Latin1_General_BIN2")),
    ];
    let k = catalog(columns, Vec::new(), Vec::new());
    let got: Vec<(Option<bool>, Option<Collation>)> =
        k.table(10).unwrap().columns.values().map(|c| (c.not_null, c.collation.clone())).collect();
    let named = |n: &str| Some(Collation::Named(n.into()));
    assert_eq!(
        got,
        [
            (Some(true), Some(Collation::None)),
            (Some(false), named("SQL_Latin1_General_CP1_CI_AS")),
            (Some(true), named("Latin1_General_BIN2")),
        ]
    );
    assert_eq!(k.links(), &Links::Read(Vec::new()), "read, and none: not `NotRead`");
}

/// Each foreign key is one link by ids, its column pairs in the key's order (not the tables'),
/// with its name and state. A key to a table the catalogue does not hold (the user cannot see
/// it) stays; a key on a table it does not hold stays out, as its marks do.
#[test]
fn foreign_keys_are_links_by_id() {
    let columns = vec![
        col(10, "a", 1, "x"),
        col(10, "a", 2, "y"),
        col(20, "b", 1, "y"),
        col(20, "b", 2, "x"),
        col(20, "b", 3, "parent"),
    ];
    let mut not_trusted = fk(20, &[3], "b_parent", 20, &[1]);
    not_trusted.not_trusted = true;
    let mut disabled = fk(20, &[1], "b_hidden", 99, &[4]);
    (disabled.disabled, disabled.not_trusted) = (true, true);
    let foreign =
        vec![fk(20, &[2, 1], "b_xy", 10, &[1, 2]), not_trusted, disabled, fk(98, &[1], "elsewhere", 10, &[1])];
    let k = catalog(columns, Vec::new(), foreign);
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
            link("b_xy", 20, &[2, 1], 10, &[1, 2], LinkState::Enforced),
            link("b_parent", 20, &[3], 20, &[1], LinkState::NotTrusted),
            link("b_hidden", 20, &[1], 99, &[4], LinkState::Disabled),
        ])
    );
}

/// The graph of a catalogue read this way: a NOT NULL enforced link to a primary key is "one" on
/// the parent side, a nullable or not trusted one "zero or one"; a link on the child's own
/// primary key is "zero or one" on the child side; a target the user cannot see is a stub.
#[test]
fn the_graph_reads_multiplicity_and_unseen_targets() {
    let c = "SQL_Latin1_General_CP1_CI_AS";
    let columns = vec![
        not_null(collated(col(10, "users", 1, "code"), c)),
        not_null(collated(col(20, "profile", 1, "code"), c)),
        not_null(collated(col(30, "orders", 1, "user_code"), c)),
        collated(col(30, "orders", 2, "maybe_code"), c),
        not_null(collated(col(30, "orders", 3, "old_code"), c)),
        not_null(col(30, "orders", 4, "secret_id")),
    ];
    let indexes = vec![index(10, true, &[1]), index(20, true, &[1])];
    let mut old = fk(30, &[3], "orders_old", 10, &[1]);
    old.not_trusted = true;
    let foreign = vec![
        fk(20, &[1], "profile_user", 10, &[1]),
        fk(30, &[1], "orders_user", 10, &[1]),
        fk(30, &[2], "orders_maybe", 10, &[1]),
        old,
        fk(30, &[4], "orders_secret", 77, &[1]),
    ];
    let k = catalog(columns, indexes, foreign);
    let g = relations::build(&k).unwrap();
    let cards: Vec<(Node, Node, Card, Card)> =
        g.edges().iter().map(|e| (e.from, e.to, e.multiplicity.parent, e.multiplicity.child)).collect();
    assert_eq!(
        cards[..4],
        [
            (Node::Table(20), Node::Table(10), Card::One, Card::ZeroOrOne),
            (Node::Table(30), Node::Table(10), Card::One, Card::Many),
            (Node::Table(30), Node::Table(10), Card::ZeroOrOne, Card::Many),
            (Node::Table(30), Node::Table(10), Card::ZeroOrOne, Card::Many),
        ]
    );
    let Node::Stub(s) = cards[4].1 else { panic!("{:?}", cards[4]) };
    assert_eq!(g.stub(s), Some(&Stub::Unseen { id: 77 }));
    assert_eq!(g.neighbourhood(10).incoming.len(), 4);
}
