//! A connection whose file is still being closed: it is said to be disconnected, closed or deleted
//! once that is over, and what is said meanwhile when it takes long.

use crate::common;
use common::*;
use datarig_core::config::Config;
use datarig_core::driver::{DbEvent, OpenFile};
use datarig_core::profile::ConnectionConfig;
use datarig_i18n::{Lang, Msg};
use datarig_tui::app::AppEvent;
use datarig_tui::app::action::Action;
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(300);
const MOMENT: Duration = Duration::from_millis(500);

/// Connected, with the file its metadata session has open until what is returned is dropped.
fn connected() -> (Harness, OpenFile) {
    let mut cfg = Config { connections: vec![ConnectionConfig::test_db()], ..Config::default() };
    cfg.prefs.idle_disconnect = Some(LIMIT);
    let mut h = Harness::with_config(&cfg, Lang::En);
    h.db(DbEvent::Connected);
    h.db(DbEvent::Schemas(Ok(vec!["public".into()])));
    h.db(DbEvent::Catalog(Ok(catalog())));
    h.sent();
    h.app.transient = None;
    let files = h.driver.sessions.lock().unwrap()[0].opts.files.clone().unwrap();
    (h, files.open().unwrap())
}

fn status(h: &Harness) -> Option<Msg> {
    h.app.status.as_ref().map(|n| n.msg.clone())
}

fn flashed(h: &Harness) -> Option<Msg> {
    h.app.transient.as_ref().map(|(n, _)| n.msg.clone())
}

fn name() -> String {
    "local-pg".into()
}

#[test]
fn disconnected_is_said_once_the_file_is_closed() {
    let (mut h, file) = connected();
    h.app.dispatch(Action::DisconnectCurrent);
    assert!(h.session_closed(0));
    let gone = Msg::ConnDisconnected { name: name() };
    let still = Msg::ConnStillClosing { name: name() };
    let now = h.clock.now();
    assert_eq!(h.app.next_tick(now), Some(now + MOMENT), "one wakeup, after a moment");
    h.advance(MOMENT - Duration::from_millis(1));
    assert!(![Some(gone.clone()), Some(still.clone())].contains(&status(&h)), "{:?}", status(&h));
    h.advance(Duration::from_millis(1));
    assert_eq!((status(&h), flashed(&h)), (Some(still), None));
    assert_eq!(h.app.next_tick(h.clock.now()), None, "it is told as the file is closed");
    drop(file);
    h.app.on_app_event(AppEvent::FilesClosed);
    assert_eq!((status(&h), flashed(&h)), (Some(gone.clone()), Some(gone)));
}

/// Opened again, nobody waits for the file; what went with the connection before is still said.
#[test]
fn a_connection_opened_again_is_not_said_to_be_closed() {
    for tx in [false, true] {
        let (mut h, file) = connected();
        if tx {
            h.app.run(vec!["BEGIN".into()]);
            h.tab_db(0, DbEvent::Connected);
            h.tab_db(0, DbEvent::Block(true));
            h.tab_db(0, DbEvent::TxOpen(true));
        }
        h.app.dispatch(Action::DisconnectCurrent);
        if tx {
            h.keys("y");
        }
        h.advance(MOMENT);
        let still = match tx {
            true => Msg::ConnStillClosingTx { name: name() },
            false => Msg::ConnStillClosing { name: name() },
        };
        assert_eq!(status(&h), Some(still));
        h.app.dispatch(Action::ReconnectCurrent);
        let lost = matches!(flashed(&h), Some(Msg::ConnDisconnectedTx { .. }));
        assert_eq!(lost, tx, "{:?}", flashed(&h));
        drop(file);
        h.app.transient = None;
        h.app.on_app_event(AppEvent::FilesClosed);
        assert_eq!((status(&h), flashed(&h)), (Some(Msg::ConnConnecting { name: name() }), None));
        // Its own files are new ones: the ones before opened nothing more.
        let all = h.driver.sessions.lock().unwrap();
        assert!(all[0].opts.files.as_ref().unwrap().open().is_none());
        assert!(all.last().unwrap().opts.files.as_ref().unwrap().open().is_some());
    }
}

#[test]
fn a_connection_closed_for_being_idle_says_so_once_its_file_is() {
    let (mut h, file) = connected();
    h.advance(LIMIT);
    assert!(h.session_closed(0));
    h.advance(MOMENT);
    assert_eq!(status(&h), Some(Msg::ConnStillClosing { name: name() }));
    let screen = h.screen(160, 45);
    assert!(screen.contains("Still closing the file") && !screen.contains("unused"), "{screen}");
    drop(file);
    h.app.on_app_event(AppEvent::FilesClosed);
    assert!(matches!(status(&h), Some(Msg::ConnIdleClosed { .. })), "{:?}", status(&h));
    let screen = h.screen(160, 45);
    assert!(screen.contains("unused") && !screen.contains("Still closing"), "{screen}");
}

#[test]
fn a_deleted_connection_is_said_deleted_once_its_file_is_closed() {
    let (mut h, file) = connected();
    h.explore("local-pg");
    h.keys("dy");
    assert!(h.app.profiles.is_empty() && h.session_closed(0));
    assert_eq!(flashed(&h), None);
    h.advance(MOMENT);
    assert_eq!(status(&h), Some(Msg::ConnStillClosing { name: name() }));
    drop(file);
    h.app.on_app_event(AppEvent::FilesClosed);
    assert!(matches!(flashed(&h), Some(Msg::ProfilesDeletedTabs { .. } | Msg::ProfilesDeleted { .. })));
    assert!(!matches!(status(&h), Some(Msg::ConnStillClosing { .. })));
}
