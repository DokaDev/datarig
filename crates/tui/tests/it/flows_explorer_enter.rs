//! `Enter` in the explorer is offered (in the hint line and in the row's menu) exactly where it
//! does something: every kind of row, in the states that change what `Enter` does there, is
//! visited, `Enter` pressed on it, and what it offered compared with what changed.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbEvent, SchemaObjects};
use datarig_core::policy::{Environment, Policy};
use datarig_core::profile::folder::FolderPath;
use datarig_core::profile::session::{Dbms, SessionPreset, SessionRef};
use datarig_core::profile::ssh::{SshAuth, SshSettings};
use datarig_core::profile::tunnel::TunnelPreset;
use datarig_core::scripts::Entry;
use datarig_core::secret::MemoryStore;
use datarig_i18n::Lang;
use datarig_ssh::tunnel::Loss;
use datarig_tui::app::action::{Action, ExplorerAction};
use datarig_tui::app::explorer::RowKind;
use datarig_tui::app::tunnel::{OpenTunnel, TunnelEvent, TunnelFailure, TunnelRequest, Tunnels};
use datarig_tui::app::{AppEvent, EventTarget, Focus, Startup};
use datarig_tui::widgets::tree::Node;
use futures::future::BoxFuture;
use ratatui::crossterm::event::KeyCode;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The kinds of rows, a name each: the row's kind, and for a node of a schema tree (the
/// profile's own database or another one) the node's kind too. Adding a kind of row or node
/// fails to compile here until it is named, and then [`every_row_offers_enter_only_where_it_acts`]
/// fails until a scenario shows it.
macro_rules! kinds {
    (rows: [$($row:literal => $rp:pat),* $(,)?], nodes: [$($node:literal => $np:pat),* $(,)?]) => {
        const ALL: &[&str] = &[$($row,)* $($node,)*];

        fn names(kind: &RowKind) -> Vec<&'static str> {
            let row = match kind {
                $($rp => $row,)*
            };
            let node = match kind {
                RowKind::Node(_, n) | RowKind::AuxNode(_, _, n) => Some(match n {
                    $($np => $node,)*
                }),
                _ => None,
            };
            std::iter::once(row).chain(node).collect()
        }
    };
}

kinds! {
    rows: [
    "NewConnection" => RowKind::NewConnection,
    "Unread" => RowKind::Unread,
    "ConnectionsHeader" => RowKind::ConnectionsHeader,
    "Folder" => RowKind::Folder(_),
    "Profile" => RowKind::Profile(_),
    "ProfileError" => RowKind::ProfileError(_),
    "Database" => RowKind::Database(..),
    "DatabasesNote" => RowKind::DatabasesNote(_),
    "DatabaseNote" => RowKind::DatabaseNote(..),
    "Node" => RowKind::Node(..),
    "AuxNode" => RowKind::AuxNode(..),
    "ScriptsHeader" => RowKind::ScriptsHeader,
    "ScriptFolder" => RowKind::ScriptFolder(_),
    "Script" => RowKind::Script(_),
    "ScriptsEmpty" => RowKind::ScriptsEmpty,
    "TunnelsHeader" => RowKind::TunnelsHeader,
    "Tunnel" => RowKind::Tunnel(_),
    "TunnelError" => RowKind::TunnelError(_),
    "TunnelUser" => RowKind::TunnelUser(..),
    "TunnelsEmpty" => RowKind::TunnelsEmpty,
    "EnvironmentsHeader" => RowKind::EnvironmentsHeader,
    "DefaultRules" => RowKind::DefaultRules,
    "Environment" => RowKind::Environment(_),
    "EnvironmentUser" => RowKind::EnvironmentUser(..),
    "DefaultRulesUser" => RowKind::DefaultRulesUser(_),
    "EnvironmentPresets" => RowKind::EnvironmentPresets,
    "SessionsHeader" => RowKind::SessionsHeader,
    "Session" => RowKind::Session(_),
    "SessionError" => RowKind::SessionError(_),
    "SessionUser" => RowKind::SessionUser(..),
    "SessionsEmpty" => RowKind::SessionsEmpty,
    ],
    nodes: [
    "tree Schema" => Node::Schema(_),
    "tree Group" => Node::Group(..),
    "tree Object" => Node::Object(..),
    "tree Column" => Node::Column(..),
    "tree NoColumns" => Node::NoColumns(..),
    "tree StructGroup" => Node::StructGroup(..),
    "tree StructItem" => Node::StructItem(..),
    "tree StructDetail" => Node::StructDetail(..),
    "tree StructColumns" => Node::StructColumns(..),
    "tree StructColumn" => Node::StructColumn(..),
    "tree StructNote" => Node::StructNote(..),
    "tree Changing" => Node::Changing(..),
    "tree Routines" => Node::Routines(..),
    "tree Routine" => Node::Routine(..),
    "tree ExtensionRoutines" => Node::ExtensionRoutines(..),
    "tree ChangingRoutines" => Node::ChangingRoutines(..),
    "tree RoutinesError" => Node::RoutinesError(..),
    "tree Loading" => Node::Loading(_),
    "tree Empty" => Node::Empty(_),
    "tree Error" => Node::Error(_),
    ]
}

// ── the scenarios ────────────────────────────

/// Put the explorer's cursor on the row shown as `text` (as `Harness::rows` writes it).
fn cursor_on(h: &mut Harness, text: &str) {
    h.app.focus = Focus::Tree;
    let rows = h.app.explorer_rows();
    let i = h.rows().iter().position(|r| r == text).unwrap_or_else(|| panic!("no {text:?} in {:?}", h.rows()));
    h.app.explorer.select(&rows, i);
}

/// Open the row shown as `text` (`l`).
fn open(h: &mut Harness, text: &str) {
    cursor_on(h, text);
    h.key(KeyCode::Char('l'));
}

fn objects(tables: &[&str], views: &[&str]) -> SchemaObjects {
    SchemaObjects {
        tables: tables.iter().map(|t| t.to_string()).collect(),
        views: views.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    }
}

/// An event of the aux session of `local-pg` in database `db`.
fn aux_event(h: &mut Harness, db: &str, ev: DbEvent) {
    let p = h.app.profiles.iter().find(|p| p.name == "local-pg").unwrap().id;
    let a = h.app.conns.aux(p, db).expect("an aux session").id;
    h.app.on_app_event(AppEvent::Db { target: EventTarget::Aux(a), generation: a, ev });
}

/// A directory of this test's own (not created: nothing is written there unless `Enter`
/// writes the config).
fn scratch() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("datarig-explorer-enter-{}", std::process::id()))
}

/// Every section open.
fn sections_open(h: &mut Harness) {
    h.app.connections_expanded = true;
    h.app.scripts_expanded = true;
    h.app.tunnels_expanded = true;
    h.app.environments_expanded = true;
    h.app.sessions_expanded = true;
}

/// Connected to `local-pg` (`cfg`'s first profile), with the schemas `schemas`.
fn connected(cfg: &Config, driver: FakeDriver, schemas: &[&str]) -> Harness {
    let mut h = Harness::with_driver(cfg, Lang::En, driver);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(schemas.iter().map(|s| s.to_string()).collect())));
    h.db(DbEvent::Catalog(Ok(catalog())));
    if h.sent().iter().any(|c| matches!(c, DbCommand::LoadDatabases)) {
        h.db(DbEvent::Databases(Ok(vec!["datarig".into()])));
    }
    sections_open(&mut h);
    h
}

fn bastion() -> SshSettings {
    SshSettings {
        enabled: true,
        host: "bastion.example.com".into(),
        user: "ec2-user".into(),
        auth: SshAuth::Password,
        ..SshSettings::default()
    }
}

/// The sections' rows: a folder, a connected and a disconnected profile, saved queries (a
/// folder that cannot be read among them), a preset no profile is connected through, an
/// environment with a profile and one without, the default rules with profiles, and session
/// presets with a profile, without one, and with a statement that is not allowed; above them the line
/// about the config file.
fn sections() -> Harness {
    let mut cfg = sample_config(None);
    let work = FolderPath::parse("work").unwrap();
    cfg.folders.insert(&work);
    cfg.connections[1].folder = Some("work".into());
    cfg.tunnels = vec![TunnelPreset::new("office", bastion())];
    cfg.connections[2].tunnel = Some("office".into());
    cfg.connections[0].policy = Some("prod".into());
    cfg.policies
        .environments_mut()
        .extend([Environment::new("prod", Policy::default()), Environment::new("idle", Policy::default())]);
    cfg.sessions = vec![
        SessionPreset::new("broken", Dbms::Postgres, vec!["SET LOCAL work_mem = '2MB'".into()]),
        SessionPreset::new("idle", Dbms::Postgres, vec!["SET work_mem = '1MB'".into()]),
        SessionPreset::new("reporting", Dbms::Postgres, vec!["SET work_mem = '64MB'".into()]),
    ];
    cfg.connections[0].session = SessionRef::Named("reporting".into());
    let mut h = connected(&cfg, FakeDriver::default(), &["public"]);
    h.app.scripts = Some(datarig_core::scripts::ScriptStore::open(&scratch()));
    let entry = |path: &str, folder: bool, unreadable: bool| Entry { path: path.into(), folder, unreadable };
    h.app.script_list = vec![
        entry("locked", true, true),
        entry("reports", true, false),
        entry("reports/daily.sql", false, false),
        entry("top.sql", false, false),
    ];
    h.app.script_folders.insert("reports".into());
    let environments: Vec<_> = h.app.environments().iter().map(|e| e.id).collect();
    h.app.environments_open.extend(environments);
    h.app.default_rules_open = true;
    let sessions: Vec<_> = h.app.session_presets().iter().map(|p| p.id).collect();
    h.app.sessions_open.extend(sessions);
    let tunnels: Vec<_> = h.app.presets.iter().map(|p| p.id).collect();
    h.app.tunnels_open.extend(tunnels);
    // Something in the config file that is not known here.
    h.app.unread = vec![datarig_core::config::part::Unread {
        key: "ui.later".into(),
        line: Some(3),
        value: false,
        said: None,
        connection: None,
        effect: datarig_core::config::part::Effect::Default,
    }];
    h
}

/// The sections with nothing in them.
fn empty_sections() -> Harness {
    let mut cfg = test_db_config();
    // A config file to write to: the sections are shown empty.
    cfg.path = Some(scratch().join("config.toml"));
    let mut h = connected(&cfg, FakeDriver::default(), &["public"]);
    h.app.scripts = Some(datarig_core::scripts::ScriptStore::open(&scratch()));
    h.app.script_list.clear();
    h
}

/// The schema tree in each of its states: a schema that could not be read, an empty one, one
/// loading, and one with tables, a view and a table another session's change holds; a table
/// with its structure (every group and item open), one whose structure is loading.
fn tree() -> Harness {
    let mut h = connected(&test_db_config(), FakeDriver::default(), &["analytics", "empty", "public", "shop"]);
    open(&mut h, "    analytics");
    h.db(DbEvent::Objects { schema: "analytics".into(), result: Err("permission denied".into()) });
    open(&mut h, "    empty");
    h.db(DbEvent::Objects { schema: "empty".into(), result: Ok(objects(&[], &[])) });
    open(&mut h, "    public");
    open(&mut h, "    shop");
    let mut shop = objects(&["orders", "users"], &["order_summary"]);
    shop.changing = datarig_core::driver::Changing { tables: 1, views: 0 };
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(shop) });
    open(&mut h, "        orders");
    h.db(DbEvent::Structure {
        schema: "shop".into(),
        table: "orders".into(),
        result: Ok(Box::new(orders_structure())),
    });
    open(&mut h, "        users");
    expand_structure(&mut h);
    h
}

/// Schemas with routines: both groups open, one with a procedure another session's change holds;
/// a schema whose routines could not be read, and one that has none.
fn routines() -> Harness {
    let driver = FakeDriver::default();
    driver.routines.store(true, Ordering::SeqCst);
    let mut h = connected(&test_db_config(), driver, &["empty", "hr", "shop"]);
    for s in ["empty", "hr", "shop"] {
        open(&mut h, &format!("    {s}"));
        h.db(DbEvent::Objects { schema: s.into(), result: Ok(objects(&[], &[])) });
    }
    let routine = |n: &str, extension: Option<&str>| datarig_core::driver::Routine {
        name: n.into(),
        extension: extension.map(str::to_string),
        ..Default::default()
    };
    let shop = datarig_core::driver::SchemaRoutines {
        procedures: vec![routine("close_month", None)],
        functions: vec![routine("area", None), routine("crypt", Some("pgcrypto"))],
        changing: datarig_core::driver::ChangingRoutines { procedures: 1, functions: 0 },
    };
    h.db(DbEvent::Routines { schema: "shop".into(), result: Ok(shop) });
    h.db(DbEvent::Routines { schema: "hr".into(), result: Err("permission denied".into()) });
    h.db(DbEvent::Routines { schema: "empty".into(), result: Ok(Default::default()) });
    for group in ["      Procedures (1) ⟳ 1", "      Functions (1)", "        Extensions (1)"] {
        open(&mut h, group);
    }
    h
}

/// Open every closed group and item of the open tables' structure.
fn expand_structure(h: &mut Harness) {
    for _ in 0..20 {
        let rows = h.app.explorer_rows();
        let closed = rows.iter().position(|r| {
            matches!(
                r.kind,
                RowKind::Node(_, Node::StructGroup(..) | Node::StructItem(..) | Node::StructColumns(..))
                    | RowKind::AuxNode(_, _, Node::StructGroup(..) | Node::StructItem(..) | Node::StructColumns(..))
            ) && h.app.explorer_arrow(r) == Some(false)
        });
        let Some(i) = closed else { return };
        h.app.focus = Focus::Tree;
        h.app.explorer.select(&rows, i);
        h.key(KeyCode::Char('l'));
    }
}

/// A driver without the table structure: a table's columns from the catalog, and one the
/// catalog does not have.
fn columns() -> Harness {
    let driver = FakeDriver::default();
    driver.no_structure.store(true, Ordering::SeqCst);
    let mut h = connected(&test_db_config(), driver, &["shop"]);
    open(&mut h, "    shop");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects(&["ghost", "users"], &[])) });
    open(&mut h, "        ghost");
    open(&mut h, "        users");
    h
}

/// Connected, the schemas not listed yet.
fn schemas_loading() -> Harness {
    let mut h = Harness::new(Lang::En);
    h.db(DbEvent::Connected);
    sections_open(&mut h);
    h
}

/// The profile connecting.
fn connecting() -> Harness {
    let mut h = Harness::new(Lang::En);
    sections_open(&mut h);
    h
}

/// The profile's attempt failed.
fn failed() -> Harness {
    let mut h = Harness::new(Lang::En);
    h.db(DbEvent::ConnectFailed { error: "Connection refused".into(), auth: false });
    sections_open(&mut h);
    h
}

/// The server's databases being read.
fn databases_loading() -> Harness {
    let mut h = connected(&test_db_config(), FakeDriver::default(), &["public"]);
    h.explore("local-pg");
    h.key(KeyCode::Char('h'));
    let p = h.app.profiles[0].id;
    h.app.conns.entry(p).databases = None;
    h.key(KeyCode::Char('l'));
    h
}

/// The server's databases could not be read.
fn databases_unreadable() -> Harness {
    let mut h = databases_loading();
    h.db(DbEvent::Databases(Err("permission denied".into())));
    h
}

/// Other databases: one open with its tree, one opening, one whose session could not open,
/// and one whose session opened but could not list its schemas.
fn other_databases() -> Harness {
    let mut h = connected(&test_db_config(), FakeDriver::default(), &["public"]);
    let p = h.app.profiles[0].id;
    let dbs = ["datarig", "denied", "locked", "opening", "sales"];
    h.app.conns.entry(p).databases = Some(Ok(dbs.iter().map(|d| d.to_string()).collect()));
    open(&mut h, "  db:sales");
    aux_event(&mut h, "sales", DbEvent::Connected);
    aux_event(&mut h, "sales", DbEvent::Schemas(Ok(vec!["empty".into(), "q1".into()])));
    open(&mut h, "    q1");
    aux_event(&mut h, "sales", DbEvent::Objects { schema: "q1".into(), result: Ok(objects(&["t"], &[])) });
    open(&mut h, "    empty");
    aux_event(&mut h, "sales", DbEvent::Objects { schema: "empty".into(), result: Ok(objects(&[], &[])) });
    open(&mut h, "  db:locked");
    aux_event(&mut h, "locked", DbEvent::ConnectFailed { error: "permission denied".into(), auth: false });
    open(&mut h, "  db:denied");
    aux_event(&mut h, "denied", DbEvent::Connected);
    aux_event(&mut h, "denied", DbEvent::Schemas(Err("permission denied".into())));
    open(&mut h, "  db:opening");
    h
}

/// Headless attempts never reach it: they are recorded in the app.
struct Recorded;

impl Tunnels for Recorded {
    fn open(&self, _: TunnelRequest) -> BoxFuture<'static, Result<Arc<dyn OpenTunnel>, TunnelFailure>> {
        unreachable!("headless attempts are recorded, not made")
    }
}

/// A shared SSH connection that stays open.
#[derive(Default)]
struct FakeTunnel {
    closed: AtomicBool,
}

impl datarig_core::transport::Dialer for FakeTunnel {
    fn dial(
        &self,
        _: &str,
        _: u16,
    ) -> BoxFuture<'static, Result<datarig_core::transport::BoxedStream, datarig_core::transport::DialError>> {
        Box::pin(async { Err(datarig_core::transport::DialError::NotOpen) })
    }
}

impl OpenTunnel for FakeTunnel {
    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::SeqCst)
    }

    fn lost(&self) -> BoxFuture<'static, Loss> {
        Box::pin(futures::future::pending())
    }

    fn close(&self) -> BoxFuture<'static, ()> {
        self.closed.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }
}

/// `local-pg` connected through the preset `office`, the preset open; every profile in an
/// environment (the default rules have none).
fn tunnel_users() -> Harness {
    let mut cfg = sample_config(None);
    cfg.tunnels = vec![TunnelPreset::new("office", bastion())];
    cfg.connections[0].tunnel = Some("office".into());
    for c in &mut cfg.connections {
        c.policy = Some("prod".into());
    }
    cfg.policies.environments_mut().push(Environment::new("prod", Policy::default()));
    let mut h = Harness::launched(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal).with_fake_driver();
    h.app.set_tunnels(Arc::new(Recorded));
    h.explore("local-pg");
    h.key(KeyCode::Enter);
    h.app.on_app_event(AppEvent::SharedTunnel { serial: 1, ev: TunnelEvent::Opened(Arc::new(FakeTunnel::default())) });
    h.meta_db("local-pg", DbEvent::Connected);
    let office = h.app.presets[0].id;
    h.app.tunnels_open.insert(office);
    h.app.default_rules_open = true;
    sections_open(&mut h);
    h
}

/// The preset's shared connection was lost.
fn tunnel_lost() -> Harness {
    let mut h = tunnel_users();
    h.app.on_app_event(AppEvent::SharedTunnel { serial: 1, ev: TunnelEvent::Lost(Loss::Keepalive) });
    h
}

/// The `/` filter on `users`: the rows above the match are shown open by the filter.
fn filtered() -> Harness {
    let mut h = connected(&test_db_config(), FakeDriver::default(), &["shop"]);
    open(&mut h, "    shop");
    h.db(DbEvent::Objects { schema: "shop".into(), result: Ok(objects(&["orders", "users"], &[])) });
    open(&mut h, "    shop");
    h.keys("/");
    h.type_text("users");
    h.key(KeyCode::Enter);
    h.app.focus = Focus::Tree;
    h
}

/// How a scenario's harness is made (again for each of its rows).
type Setup = fn() -> Harness;

const SCENARIOS: &[(&str, Setup)] = &[
    ("sections", sections),
    ("empty sections", empty_sections),
    ("tree", tree),
    ("columns", columns),
    ("routines", routines),
    ("schemas loading", schemas_loading),
    ("connecting", connecting),
    ("failed", failed),
    ("databases loading", databases_loading),
    ("databases unreadable", databases_unreadable),
    ("other databases", other_databases),
    ("tunnel users", tunnel_users),
    ("tunnel lost", tunnel_lost),
    ("filtered", filtered),
];

// ── the walk ────────────────────────────

/// What `Enter` can change that shows: the screen, the rows and the cursor, the focus, an
/// overlay, the sessions.
fn observe(h: &mut Harness) -> String {
    let screen = h.screen(160, 60);
    format!("{screen}\n{:?}\n{}\n{:?}\n{:?}\n{:?}", h.rows(), h.selected(), h.app.focus, h.overlay_kind(), h.roles(),)
}

#[test]
fn every_row_offers_enter_only_where_it_acts() {
    let mut seen = BTreeSet::new();
    let mut wrong = Vec::new();
    for (name, setup) in SCENARIOS {
        let n = setup().app.explorer_rows().len();
        for i in 0..n {
            let mut h = setup();
            h.app.focus = Focus::Tree;
            let rows = h.app.explorer_rows();
            assert_eq!(rows.len(), n, "{name}: the same rows each time");
            h.app.explorer.select(&rows, i);
            let row = rows[i].clone();
            let text = h.rows()[i].clone();
            seen.extend(names(&row.kind));
            let hinted = h.app.hints().iter().any(|(k, _)| k == "Enter");
            let in_menu = h.app.menu_items().contains(&Action::Explorer(ExplorerAction::Activate));
            let before = observe(&mut h);
            h.sent();
            h.key(KeyCode::Enter);
            let sent = h.sent();
            let acted = observe(&mut h) != before || !sent.is_empty();
            // The menu's "New connection" item does what `Enter` does on that row.
            let menu_wanted = acted && row.kind != RowKind::NewConnection;
            if hinted != acted || in_menu != menu_wanted {
                let opened = if row.opened { ", opened by the filter" } else { "" };
                wrong.push(format!(
                    "{name}: {text:?} {:?}{opened}: acts {acted}, hint {hinted}, menu {in_menu}",
                    row.kind
                ));
            }
        }
    }
    let missing: Vec<&&str> = ALL.iter().filter(|k| !seen.contains(*k)).collect();
    assert!(missing.is_empty(), "kinds no scenario shows: {missing:?}");
    assert!(wrong.is_empty(), "Enter offered where it does nothing, or not where it acts:\n{}", wrong.join("\n"));
}
