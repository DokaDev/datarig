use super::*;
use crate::driver::keys::{Collation, LinkState, NameRule, TypesAlike};

fn cols(names: &[&str]) -> Vec<(i16, String)> {
    names.iter().enumerate().map(|(i, n)| (i as i16 + 1, n.to_string())).collect()
}

/// Every column `NOT NULL`, the given primary key, no other unique key.
fn table(k: &mut KeyCatalog, id: u32, schema: &str, name: &str, columns: &[&str], primary: &[i16]) {
    k.add_table(id, schema, name, cols(columns));
    for n in 1..=columns.len() as i16 {
        k.set_not_null(id, n, true);
    }
    let primary = (!primary.is_empty()).then(|| primary.to_vec());
    k.set_key_sets(id, KeySets { primary, unique: Vec::new() });
}

fn by_id(name: &str, table: u32, columns: &[i16], target: u32, target_columns: &[i16]) -> Link {
    Link {
        name: Some(name.to_string()),
        table,
        columns: columns.to_vec(),
        target: LinkTarget::Id { table: target, columns: target_columns.to_vec() },
        state: LinkState::Enforced,
        types: TypesAlike::BOTH,
    }
}

fn by_name(table: u32, columns: &[i16], schema: &str, target: &str, target_columns: &[&str]) -> Link {
    Link {
        name: None,
        table,
        columns: columns.to_vec(),
        target: LinkTarget::Named {
            schema: schema.to_string(),
            table: target.to_string(),
            columns: target_columns.iter().map(|c| c.to_string()).collect(),
        },
        state: LinkState::Declared,
        types: TypesAlike::BOTH,
    }
}

fn graph(k: &KeyCatalog) -> Graph {
    build(k).expect("the links are read")
}

const T: fn(u32) -> Node = Node::Table;

#[test]
fn links_not_read_are_not_an_empty_list() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "users", &["id"], &[1]);
    assert_eq!(k.links(), &Links::NotRead);
    assert!(build(&k).is_none());
    k.set_links(Links::Read(Vec::new()));
    let g = graph(&k);
    assert!(g.edges().is_empty());
    assert_eq!(g.neighbourhood(1), Neighbourhood::default());
}

#[test]
fn a_composite_link_keeps_its_column_order() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "parent", &["a", "b"], &[1, 2]);
    table(&mut k, 2, "public", "child", &["id", "pb", "pa"], &[1]);
    k.set_links(Links::Read(vec![by_id("fk", 2, &[3, 2], 1, &[1, 2])]));
    let g = graph(&k);
    assert_eq!(g.edges()[0].target_columns, Some(vec![1, 2]));
    let Links::Read(links) = k.links() else { unreachable!() };
    assert_eq!(links[g.edges()[0].link].columns, [3, 2]);

    // By name: the target's columns resolve in the link's order, not the table's.
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "shop", "parent", &["a", "b"], &[1, 2]);
    table(&mut k, 2, "shop", "child", &["id", "pb", "pa"], &[1]);
    k.set_links(Links::Read(vec![by_name(2, &[2, 3], "shop", "parent", &["b", "a"])]));
    assert_eq!(graph(&k).edges()[0].target_columns, Some(vec![2, 1]));
}

#[test]
fn a_self_reference_is_one_outgoing_edge_and_no_neighbour() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "employees", &["id", "manager_id"], &[1]);
    k.set_not_null(1, 2, false);
    k.set_links(Links::Read(vec![by_id("manager", 1, &[2], 1, &[1])]));
    let g = graph(&k);
    assert_eq!((g.edges()[0].from, g.edges()[0].to), (T(1), T(1)));
    assert_eq!(g.incoming(T(1)), [0]);
    let n = g.neighbourhood(1);
    assert_eq!((n.outgoing, n.incoming, n.neighbours), (vec![0], vec![], vec![]));
}

#[test]
fn several_links_between_two_tables_are_each_an_edge_with_one_neighbour() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "airports", &["code"], &[1]);
    table(&mut k, 2, "public", "flights", &["id", "origin", "destination"], &[1]);
    k.set_links(Links::Read(vec![by_id("origin", 2, &[2], 1, &[1]), by_id("destination", 2, &[3], 1, &[1])]));
    let g = graph(&k);
    let airports = g.neighbourhood(1);
    assert_eq!((airports.outgoing, airports.incoming, airports.neighbours), (vec![], vec![0, 1], vec![T(2)]));
    let flights = g.neighbourhood(2);
    assert_eq!((flights.outgoing, flights.incoming, flights.neighbours), (vec![0, 1], vec![], vec![T(1)]));
}

#[test]
fn a_table_linked_both_ways_is_one_neighbour_among_the_referenced() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "a", &["id", "b_id"], &[1]);
    table(&mut k, 2, "public", "b", &["id", "a_id"], &[1]);
    table(&mut k, 3, "public", "c", &["id", "a_id"], &[1]);
    k.set_links(Links::Read(vec![
        by_id("c_a", 3, &[2], 1, &[1]),
        by_id("b_a", 2, &[2], 1, &[1]),
        by_id("a_b", 1, &[2], 2, &[1]),
    ]));
    let n = graph(&k).neighbourhood(1);
    assert_eq!((n.outgoing, n.incoming, n.neighbours), (vec![2], vec![0, 1], vec![T(2), T(3)]));
}

#[test]
fn a_link_across_schemas_resolves_by_id() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "shop", "users", &["id"], &[1]);
    table(&mut k, 2, "billing", "invoices", &["id", "user_id"], &[1]);
    k.set_links(Links::Read(vec![by_id("invoice_user", 2, &[2], 1, &[1])]));
    let g = graph(&k);
    assert_eq!((g.edges()[0].from, g.edges()[0].to), (T(2), T(1)));
    assert_eq!(g.neighbourhood(1).neighbours, [T(2)]);
}

#[test]
fn a_link_across_databases_resolves_by_the_servers_name_rule() {
    let catalogue = |rule: NameRule| {
        let mut k = KeyCatalog::default();
        k.set_names(rule);
        table(&mut k, 1, "crm", "customers", &["id"], &[1]);
        table(&mut k, 2, "shop", "orders", &["id", "customer_id"], &[1]);
        k.set_links(Links::Read(vec![by_name(2, &[2], "CRM", "Customers", &["ID"])]));
        k
    };
    // lower_case_table_names = 1: database and table names do not mind the case.
    let g = graph(&catalogue(NameRule::MySql { tables_ignore_case: true }));
    assert_eq!((g.edges()[0].to, g.edges()[0].target_columns.clone()), (T(1), Some(vec![1])));
    // lower_case_table_names = 0: they do; the catalogue lists only what the user may see.
    let g = graph(&catalogue(NameRule::MySql { tables_ignore_case: false }));
    assert_eq!(g.edges()[0].to, Node::Stub(0));
    assert_eq!(g.stub(0), Some(&Stub::MissingOrUnseen { schema: "CRM".into(), table: "Customers".into() }));
    assert_eq!(g.edges()[0].target_columns, None);
}

#[test]
fn an_unseen_target_by_id_is_one_stub_for_every_link_to_it() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "dbo", "orders", &["id", "secret_id", "other_id"], &[1]);
    k.set_links(Links::Read(vec![by_id("a", 1, &[2], 99, &[1]), by_id("b", 1, &[3], 99, &[2])]));
    let g = graph(&k);
    assert_eq!((g.edges()[0].to, g.edges()[1].to), (Node::Stub(0), Node::Stub(0)));
    assert_eq!(g.stub(0), Some(&Stub::Unseen { id: 99 }));
    assert_eq!(g.stub(1), None);
    assert_eq!(g.incoming(Node::Stub(0)), [0, 1]);
    assert!(g.edges()[0].multiplicity.unknown.parent_keys);
}

#[test]
fn a_missing_target_by_name_is_missing_where_the_catalogue_has_every_table() {
    let mut k = KeyCatalog::default();
    k.set_names(NameRule::Sqlite);
    k.set_every_table();
    table(&mut k, 1, "main", "orders", &["id", "user_id", "owner_id"], &[1]);
    k.set_links(Links::Read(vec![
        by_name(1, &[2], "main", "users", &["id"]),
        by_name(1, &[3], "main", "USERS", &["id"]),
    ]));
    let g = graph(&k);
    assert_eq!((g.edges()[0].to, g.edges()[1].to), (Node::Stub(0), Node::Stub(0)));
    assert_eq!(g.stub(0), Some(&Stub::Missing { schema: "main".into(), table: "users".into() }));
}

#[test]
fn a_link_from_a_table_the_catalogue_does_not_hold_starts_at_a_stub() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "dbo", "users", &["id"], &[1]);
    k.set_links(Links::Read(vec![by_id("hidden", 50, &[2], 1, &[1])]));
    let g = graph(&k);
    assert_eq!((g.edges()[0].from, g.stub(0)), (Node::Stub(0), Some(&Stub::Unseen { id: 50 })));
    assert_eq!(g.neighbourhood(1).neighbours, [Node::Stub(0)]);
}

#[test]
fn names_resolve_by_each_engines_rule() {
    let resolves = |rule: NameRule, schema: &str, target: &str, column: &str| {
        let mut k = KeyCatalog::default();
        k.set_names(rule);
        table(&mut k, 1, "main", "users", &["id"], &[1]);
        table(&mut k, 2, "main", "ärzte", &["id"], &[1]);
        table(&mut k, 3, "main", "orders", &["id", "x"], &[1]);
        k.set_links(Links::Read(vec![by_name(3, &[2], schema, target, &[column])]));
        let g = graph(&k);
        (g.edges()[0].to, g.edges()[0].target_columns.clone())
    };
    let found = |id| (T(id), Some(vec![1]));
    let stub = (Node::Stub(0), None);
    // Exact (PostgreSQL's names, as stored).
    assert_eq!(resolves(NameRule::Exact, "main", "users", "id"), found(1));
    assert_eq!(resolves(NameRule::Exact, "main", "Users", "id"), stub);
    // MySQL, lower_case_table_names = 0: tables mind the case, columns never do.
    let lctn0 = NameRule::MySql { tables_ignore_case: false };
    assert_eq!(resolves(lctn0, "main", "users", "ID"), found(1));
    assert_eq!(resolves(lctn0, "main", "USERS", "id"), stub);
    // MySQL, lower_case_table_names = 1: neither does.
    let lctn1 = NameRule::MySql { tables_ignore_case: true };
    assert_eq!(resolves(lctn1, "MAIN", "USERS", "Id"), found(1));
    assert_eq!(resolves(lctn1, "main", "ÄRZTE", "id"), found(2));
    // SQLite: ASCII letters only.
    assert_eq!(resolves(NameRule::Sqlite, "main", "USERS", "ID"), found(1));
    assert_eq!(resolves(NameRule::Sqlite, "main", "ärzte", "id"), found(2));
    assert_eq!(resolves(NameRule::Sqlite, "main", "ÄRZTE", "id"), stub);
    assert_eq!(resolves(NameRule::Sqlite, "main", "users", "nope"), (T(1), None));
    assert!(NameRule::Sqlite.same_column("Id", "iD") && !NameRule::Sqlite.same_column("Ä", "ä"));
}

/// measurements (10) partitioned into m2024 (11) and m2025 (12); m2025 sub-partitioned into
/// m2025a (13). readings (20) references measurements; measurements references sensors (30).
fn partitioned() -> KeyCatalog {
    let mut k = KeyCatalog::default();
    table(&mut k, 10, "public", "measurements", &["id", "sensor_id"], &[1]);
    table(&mut k, 11, "public", "m2024", &["id", "sensor_id"], &[1]);
    // A dropped column moves the numbers of a partition's columns.
    table(&mut k, 12, "public", "m2025", &["gone", "id", "sensor_id"], &[2]);
    table(&mut k, 13, "public", "m2025a", &["id", "sensor_id"], &[1]);
    table(&mut k, 20, "public", "readings", &["id", "measurement_id"], &[1]);
    table(&mut k, 30, "public", "sensors", &["id", "batch"], &[1]);
    k.set_partition_of(11, 10);
    k.set_partition_of(12, 10);
    k.set_partition_of(13, 12);
    k
}

#[test]
fn partitions_fold_into_their_partitioned_table() {
    let mut k = partitioned();
    k.set_links(Links::Read(vec![
        // The link of the partitioned table, and its clones on each partition (child side).
        by_id("sensor", 10, &[2], 30, &[1]),
        by_id("sensor", 11, &[2], 30, &[1]),
        by_id("sensor_12", 12, &[3], 30, &[1]),
        by_id("sensor", 13, &[2], 30, &[1]),
        // A link to the partitioned table, and a referenced-side clone to a partition.
        by_id("reading", 20, &[2], 10, &[1]),
        by_id("reading", 20, &[2], 11, &[1]),
    ]));
    let g = graph(&k);
    let kept: Vec<usize> = g.edges().iter().map(|e| e.link).collect();
    assert_eq!(kept, [0, 4]);
    assert_eq!((g.node_of(13), g.node_of(10), g.node_of(20)), (T(10), T(10), T(20)));
    assert_eq!(g.partitions(10), [11, 12, 13]);
    assert!(g.partitions(11).is_empty());
    assert_eq!(g.neighbourhood(13), g.neighbourhood(10));
    assert_eq!(g.neighbourhood(10).neighbours, [T(30), T(20)]);
    assert_eq!(g.neighbourhood(30).incoming, [0]);
}

#[test]
fn a_link_only_a_partition_has_stays_on_the_folded_node() {
    let mut k = partitioned();
    k.set_links(Links::Read(vec![
        by_id("sensor", 10, &[2], 30, &[1]),
        by_id("sensor", 11, &[2], 30, &[1]),
        // Other columns than the partitioned table's link: not a clone.
        by_id("own", 12, &[2], 30, &[1]),
        // The same pairs to another target: not a clone either.
        by_id("own_reading", 11, &[1], 20, &[1]),
    ]));
    let g = graph(&k);
    let ends: Vec<(usize, Node, Node)> = g.edges().iter().map(|e| (e.link, e.from, e.to)).collect();
    assert_eq!(ends, [(0, T(10), T(30)), (2, T(10), T(30)), (3, T(10), T(20))]);
    assert_eq!(g.outgoing(T(10)), [0, 1, 2]);
    assert!(g.outgoing(T(11)).is_empty());
}

#[test]
fn links_between_plain_tables_are_never_merged() {
    // SQLite: two unnamed links on the same columns to the same table stay two edges.
    let mut k = partitioned();
    k.set_links(Links::Read(vec![by_name(20, &[2], "public", "measurements", &["id"]); 2]));
    assert_eq!(graph(&k).edges().len(), 2);
}

#[derive(Clone, Copy, Debug)]
enum Fact {
    Yes,
    No,
    NotRead,
}

/// The multiplicity of child (2).x → parent (1) by the facts: whether x is NOT NULL, x is a
/// unique key of the child, and the target is a unique key of the parent.
fn multiplicity_of(not_null: Fact, child_unique: Fact, parent_unique: Fact) -> Multiplicity {
    let mut k = KeyCatalog::default();
    k.add_table(1, "public", "parent", cols(&["id", "code"]));
    k.add_table(2, "public", "child", cols(&["id", "x"]));
    k.set_collation(1, 2, Collation::Named("C".into()));
    k.set_collation(2, 2, Collation::Named("C".into()));
    match not_null {
        Fact::Yes => k.set_not_null(2, 2, true),
        Fact::No => k.set_not_null(2, 2, false),
        Fact::NotRead => {}
    }
    let unique = |yes: bool| KeySets { primary: Some(vec![1]), unique: if yes { vec![vec![2]] } else { vec![] } };
    match child_unique {
        Fact::Yes => k.set_key_sets(2, unique(true)),
        Fact::No => k.set_key_sets(2, unique(false)),
        Fact::NotRead => {}
    }
    match parent_unique {
        Fact::Yes => k.set_key_sets(1, unique(true)),
        Fact::No => k.set_key_sets(1, unique(false)),
        Fact::NotRead => {}
    }
    k.set_links(Links::Read(vec![by_id("fk", 2, &[2], 1, &[2])]));
    graph(&k).edges()[0].multiplicity
}

#[test]
fn multiplicity_for_every_combination_of_facts() {
    use Card::{Many, One, ZeroOrOne};
    for not_null in [Fact::Yes, Fact::No, Fact::NotRead] {
        for child_unique in [Fact::Yes, Fact::No, Fact::NotRead] {
            for parent_unique in [Fact::Yes, Fact::No, Fact::NotRead] {
                let m = multiplicity_of(not_null, child_unique, parent_unique);
                let parent = match (parent_unique, not_null) {
                    (Fact::No | Fact::NotRead, _) => Many,
                    (Fact::Yes, Fact::Yes) => One,
                    (Fact::Yes, _) => ZeroOrOne,
                };
                let child = if matches!(child_unique, Fact::Yes) { ZeroOrOne } else { Many };
                let unknown = Unknown {
                    nullability: matches!(not_null, Fact::NotRead),
                    child_keys: matches!(child_unique, Fact::NotRead),
                    parent_keys: matches!(parent_unique, Fact::NotRead),
                    comparison: false,
                };
                let case = format!("{not_null:?} {child_unique:?} {parent_unique:?}");
                assert_eq!(m, Multiplicity { parent, child, unknown }, "{case}");
                assert_eq!(m.non_unique_target(), matches!(parent_unique, Fact::No), "{case}");
            }
        }
    }
}

#[test]
fn a_one_to_one_link_on_the_primary_key() {
    // profiles.user_id is both the primary key and the link: one profile per user at most.
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "users", &["id"], &[1]);
    table(&mut k, 2, "public", "profiles", &["user_id", "bio"], &[1]);
    k.set_collation(1, 1, Collation::None);
    k.set_collation(2, 1, Collation::None);
    k.set_links(Links::Read(vec![by_id("profile_user", 2, &[1], 1, &[1])]));
    let m = graph(&k).edges()[0].multiplicity;
    assert_eq!((m.parent, m.child, m.unknown), (Card::One, Card::ZeroOrOne, Unknown::default()));
}

#[test]
fn a_composite_link_holding_a_key_is_unique_and_nullable_if_any_member_is() {
    // order_items (order_id, product_id) is the primary key; the link (order_id, line, product_id)
    // holds it. One member may be NULL.
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "lines", &["order_id", "line", "product_id"], &[1, 2, 3]);
    table(&mut k, 2, "public", "order_items", &["order_id", "product_id", "line"], &[1, 2]);
    k.set_not_null(2, 3, false);
    for (child, parent) in [(1, 1), (3, 2), (2, 3)] {
        k.set_collation(2, child, Collation::None);
        k.set_collation(1, parent, Collation::None);
    }
    k.set_links(Links::Read(vec![by_id("item_line", 2, &[1, 3, 2], 1, &[1, 2, 3])]));
    let m = graph(&k).edges()[0].multiplicity;
    assert_eq!((m.parent, m.child, m.unknown), (Card::ZeroOrOne, Card::ZeroOrOne, Unknown::default()));
    // The target (order_id, line) of a three-column primary key is not unique.
    k.set_links(Links::Read(vec![by_id("partial", 2, &[1, 3], 1, &[1, 2])]));
    assert!(graph(&k).edges()[0].multiplicity.non_unique_target());
}

#[test]
fn a_table_whose_keys_failed_knows_nothing_of_its_links() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "main", "users", &["id"], &[1]);
    table(&mut k, 2, "main", "orders", &["id", "user_id"], &[1]);
    k.set_keys_unknown(2);
    k.set_keys_unknown(1);
    k.set_links(Links::Read(vec![by_name(2, &[2], "main", "users", &["id"])]));
    let m = graph(&k).edges()[0].multiplicity;
    assert_eq!(m.unknown, Unknown { nullability: true, child_keys: true, parent_keys: true, comparison: false });
    assert_eq!((m.parent, m.child), (Card::Many, Card::Many));
}

#[test]
fn the_parent_side_is_one_only_for_a_link_checked_on_write() {
    let states = [
        LinkState::Enforced,
        LinkState::NotValidated,
        LinkState::NotEnforced,
        LinkState::Disabled,
        LinkState::NotTrusted,
        LinkState::Declared,
        LinkState::CheckedOnWrite,
    ];
    for state in states {
        for (target, unique) in [(1, true), (2, false)] {
            let mut k = KeyCatalog::default();
            table(&mut k, 1, "public", "users", &["id", "team"], &[1]);
            table(&mut k, 2, "public", "orders", &["id", "user_id"], &[1]);
            let link = Link { state, ..by_id("fk", 2, &[2], 1, &[target]) };
            k.set_links(Links::Read(vec![link]));
            let m = graph(&k).edges()[0].multiplicity;
            let expect = match (unique, state) {
                (false, _) => Card::Many,
                (true, LinkState::Enforced | LinkState::CheckedOnWrite) => Card::One,
                (true, _) => Card::ZeroOrOne,
            };
            assert_eq!((m.parent, m.unknown), (expect, Unknown::default()), "{state:?} unique {unique}");
        }
    }
}

/// The child side of `child.x` (unique, collation `child`) → `parent.id` (collation `parent`),
/// or → an unseen table when `parent` is `None`.
fn child_side(child: Option<Collation>, parent: Option<Option<Collation>>) -> (Card, Unknown) {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "main", "parent", &["id"], &[1]);
    table(&mut k, 2, "main", "child", &["id", "x"], &[1]);
    k.set_key_sets(2, KeySets { primary: Some(vec![1]), unique: vec![vec![2]] });
    if let Some(c) = child {
        k.set_collation(2, 2, c);
    }
    let target = match parent {
        Some(p) => {
            if let Some(p) = p {
                k.set_collation(1, 1, p);
            }
            1
        }
        None => 99,
    };
    k.set_links(Links::Read(vec![by_id("fk", 2, &[2], target, &[1])]));
    let m = graph(&k).edges()[0].multiplicity;
    (m.child, Unknown { parent_keys: false, ..m.unknown })
}

/// A unique child key of a type that may compare otherwise than the parent's: two children of
/// one parent are not ruled out, whatever the collations. Types that agree only towards the
/// parent say nothing of it either.
#[test]
fn the_child_side_is_not_known_between_types_that_compare_otherwise() {
    for types in [TypesAlike::NEITHER, TypesAlike { referenced: true, referencing: false }] {
        let mut k = KeyCatalog::default();
        table(&mut k, 1, "main", "parent", &["id"], &[1]);
        table(&mut k, 2, "main", "child", &["id", "x"], &[1]);
        k.set_key_sets(2, KeySets { primary: Some(vec![1]), unique: vec![vec![2]] });
        k.set_collation(1, 1, Collation::Named("C".into()));
        k.set_collation(2, 2, Collation::Named("C".into()));
        k.set_links(Links::Read(vec![Link { types, ..by_id("fk", 2, &[2], 1, &[1]) }]));
        let m = graph(&k).edges()[0].multiplicity;
        assert_eq!((m.child, m.unknown.comparison), (Card::Many, true), "{types:?}");
    }
}

#[test]
fn the_child_side_is_unique_only_where_both_ends_compare_alike() {
    let named = |n: &str| Some(Collation::Named(n.into()));
    let none = Unknown::default();
    let not_read = Unknown { comparison: true, ..Unknown::default() };
    assert_eq!(child_side(named("BINARY"), Some(named("BINARY"))), (Card::ZeroOrOne, none));
    assert_eq!(child_side(Some(Collation::None), Some(Some(Collation::None))), (Card::ZeroOrOne, none));
    // A binary unique key under a case-blind target: 'A' and 'a' are two children of one parent.
    assert_eq!(child_side(named("BINARY"), Some(named("NOCASE"))), (Card::Many, none));
    assert_eq!(child_side(Some(Collation::None), Some(named("C"))), (Card::Many, none));
    assert_eq!(child_side(None, Some(named("BINARY"))), (Card::Many, not_read));
    assert_eq!(child_side(named("BINARY"), Some(None)), (Card::Many, not_read));
    assert_eq!(child_side(named("BINARY"), None), (Card::Many, not_read));
}

#[test]
fn two_deterministic_postgresql_collations_compare_alike() {
    let det = |n: &str| Some(Collation::PgDeterministic(n.into()));
    let none = Unknown::default();
    // Deterministic collations are equal only byte for byte: "C" and the default agree on `=`.
    assert_eq!(child_side(det("\"C\""), Some(det("\"default\""))), (Card::ZeroOrOne, none));
    // A nondeterministic end may call two different strings equal.
    assert_eq!(child_side(det("\"C\""), Some(Some(Collation::Named("ci".into())))), (Card::Many, none));
    assert_eq!(child_side(Some(Collation::Named("ci".into())), Some(det("\"C\""))), (Card::Many, none));
    assert_eq!(child_side(Some(Collation::None), Some(det("\"C\""))), (Card::Many, none));
}

#[test]
fn a_postgresql_key_not_validated_reads_zero_or_one_on_the_parent_side() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "public", "users", &["id"], &[1]);
    table(&mut k, 2, "public", "orders", &["id", "user_id"], &[1]);
    let link = Link { state: LinkState::NotValidated, ..by_id("fk", 2, &[2], 1, &[1]) };
    k.set_links(Links::Read(vec![link]));
    let m = graph(&k).edges()[0].multiplicity;
    assert_eq!(
        (m.parent, m.unknown),
        (Card::ZeroOrOne, Unknown::default()),
        "rows from before NOT VALID were never checked"
    );
}

#[test]
fn a_target_without_columns_to_pair_with_reads_as_unknown() {
    let mut k = KeyCatalog::default();
    table(&mut k, 1, "main", "parent", &["id"], &[]);
    table(&mut k, 2, "main", "child", &["id", "parent_id"], &[1]);
    let link = Link { state: LinkState::CheckedOnWrite, ..by_name(2, &[2], "main", "parent", &[]) };
    k.set_links(Links::Read(vec![link]));
    let m = graph(&k).edges()[0].multiplicity;
    assert_eq!(m.parent, Card::Many);
    assert!(m.unknown.parent_keys, "a bare REFERENCES to a table without a primary key");
    assert!(!m.non_unique_target(), "not known to be a non-unique target");
}
