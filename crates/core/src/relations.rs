//! The links between tables as a graph, built from a [`KeyCatalog`] alone: no statement is
//! sent. Every link of the catalogue is an edge from the table that references (the child) to
//! the table it references (the parent); the graph indexes the edges out of and into each table,
//! answers a table's one-hop neighbourhood and says how many rows each end of a link may have.
//!
//! A target is found by its id where the engine gives one, else by name through the
//! catalogue's [`NameRule`](crate::driver::keys::NameRule). A target that is not found is a
//! [`Stub`], never dropped. The partitions of a partitioned table are folded into it: they are
//! one node, and a link cloned onto a partition by the server counts once.
//!
//! The build is linear in the tables and links of the catalogue.

use crate::driver::keys::{Collation, KeyCatalog, KeySets, Link, LinkState, LinkTarget, Links, TableKeys};
use std::collections::{HashMap, HashSet};

pub mod export;

/// A node of the graph: a table of the catalogue (a partitioned table stands for its
/// partitions), or a table a link names that the catalogue does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Node {
    /// The table of this id.
    Table(u32),
    /// The stub of this index ([`Graph::stub`]).
    Stub(usize),
}

/// A table a link names that the catalogue does not hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stub {
    /// Named by its id (the server knows it exists): the user cannot see it. Its name is not
    /// known.
    Unseen { id: u32 },
    /// Named by its name, which no table of a catalogue of every table has: it does not exist.
    Missing { schema: String, table: String },
    /// Named by its name, which no table of a catalogue of only the tables the user may see
    /// has: it does not exist, or the user cannot see it.
    MissingOrUnseen { schema: String, table: String },
}

/// How many rows one end of a link may have for one row of the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Card {
    /// Exactly one.
    One,
    /// None or one.
    ZeroOrOne,
    /// Any number.
    Many,
}

/// The facts a [`Multiplicity`] could not read. An end whose fact is not known has the weakest
/// answer the facts that are known allow: an unknown never reads as a stronger claim.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unknown {
    /// Whether the child's link columns are `NOT NULL`.
    pub nullability: bool,
    /// The child's unique keys.
    pub child_keys: bool,
    /// The parent's unique keys, or which of its columns the link names.
    pub parent_keys: bool,
    /// How the values of a link column and of its target column compare (their types and
    /// collations).
    pub comparison: bool,
}

/// How many rows each end of a link has for one row of the other.
///
/// The parent side follows the declaration, as the server's own model does: it is `One` when
/// the server checks the link on write ([`LinkState::Enforced`] or
/// [`LinkState::CheckedOnWrite`]) and every link column of the child is `NOT NULL`. It is
/// `ZeroOrOne` when a link column may be NULL (that row references nothing), and when the server
/// records the link as not checked (not validated, not enforced, disabled, not trusted) or
/// only declares it (SQLite with `foreign_keys` off): such a link may have rows whose parent is
/// gone. A link checked on write may also hold rows written while a session had checks off;
/// the view says so once per engine, not on each line. It is `Many` when the link's target
/// columns hold no unique key of the parent (a non-unique target, which MariaDB and older
/// MySQL take).
///
/// The child side is `ZeroOrOne` when the link's columns hold a unique key (the primary key or
/// another) of the child and every link column compares as its target column does (the same
/// collation, or neither collatable); else `Many`. A key held by the columns makes them unique
/// too, so a link on more columns than the key is as unique as the key. The comparison matters:
/// under a binary unique key and a case-blind target, `A` and `a` are two children of one
/// parent (SQLite's `NOCASE`, PostgreSQL's nondeterministic collations).
///
/// When a fact is not read the answer is the weaker one and [`Unknown`] says which: nullability
/// not known gives `ZeroOrOne` on the parent side; the child's keys, or a collation of a link or
/// target column (a stub's too), not known, or types that may compare otherwise
/// ([`Link::types`]), give `Many` on the child side; the parent's keys not known (a stub, a table
/// whose keys were not read) give `Many` on the parent side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Multiplicity {
    /// Parent rows for one child row.
    pub parent: Card,
    /// Child rows for one parent row.
    pub child: Card,
    pub unknown: Unknown,
}

impl Multiplicity {
    /// The parent side is `Many` because the target columns are known to hold no unique key
    /// of the parent.
    pub fn non_unique_target(&self) -> bool {
        self.parent == Card::Many && !self.unknown.parent_keys
    }
}

/// A link of the catalogue as an edge of the graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    /// The link's index in the catalogue's [`Links::Read`] list.
    pub link: usize,
    /// The child: the link's table, or the partitioned table it is a partition of. The link's
    /// column numbers are those of its own table.
    pub from: Node,
    /// The parent, folded the same way.
    pub to: Node,
    /// The target's column numbers in the target's own table, in the link's order; `None` when
    /// the target is a stub or a name of a column does not resolve.
    pub target_columns: Option<Vec<i16>>,
    pub multiplicity: Multiplicity,
}

/// One table and every node one link away from it, in either direction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Neighbourhood {
    /// The edges out of the table (the tables it references), self-references included.
    pub outgoing: Vec<usize>,
    /// The edges into the table from other nodes (the tables that reference it). A
    /// self-reference is in `outgoing` only.
    pub incoming: Vec<usize>,
    /// Every other node one link away, once each: the nodes it references first, in the order
    /// of their edges, then the nodes that only reference it. A node linked both ways is among
    /// the first.
    pub neighbours: Vec<Node>,
}

/// The links between the tables of a catalogue ([`build`]).
#[derive(Clone, Debug, Default)]
pub struct Graph {
    edges: Vec<Edge>,
    stubs: Vec<Stub>,
    out: HashMap<Node, Vec<usize>>,
    into: HashMap<Node, Vec<usize>>,
    /// A partition's id → the id of the partitioned table at the top of its tree.
    root: HashMap<u32, u32>,
    /// A partitioned table's id → its partitions at every level, by id.
    partitions: HashMap<u32, Vec<u32>>,
}

impl Graph {
    /// Every edge, in the order of the catalogue's links.
    pub fn edges(&self) -> &[Edge] {
        &self.edges
    }

    /// Stub `i` ([`Node::Stub`]).
    pub fn stub(&self, i: usize) -> Option<&Stub> {
        self.stubs.get(i)
    }

    /// The node table `id` is in: itself, or the partitioned table it is a partition of.
    pub fn node_of(&self, id: u32) -> Node {
        Node::Table(self.root.get(&id).copied().unwrap_or(id))
    }

    /// The partitions folded into table `id` (none for a table that is not partitioned).
    pub fn partitions(&self, id: u32) -> &[u32] {
        self.partitions.get(&id).map(Vec::as_slice).unwrap_or_default()
    }

    /// The edges out of `node`.
    pub fn outgoing(&self, node: Node) -> &[usize] {
        self.out.get(&node).map(Vec::as_slice).unwrap_or_default()
    }

    /// The edges into `node`, self-references included.
    pub fn incoming(&self, node: Node) -> &[usize] {
        self.into.get(&node).map(Vec::as_slice).unwrap_or_default()
    }

    /// Table `id` (or the partitioned table it is a partition of) and every node one link away.
    pub fn neighbourhood(&self, id: u32) -> Neighbourhood {
        let centre = self.node_of(id);
        let outgoing = self.outgoing(centre).to_vec();
        let incoming: Vec<usize> =
            self.incoming(centre).iter().copied().filter(|e| self.edges[*e].from != centre).collect();
        let mut seen = HashSet::from([centre]);
        let mut neighbours = Vec::new();
        let ends = outgoing.iter().map(|e| self.edges[*e].to).chain(incoming.iter().map(|e| self.edges[*e].from));
        for n in ends {
            if seen.insert(n) {
                neighbours.push(n);
            }
        }
        Neighbourhood { outgoing, incoming, neighbours }
    }
}

/// The graph of `k`'s links; `None` when they were not read ([`Links::NotRead`]), which is not
/// a catalogue without links.
pub fn build(k: &KeyCatalog) -> Option<Graph> {
    let Links::Read(links) = k.links() else { return None };
    let mut g = Graph::default();
    for (id, t) in k.tables() {
        if t.partition_of.is_some() {
            let r = root(k, id);
            g.root.insert(id, r);
            g.partitions.entry(r).or_default().push(id);
        }
    }
    let mut stubs: HashMap<StubKey, usize> = HashMap::new();
    let candidates: Vec<(Edge, bool)> = links
        .iter()
        .enumerate()
        .map(|(i, link)| {
            let from = match k.table(link.table) {
                Some(_) => g.node_of(link.table),
                None => stub(&mut g.stubs, &mut stubs, StubKey::Id(link.table), || Stub::Unseen { id: link.table }),
            };
            let (to, target) = target(k, &mut g, &mut stubs, link);
            let touches_partition = [Some(link.table), target.as_ref().map(|t| t.table)]
                .into_iter()
                .flatten()
                .any(|id| g.root.contains_key(&id));
            let multiplicity = multiplicity(k, link, target.as_ref());
            let target_columns = target.and_then(|t| t.columns);
            (Edge { link: i, from, to, target_columns, multiplicity }, touches_partition)
        })
        .collect();
    // A link cloned onto a partition has (once folded) the ends and the column pairs of the
    // link of its partitioned table: it counts once, as that link. A link of a partition with no
    // such twin stays, on the folded node. Links between tables that are not partitions are
    // never taken for clones.
    let mut keys: HashSet<CloneKey> = HashSet::new();
    if !g.root.is_empty() {
        keys.extend(candidates.iter().filter(|(_, p)| !p).map(|(e, _)| clone_key(k, &links[e.link], e)));
    }
    for (e, touches_partition) in candidates {
        if touches_partition && !keys.insert(clone_key(k, &links[e.link], &e)) {
            continue;
        }
        let i = g.edges.len();
        g.out.entry(e.from).or_default().push(i);
        g.into.entry(e.to).or_default().push(i);
        g.edges.push(e);
    }
    Some(g)
}

/// The partitioned table at the top of table `id`'s partition tree (`id` when it is no
/// partition). A parent the catalogue does not hold ends the climb, as does a loop.
fn root(k: &KeyCatalog, id: u32) -> u32 {
    let mut at = id;
    for _ in 0..k.len() {
        match k.table(at).and_then(|t| t.partition_of) {
            Some(p) if k.table(p).is_some() && p != id => at = p,
            _ => break,
        }
    }
    at
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StubKey {
    Id(u32),
    /// The schema and table names as the catalogue's rule keys them.
    Named(String, String),
}

/// The stub of `key`, added the first time.
fn stub(stubs: &mut Vec<Stub>, keys: &mut HashMap<StubKey, usize>, key: StubKey, new: impl FnOnce() -> Stub) -> Node {
    Node::Stub(*keys.entry(key).or_insert_with(|| {
        stubs.push(new());
        stubs.len() - 1
    }))
}

/// A link's target found in the catalogue: the target's own table id and its column numbers
/// (`None` when a column name does not resolve).
struct Resolved {
    table: u32,
    columns: Option<Vec<i16>>,
}

/// The node `link` references and, when it is a table of the catalogue, that table's own id and
/// the target's column numbers in it (`None` when a column name does not resolve).
fn target(k: &KeyCatalog, g: &mut Graph, stubs: &mut HashMap<StubKey, usize>, link: &Link) -> (Node, Option<Resolved>) {
    match &link.target {
        LinkTarget::Id { table, columns } => match k.table(*table) {
            Some(_) => (g.node_of(*table), Some(Resolved { table: *table, columns: Some(columns.clone()) })),
            None => (stub(&mut g.stubs, stubs, StubKey::Id(*table), || Stub::Unseen { id: *table }), None),
        },
        LinkTarget::Named { schema, table, columns } => match k.table_id(schema, table) {
            Some(id) => {
                let numbers = columns.iter().map(|c| k.column_number(id, c)).collect();
                (g.node_of(id), Some(Resolved { table: id, columns: numbers }))
            }
            None => {
                let rule = k.names();
                let key = StubKey::Named(rule.table_key(schema), rule.table_key(table));
                let (schema, table) = (schema.clone(), table.clone());
                let every = k.every_table();
                let node = stub(&mut g.stubs, stubs, key, || {
                    if every { Stub::Missing { schema, table } } else { Stub::MissingOrUnseen { schema, table } }
                });
                (node, None)
            }
        },
    }
}

/// The key sets of table `id` when they are known.
fn key_sets(t: Option<&TableKeys>) -> Option<&KeySets> {
    t.filter(|t| !t.keys_unknown)?.key_sets.as_ref()
}

/// Whether `columns` hold one of `sets`' keys.
fn holds_a_key(sets: &KeySets, columns: &[i16]) -> bool {
    sets.all().any(|key| !key.is_empty() && key.iter().all(|c| columns.contains(c)))
}

fn multiplicity(k: &KeyCatalog, link: &Link, target: Option<&Resolved>) -> Multiplicity {
    let mut unknown = Unknown::default();
    let child = k.table(link.table).filter(|t| !t.keys_unknown);
    let nulls: Vec<Option<bool>> = link
        .columns
        .iter()
        .map(|n| child.and_then(|t| t.columns.get(n)).and_then(|c| c.not_null).map(|not_null| !not_null))
        .collect();
    let mut parent = if nulls.contains(&Some(true)) {
        Card::ZeroOrOne
    } else if nulls.iter().any(Option::is_none) {
        unknown.nullability = true;
        Card::ZeroOrOne
    } else if !matches!(link.state, LinkState::Enforced | LinkState::CheckedOnWrite) {
        Card::ZeroOrOne
    } else {
        Card::One
    };
    let child_card = match key_sets(child) {
        Some(sets) if holds_a_key(sets, &link.columns) => {
            match target.and_then(|t| same_comparison(k, link, t.table, t.columns.as_ref()?)) {
                Some(true) => Card::ZeroOrOne,
                Some(false) => Card::Many,
                None => {
                    unknown.comparison = true;
                    Card::Many
                }
            }
        }
        Some(_) => Card::Many,
        None => {
            unknown.child_keys = true;
            Card::Many
        }
    };
    // A target whose columns do not pair one for one with the link's (SQLite's bare `REFERENCES t`
    // to a table without a primary key) cannot be judged: its keys count as not known.
    let parent_keys = target
        .and_then(|t| Some((key_sets(k.table(t.table))?, t.columns.as_ref()?)))
        .filter(|(_, columns)| columns.len() == link.columns.len());
    match parent_keys {
        Some((sets, columns)) if holds_a_key(sets, columns) => {}
        Some(_) => parent = Card::Many,
        None => {
            unknown.parent_keys = true;
            parent = Card::Many;
        }
    }
    Multiplicity { parent, child: child_card, unknown }
}

/// Whether every link column compares as its target column does (the target's columns
/// `columns` of its own table `table`, in the link's order); `None` when their types are not known
/// to compare alike ([`Link::types`]), a collation is not read or the columns do not pair one for one. On SQLite a link column of another affinity than its
/// target's has no collation read: not known.
pub fn same_comparison(k: &KeyCatalog, link: &Link, table: u32, columns: &[i16]) -> Option<bool> {
    if !link.types.referencing {
        return None;
    }
    let collation = |table: u32, n: &i16| -> Option<&Collation> { k.table(table)?.columns.get(n)?.collation.as_ref() };
    if columns.len() != link.columns.len() {
        return None;
    }
    let pairs: Vec<(Option<&Collation>, Option<&Collation>)> =
        link.columns.iter().zip(columns).map(|(c, t)| (collation(link.table, c), collation(table, t))).collect();
    if pairs.iter().any(|(c, t)| c.is_none() || t.is_none()) {
        return None;
    }
    Some(pairs.iter().all(|(c, t)| {
        c == t || matches!((c, t), (Some(Collation::PgDeterministic(_)), Some(Collation::PgDeterministic(_))))
    }))
}

/// What makes two links one once partitions are folded: the folded ends and the column pairs,
/// by name (a partition's column numbers may differ from its parent's).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CloneKey {
    from: Node,
    to: Node,
    columns: Vec<Option<String>>,
    target_columns: Vec<Option<String>>,
}

fn clone_key(k: &KeyCatalog, link: &Link, e: &Edge) -> CloneKey {
    let names = |table: u32, numbers: &[i16]| -> Vec<Option<String>> {
        numbers.iter().map(|n| k.table(table).and_then(|t| t.columns.get(n)).map(|c| c.name.clone())).collect()
    };
    let target_columns = match &link.target {
        LinkTarget::Id { table, columns } => names(*table, columns),
        LinkTarget::Named { columns, .. } => columns.iter().cloned().map(Some).collect(),
    };
    CloneKey { from: e.from, to: e.to, columns: names(link.table, &link.columns), target_columns }
}

#[cfg(test)]
mod tests;
