//! Safety checks before a run: a read-only policy refuses what may write,
//! before anything is sent or queued, and opens every session of its profile read-only.

use crate::common;

use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbCommand, DbEvent, SessionRole};
use datarig_core::policy::Policy;
use datarig_core::profile::ConnectionConfig;
use datarig_core::secret::{MemoryStore, PasswordSource};
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::{AppEvent, Focus, Startup};
use datarig_tui::widgets::editor::Editor;
use std::sync::Arc;
use std::time::Duration;

/// The test profile with policy `policy`, where `prod` is read-only.
fn config(policy: Option<&str>) -> Config {
    let mut cfg = Config {
        connections: vec![ConnectionConfig { policy: policy.map(str::to_string), ..ConnectionConfig::test_db() }],
        ..Config::default()
    };
    cfg.policies.insert("prod", Policy { read_only: true, ..Policy::default() });
    cfg
}

/// Connected to a profile with policy `policy`.
fn connected(policy: Option<&str>, lang: Lang) -> Harness {
    let mut h = Harness::with_config(&config(policy), lang);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["public".into(), "shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h
}

/// Run `sql` (the whole editor) with Ctrl+E; what was sent.
fn run(h: &mut Harness, sql: &str) -> Vec<String> {
    h.app.tab_mut().editor = Editor::new(sql);
    h.sent();
    h.ctrl('e');
    h.sent()
        .into_iter()
        .filter_map(|c| if let DbCommand::Execute { statements, .. } = c { Some(statements.join(";")) } else { None })
        .collect()
}

fn status(h: &Harness) -> Option<Msg> {
    h.app.status.as_ref().map(|n| n.msg.clone())
}

#[test]
fn a_read_only_policy_refuses_what_may_write_and_sends_nothing() {
    let mut h = connected(Some("prod"), Lang::En);
    for (sql, what) in [
        ("INSERT INTO shop.users (name) VALUES ('x')", "this statement writes"),
        ("SELECT * FROM shop.users FOR UPDATE", "this statement writes"),
        ("WITH d AS (DELETE FROM shop.users RETURNING *) SELECT * FROM d", "this statement writes"),
        ("EXPLAIN ANALYZE DELETE FROM shop.users WHERE id = 1", "this statement writes"),
        ("CREATE TABLE zz_x (id int)", "this statement changes the schema"),
        ("VACUUM shop.users", "this is a maintenance statement"),
        ("DO $$ BEGIN END $$", "this statement runs code that cannot be checked"),
        ("EXECUTE p", "this statement is not known to be a read"),
        ("SET default_transaction_read_only = off", "this statement asks for a read-write transaction"),
        ("BEGIN READ WRITE", "this statement asks for a read-write transaction"),
        (
            "SET app.tenant = '1'",
            "this statement changes app.tenant, a setting of an extension or a custom one: on a read-only profile only the profile's Startup SQL sets it",
        ),
        (
            "RESET ALL",
            "this statement resets every setting, those of extensions and custom ones too, which on a read-only profile only the profile's Startup SQL sets",
        ),
        ("SET session_replication_role = replica", "this setting is not on the read-only allowlist"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent: {sql}");
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: what.into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
        assert!(h.app.tab().exec.running.is_none(), "{sql}");
    }
    let screen = h.screen(160, 45);
    assert!(
        screen.contains("Not run: the environment \"prod\" is read-only and this setting is not on the"),
        "{screen}"
    );
    for sql in [
        "SELECT * FROM shop.users",
        "EXPLAIN DELETE FROM shop.users",
        "SHOW search_path",
        "SET search_path TO shop",
        "BEGIN",
        "COMMIT",
    ] {
        assert_eq!(run(&mut h, sql), [sql], "{sql}");
        h.tab_db(
            0,
            DbEvent::Done {
                id: h.app.tab().exec.query_id,
                outcome: datarig_core::driver::Outcome::Command("X".into()),
                elapsed: std::time::Duration::ZERO,
            },
        );
    }
}

/// One statement a read-only policy refuses stops the whole run: nothing of it is sent.
#[test]
fn one_refused_statement_stops_the_whole_run() {
    let mut h = connected(Some("prod"), Lang::En);
    h.app.tab_mut().editor = Editor::new("SELECT 1;\nDELETE FROM shop.users WHERE id = 1;\nSELECT 2;");
    h.keys("ggvG$");
    h.sent();
    h.ctrl('e');
    assert!(h.sent().is_empty());
    assert!(
        matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { sql, .. }) if sql == "DELETE FROM shop.users WHERE id = 1")
    );
}

/// Every session of a read-only profile is opened read-only on the server: its metadata
/// session and each tab's query session. Other profiles' sessions are not.
#[test]
fn every_session_of_a_read_only_profile_is_read_only() {
    let opened = |h: &Harness| -> Vec<(SessionRole, bool)> {
        h.driver.sessions.lock().unwrap().iter().map(|s| (s.role, s.opts.read_only)).collect()
    };
    let mut h = connected(Some("prod"), Lang::En);
    run(&mut h, "SELECT 1");
    assert_eq!(opened(&h), [(SessionRole::Meta, true), (SessionRole::Query, true)]);
    let mut h = connected(None, Lang::En);
    run(&mut h, "INSERT INTO t VALUES (1)");
    assert_eq!(opened(&h), [(SessionRole::Meta, false), (SessionRole::Query, false)]);
}

/// A statement for a profile that is not connected yet is checked before it is queued (its
/// password comes from a command, held back here like a slow connect).
#[tokio::test(flavor = "multi_thread")]
async fn a_statement_waiting_for_its_connection_is_checked_before_it_is_queued() {
    let mut cfg = config(Some("prod"));
    cfg.connections[0].password = String::new();
    cfg.connections[0].set_source(PasswordSource::Command("printf datarig".into()));
    let (h, mut rx) = Harness::started(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let mut h = h.with_fake_driver();
    h.explore("local-pg");
    h.keys("o");
    let resolved = loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("an event").expect("open");
        if matches!(ev, AppEvent::Resolved { .. }) {
            break ev;
        }
    };
    h.app.focus = Focus::Editor;
    let tab = h.app.tab().id;
    assert!(run(&mut h, "DELETE FROM shop.users WHERE id = 1").is_empty());
    assert!(!h.app.is_queued(tab), "refused, not queued");
    assert!(matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { .. })));
    run(&mut h, "SELECT 1");
    assert!(h.app.is_queued(tab), "a read waits for the connection");
    h.app.on_app_event(resolved);
    h.meta_db("local-pg", DbEvent::Connected);
    let sent: Vec<String> = h
        .sent()
        .into_iter()
        .filter_map(|c| if let DbCommand::Execute { statements, .. } = c { Some(statements.join(";")) } else { None })
        .collect();
    assert_eq!(sent, ["SELECT 1"]);
}

/// The policy became read-only while the tab's session was open (the profile was edited): that
/// session is not read-only on the server, so nothing runs on it until it connects again.
#[test]
fn a_policy_that_became_read_only_asks_for_a_reconnect() {
    let mut h = connected(None, Lang::En);
    assert_eq!(run(&mut h, "SELECT 1"), ["SELECT 1"]);
    h.tab_db(
        0,
        DbEvent::Done {
            id: h.app.tab().exec.query_id,
            outcome: datarig_core::driver::Outcome::Command("SELECT".into()),
            elapsed: std::time::Duration::ZERO,
        },
    );
    h.app.profiles[0].policy = Some("prod".into());
    assert!(run(&mut h, "SELECT 1").is_empty(), "not even a read on the old session");
    assert_eq!(status(&h), Some(Msg::SafetyReadOnlyReconnect { environment: "prod".into(), key: "Space c r".into() }));
}

/// The markers: `RO` on the tab and in the explorer, a `READ-ONLY` badge in the status bar,
/// in words, next to the environment's name (it has neither a color nor a badge here).
#[test]
fn read_only_markers_on_the_tab_the_explorer_and_the_status_bar() {
    let mut h = connected(Some("prod"), Lang::En);
    let screen = h.screen(160, 45);
    let lines: Vec<&str> = screen.lines().collect();
    assert!(lines[0].contains("console 1 RO ×"), "tab bar: {}", lines[0]);
    assert!(screen.contains("local-pg RO"), "explorer");
    assert!(lines[44].contains("local-pg · prod  READ-ONLY "), "status bar: {}", lines[44]);
    let mut h = connected(None, Lang::En);
    let screen = h.screen(160, 45);
    assert!(!screen.contains(" RO") && !screen.contains("READ-ONLY"), "{screen}");
}

#[test]
fn read_only_markers_snapshots() {
    for lang in [Lang::En, Lang::Ko] {
        let mut h = connected(Some("prod"), lang);
        let code = if lang == Lang::En { "en" } else { "ko" };
        for (w, hgt) in [(80, 24), (160, 45)] {
            assert_screen!(format!("read_only_markers_{code}_{w}x{hgt}"), lang, h.draw(w, hgt));
        }
    }
}

// ── asking before statements that may do harm ─────────────────────

use datarig_core::policy::Confirm;
use datarig_i18n::Label;
use datarig_tui::app::overlay::OverlayKind;
use ratatui::crossterm::event::KeyCode;

/// The indexes of the statements the open run confirmation lists.
fn asked(h: &Harness) -> Option<Vec<usize>> {
    h.app.overlays.run_confirm().map(|c| c.items.iter().map(|d| d.index).collect())
}

fn executes(h: &mut Harness) -> Vec<Vec<String>> {
    h.sent()
        .into_iter()
        .filter_map(|c| if let DbCommand::Execute { statements, .. } = c { Some(statements) } else { None })
        .collect()
}

/// Select the whole editor (Visual from the top to the end) and run it.
fn run_all(h: &mut Harness, sql: &str) {
    h.app.tab_mut().editor = Editor::new(sql);
    h.keys("ggvG$");
    h.sent();
    h.ctrl('e');
}

#[test]
fn a_destructive_statement_asks_first_and_cancel_has_the_focus() {
    let mut h = connected(None, Lang::En);
    assert!(run(&mut h, "DROP TABLE shop.orders").is_empty(), "nothing is sent before the answer");
    assert_eq!(h.overlay_kind(), Some(OverlayKind::RunConfirm));
    assert_eq!(asked(&h), Some(vec![0]));
    let screen = h.screen(160, 45);
    assert!(screen.contains("Run a statement that may do harm?"), "{screen}");
    assert!(screen.contains("1/1  drops it  target: shop.orders"), "{screen}");
    assert!(screen.contains("DROP TABLE shop.orders"), "{screen}");
    assert!(screen.contains("● local-pg") && !screen.contains("● local-pg ·"), "the connection: {screen}");
    // Enter on the focused button (Cancel) does not run it.
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert!(executes(&mut h).is_empty());
    assert_eq!(status(&h), Some(Msg::Label(Label::SafetyConfirmCancelled)));
    // y runs it.
    run(&mut h, "DROP TABLE shop.orders");
    h.keys("y");
    assert_eq!(executes(&mut h), [vec!["DROP TABLE shop.orders".to_string()]]);
}

/// The confirmation shows each statement whole, as it is sent: every line of it (a first line
/// that looks harmless does not stand for the rest), and a line wider than the dialog wrapped
/// under itself, never cut short.
#[test]
fn the_confirmation_shows_each_statement_whole() {
    let mut h = connected(None, Lang::En);
    let sql = "WITH old AS (\n  SELECT id FROM shop.orders\n)\nDELETE FROM shop.orders";
    assert!(run(&mut h, sql).is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
    let screen = h.screen(80, 24);
    for line in
        ["│      WITH old AS (", "│        SELECT id FROM shop.orders", "│      )", "│      DELETE FROM shop.orders"]
    {
        assert!(screen.contains(line), "{line}\n{screen}");
    }
    h.keys("n");
    let long = "UPDATE shop.users SET name = 'a value long enough to need more than one row', note = 'the_end_of_it'";
    assert!(run(&mut h, long).is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
    let screen = h.screen(80, 24);
    assert!(screen.contains("note = 'the_end_of_it'"), "{screen}");
    // What was shown is what runs.
    h.keys("y");
    assert_eq!(executes(&mut h), [vec![long.to_string()]]);
}

/// A statement of `sets` lines between its first and its last that asks before it runs.
fn long_update(sets: usize) -> String {
    let sets: Vec<String> = (1..=sets).map(|i| format!("  c{i} = {i}")).collect();
    format!("UPDATE shop.users SET\n{}\nWHERE true", sets.join(",\n"))
}

/// A list longer than the dialog scrolls: `j`/`k` and the arrows by a row (held too, and the
/// wheel), `PgDn`/`PgUp` by what shows, `Home`/`End` to either end, saying how many rows are
/// above and below; the keys that answer stay: `Enter` cancels while Cancel has the focus, `y`
/// runs the statement whole.
#[test]
fn a_long_statement_scrolls_and_the_answer_keys_stay() {
    use ratatui::crossterm::event::{KeyEventKind, KeyModifiers, MouseEventKind};
    let mut h = connected(None, Lang::En);
    let sql = long_update(30);
    assert!(run(&mut h, &sql).is_empty());
    // The head and 32 rows; 15 show at 80x24.
    let screen = h.screen(80, 24);
    for want in ["│      UPDATE shop.users SET", "│        c13 = 13,", "↓ 18 more lines", "j/k scroll · y run"] {
        assert!(screen.contains(want), "{want}\n{screen}");
    }
    assert!(!screen.contains("c14 = 14") && !screen.contains('↑'), "{screen}");
    // The counts said above and below the list.
    let marks = |h: &mut Harness| {
        let s = h.screen(80, 24);
        let count = |m: char| s.find(m).map(|i| s[i..].split_whitespace().nth(1).unwrap_or_default().to_string());
        (count('↑'), count('↓'))
    };
    let n = |s: &str| Some(s.to_string());
    h.keys("j");
    assert_eq!(marks(&mut h), (n("1"), n("17")));
    h.keys("kk");
    assert_eq!(marks(&mut h), (None, n("18")), "not past the top");
    h.key_kind(KeyCode::Char('j'), KeyModifiers::NONE, KeyEventKind::Repeat);
    h.key(KeyCode::Down);
    assert_eq!(marks(&mut h), (n("2"), n("16")), "held, and the arrow");
    h.key(KeyCode::Up);
    h.key(KeyCode::PageDown);
    assert_eq!(marks(&mut h), (n("16"), n("2")), "a page");
    h.key(KeyCode::PageDown);
    assert_eq!(marks(&mut h), (n("18"), None), "not past the end");
    h.key(KeyCode::PageUp);
    assert_eq!(marks(&mut h), (n("3"), n("15")));
    h.key(KeyCode::End);
    assert_eq!(marks(&mut h), (n("18"), None));
    h.mouse(MouseEventKind::ScrollUp, 40, 12);
    assert_eq!(marks(&mut h), (n("17"), n("1")), "the wheel");
    h.key(KeyCode::Home);
    assert_eq!(marks(&mut h), (None, n("18")));
    h.key(KeyCode::End);
    let screen = h.screen(80, 24);
    for want in ["│        c30 = 30", "│      WHERE true"] {
        assert!(screen.contains(want), "{want}\n{screen}");
    }
    // Enter: Cancel still has the focus.
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert!(executes(&mut h).is_empty());
    // `y` runs it whole.
    run(&mut h, &sql);
    h.key(KeyCode::End);
    h.keys("y");
    assert_eq!(executes(&mut h), [vec![sql]]);
}

/// A short list does not scroll: no keys for it, no rows said to be out of view.
#[test]
fn a_short_list_does_not_scroll() {
    let mut h = connected(None, Lang::En);
    run(&mut h, "DROP TABLE shop.orders");
    h.keys("jj");
    let screen = h.screen(80, 24);
    assert!(!screen.contains("j/k scroll") && !screen.contains('↑') && !screen.contains('↓'), "{screen}");
    assert!(screen.contains("│      DROP TABLE shop.orders"), "{screen}");
}

#[test]
fn enter_runs_only_once_run_has_the_focus() {
    let mut h = connected(None, Lang::En);
    for (keys, runs) in [
        (&[KeyCode::Tab][..], true),
        (&[KeyCode::Right], true),
        (&[KeyCode::Char('l')], true),
        (&[KeyCode::Tab, KeyCode::Tab], false),
        (&[KeyCode::Right, KeyCode::Left], false),
        (&[KeyCode::Char('l'), KeyCode::Char('h')], false),
        (&[KeyCode::BackTab], true),
    ] {
        run(&mut h, "TRUNCATE shop.orders");
        for k in keys {
            h.key(*k);
        }
        h.key(KeyCode::Enter);
        assert_eq!(h.overlay_kind(), None, "{keys:?}");
        assert_eq!(!executes(&mut h).is_empty(), runs, "{keys:?}");
        let id = h.app.tab().exec.query_id;
        h.tab_db(
            0,
            DbEvent::Done { id, outcome: datarig_core::driver::Outcome::Command("X".into()), elapsed: Duration::ZERO },
        );
    }
    for cancel in [KeyCode::Esc, KeyCode::Char('n')] {
        run(&mut h, "TRUNCATE shop.orders");
        h.key(KeyCode::Tab);
        h.key(cancel);
        assert_eq!(h.overlay_kind(), None);
        assert!(executes(&mut h).is_empty(), "{cancel:?}");
    }
}

/// A run of several statements asks once, listing every statement that asks; nothing of the
/// run is sent before the answer, and all of it after.
#[test]
fn a_run_of_several_statements_asks_once_for_all_of_them() {
    let mut h = connected(None, Lang::En);
    run_all(
        &mut h,
        "SELECT 1;\nDELETE FROM shop.orders;\nUPDATE shop.users SET name = 'x' WHERE 1 = 1;\nINSERT INTO t VALUES (1);\nALTER TABLE shop.users DROP COLUMN name;\nEXPLAIN ANALYZE DELETE FROM shop.reviews;",
    );
    assert!(executes(&mut h).is_empty());
    assert_eq!(asked(&h), Some(vec![1, 2, 4, 5]));
    let screen = h.screen(160, 45);
    for line in [
        "Run 4 statements that may do harm?",
        "2/6  deletes every row · no WHERE  target: shop.orders",
        "3/6  updates every row · its WHERE is always true  target: shop.users",
        "5/6  drops a column  target: shop.users",
        "6/6  deletes every row · no WHERE · EXPLAIN ANALYZE runs it, then rolls it back  target: shop.reviews",
    ] {
        assert!(screen.contains(line), "{line}\n{screen}");
    }
    h.keys("y");
    let sent = executes(&mut h);
    assert_eq!(sent.len(), 1, "one run");
    assert_eq!(sent[0].len(), 6, "all of it");
}

/// A selection that cuts a DELETE before its WHERE runs a DELETE of every row: it asks.
#[test]
fn a_selection_that_cuts_off_the_where_asks() {
    let mut h = connected(None, Lang::En);
    h.app.tab_mut().editor = Editor::new("DELETE FROM shop.users WHERE id = 1;");
    h.keys("gg0veeeee");
    h.sent();
    h.ctrl('e');
    assert_eq!(asked(&h), Some(vec![0]));
    let c = h.app.overlays.run_confirm().unwrap();
    assert_eq!(c.statements, ["DELETE FROM shop.users"]);
    assert!(executes(&mut h).is_empty());
    h.keys("n");
    assert!(executes(&mut h).is_empty());
}

#[test]
fn harmless_statements_do_not_ask() {
    let mut h = connected(None, Lang::En);
    for sql in [
        "SELECT * FROM shop.users",
        "INSERT INTO t VALUES (1)",
        "UPDATE shop.users SET name = 'x' WHERE id = 1",
        "DELETE FROM shop.users WHERE id = 1",
        "EXPLAIN DELETE FROM shop.users",
        "ALTER TABLE shop.users DROP CONSTRAINT users_pkey",
        "SELECT 'DROP TABLE x'",
        "SELECT 1 -- DROP TABLE x",
        "CREATE TABLE zz_new (id int)",
        "SELECT set_config('search_path', 'shop', false)",
        "MERGE INTO shop.users u USING shop.users s ON u.id = s.id WHEN NOT MATCHED THEN INSERT (name) VALUES (s.name)",
    ] {
        assert_eq!(run(&mut h, sql).len(), 1, "{sql}");
        assert_eq!(h.overlay_kind(), None, "{sql}");
        let id = h.app.tab().exec.query_id;
        h.tab_db(
            0,
            DbEvent::Done { id, outcome: datarig_core::driver::Outcome::Command("X".into()), elapsed: Duration::ZERO },
        );
    }
}

/// `confirm = "writes"` asks for everything that may change something, unknown and procedural
/// statements included; reads, settings and transaction control still run at once.
#[test]
fn confirm_writes_asks_for_every_write() {
    let mut cfg = config(Some("careful"));
    cfg.policies.insert("careful", Policy { confirm: Confirm::Writes, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    for sql in ["INSERT INTO t VALUES (1)", "CREATE INDEX i ON t (a)", "DO $$ BEGIN END $$", "EXECUTE p", "VACUUM"] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        h.keys("n");
    }
    for sql in ["SELECT 1", "SET search_path TO shop", "BEGIN", "EXPLAIN DELETE FROM t"] {
        assert_eq!(run(&mut h, sql).len(), 1, "{sql}");
        let id = h.app.tab().exec.query_id;
        h.tab_db(
            0,
            DbEvent::Done { id, outcome: datarig_core::driver::Outcome::Command("X".into()), elapsed: Duration::ZERO },
        );
    }
}

/// A read-only policy refuses before it would ask.
#[test]
fn a_read_only_policy_refuses_before_it_asks() {
    let mut h = connected(Some("prod"), Lang::En);
    assert!(run(&mut h, "DROP TABLE shop.orders").is_empty());
    assert_eq!(h.overlay_kind(), None);
    assert!(matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { .. })));
}

/// The tab moved to another connection (or was rebound) while the question was open: the
/// answer runs nothing.
#[test]
fn a_confirmation_for_a_tab_that_was_rebound_runs_nothing() {
    let mut h = connected(None, Lang::En);
    run(&mut h, "DROP TABLE shop.orders");
    let (tab, profile) = (h.app.tab().id, h.app.tab().profile);
    h.app.tabs.bind(tab, profile);
    h.keys("y");
    assert!(executes(&mut h).is_empty());
    assert_eq!(status(&h), Some(Msg::Label(Label::SafetyConfirmMoved)));
}

/// A statement for a profile that is not connected yet asks before it is queued, and runs
/// without asking again once the connection is up.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_statement_asks_before_it_is_queued_and_not_again() {
    let mut cfg = config(None);
    cfg.connections[0].password = String::new();
    cfg.connections[0].set_source(PasswordSource::Command("printf datarig".into()));
    let (h, mut rx) = Harness::started(&cfg, Lang::En, Arc::new(MemoryStore::new()), Startup::Normal);
    let mut h = h.with_fake_driver();
    h.explore("local-pg");
    h.keys("o");
    let resolved = loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv()).await.expect("an event").expect("open");
        if matches!(ev, AppEvent::Resolved { .. }) {
            break ev;
        }
    };
    h.app.focus = Focus::Editor;
    let tab = h.app.tab().id;
    run(&mut h, "DELETE FROM shop.users");
    assert_eq!(asked(&h), Some(vec![0]));
    assert!(!h.app.is_queued(tab), "not queued before the answer");
    h.keys("n");
    assert!(!h.app.is_queued(tab), "cancelled: not queued");
    run(&mut h, "DELETE FROM shop.users");
    h.keys("y");
    assert!(h.app.is_queued(tab), "queued once confirmed");
    h.app.on_app_event(resolved);
    h.meta_db("local-pg", DbEvent::Connected);
    assert_eq!(h.overlay_kind(), None, "not asked again");
    assert_eq!(executes(&mut h), [vec!["DELETE FROM shop.users".to_string()]]);
}

#[test]
fn run_confirmation_snapshots() {
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let code = match lang {
            Lang::En => "en",
            Lang::Ko => "ko",
            Lang::Ja => "ja",
        };
        let mut cfg = config(Some("careful"));
        cfg.policies.insert("careful", Policy { confirm: Confirm::Writes, ..Policy::default() });
        let mut h = Harness::with_config(&cfg, lang);
        h.db(DbEvent::Connected);
        run_all(
            &mut h,
            "SELECT 1;\nDELETE FROM shop.orders;\nUPDATE shop.users SET name = 'x' WHERE true;\nDROP TABLE IF EXISTS shop.reviews CASCADE;\nINSERT INTO shop.audit_log (note) VALUES ('中文 備註');",
        );
        assert_eq!(asked(&h), Some(vec![1, 2, 3, 4]));
        for (w, hgt) in [(80, 24), (160, 45)] {
            assert_screen!(format!("run_confirm_{code}_{w}x{hgt}"), lang, h.draw(w, hgt));
        }
        h.key(KeyCode::Tab);
        assert_screen!(format!("run_confirm_run_focused_{code}_80x24"), lang, h.draw(80, 24));
    }
}

/// Statements wider and longer than the dialog, as the confirmation shows them: at 80x24 the
/// list scrolls (shown from its top, and at its end), at 120x40 it fits.
#[test]
fn long_statement_confirmation_snapshots() {
    let sql = "WITH stale AS (\n  SELECT id\n  FROM shop.orders\n  WHERE created_at < now() - interval '2 years'\n)\nDELETE FROM shop.orders o\nUSING stale s\nWHERE o.id = s.id OR o.note = 'a note long enough to be wider than the dialog at eighty columns';\n\nUPDATE shop.users SET\n  name = 'x',\n  note = '\u{4e2d}\u{6587} \u{5099}\u{8a3b}',\n\tstatus = 'archived'\nWHERE status = 'idle';";
    for lang in [Lang::En, Lang::Ko, Lang::Ja] {
        let code = match lang {
            Lang::En => "en",
            Lang::Ko => "ko",
            Lang::Ja => "ja",
        };
        let mut cfg = config(Some("careful"));
        cfg.policies.insert("careful", Policy { confirm: Confirm::Writes, ..Policy::default() });
        let mut h = Harness::with_config(&cfg, lang);
        h.db(DbEvent::Connected);
        run_all(&mut h, sql);
        assert_eq!(asked(&h), Some(vec![0, 1]));
        for (w, hgt) in [(80, 24), (120, 40)] {
            h.key(KeyCode::Home);
            assert_screen!(format!("run_confirm_long_{code}_{w}x{hgt}"), lang, h.draw(w, hgt));
        }
        h.draw(80, 24);
        h.key(KeyCode::End);
        assert_screen!(format!("run_confirm_long_end_{code}_80x24"), lang, h.draw(80, 24));
    }
}

// ── EXPLAIN ANALYZE ──────────────────────────────────────────────────────────

/// The driver rolls back what EXPLAIN ANALYZE ran; when it wrapped more than a read, the tab
/// says so once the plan comes.
#[test]
fn explain_analyze_of_a_write_says_it_was_rolled_back() {
    let mut h = connected(None, Lang::En);
    let plan = |h: &mut Harness| {
        let id = h.app.tab().exec.query_id;
        let cols = vec![meta("QUERY PLAN", "text", false, false)];
        h.tab_db(
            0,
            DbEvent::Page {
                id,
                columns: Some(cols),
                rows: vec![vec![Some("Update".into())]],
                more: false,
                elapsed: Duration::ZERO,
            },
        );
    };
    assert_eq!(run(&mut h, "EXPLAIN ANALYZE UPDATE shop.users SET name = 'x' WHERE id = 1").len(), 1);
    plan(&mut h);
    assert_eq!(status(&h), Some(Msg::Label(Label::SafetyExplainRolledBack)));
    assert!(h.screen(160, 45).contains("EXPLAIN ANALYZE ran the statement to measure it, then rolled it back"));
    // A read: nothing to say.
    run(&mut h, "EXPLAIN ANALYZE SELECT 1");
    plan(&mut h);
    assert!(matches!(status(&h), Some(Msg::QueryDoneRows { .. })), "{:?}", status(&h));
    // Destructive: it asks first (it does run), then says it was rolled back.
    run(&mut h, "EXPLAIN (ANALYZE, BUFFERS) DELETE FROM shop.orders");
    assert_eq!(asked(&h), Some(vec![0]));
    h.keys("y");
    plan(&mut h);
    assert_eq!(status(&h), Some(Msg::Label(Label::SafetyExplainRolledBack)));
}

/// A pooler that refused the read-only startup option (the session connected again without
/// it): said once the connection said what it is, once per profile; the connection stays up.
#[test]
fn a_pooler_that_refused_the_read_only_default_is_said_once() {
    let mut h = connected(Some("prod"), Lang::En);
    h.db(DbEvent::ReadOnlyPerTransaction);
    // What the connection says of itself first holds here too: the default was not applied,
    // not ignored by the server.
    assert_eq!(status(&h), Some(Msg::DbReadOnlyPerTransaction { name: "local-pg".into() }));
    let screen = h.screen(160, 45);
    assert!(screen.contains("local-pg: the read-only session default was not applied"), "{screen}");
    assert!(!screen.contains("ignored"), "{screen}");
    h.db(DbEvent::StartupOptionsRefused);
    assert_eq!(status(&h), Some(Msg::DbStartupOptionsRefused { name: "local-pg".into() }));
    let screen = h.screen(160, 45);
    assert!(screen.contains("local-pg: the connection pooler refused the startup options"), "{screen}");
    h.app.status = None;
    h.db(DbEvent::StartupOptionsRefused);
    assert_eq!(status(&h), None, "said once");
    assert_eq!(run(&mut h, "SELECT 1"), ["SELECT 1"], "it runs");
}

// ── adversarial probes ─────────────────────────────────────────

fn done(h: &mut Harness) {
    let id = h.app.tab().exec.query_id;
    h.tab_db(
        0,
        DbEvent::Done { id, outcome: datarig_core::driver::Outcome::Command("X".into()), elapsed: Duration::ZERO },
    );
}

/// (1) `EXPLAIN ("analyze") DELETE …` runs the DELETE: it asks (and says it is rolled back), and
/// a read-only policy refuses it.
#[test]
fn explain_with_a_quoted_analyze_option_asks_and_is_refused_when_read_only() {
    let mut h = connected(None, Lang::En);
    assert!(run(&mut h, "EXPLAIN (\"analyze\") DELETE FROM shop.users").is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
    assert!(
        h.screen(160, 45)
            .contains("deletes every row · no WHERE · EXPLAIN ANALYZE runs it, then rolls it back  target: shop.users")
    );
    let mut h = connected(Some("prod"), Lang::En);
    assert!(run(&mut h, "EXPLAIN (\"analyze\") DELETE FROM shop.users").is_empty());
    assert!(matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { .. })));
}

/// (2) A file saved with a lone carriage return after `--`: the condition goes on after it, so
/// the UPDATE changes every row and asks.
#[test]
fn a_carriage_return_after_a_line_comment_does_not_hide_or_true() {
    let mut h = connected(None, Lang::En);
    let sent = run(&mut h, "UPDATE shop.users SET name = 'x' WHERE id = 5 --\r OR true\nRETURNING id");
    assert!(sent.is_empty(), "{sent:?}");
    assert_eq!(asked(&h), Some(vec![0]));
    assert!(h.screen(160, 45).contains("updates every row · its WHERE is always true  target: shop.users"));
}

/// (3) A `$$` right after a no-break space (or an emoji) belongs to the identifier: the DELETE in
/// the next CTE is seen.
#[test]
fn a_dollar_after_a_no_break_space_does_not_hide_a_delete() {
    let mut h = connected(None, Lang::En);
    for sql in [
        "WITH a AS (SELECT 1 AS x\u{a0}$$), d AS (DELETE FROM shop.users RETURNING 1) SELECT 1 AS y\u{a0}$$",
        "WITH a AS (SELECT 1 AS \u{1f418}$$), d AS (DELETE FROM shop.users RETURNING 1) SELECT 1 AS \u{1f418}$$",
    ] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        h.keys("n");
    }
}

/// (4) `PREPARE p AS DELETE …` then `EXECUTE p`: the EXECUTE asks as the DELETE would, in the
/// same run or a later one; after `DEALLOCATE` (or on a new session) the name is unknown, and
/// an EXECUTE of an unknown name asks too.
#[test]
fn execute_is_checked_as_the_statement_it_prepared() {
    let mut h = connected(None, Lang::En);
    run_all(&mut h, "PREPARE pz AS DELETE FROM shop.users;\nEXECUTE pz;");
    assert_eq!(asked(&h), Some(vec![1]));
    assert!(h.screen(160, 45).contains("2/2  deletes every row · no WHERE  target: shop.users"));
    h.keys("n");
    assert_eq!(run(&mut h, "PREPARE pz AS DELETE FROM shop.users"), ["PREPARE pz AS DELETE FROM shop.users"]);
    done(&mut h);
    assert!(run(&mut h, "EXECUTE pz").is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
    h.keys("n");
    assert_eq!(run(&mut h, "PREPARE ok AS SELECT * FROM shop.users"), ["PREPARE ok AS SELECT * FROM shop.users"]);
    done(&mut h);
    assert_eq!(run(&mut h, "EXECUTE ok"), ["EXECUTE ok"], "a prepared read runs at once");
    done(&mut h);
    assert_eq!(run(&mut h, "DEALLOCATE pz"), ["DEALLOCATE pz"]);
    done(&mut h);
    assert!(run(&mut h, "EXECUTE pz").is_empty());
    assert!(h.screen(160, 45).contains("runs a prepared statement not known to this tab"));
    h.keys("n");
    // A new session prepared nothing.
    h.tab_db(0, DbEvent::Lost { error: datarig_core::driver::DbError::Closed });
    assert!(run(&mut h, "EXECUTE ok").is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
}

/// A read-only policy refuses what the parser rejects and an EXECUTE it cannot check, and
/// allows one of a prepared read.
#[test]
fn read_only_and_prepared_statements() {
    let mut h = connected(Some("prod"), Lang::En);
    assert_eq!(run(&mut h, "PREPARE r AS SELECT 1"), ["PREPARE r AS SELECT 1"]);
    done(&mut h);
    assert_eq!(run(&mut h, "EXECUTE r"), ["EXECUTE r"]);
    done(&mut h);
    for sql in ["EXECUTE w", "SELEC 1"] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        assert!(matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { .. })), "{sql}");
    }
    // Prepared and executed in one run: the EXECUTE runs a DELETE.
    run_all(&mut h, "PREPARE w AS DELETE FROM shop.users;\nEXECUTE w;");
    assert!(executes(&mut h).is_empty());
    assert!(matches!(status(&h), Some(Msg::SafetyReadOnlyBlocked { sql, .. }) if sql == "EXECUTE w"));
}

/// The escape: `set_config()` of the read-only settings is refused under a read-only policy.
#[test]
fn set_config_of_the_read_only_settings_is_refused_when_read_only() {
    let mut h = connected(Some("prod"), Lang::En);
    for sql in [
        "SELECT set_config('default_transaction_read_only','off',false)",
        "SELECT pg_catalog.set_config('transaction_read_only', 'off', true)",
    ] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: "this statement asks for a read-write transaction".into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
    }
    assert_eq!(run(&mut h, "SELECT set_config('search_path', 'shop', false)").len(), 1);
}

/// What else asks under the default policy now: DO/CALL, a MERGE that updates or deletes,
/// ALTER … TYPE (with or without USING), a WHERE that reads no column, a text the parser rejects.
#[test]
fn the_default_policy_asks_for_code_merges_rewrites_and_unreadable_text() {
    let mut h = connected(None, Lang::En);
    for (sql, why) in [
        ("DO $$ BEGIN END $$", "runs code that cannot be checked (DO/CALL)"),
        ("CALL shop.make_tags()", "runs code that cannot be checked (DO/CALL)"),
        (
            "MERGE INTO shop.users u USING shop.users s ON true WHEN MATCHED THEN DELETE",
            "MERGE that updates or deletes rows  target: shop.users",
        ),
        (
            "ALTER TABLE shop.users ALTER name TYPE text USING NULL",
            "converts a column to another type, which may lose data",
        ),
        ("ALTER TABLE shop.orders ALTER total TYPE int", "converts a column to another type, which may lose data"),
        ("DELETE FROM shop.users WHERE 1 <> 0", "deletes every row · its WHERE reads no column"),
        ("SELEC * FROM shop.users", "PostgreSQL's parser cannot read it"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(why), "{why}\n{screen}");
        h.keys("n");
    }
}

/// A server that ignored the read-only session default (a pooler): the connection stays up,
/// and the status bar says each transaction is made read-only instead. The words hold for a
/// pooler that refused the default too: it was not applied.
#[test]
fn a_pooler_that_ignores_the_read_only_default_is_reported_not_refused() {
    let mut h = connected(Some("prod"), Lang::En);
    h.db(DbEvent::ReadOnlyPerTransaction);
    let said = Msg::DbReadOnlyPerTransaction { name: "local-pg".into() };
    assert_eq!(status(&h), Some(said.clone()));
    let text = h.app.i18n.msg(&said).to_string();
    assert_eq!(
        text,
        "local-pg: the read-only session default was not applied (a connection pooler?); \
         each transaction is made READ ONLY instead"
    );
    assert!(h.screen(160, 45).contains("local-pg: the read-only session default was not applied"));
    // The Korean text says the same: not that the server (\u{c11c}\u{bc84}\u{ac00}) ignored it.
    let ko = ko_msg(&said);
    assert!(!ko.contains("\u{c11c}\u{bc84}\u{ac00}") && ko != text, "{ko}");
    assert_eq!(run(&mut h, "SELECT 1"), ["SELECT 1"], "it runs");
}

// ── adversarial probes ─────────────────────────────────────────

/// X2: a statement nested too deeply for the parser's stack (`SELECT 1 + 1 + …`, 30 000 terms,
/// which crashed the app) or too long is not parsed: it asks under the default policy and a
/// read-only policy refuses it, each saying why. Nothing is sent before the answer.
#[test]
fn a_statement_too_deep_or_too_long_to_check_asks_or_is_refused() {
    let deep = format!("SELECT 1{}", " + 1".repeat(30_000));
    let long = format!("SELECT 1{}", " + 1".repeat(262_144));
    let mut h = connected(None, Lang::En);
    for sql in [&deep, &long] {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent before the answer");
        assert_eq!(asked(&h), Some(vec![0]));
        assert!(h.screen(160, 45).contains("1/1  too long or too deeply nested to check"));
        h.keys("n");
    }
    let mut h = connected(Some("prod"), Lang::En);
    for (sql, what) in [
        (deep.as_str(), "this statement is too long or too deeply nested to check"),
        ("SELEC 1", "PostgreSQL's parser cannot read this statement"),
    ] {
        assert!(run(&mut h, sql).is_empty());
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: what.into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected));
    }
}

/// X1 with the driver's events: what a statement prepares or deallocates counts once the
/// server says it succeeded (`Finished` of a statement before the last, the run's answer for
/// the last); a failure, a cancel or a statement the run never reached leaves the names it
/// may touch unknown, so their `EXECUTE` asks.
#[test]
fn prepared_names_count_only_once_the_server_confirms_them() {
    use datarig_core::driver::{DbError, Outcome};
    let mut h = connected(None, Lang::En);
    let failed = |h: &mut Harness, cancelled: bool| {
        let id = h.app.tab().exec.query_id;
        let error = if cancelled { DbError::Cancelled } else { DbError::Server("ERROR: no".into()) };
        h.tab_db(0, DbEvent::Failed { id, error, cancelled });
    };
    run(&mut h, "PREPARE pz AS DELETE FROM shop.users");
    done(&mut h);
    run(&mut h, "PREPARE ok AS SELECT 1");
    done(&mut h);
    // Failed on the server ("already exists"): pz is not assumed to be a read.
    run(&mut h, "PREPARE pz AS SELECT 1");
    failed(&mut h, false);
    assert!(run(&mut h, "EXECUTE pz").is_empty());
    assert_eq!(asked(&h), Some(vec![0]));
    assert!(h.screen(160, 45).contains("runs a prepared statement not known to this tab"));
    h.keys("n");
    assert_eq!(run(&mut h, "EXECUTE ok"), ["EXECUTE ok"], "a confirmed read runs at once");
    done(&mut h);
    // A run of three: the second succeeded, the third failed.
    run_all(&mut h, "PREPARE two AS SELECT 2;\nDEALLOCATE ok;\nSELECT 1/0;");
    assert_eq!(executes(&mut h).len(), 1);
    let id = h.app.tab().exec.query_id;
    for index in 0..2 {
        h.tab_db(0, DbEvent::Started { id, index });
        let outcome = Outcome::Command("X".into());
        h.tab_db(0, DbEvent::Finished { id, index, outcome, elapsed: Duration::ZERO });
    }
    h.tab_db(0, DbEvent::Started { id, index: 2 });
    failed(&mut h, false);
    assert_eq!(run(&mut h, "EXECUTE two"), ["EXECUTE two"]);
    done(&mut h);
    assert!(run(&mut h, "EXECUTE ok").is_empty(), "deallocated");
    h.keys("n");
    // A run stopped before its PREPARE (the first statement failed), and a cancelled one.
    run(&mut h, "PREPARE again AS SELECT 3");
    done(&mut h);
    run_all(&mut h, "SELECT 1/0;\nDEALLOCATE again;");
    failed(&mut h, false);
    assert!(run(&mut h, "EXECUTE again").is_empty(), "whether it was deallocated is unknown");
    h.keys("n");
    run(&mut h, "PREPARE c AS SELECT 4");
    failed(&mut h, true);
    assert!(run(&mut h, "EXECUTE c").is_empty());
    h.keys("n");
    // Before the answer the name is not known either.
    run(&mut h, "PREPARE d AS SELECT 5");
    assert!(!h.app.tab().exec.prepared.knows("d"));
    done(&mut h);
    assert!(h.app.tab().exec.prepared.knows("d"));
}

/// A function can re-prepare a name on the server (plpgsql `EXECUTE 'DEALLOCATE
/// pf'; EXECUTE 'PREPARE pf AS DELETE …'`), so after a statement that calls a function that is
/// not a known built-in, whether it succeeded or failed, no name is known: the next `EXECUTE`
/// asks. Built-ins keep them. A read-only policy refuses such a call before sending it, naming
/// the function, so the names stay known there.
#[test]
fn a_function_call_forgets_the_prepared_names() {
    use datarig_core::driver::DbError;
    let mut h = connected(None, Lang::En);
    let asks = |h: &mut Harness, sql: &str| {
        assert_eq!(asked(h), Some(vec![sql.lines().count() - 1]), "{sql}");
        assert!(h.screen(160, 45).contains("runs a prepared statement not known to this tab"), "{sql}");
        h.keys("n");
    };
    let prepare = |h: &mut Harness| {
        assert_eq!(run(h, "PREPARE pf AS SELECT 1"), ["PREPARE pf AS SELECT 1"]);
        done(h);
        assert!(h.app.tab().exec.prepared.knows("pf"));
    };
    prepare(&mut h);
    assert_eq!(run(&mut h, "SELECT zz_swap()"), ["SELECT zz_swap()"]);
    done(&mut h);
    assert!(run(&mut h, "EXECUTE pf").is_empty(), "nothing is sent");
    asks(&mut h, "EXECUTE pf");
    // The call failed: it may have swapped the name before it did.
    prepare(&mut h);
    assert_eq!(run(&mut h, "SELECT public.zz_swap()"), ["SELECT public.zz_swap()"]);
    let id = h.app.tab().exec.query_id;
    h.tab_db(0, DbEvent::Failed { id, error: DbError::Server("ERROR: no".into()), cancelled: false });
    assert!(run(&mut h, "EXECUTE pf").is_empty(), "nothing is sent");
    asks(&mut h, "EXECUTE pf");
    // In one run, before anything is sent.
    prepare(&mut h);
    run_all(&mut h, "SELECT zz_swap();\nEXECUTE pf");
    assert!(executes(&mut h).is_empty());
    asks(&mut h, "SELECT zz_swap();\nEXECUTE pf");
    // A built-in keeps the names.
    assert_eq!(run(&mut h, "SELECT lower('A'), now(), count(*) FROM shop.users").len(), 1);
    done(&mut h);
    assert_eq!(run(&mut h, "EXECUTE pf"), ["EXECUTE pf"]);
    done(&mut h);

    let mut h = connected(Some("prod"), Lang::En);
    prepare(&mut h);
    for (sql, function) in [("SELECT zz_swap()", "zz_swap"), ("SELECT public.zz_swap()", "public.zz_swap")] {
        assert!(run(&mut h, sql).is_empty(), "{sql}: nothing is sent");
        assert_eq!(status(&h), Some(refused_call("prod", function, sql)), "{sql}");
    }
    assert_eq!(run(&mut h, "SELECT lower('A'), now(), count(*) FROM shop.users").len(), 1);
    done(&mut h);
    assert_eq!(run(&mut h, "EXECUTE pf"), ["EXECUTE pf"], "the names stay known");
    done(&mut h);
}

/// What a read-only `environment` says about `sql`, which calls `function`, not a built-in
/// that nothing allows.
fn refused_call(environment: &str, function: &str, sql: &str) -> Msg {
    let hint = format!("To allow it, add it to read_only_functions of the environment \"{environment}\"");
    refused_call_with(environment, function, sql, &hint)
}

/// [`refused_call`] with `hint` as what the refusal adds.
fn refused_call_with(environment: &str, function: &str, sql: &str, hint: &str) -> Msg {
    Msg::SafetyReadOnlyBlocked {
        environment: environment.into(),
        what: format!(
            "this statement calls {function}, which is not a built-in, and a read-only profile refuses \
             functions whose effects cannot be checked. {hint}"
        ),
        sql: datarig_tui::app::runlog::excerpt(sql, 60),
    }
}

/// Connected to the test profile in `prod` (read-only), which allows `functions` and the
/// functions of `extensions` on read-only.
fn connected_allowing(functions: &[&str], extensions: &[&str]) -> Harness {
    use datarig_core::sql::risk::AllowedFunction;
    let mut cfg = config(Some("prod"));
    let rules = Policy {
        read_only: true,
        read_only_functions: functions.iter().map(|f| AllowedFunction::parse(f).expect("an entry")).collect(),
        read_only_extensions: extensions.iter().map(|e| e.to_string()).collect(),
        ..Policy::default()
    };
    cfg.policies.insert("prod", rules);
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["public".into(), "shop".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h
}

/// A read-only environment's `read_only_functions` run although they are not built-ins; a
/// call of any other function in the same statement is refused, named, with how to allow it.
#[test]
fn a_read_only_environment_runs_the_functions_it_allows() {
    let mut h = connected_allowing(&["st_x", "public.crypt"], &[]);
    for sql in ["SELECT st_x(1)", "SELECT postgis.st_x(1), public.crypt('a', 'b')"] {
        assert_eq!(run(&mut h, sql), [sql], "allowed: sent");
        done(&mut h);
    }
    for (sql, function) in [("SELECT st_x(1), zz_f()", "zz_f"), ("SELECT crypt('a', 'b')", "crypt")] {
        assert!(run(&mut h, sql).is_empty(), "{sql}: nothing is sent");
        assert_eq!(status(&h), Some(refused_call("prod", function, sql)), "{sql}");
    }
    // The default rules say where they are.
    let mut cfg = config(None);
    let functions = vec![datarig_core::sql::risk::AllowedFunction::parse("st_x").unwrap()];
    cfg.policies.insert("default", Policy { read_only: true, read_only_functions: functions, ..Policy::default() });
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    assert_eq!(run(&mut h, "SELECT st_x(1)"), ["SELECT st_x(1)"]);
    done(&mut h);
    let sql = "SELECT zz_f()";
    assert!(run(&mut h, sql).is_empty());
    let hint = "To allow it, add it to read_only_functions of [policy.default]";
    assert_eq!(status(&h), Some(refused_call_with("default", "zz_f", sql, hint)));
}

/// The built-ins PostgreSQL 18 adds run on read-only called in `pg_catalog`, with no server
/// version: unqualified, they are refused with a hint saying how to call them, unless the
/// environment allows them.
#[test]
fn newer_built_ins_run_on_read_only_qualified_with_pg_catalog() {
    let mut h = connected(Some("prod"), Lang::En);
    let sql = "SELECT pg_catalog.uuidv7()";
    assert_eq!(run(&mut h, sql), [sql]);
    // The tab's session says its server is PostgreSQL 17.
    h.tab_db(0, DbEvent::Server(pg_facts()));
    h.tab_db(0, DbEvent::Connected);
    done(&mut h);
    let sql = "SELECT uuidv7()";
    assert!(run(&mut h, sql).is_empty());
    let hint = "It is a built-in of PostgreSQL 18: call it as pg_catalog.uuidv7() or add it to read_only_functions";
    assert_eq!(status(&h), Some(refused_call_with("prod", "uuidv7", sql, hint)));
    let mut h = connected_allowing(&["uuidv7"], &[]);
    assert_eq!(run(&mut h, sql), [sql]);
}

/// A built-in PostgreSQL 18 adds runs on read-only without its schema too (`uuidv7()`) only
/// where the tab's own session reported version 18 or later and reaches the server directly:
/// that server runs the statement. The run waits for the tab's session to say what its server
/// is, then runs or is refused: behind a pooler, where whether it is direct is not known, and
/// on PostgreSQL 17 it is refused as before, with the hint.
#[test]
fn an_unqualified_newer_built_in_runs_where_the_session_is_on_pg_18_directly() {
    use datarig_core::engine::{Fact, Topology, Version, Why};
    let facts = |major: u16, topology: Fact<Topology>| {
        let mut f = (*pg_facts()).clone();
        f.version = Fact::Known(Version::new(major, 1, 0));
        f.topology = topology;
        std::sync::Arc::new(f)
    };
    let sql = "SELECT uuidv7()";
    let hint = "It is a built-in of PostgreSQL 18: call it as pg_catalog.uuidv7() or add it to read_only_functions";
    for (major, topology, runs) in [
        (18, Fact::Known(Topology::Direct), true),
        (19, Fact::Known(Topology::Direct), true),
        (18, Fact::Known(Topology::Pooled), false),
        (18, Fact::Unknown(Why::NotChecked), false),
        (17, Fact::Known(Topology::Direct), false),
    ] {
        let what = format!("{major} {topology:?}");
        let mut h = connected(Some("prod"), Lang::En);
        // The first run in the tab waits for its session, which then says what its server is.
        assert!(run(&mut h, sql).is_empty(), "{what}: not before the session said");
        h.tab_db(0, DbEvent::Server(facts(major, topology.clone())));
        h.tab_db(0, DbEvent::Connected);
        let sent: Vec<String> = h
            .sent()
            .into_iter()
            .filter_map(
                |c| if let DbCommand::Execute { statements, .. } = c { Some(statements.join(";")) } else { None },
            )
            .collect();
        match runs {
            true => assert_eq!(sent, [sql], "{what}"),
            false => {
                assert!(sent.is_empty(), "{what}: nothing is sent");
                assert_eq!(status(&h), Some(refused_call_with("prod", "uuidv7", sql, hint)), "{what}");
            }
        }
        // The session open, the next run is judged at once, the same way.
        done(&mut h);
        match runs {
            true => assert_eq!(run(&mut h, sql), [sql], "{what}"),
            false => assert!(run(&mut h, sql).is_empty(), "{what}"),
        }
    }
    // A call that no session's word lets run is refused at once, before any session.
    let mut h = connected(Some("prod"), Lang::En);
    assert!(run(&mut h, "SELECT public.uuidv7()").is_empty());
    assert!(status(&h).is_some_and(|m| matches!(m, Msg::SafetyReadOnlyBlocked { .. })), "{:?}", status(&h));
}

/// While the functions of the extensions an environment allows are not read, a call that is
/// not a built-in is refused, saying so.
#[test]
fn a_call_waits_for_the_allowed_extensions_functions() {
    let mut h = connected_allowing(&[], &["postgis"]);
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    let hint = "The functions of the allowed extensions are still being read: run it again in a moment";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, hint)));
}

/// The metadata session was asked for the functions of `extensions` (and nothing else of the
/// kind) since the last look.
fn asked_extensions(h: &mut Harness) -> Vec<Vec<String>> {
    h.sent()
        .into_iter()
        .filter_map(|c| match c {
            DbCommand::LoadExtensionFunctions { extensions } => Some(extensions),
            _ => None,
        })
        .collect()
}

/// The metadata session's answer of the extensions `extensions`, read in the profile's own
/// database: `installed`, and `functions` as (schema, name, extension).
fn extension_answer(
    h: &mut Harness,
    extensions: &[&str],
    installed: &[&str],
    functions: &[(&str, &str, Option<&str>)],
) {
    extension_answer_in(h, "datarig", extensions, installed, functions);
}

/// [`extension_answer`], read in database `database`.
fn extension_answer_in(
    h: &mut Harness,
    database: &str,
    extensions: &[&str],
    installed: &[&str],
    functions: &[(&str, &str, Option<&str>)],
) {
    use datarig_core::sql::risk::{CatalogFunction, ExtensionFunctions};
    let functions = (functions.iter())
        .map(|(schema, name, extension)| CatalogFunction {
            schema: schema.to_string(),
            name: name.to_string(),
            extension: extension.map(str::to_string),
        })
        .collect();
    let read = ExtensionFunctions { installed: installed.iter().map(|e| e.to_string()).collect(), functions };
    let extensions = extensions.iter().map(|e| e.to_string()).collect();
    h.meta_db("local-pg", DbEvent::ExtensionFunctions { extensions, result: Ok((database.to_string(), read)) });
}

/// A read-only environment allowing an extension asks the metadata session for its functions
/// once connected, and once only; a call of one of them is refused as pending before the
/// answer and runs after it. A tab working in another database is refused: the read is of
/// the profile's own database only.
#[test]
fn an_allowed_extensions_function_runs_once_its_functions_are_read() {
    let mut h = connected_allowing(&[], &["postgis"]);
    assert_eq!(asked_extensions(&mut h), [vec!["postgis".to_string()]], "asked once connected");
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, pending)));
    assert!(asked_extensions(&mut h).is_empty(), "not asked again while it is read");
    extension_answer(&mut h, &["postgis"], &["postgis"], &[("public", "st_x", Some("postgis"))]);
    assert_eq!(run(&mut h, sql), [sql]);
    done(&mut h);
    assert!(asked_extensions(&mut h).is_empty(), "read once per connection");
    h.app.tab_mut().context.database = Some("sales".into());
    assert!(run(&mut h, sql).is_empty(), "another database");
    let failed = "The functions of the allowed extensions could not be read for this database";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, failed)));
}

/// A function of an allowed extension's name that another function shares is refused, saying
/// to call it with its schema; with the schema it runs only when no other function of that
/// schema has the name.
#[test]
fn a_name_another_function_shares_needs_the_extensions_schema() {
    let shared = "Another function has this name, so the server may pick it: call the extension's function \
                  with its schema (no other function of that schema may have its name)";
    let mut h = connected_allowing(&[], &["postgis"]);
    let functions = [("public", "st_x", Some("postgis")), ("app", "st_x", None)];
    extension_answer(&mut h, &["postgis"], &["postgis"], &functions);
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, shared)));
    assert_eq!(run(&mut h, "SELECT public.st_x(1)"), ["SELECT public.st_x(1)"]);
    done(&mut h);
    // Another function of the same name in the extension's schema too (an overload).
    let mut h = connected_allowing(&[], &["postgis"]);
    let functions = [("public", "st_x", Some("postgis")), ("public", "st_x", None)];
    extension_answer(&mut h, &["postgis"], &["postgis"], &functions);
    let sql = "SELECT public.st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.st_x", sql, shared)));
}

/// A failed read refuses the extensions' calls, saying so; an explorer refresh asks again.
#[test]
fn a_failed_read_of_the_extensions_refuses_their_calls_until_asked_again() {
    let mut h = connected_allowing(&[], &["postgis"]);
    asked_extensions(&mut h);
    let extensions = vec!["postgis".to_string()];
    let ev = DbEvent::ExtensionFunctions {
        extensions: extensions.clone(),
        result: Err(datarig_core::driver::DbError::Closed),
    };
    h.meta_db("local-pg", ev);
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    let failed = "The functions of the allowed extensions could not be read for this database";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, failed)));
    assert!(asked_extensions(&mut h).is_empty(), "a run does not ask again");
    h.app.focus = Focus::Tree;
    h.keys("gg");
    h.goto("local-pg");
    h.keys("r");
    assert_eq!(asked_extensions(&mut h), [extensions], "the refresh asks again");
    h.app.focus = Focus::Editor;
    extension_answer(&mut h, &["postgis"], &["postgis"], &[("public", "st_x", Some("postgis"))]);
    assert_eq!(run(&mut h, sql), [sql]);
}

/// An answer of an older connection of the profile is dropped: the new connection asks again,
/// and its calls wait for its own answer.
#[test]
fn an_older_connections_extension_answer_is_dropped() {
    use datarig_core::sql::risk::{CatalogFunction, ExtensionFunctions};
    use datarig_tui::app::action::Action;
    let mut h = connected_allowing(&[], &["postgis"]);
    asked_extensions(&mut h);
    let id = h.app.profiles[0].id;
    let old = h.app.conns.get(id).unwrap().generation;
    h.app.dispatch(Action::ReconnectCurrent);
    h.db(DbEvent::Connected);
    assert_eq!(asked_extensions(&mut h), [vec!["postgis".to_string()]], "the new connection asks");
    let function = CatalogFunction { schema: "public".into(), name: "st_x".into(), extension: Some("postgis".into()) };
    let read = ExtensionFunctions { installed: vec!["postgis".into()], functions: vec![function] };
    let ev = DbEvent::ExtensionFunctions { extensions: vec!["postgis".into()], result: Ok(("datarig".into(), read)) };
    h.app.on_app_event(AppEvent::Db { target: datarig_tui::app::EventTarget::Meta(id), generation: old, ev });
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty(), "the old connection's answer does not count");
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, pending)));
    extension_answer(&mut h, &["postgis"], &["postgis"], &[("public", "st_x", Some("postgis"))]);
    assert_eq!(run(&mut h, sql), [sql]);
}

/// The answer holds for the database the metadata session read it in, never the one the
/// profile's settings name since: changed to the database a tab works in (saved, not
/// reconnected), that tab's calls of a function of the same name as an extension's do not run
/// on the strength of the other database's answer, and nothing is asked again of the session
/// still in the old one. A reconnect reads the new database.
#[test]
fn the_extensions_answer_holds_only_for_the_database_the_session_read_it_in() {
    use datarig_tui::app::action::Action;
    let mut h = connected_allowing(&[], &["pgcrypto"]);
    asked_extensions(&mut h);
    // The metadata session works in the profile's database, where crypt is pgcrypto's.
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    let sql = "SELECT public.crypt('a', 'b')";
    assert_eq!(run(&mut h, sql), [sql], "the session's own database");
    done(&mut h);
    // A tab in database sales, where public.crypt is another function.
    h.app.tab_mut().context.database = Some("sales".into());
    let failed = "The functions of the allowed extensions could not be read for this database";
    assert!(run(&mut h, sql).is_empty(), "another database");
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, failed)));
    // The profile is changed to sales and saved; the sessions are not reconnected.
    h.app.profiles[0].database = "sales".into();
    assert!(run(&mut h, sql).is_empty(), "the answer is of datarig, not sales");
    let asked = asked_extensions(&mut h);
    // Whatever it is asked, the session still in datarig answers of datarig.
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    assert!(run(&mut h, sql).is_empty(), "datarig's answer is not taken for sales");
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, failed)));
    assert!(asked.is_empty(), "the session still in datarig is not asked for sales");
    // A tab of the profile's database (as its settings now say) is refused as well.
    h.app.tab_mut().context.database = None;
    assert!(run(&mut h, sql).is_empty(), "the settings name another database than the session's");
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, failed)));
    // Reconnected, the metadata session reads in sales: its answer counts there.
    h.app.dispatch(Action::ReconnectCurrent);
    h.db(DbEvent::Connected);
    assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "the new connection asks");
    extension_answer_in(&mut h, "sales", &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    assert_eq!(run(&mut h, sql), [sql], "read in sales");
}

/// An answer that comes after the profile's database was changed (asked of the session in the
/// old one) is not taken for the new one: the calls are refused as not read for this database.
#[test]
fn an_extensions_answer_after_the_database_changed_is_dropped() {
    let mut h = connected_allowing(&[], &["pgcrypto"]);
    assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "asked in datarig");
    h.app.profiles[0].database = "sales".into();
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    let sql = "SELECT public.crypt('a', 'b')";
    assert!(run(&mut h, sql).is_empty(), "the answer is of datarig");
    let failed = "The functions of the allowed extensions could not be read for this database";
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, failed)));
    assert!(asked_extensions(&mut h).is_empty(), "not asked again of the same session");
}

/// The answer of a connection whose sessions were lost holds for the database it was read
/// in only: with the profile's host and database edited since, a call is refused as not read
/// for this database until a reconnect, which asks again and refuses it as pending meanwhile.
#[test]
fn a_lost_connections_answer_does_not_hold_for_an_edited_profile() {
    use datarig_core::driver::DbError;
    use datarig_tui::app::action::Action;
    let sql = "SELECT public.crypt('a', 'b')";
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    let failed = "The functions of the allowed extensions could not be read for this database";
    for reconnect in [true, false] {
        let mut h = connected_allowing(&[], &["pgcrypto"]);
        asked_extensions(&mut h);
        extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
        assert_eq!(run(&mut h, sql), [sql]);
        done(&mut h);
        h.meta_db("local-pg", DbEvent::Lost { error: DbError::Closed });
        h.tab_db(0, DbEvent::Lost { error: DbError::Closed });
        h.app.profiles[0].host = "other-host".into();
        h.app.profiles[0].database = "sales".into();
        if reconnect {
            h.app.dispatch(Action::ReconnectCurrent);
            h.db(DbEvent::Connected);
            assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "asked again");
        }
        assert!(run(&mut h, sql).is_empty(), "reconnect: {reconnect}");
        let hint = if reconnect { pending } else { failed };
        assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, hint)), "reconnect: {reconnect}");
    }
}

/// The metadata session lost before it answered: a reconnect asks again, and the call runs
/// once the new connection answers.
#[test]
fn a_reconnect_asks_again_for_the_extensions_a_lost_session_did_not_answer() {
    use datarig_tui::app::action::Action;
    let mut h = connected_allowing(&[], &["pgcrypto"]);
    asked_extensions(&mut h);
    h.meta_db("local-pg", DbEvent::Lost { error: datarig_core::driver::DbError::Closed });
    h.app.dispatch(Action::ReconnectCurrent);
    h.db(DbEvent::Connected);
    assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "asked again");
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    let sql = "SELECT public.crypt('a', 'b')";
    assert_eq!(run(&mut h, sql), [sql]);
}

/// The metadata session lost before it answered, with the tab's session still open: a call
/// waiting for the extensions' functions is refused as pending and reopens the metadata
/// session, which asks again once connected; the call runs after its answer.
#[test]
fn a_call_waiting_for_the_extensions_reopens_a_lost_metadata_session() {
    let mut h = connected_allowing(&[], &["pgcrypto"]);
    asked_extensions(&mut h);
    let sql = "SELECT 1";
    assert_eq!(run(&mut h, sql), [sql], "the tab's session opens");
    done(&mut h);
    let id = h.app.profiles[0].id;
    let old = h.app.conns.get(id).unwrap().generation;
    h.meta_db("local-pg", DbEvent::Lost { error: datarig_core::driver::DbError::Closed });
    let sql = "SELECT public.crypt('a', 'b')";
    assert!(run(&mut h, sql).is_empty());
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, pending)));
    let c = h.app.conns.get(id).unwrap();
    assert!(c.meta.is_some() && c.generation != old, "the metadata session reopens");
    h.meta_db("local-pg", DbEvent::Connected);
    assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "asked again once connected");
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
    assert_eq!(run(&mut h, sql), [sql]);
}

/// A profile closed for being idle, or disconnected: a call waiting for the extensions'
/// functions is refused as pending and connects the profile again as a run would (nothing is
/// asked), which asks again once connected; the call runs after its answer.
#[test]
fn a_call_waiting_for_the_extensions_connects_a_closed_profile() {
    use datarig_tui::app::action::Action;
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    let sql = "SELECT public.crypt('a', 'b')";
    for idle in [true, false] {
        let mut cfg = config(Some("prod"));
        cfg.prefs.idle_disconnect = Some(Duration::from_secs(300));
        let rules = Policy { read_only: true, read_only_extensions: vec!["pgcrypto".into()], ..Policy::default() };
        cfg.policies.insert("prod", rules);
        let mut h = Harness::with_config(&cfg, Lang::En);
        h.db(DbEvent::Connected);
        h.db(DbEvent::Catalog(Ok(catalog())));
        assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]]);
        let id = h.app.profiles[0].id;
        if idle {
            h.advance(Duration::from_secs(300));
            assert!(h.app.conns.get(id).unwrap().idle_closed.is_some(), "closed for being idle");
        } else {
            h.app.dispatch(Action::DisconnectCurrent);
            assert!(h.app.conns.get(id).unwrap().meta.is_none(), "disconnected");
        }
        for _ in 0..2 {
            assert!(run(&mut h, sql).is_empty(), "idle: {idle}");
            assert_eq!(status(&h), Some(refused_call_with("prod", "public.crypt", sql, pending)), "idle: {idle}");
            assert!(h.app.conns.get(id).unwrap().connecting.is_some(), "idle: {idle}: connecting again");
            assert_eq!(h.overlay_kind(), None, "nothing is asked");
        }
        h.db(DbEvent::Connected);
        assert_eq!(asked_extensions(&mut h), [vec!["pgcrypto".to_string()]], "asked again once connected");
        extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "crypt", Some("pgcrypto"))]);
        assert_eq!(run(&mut h, sql), [sql], "idle: {idle}");
    }
}

/// An allowed extension the database does not have is named in the refusal; an answer for a
/// list the environment no longer has is dropped.
#[test]
fn an_extension_the_database_lacks_is_named() {
    let mut h = connected_allowing(&[], &["postgis"]);
    extension_answer(&mut h, &["postgis"], &[], &[]);
    let sql = "SELECT st_x(1)";
    assert!(run(&mut h, sql).is_empty());
    let missing = "This database does not have the allowed extension postgis";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, missing)));
    let mut h = connected_allowing(&[], &["postgis"]);
    asked_extensions(&mut h);
    extension_answer(&mut h, &["pgcrypto"], &["pgcrypto"], &[("public", "st_x", Some("pgcrypto"))]);
    assert!(run(&mut h, sql).is_empty(), "not the list asked for");
    let pending = "The functions of the allowed extensions are still being read: run it again in a moment";
    assert_eq!(status(&h), Some(refused_call_with("prod", "st_x", sql, pending)));
}

/// `:session` of a read-only profile says which functions and extensions run there, as
/// written.
#[test]
fn the_session_view_lists_what_read_only_allows() {
    let mut h = connected_allowing(&["st_x", "\"MyFn\""], &["postgis", "pgcrypto"]);
    h.command("session");
    let screen = h.screen(120, 40);
    for line in ["Functions allowed on read-only: st_x, \"MyFn\"", "Extensions allowed on read-only: postgis, pgcrypto"]
    {
        assert!(screen.contains(line), "{line}\n{screen}");
    }
    let mut h = connected(Some("prod"), Lang::En);
    h.command("session");
    assert!(!h.screen(120, 40).contains("allowed on read-only"), "none allowed: no line");
}

/// [`run`] with the editor in the active tab's language, as the app keeps it.
fn run_in_tab(h: &mut Harness, sql: &str) -> Vec<String> {
    let mut editor = Editor::new(sql);
    editor.set_language(h.app.tab_language(h.app.tab().id));
    h.app.tab_mut().editor = editor;
    h.sent();
    h.ctrl('e');
    h.sent()
        .into_iter()
        .filter_map(|c| if let DbCommand::Execute { statements, .. } = c { Some(statements.join(";")) } else { None })
        .collect()
}

/// Connected to a read-only MySQL profile (`mariadb`: MariaDB) in `prod`, which allows
/// `functions` and the extensions `extensions` on read-only, its sessions saying their engine;
/// a tab's query session open.
fn connected_mysql(mariadb: bool, functions: &[&str], extensions: &[&str]) -> Harness {
    use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
    use datarig_core::sql::risk::AllowedFunction;
    let driver = if mariadb { "mariadb" } else { "mysql" };
    let p = ConnectionConfig {
        name: "my".into(),
        driver: driver.into(),
        policy: Some("prod".into()),
        ..ConnectionConfig::test_db()
    };
    let mut cfg = Config { connections: vec![p], ..Config::default() };
    let rules = Policy {
        read_only: true,
        read_only_functions: functions.iter().map(|f| AllowedFunction::parse(f).expect("an entry")).collect(),
        read_only_extensions: extensions.iter().map(|e| e.to_string()).collect(),
        ..Policy::default()
    };
    cfg.policies.insert("prod", rules);
    let fake = FakeDriver::default();
    fake.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut h = Harness::with_driver(&cfg, Lang::En, fake);
    let dialect = if mariadb { Dialect::MariaDb(MySqlMode::default()) } else { Dialect::MySql(MySqlMode::default()) };
    h.meta_db("my", DbEvent::Language(Language::Sql(dialect)));
    h.db(DbEvent::Connected);
    h.app.focus = Focus::Editor;
    run_in_tab(&mut h, "SELECT 1");
    h.tab_db(0, DbEvent::Language(Language::Sql(dialect)));
    done(&mut h);
    h.sent();
    h
}

/// The refusal the active tab shows, on the tab or in the status bar.
fn refusal(h: &Harness) -> Option<Msg> {
    h.app.tab().status.as_ref().or(h.app.status.as_ref()).map(|n| n.msg.clone())
}

/// A read-only MySQL or MariaDB environment's `read_only_functions` run although they are not
/// built-ins, matched as those servers name a function (any case, backticks, a database as
/// written); a call nothing allows is refused, named, saying how to allow it, as on PostgreSQL.
/// One `EXPLAIN ANALYZE` measures stays refused whatever the list says, with the engine's own
/// hint, and so does `CALL`.
#[test]
fn a_read_only_mysql_environment_runs_the_functions_it_allows() {
    for (mariadb, engine) in [(false, "MySQL"), (true, "MariaDB")] {
        let mut h = connected_mysql(mariadb, &["zz_f", "shop.zz_g", "`zz h`"], &[]);
        for sql in ["SELECT zz_f(1)", "SELECT ZZ_F(1), other.zz_f(2)", "SELECT `shop`.zz_g()", "SELECT `zz h`()"] {
            assert_eq!(run_in_tab(&mut h, sql), [sql], "{engine}: {sql}: allowed, sent");
            done(&mut h);
        }
        for (sql, function) in [
            ("SELECT zz_f(1), zz_x()", "zz_x"),
            ("SELECT zz_g()", "zz_g"),
            ("SELECT SHOP.zz_g()", "SHOP.zz_g"),
            ("SELECT date_trunc('day', a) FROM t", "date_trunc"),
        ] {
            assert!(run_in_tab(&mut h, sql).is_empty(), "{engine}: {sql}: nothing is sent");
            assert_eq!(refusal(&h), Some(refused_call("prod", function, sql)), "{engine}: {sql}");
        }
        let sql = "EXPLAIN ANALYZE SELECT zz_f(1)";
        assert!(run_in_tab(&mut h, sql).is_empty(), "{engine}: {sql}: nothing is sent");
        let hint = format!(
            "Read-only {engine} profiles refuse zz_f as a stored or loadable function: it is not one of the \
             {engine} built-ins they check"
        );
        assert_eq!(refusal(&h), Some(refused_call_with("prod", "zz_f", sql, &hint)), "{engine}: {sql}");
        // A package's function (`db.pkg.f`): no entry matches it, so the refusal does not say to add one.
        let sql = "SELECT shop.pkg.zz_f(1)";
        assert!(run_in_tab(&mut h, sql).is_empty(), "{engine}: {sql}: nothing is sent");
        let hint = format!(
            "Read-only {engine} profiles refuse shop.pkg.zz_f as a stored or loadable function: it is not one \
             of the {engine} built-ins they check"
        );
        assert_eq!(refusal(&h), Some(refused_call_with("prod", "shop.pkg.zz_f", sql, &hint)), "{engine}: {sql}");
        assert!(run_in_tab(&mut h, "CALL zz_f()").is_empty(), "{engine}: a procedure stays refused");
    }
}

/// Every session of a read-only MySQL or MariaDB profile gets the functions its environment
/// allows, for the query session to check again what it is sent.
#[test]
fn the_sessions_of_a_read_only_mysql_profile_get_the_functions_it_allows() {
    for mariadb in [false, true] {
        let h = connected_mysql(mariadb, &["zz_f", "shop.zz_g", "`zz h`"], &[]);
        let sessions = h.driver.sessions.lock().unwrap();
        let lists: Vec<(SessionRole, bool, Vec<String>)> = sessions
            .iter()
            .map(|s| (s.role, s.opts.read_only, s.opts.read_only_functions.iter().map(|f| f.entry.clone()).collect()))
            .collect();
        let list = vec!["zz_f".to_string(), "shop.zz_g".to_string(), "`zz h`".to_string()];
        assert_eq!(lists, [(SessionRole::Meta, true, list.clone()), (SessionRole::Query, true, list)], "{mariadb}");
    }
}

/// A read-only MySQL or MariaDB profile never asks its metadata session for the functions of
/// `read_only_extensions` (an extension is PostgreSQL's): its calls are refused saying how to
/// allow them with `read_only_functions`, not waiting for extensions.
#[test]
fn a_read_only_mysql_environment_ignores_the_extensions_it_lists() {
    for mariadb in [false, true] {
        let mut h = connected_mysql(mariadb, &[], &["postgis"]);
        assert!(asked_extensions(&mut h).is_empty(), "{mariadb}: never asked");
        let sql = "SELECT zz_x(1)";
        assert!(run_in_tab(&mut h, sql).is_empty(), "{mariadb}: nothing is sent");
        assert_eq!(refusal(&h), Some(refused_call("prod", "zz_x", sql)), "{mariadb}");
        assert!(asked_extensions(&mut h).is_empty(), "{mariadb}: never asked");
    }
}

/// `:session` of a read-only MySQL or MariaDB profile lists the functions its environment allows
/// there, as written, and no extensions (which do not apply there).
#[test]
fn the_mysql_session_view_lists_the_functions_read_only_allows() {
    for mariadb in [false, true] {
        let mut h = connected_mysql(mariadb, &["zz_f", "app.`My Fn`"], &["postgis"]);
        h.command("session");
        let screen = h.screen(120, 40);
        assert!(screen.contains("Functions allowed on read-only: zz_f, app.`My Fn`"), "{mariadb}\n{screen}");
        assert!(!screen.contains("Extensions allowed on read-only"), "{mariadb}\n{screen}");
    }
}

/// `COPY … FROM/TO PROGRAM` runs a command on the server and `COPY … FROM/TO
/// '<file>'` reads or writes a server file: they ask under the default policy (nothing is sent
/// before the answer) and a read-only policy refuses them.
#[test]
fn copy_with_a_program_or_a_server_file_asks_or_is_refused() {
    let mut h = connected(None, Lang::En);
    for (sql, why) in [
        ("COPY shop.users FROM PROGRAM 'id'", "runs a program on the database server (COPY … PROGRAM)"),
        ("COPY shop.users TO PROGRAM 'cat'", "runs a program on the database server (COPY … PROGRAM)"),
        ("COPY shop.users FROM '/etc/passwd'", "reads or writes a file on the database server"),
        ("COPY (SELECT 1) TO '/tmp/zz_x'", "reads or writes a file on the database server"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent before the answer: {sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(why), "{why}\n{screen}");
        h.keys("n");
    }
    let mut h = connected(Some("prod"), Lang::En);
    for sql in ["COPY shop.users FROM PROGRAM 'id'", "COPY shop.users TO '/tmp/zz_x'"] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: "this statement writes".into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
    }
}

/// `ts_rewrite(tsquery, text)` runs the query it is given, which may re-prepare a
/// name: after it no name is known, so the next `EXECUTE` asks, with nothing sent. A read-only
/// policy refuses the call itself when that query calls a function that is not a built-in.
#[test]
fn a_builtin_that_runs_the_query_it_is_given_forgets_the_prepared_names() {
    let swap = "SELECT ts_rewrite('a'::tsquery, 'SELECT ''a''::tsquery, ''b''::tsquery WHERE zz_swap() = 1')";
    for policy in [None, Some("prod")] {
        let mut h = connected(policy, Lang::En);
        assert_eq!(run(&mut h, "PREPARE pf AS SELECT 1"), ["PREPARE pf AS SELECT 1"]);
        done(&mut h);
        if policy.is_some() {
            // The query given as text calls a function that is not a built-in: refused, and
            // the names stay known.
            assert!(run(&mut h, swap).is_empty(), "nothing is sent");
            assert_eq!(status(&h), Some(refused_call("prod", "zz_swap", swap)));
            assert_eq!(run(&mut h, "EXECUTE pf"), ["EXECUTE pf"]);
        } else {
            assert_eq!(run(&mut h, swap), [swap], "a read, sent at once");
            done(&mut h);
            assert!(run(&mut h, "EXECUTE pf").is_empty(), "nothing is sent");
            assert_eq!(asked(&h), Some(vec![0]));
            assert!(h.screen(160, 45).contains("runs a prepared statement not known to this tab"));
            h.keys("n");
        }
    }
}

/// A built-in that reads, writes or lists files of the server (`lo_export` wrote a
/// file on a read-only profile) or acts on the server beyond the transaction asks under the
/// default policy, naming the function, and a read-only policy refuses it before sending, since
/// the server's read-only transaction does not stop it.
#[test]
fn builtins_that_act_on_the_server_ask_or_are_refused() {
    let file = "reads, writes or lists files on the database server (a built-in function)";
    let action = "acts on the database server beyond this transaction (a built-in function)";
    let mut h = connected(None, Lang::En);
    for (sql, why, name) in [
        ("SELECT lo_export(16400, '/tmp/zz_safe36_lo')", file, "lo_export"),
        ("SELECT pg_read_file('/etc/passwd')", file, "pg_read_file"),
        ("SELECT * FROM pg_ls_dir('.')", file, "pg_ls_dir"),
        ("SELECT pg_terminate_backend(pid) FROM pg_stat_activity", action, "pg_terminate_backend"),
        ("SELECT pg_reload_conf()", action, "pg_reload_conf"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent before the answer: {sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(why) && screen.contains(&format!("target: {name}")), "{sql}\n{screen}");
        h.keys("n");
    }
    // Harmless built-ins run at once.
    let sql = "SELECT pg_notify('c', 'x'), pg_try_advisory_lock(1), now()";
    assert_eq!(run(&mut h, sql), [sql]);
    done(&mut h);
    let mut h = connected(Some("prod"), Lang::En);
    for (sql, what) in [
        (
            "SELECT lo_export(16400, '/tmp/zz_safe36_lo')",
            "this statement reads, writes or lists files on the database server",
        ),
        ("SELECT pg_cancel_backend(1)", "this statement acts on the database server beyond its transaction"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: what.into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
    }
}

/// A built-in that acts on the server, called with a name qualified with the
/// database (`datarig.pg_catalog.lo_export(…)` wrote a file on a read-only profile) or in
/// attribute notation (`('/etc/hostname'::text).pg_read_file` returned the file), asks under
/// the default policy, naming the function, and a read-only policy refuses it before sending.
#[test]
fn builtins_that_act_on_the_server_in_any_call_form_ask_or_are_refused() {
    let file = "reads, writes or lists files on the database server (a built-in function)";
    let action = "acts on the database server beyond this transaction (a built-in function)";
    let calls = [
        ("SELECT datarig.pg_catalog.lo_export(16400, '/tmp/zz_safe39_3p')", file, "lo_export"),
        ("SELECT ('base'::text).pg_ls_dir", file, "pg_ls_dir"),
        ("SELECT ('/etc/hostname'::text).pg_read_file", file, "pg_read_file"),
        ("SELECT (0).pg_cancel_backend", action, "pg_cancel_backend"),
        ("SELECT ('base'::text).pg_catalog.pg_ls_dir", file, "pg_ls_dir"),
        ("SELECT t.pg_read_file FROM (VALUES ('/etc/hostname'::text)) t(x)", file, "pg_read_file"),
    ];
    let mut h = connected(None, Lang::En);
    for (sql, why, name) in calls {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent before the answer: {sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(why) && screen.contains(&format!("target: {name}")), "{sql}\n{screen}");
        h.keys("n");
    }
    let mut h = connected(Some("prod"), Lang::En);
    for (sql, why, _) in calls {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let what = if why == file {
            "this statement reads, writes or lists files on the database server"
        } else {
            "this statement acts on the database server beyond its transaction"
        };
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: what.into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
    }
}

const SERVER_FILE: &str = "reads, writes or lists files on the database server (a built-in function)";
const SERVER_ACTION: &str = "acts on the database server beyond this transaction (a built-in function)";
const QUERY_TEXT: &str = "runs a query given as text that cannot be checked (a built-in function)";

/// After `setup` (sent, and done), each of `calls` (a statement, why it asks, the function the
/// confirm names) asks under the default policy, naming the function, and is refused before
/// sending under a read-only policy, saying why; `harmless` runs at once under both.
fn asks_or_is_refused(setup: &str, calls: &[(&str, &str, &str)], harmless: &str) {
    let prepare = |h: &mut Harness| {
        assert_eq!(run(h, setup), [setup]);
        done(h);
    };
    let mut h = connected(None, Lang::En);
    prepare(&mut h);
    for &(sql, why, name) in calls {
        assert!(run(&mut h, sql).is_empty(), "nothing is sent before the answer: {sql}");
        assert_eq!(asked(&h), Some(vec![0]), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(why) && screen.contains(&format!("target: {name}")), "{sql}\n{screen}");
        h.keys("n");
    }
    assert_eq!(run(&mut h, harmless), [harmless]);
    done(&mut h);
    let mut h = connected(Some("prod"), Lang::En);
    prepare(&mut h);
    for &(sql, why, _) in calls {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let what = match why {
            SERVER_FILE => "this statement reads, writes or lists files on the database server",
            SERVER_ACTION => "this statement acts on the database server beyond its transaction",
            _ => "this statement runs a query given as text that cannot be checked",
        };
        let expected = Msg::SafetyReadOnlyBlocked {
            environment: "prod".into(),
            what: what.into(),
            sql: datarig_tui::app::runlog::excerpt(sql, 60),
        };
        assert_eq!(status(&h), Some(expected), "{sql}");
    }
    assert_eq!(run(&mut h, harmless), [harmless]);
}

/// On a read-only profile a query given as text to a built-in ran the server
/// built-ins it calls (`query_to_xml('select lo_export(…)', …)` wrote a file, `ts_stat('select
/// … pg_read_file(…)')` read one). A read-only policy refuses them before sending, and the
/// default policy asks, naming the function; a query given as text that cannot be read asks or
/// is refused too, and a harmless one runs at once under both.
#[test]
fn queries_given_as_text_to_a_builtin_ask_or_are_refused() {
    let calls = [
        (
            "SELECT query_to_xml('select datarig.pg_catalog.lo_export(7964525, ''/tmp/zz_safe41_c'')', true, false, '')",
            SERVER_FILE,
            "lo_export",
        ),
        (
            "SELECT word FROM ts_stat('select to_tsvector(''simple'', pg_read_file(''/etc/hostname''))')",
            SERVER_FILE,
            "pg_read_file",
        ),
        (
            "SELECT query_to_xml('SELECT query_to_xml(''SELECT pg_terminate_backend(-1)'', true, false, '''')', true, false, '')",
            SERVER_ACTION,
            "pg_terminate_backend",
        ),
        ("SELECT query_to_xml(q, true, false, '') FROM (VALUES ('SELECT 1')) v(q)", QUERY_TEXT, "query_to_xml"),
    ];
    asks_or_is_refused("SELECT 1", &calls, "SELECT query_to_xml('select 1', true, false, '')");
}

/// A plain `EXPLAIN EXECUTE` evaluates the parameters on the server to plan the
/// statement: `EXPLAIN EXECUTE zz_p(lo_export(…)::text)` wrote a file on a read-only profile.
/// A read-only policy refuses it before sending, and the default policy asks, naming the
/// function; one with harmless parameters runs at once under both.
#[test]
fn the_parameters_of_a_plain_explain_execute_ask_or_are_refused() {
    let calls = [
        ("EXPLAIN EXECUTE zz_p(lo_export(7964525, '/tmp/zz_safe41_d')::text)", SERVER_FILE, "lo_export"),
        ("EXPLAIN EXECUTE zz_p(pg_terminate_backend(-1)::text)", SERVER_ACTION, "pg_terminate_backend"),
        (
            "EXPLAIN (COSTS off) EXECUTE zz_p(query_to_xml(current_user, true, false, '')::text)",
            QUERY_TEXT,
            "query_to_xml",
        ),
    ];
    asks_or_is_refused("PREPARE zz_p(text) AS SELECT length($1)", &calls, "EXPLAIN EXECUTE zz_p('x')");
}

/// The confirm of `COPY <table> TO '<file>'` names the file it writes, not the
/// table it only reads; `COPY … FROM '<file>'` names the table it writes.
#[test]
fn the_confirm_of_copy_to_a_file_names_the_file() {
    let mut h = connected(None, Lang::En);
    for (sql, target, not) in [
        ("COPY shop.users TO '/tmp/zz_x'", "target: '/tmp/zz_x'", "target: shop.users"),
        ("COPY shop.users FROM '/tmp/zz_x'", "target: shop.users", "target: '/tmp/zz_x'"),
    ] {
        assert!(run(&mut h, sql).is_empty(), "{sql}");
        let screen = h.screen(160, 45);
        assert!(screen.contains(target) && !screen.contains(not), "{sql}\n{screen}");
        h.keys("n");
    }
}

/// `COPY … FROM STDIN` broke the tab's connection (the app does not carry COPY
/// data yet) and `COPY … TO STDOUT` failed: both are refused before anything is sent, under
/// any policy, with a message that says so.
#[test]
fn copy_through_the_connection_is_refused_as_not_supported_yet() {
    for policy in [None, Some("prod")] {
        let mut h = connected(policy, Lang::En);
        for sql in
            ["COPY shop.users FROM STDIN", "COPY shop.users TO STDOUT", "COPY (SELECT 1) TO STDOUT WITH (FORMAT csv)"]
        {
            assert!(run(&mut h, sql).is_empty(), "{sql}");
            assert_eq!(h.overlay_kind(), None, "{sql}: refused, not asked");
            assert_eq!(status(&h), Some(Msg::SafetyCopyStdio { sql: sql.into() }), "{sql}");
        }
        assert!(h.screen(160, 45).contains("Not run: COPY … FROM STDIN and COPY … TO STDOUT are not supported yet"));
    }
}

/// The mouse on the run confirmation: the pointer on Run underlines it but Cancel keeps the
/// focus (Enter still cancels); a click on Cancel cancels, one on Run runs, one outside does
/// nothing.
#[test]
fn the_run_confirmation_takes_clicks_and_the_pointer_moves_no_focus() {
    use ratatui::crossterm::event::{MouseButton, MouseEventKind};
    // A press and its release, past the arming delay.
    let click = |h: &mut Harness, (x, y): (u16, u16)| {
        h.advance(Duration::from_millis(500));
        h.mouse(MouseEventKind::Down(MouseButton::Left), x, y);
        h.mouse(MouseEventKind::Up(MouseButton::Left), x, y);
    };
    let buttons = |h: &mut Harness| {
        h.draw(160, 45);
        let r = &h.app.overlays.run_confirm().expect("asked").buttons.rects;
        (r[0], r[1])
    };
    let mut h = connected(None, Lang::En);
    run(&mut h, "DROP TABLE shop.orders");
    let (cancel, run_b) = buttons(&mut h);
    h.mouse(MouseEventKind::Moved, run_b.x + 1, run_b.y);
    assert!(!h.app.take_idle_event(), "the highlight is a frame");
    let c = h.app.overlays.run_confirm().unwrap();
    assert!(!c.run_focused && c.buttons.hover == Some(1));
    let t = h.draw(160, 45);
    let cell = &t.backend().buffer()[(run_b.x + 2, run_b.y)];
    assert_eq!(Some(cell.bg), datarig_tui::theme::DARK.hover.bg, "Run is lit");
    assert!(!cell.modifier.contains(ratatui::style::Modifier::UNDERLINED));
    h.key(KeyCode::Enter);
    assert_eq!(h.overlay_kind(), None);
    assert!(executes(&mut h).is_empty(), "Enter after the pointer was on Run still cancels");
    run(&mut h, "DROP TABLE shop.orders");
    let (cancel2, _) = buttons(&mut h);
    assert_eq!(cancel, cancel2);
    click(&mut h, (0, 0));
    click(&mut h, (cancel.x + cancel.width + 1, cancel.y));
    assert_eq!(h.overlay_kind(), Some(OverlayKind::RunConfirm), "outside and between: nothing");
    click(&mut h, (cancel.x + 1, cancel.y));
    assert_eq!(h.overlay_kind(), None);
    assert!(executes(&mut h).is_empty());
    assert_eq!(status(&h), Some(Msg::Label(Label::SafetyConfirmCancelled)));
    run(&mut h, "DROP TABLE shop.orders");
    let (_, run_b) = buttons(&mut h);
    click(&mut h, (run_b.x + 1, run_b.y));
    assert_eq!(executes(&mut h), [vec!["DROP TABLE shop.orders".to_string()]]);
}

/// Connected to a writable MySQL profile (`mariadb`: MariaDB), its sessions saying their engine in
/// sql mode `mode`; a tab's query session open.
fn connected_mysql_writable(mariadb: bool, mode: datarig_core::sql::dialect::MySqlMode) -> Harness {
    use datarig_core::sql::dialect::{Dialect, Language};
    let driver = if mariadb { "mariadb" } else { "mysql" };
    let p = ConnectionConfig { name: "my".into(), driver: driver.into(), ..ConnectionConfig::test_db() };
    let cfg = Config { connections: vec![p], ..Config::default() };
    let fake = FakeDriver::default();
    fake.mysql.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut h = Harness::with_driver(&cfg, Lang::En, fake);
    let dialect = if mariadb { Dialect::MariaDb(mode) } else { Dialect::MySql(mode) };
    h.meta_db("my", DbEvent::Language(Language::Sql(dialect)));
    h.db(DbEvent::Connected);
    h.app.focus = Focus::Editor;
    run_in_tab(&mut h, "SELECT 1");
    h.tab_db(0, DbEvent::Language(Language::Sql(dialect)));
    done(&mut h);
    h.sent();
    h
}

/// A MySQL or MariaDB session whose client character set datarig does not read (the driver says
/// so in the session's language, as after `SET NAMES gbk` or `SET NAMES sjis`) asks before every
/// statement, a harmless read too, saying why, and sends a text as one statement; back in a set it
/// reads (`SET NAMES utf8mb4`), a harmless read runs at once again.
#[test]
fn a_session_in_a_foreign_client_charset_asks_before_every_statement() {
    use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
    let (utf8, foreign) = (MySqlMode::default(), MySqlMode { foreign_charset: true, ..MySqlMode::default() });
    for mariadb in [false, true] {
        let lang = |m: MySqlMode| Language::Sql(if mariadb { Dialect::MariaDb(m) } else { Dialect::MySql(m) });
        let mut h = connected_mysql_writable(mariadb, utf8);
        assert_eq!(run_in_tab(&mut h, "SELECT 1"), ["SELECT 1"], "a read runs at once");
        assert_eq!(h.overlay_kind(), None);
        done(&mut h);
        // Two switches, as after `SET NAMES gbk` and after `SET NAMES sjis`.
        for _ in ["gbk", "sjis"] {
            h.tab_db(0, DbEvent::Language(lang(foreign)));
            assert!(run_in_tab(&mut h, "SELECT 1").is_empty(), "nothing is sent before the answer");
            assert_eq!(h.overlay_kind(), Some(OverlayKind::RunConfirm));
            let screen = h.screen(160, 45);
            assert!(
                screen.contains("the session's character set keeps datarig from reading the statement reliably"),
                "{screen}"
            );
            h.keys("n");
            assert!(executes(&mut h).is_empty());
            // Several statements go as one text, after the answer.
            assert!(run_in_tab(&mut h, "SELECT 1;\nSELECT 2;").is_empty());
            assert_eq!(asked(&h), Some(vec![0]));
            h.keys("y");
            assert_eq!(executes(&mut h), [vec!["SELECT 1;\nSELECT 2".to_string()]]);
            done(&mut h);
        }
        // Back to a set it reads (`SET NAMES utf8mb4`): a read runs at once again.
        h.tab_db(0, DbEvent::Language(lang(utf8)));
        assert_eq!(run_in_tab(&mut h, "SELECT 1"), ["SELECT 1"]);
        assert_eq!(h.overlay_kind(), None);
    }
}

/// A run the driver refused because a character set change came before more of its statements,
/// one refused because a statement the app wrote holds what the session's character set may read
/// otherwise, and one stopped because the character set changed during it, end with their reason.
#[test]
fn the_charset_refusals_are_worded() {
    use datarig_core::driver::DbError;
    for (error, label) in [
        (DbError::ForeignCharsetText { reconnect: false }, Label::EngineForeignCharsetText),
        (DbError::ForeignCharsetText { reconnect: true }, Label::EngineForeignCharsetTextReconnect),
        (DbError::CharsetChangedInRun, Label::EngineCharsetChangedInRun),
    ] {
        let mut h = connected_mysql_writable(false, datarig_core::sql::dialect::MySqlMode::default());
        run_in_tab(&mut h, "SELECT 1");
        let id = h.app.tab().exec.query_id;
        h.tab_db(0, DbEvent::Failed { id, error, cancelled: false });
        assert!(h.app.tab().exec.running.is_none(), "the run ended");
        let want: String = h.app.i18n.label(label).to_string().chars().take(30).collect();
        let shown = h.status(400, 45);
        assert!(shown.contains(&want), "{label:?}: {shown}");
    }
}

/// A read-only MySQL or MariaDB session whose client character set datarig does not read (one it
/// could not tell, as after code of the server's it could not ask about) refuses every statement,
/// and says to reconnect: the session itself refuses the change back.
#[test]
fn a_read_only_session_in_a_foreign_client_charset_says_to_reconnect() {
    use datarig_core::sql::dialect::{Dialect, Language, MySqlMode};
    let foreign = MySqlMode { foreign_charset: true, ..MySqlMode::default() };
    for mariadb in [false, true] {
        let mut h = connected_mysql(mariadb, &[], &[]);
        let d = if mariadb { Dialect::MariaDb(foreign) } else { Dialect::MySql(foreign) };
        h.tab_db(0, DbEvent::Language(Language::Sql(d)));
        assert!(run_in_tab(&mut h, "SELECT 1").is_empty(), "nothing is sent");
        let want: String = h.app.i18n.label(Label::SafetyBlockedClientCharset).to_string().chars().take(30).collect();
        let shown = format!("{:?} {}", refusal(&h), h.status(400, 45));
        assert!(shown.contains(&want), "{shown}");
    }
}
