//! Some sessions of a connection are gone, and others are there; or a window or a job was open as they went. Whatever
//! the user does then: no password goes out that the config file no longer has, and nothing but the user's own
//! disconnect closes a session that is there, with what runs or is open in it.

use super::flows_config_now::{Door, NEW, OLD, Run, WAYS, gone};
use super::{flows_edit_apply_ask as edits, flows_export_tables as tables, flows_import as import};
use crate::common::*;
use datarig_core::driver::{DbError, DbEvent, ServerMessage};
use datarig_core::edit::TableRef;
use datarig_core::transport::{BoxedStream, DialError, Dialer};
use datarig_ssh::tunnel::Loss;
use datarig_tui::app::import::{Focus as ImportFocus, Step};
use datarig_tui::app::overlay::OverlayKind;
use datarig_tui::app::tabs::{SessionState, TabId, TabKind};
use datarig_tui::app::tunnel::{OpenTunnel, TunnelFailure, TunnelRequest, Tunnels};
use datarig_tui::app::{AppEvent, EventTarget, NodeState};
use datarig_tui::widgets::editor::Editor;
use futures::future::BoxFuture;
use ratatui::crossterm::event::KeyCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A tunnel that opens, leads nowhere, and counts how often it was closed.
#[derive(Default)]
struct Hop(AtomicUsize);

/// The tunnels that were opened, in order.
#[derive(Default)]
struct Hops(Mutex<Vec<Arc<Hop>>>);

impl Dialer for Hop {
    fn dial(&self, _: &str, _: u16) -> BoxFuture<'static, Result<BoxedStream, DialError>> {
        Box::pin(async { Err(DialError::NotOpen) })
    }
}

impl OpenTunnel for Hop {
    fn is_open(&self) -> bool {
        true
    }

    fn lost(&self) -> BoxFuture<'static, Loss> {
        Box::pin(futures::future::pending())
    }

    fn close(&self) -> BoxFuture<'static, ()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

impl Tunnels for Hops {
    fn open(&self, _: TunnelRequest) -> BoxFuture<'static, Result<Arc<dyn OpenTunnel>, TunnelFailure>> {
        let hop = Arc::new(Hop::default());
        self.0.lock().unwrap().push(hop.clone());
        Box::pin(async move { Ok(hop as Arc<dyn OpenTunnel>) })
    }
}

/// The file with `one` by a connection string and, instead of `far`, `two` with a password of its own.
fn file(text: &str, tunnel: bool) -> String {
    let fields = "host = \"db\"\nuser = \"u\"\ndatabase = \"d\"\n";
    let hop = if tunnel { "tunnel = \"hop\"\n" } else { "" };
    let text = text.replacen(fields, &format!("dsn = \"host=db user=u password={OLD}\"\n{hop}"), 1);
    let text = text.replacen("name = \"far\"", "name = \"two\"", 1);
    let text = text.replacen(fields, "dsn = \"host=other user=u password=zzTWO\"\n", 1);
    text.replacen("tunnel = \"hop\"\npassword_source = \"prompt\"\n", "", 1)
}

impl Run {
    /// `name` is connected.
    async fn join(&mut self, name: &str) {
        let before = self.logins();
        self.h.explore(name);
        self.h.key(KeyCode::Enter);
        for _ in 0..200 {
            self.settle().await;
            if self.logins() > before {
                break;
            }
        }
        assert_eq!(self.logins(), before + 1, "{}", self.h.screen(200, 45));
        self.h.meta_db(name, DbEvent::Connected);
        self.h.meta_db(name, DbEvent::Schemas(Ok(vec!["shop".into()])));
        self.settle().await;
        let id = self.h.app.profiles.iter().find(|p| p.name == name).unwrap().id;
        assert_eq!(self.h.app.conns.state(id), NodeState::Connected, "{}", self.h.screen(200, 45));
    }

    /// Every session that was asked for and has not answered yet says `ev`.
    async fn new_ones(&mut self, ev: impl Fn() -> DbEvent) {
        let one = self.one();
        if self.h.app.conns.get(one).is_some_and(|c| c.meta.is_some()) && !self.h.app.conns.is_connected(one) {
            self.h.meta_db("one", ev());
        }
        let opening =
            |t: &&datarig_tui::app::tabs::Tab| t.exec.session.is_some() && t.exec.state == SessionState::Opening;
        let tabs: Vec<TabId> = self.h.app.tabs.iter().filter(opening).map(|t| t.id).collect();
        for t in tabs {
            self.tab_says(t, ev());
        }
        self.settle().await;
    }

    fn import_says(&mut self, ev: DbEvent) {
        let (target, generation) = self.h.app.import().unwrap().session_now();
        self.h.app.on_app_event(AppEvent::Db { target, generation, ev });
    }

    /// The server closes every session of `one`: the explorer's is the first that says so.
    async fn lose_all(&mut self) {
        let lost = || DbEvent::Lost { error: gone() };
        self.h.meta_db("one", lost());
        let one = self.one();
        let of_one = |t: &&datarig_tui::app::tabs::Tab| t.profile == Some(one);
        let tabs: Vec<TabId> = self.h.app.tabs.iter().filter(of_one).map(|t| t.id).collect();
        for t in tabs {
            self.tab_says(t, lost());
            if let Some(generation) = self.h.app.monitor_of(t).map(|m| m.generation) {
                self.h.app.on_app_event(AppEvent::Db { target: EventTarget::Monitor(t), generation, ev: lost() });
            }
        }
        if self.h.app.import().is_some() {
            self.import_says(lost());
        }
        if self.h.app.tables_export().is_some() {
            tables::job_db(&mut self.h, lost());
        }
        self.settle().await;
    }

    async fn until(&mut self, what: &str, done: impl Fn(&Harness) -> bool) {
        for _ in 0..200 {
            if done(&self.h) {
                return;
            }
            self.settle().await;
        }
        panic!("waited for {what}:\n{}", self.h.screen(200, 45));
    }
}

/// What was open as the server closed the sessions.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Open {
    /// The import's window, its table not read yet.
    ImportReads,
    /// The import's window, whose table could not be read: `Enter` tries again.
    ImportTriesAgain,
    ImportRuns,
    ExportOfAResult,
    ExportOfTables,
    Monitor,
    Test,
    /// The explorer reads a schema.
    Load,
    /// An Apply waits for its yes.
    Apply,
}

/// To where `open` is open, beside a console whose session is there.
async fn set_up(open: Open, tag: &str) -> Run {
    let mut r = Run::quick(tag, |text| file(text, false)).await;
    r.join("one").await;
    let tab = r.console().await;
    let one = r.one();
    let users = || TableRef { schema: "shop".into(), name: "users".into() };
    match open {
        Open::ImportReads => r.h.app.open_import(one, None, users()),
        Open::ImportTriesAgain | Open::ImportRuns => {
            r.h.app.open_import(one, None, users());
            let csv = r.dir.join("users.csv");
            std::fs::write(&csv, "id,email,name,nickname\n1,a@x,Ann,\n").unwrap();
            r.settle().await;
            if open == Open::ImportTriesAgain {
                r.import_says(DbEvent::ConnectFailed { error: gone(), auth: false });
                r.h.type_text(&csv.display().to_string());
            } else {
                let (EventTarget::Import(id), _) = r.h.app.import().unwrap().session_now() else { unreachable!() };
                let facts = import::facts(import::table());
                r.import_says(DbEvent::ImportPrepared { id, result: Ok(Box::new(facts)) });
                r.h.type_text(&csv.display().to_string());
                r.h.key(KeyCode::Enter);
                r.until("the columns", |h| h.app.import().unwrap().step == Step::Columns).await;
                for _ in 0..2 {
                    if r.h.app.import().unwrap().focus != ImportFocus::Button(0) {
                        r.h.key(KeyCode::Tab);
                    }
                }
                r.h.key(KeyCode::Enter);
                r.until("the check", |h| h.app.import().unwrap().checked().is_some()).await;
                r.h.keys("y");
                let step = r.h.app.import().unwrap().step;
                assert_eq!(step, Step::Run, "{}", r.h.screen(200, 45));
            }
        }
        Open::ExportOfAResult => {
            let id = r.h.app.tab().exec.query_id;
            let columns = Some(tables::columns());
            r.tab_says(
                tab,
                DbEvent::Page { id, columns, rows: tables::rows(0, 9), more: true, elapsed: Duration::ZERO },
            );
            let path = r.dir.join("all.csv").display().to_string();
            r.h.command(&format!("export all {path}"));
            r.settle().await;
            assert!(r.h.app.exporting(tab), "{}", r.h.screen(200, 45));
        }
        Open::ExportOfTables => {
            let mut request = tables::request(&r.h, &r.dir, &["users", "orders"]);
            request.confirmed = true;
            assert!(r.h.app.start_tables_export(request).is_ok());
        }
        Open::Monitor => {
            r.h.command("monitor");
            r.settle().await;
            r.h.monitor_db(DbEvent::Connected);
        }
        Open::Test => {
            r.h.explore("one");
            r.h.command("conn.test");
        }
        Open::Load => {
            r.h.explore("one");
            r.h.command("explorer.refresh");
        }
        Open::Apply => {
            r.h.meta_db("one", DbEvent::Catalog(Ok(catalog())));
            r.h.meta_db("one", DbEvent::Keys(Ok(shop_keys())));
            let id = r.h.app.tab().exec.query_id;
            r.tab_says(tab, DbEvent::Failed { id, error: gone(), cancelled: false });
            edits::answer(&mut r.h);
            r.h.keys("le");
            edits::structure(&mut r.h, edits::named());
            r.h.key(KeyCode::Esc);
            edits::type_cell(&mut r.h, "z@x");
            r.h.keys(" da");
            let screen = r.h.screen(200, 45);
            assert!(screen.contains("Apply changes: shop.users"), "{screen}");
        }
    }
    r.settle().await;
    r
}

/// Each [`Open`], as the server closes all sessions, or all but its own: with another password in the file,
/// neither its own keys nor another way sends the old one, also not with an edit that is not applied.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_open_as_the_sessions_went_sends_no_old_password() {
    let open = [
        Open::ImportReads,
        Open::ImportTriesAgain,
        Open::ImportRuns,
        Open::ExportOfAResult,
        Open::ExportOfTables,
        Open::Monitor,
        Open::Test,
        Open::Load,
        Open::Apply,
    ];
    let mut wrong = Vec::new();
    for open in open {
        for all in [true, false] {
            for (n, key) in [KeyCode::Enter, KeyCode::Char('y'), KeyCode::Char('r')].into_iter().enumerate() {
                let what = format!("{open:?}, all: {all}, {key:?}");
                let mut r = set_up(open, &format!("open-{open:?}{all}{n}")).await;
                match all {
                    true => r.lose_all().await,
                    false => {
                        r.h.meta_db("one", DbEvent::Lost { error: gone() });
                        // The console's own too, where it is not what works: nothing but the window or the job is left.
                        if !matches!(open, Open::ExportOfAResult | Open::Apply) {
                            let console = r.h.app.tabs.iter().find(|t| t.exec.session.is_some()).unwrap().id;
                            r.tab_says(console, DbEvent::Lost { error: gone() });
                        }
                    }
                }
                r.edit(OLD, NEW);
                let before = r.old_logins();
                r.h.key(key);
                r.settle().await;
                let by_key = r.old_logins() - before;
                r.escape().await;
                // A run in a console of its own, twice, and a test.
                let one = r.one();
                r.h.app.tabs.open(TabKind::Console, Some(one), Editor::new("select 2"));
                r.run_here().await;
                r.escape().await;
                r.run_here().await;
                r.escape().await;
                r.h.explore("one");
                r.h.command("conn.test");
                r.settle().await;
                let old = r.old_logins() - before;
                if by_key > 0 || old > 0 {
                    wrong.push(format!("{what}: {by_key} by its key, {old} in all"));
                }
                r.no_password(&what);
            }
        }
    }
    assert!(wrong.is_empty(), "{} send the old password:\n{}", wrong.len(), wrong.join("\n"));
}

/// A run after a loss is refused, as the file has another password: it is not said that it reconnected.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_run_does_not_say_that_it_reconnected() {
    for changed in [false, true] {
        let mut r = Run::quick(&format!("said{changed}"), |text| file(text, false)).await;
        r.join("one").await;
        let tab = r.console().await;
        r.lose_all().await;
        if changed {
            r.edit(OLD, NEW);
        }
        r.run_here().await;
        if !changed {
            r.tab_says(tab, DbEvent::Connected);
        }
        let screen = r.h.screen(200, 45);
        assert_eq!(screen.contains("Reconnected"), !changed, "{screen}");
        assert_eq!(screen.contains("another password for it now"), changed, "{screen}");
    }
}

/// What there is in this window that a user would not want to lose, as the file gets another password.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mine {
    Nothing,
    /// A statement that was typed.
    Text,
    /// A cell that was edited, not applied.
    Edit,
    /// A change of another connection, not saved.
    Other,
    /// A setting that could not be saved.
    #[cfg(unix)]
    Setting,
    /// A change of the connection itself, not saved.
    Own,
}

/// Where the connection stands as the file gets another password.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stands {
    NotOpen,
    /// It is open, and a further session opens.
    Open,
    AllLost,
    /// The explorer's session is gone, and a tab's is there.
    TabThere,
    /// The server refused the login.
    Refused,
}

impl Run {
    fn edited(&self) -> bool {
        let batch = |t: &datarig_tui::app::tabs::Tab| match &t.results {
            datarig_tui::app::Results::Rows(rs) => !rs.edit.batch.is_empty(),
            _ => false,
        };
        self.h.app.tabs.iter().any(batch)
    }

    async fn confirm(&mut self) {
        if self.h.overlay_kind() == Some(OverlayKind::Confirm) {
            self.read();
            self.h.keys("y");
            self.settle().await;
        }
    }

    async fn enter_one(&mut self) {
        self.h.explore("one");
        self.h.key(KeyCode::Enter);
        self.settle().await;
    }
}

/// Another password in the file, whatever is open and unsaved here: the user does what the message says, and nothing
/// else. That leads to the new password, and what was typed, edited or changed is still there. A change of the
/// connection itself is the exception, as the password may be for the server that the file has: a restart is needed.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_message_says_leads_to_the_new_password() {
    let mines = [
        Mine::Nothing,
        Mine::Text,
        Mine::Edit,
        Mine::Other,
        #[cfg(unix)]
        Mine::Setting,
        Mine::Own,
    ];
    let mut wrong = Vec::new();
    for stored in [false, true] {
        for mine in mines {
            for stands in [Stands::NotOpen, Stands::Open, Stands::AllLost, Stands::TabThere, Stands::Refused] {
                let what = format!("stored: {stored}, {mine:?}, {stands:?}");
                let tag = format!("advice-{stored}{mine:?}{stands:?}");
                let with = |text: &str| {
                    if stored {
                        file(text, false).replacen(&format!(" password={OLD}"), "", 1)
                    } else {
                        file(text, false)
                    }
                };
                let mut r = Run::quick(&tag, with).await;
                let account = r.one().account();
                if stored {
                    r.h.app.secrets.remember(&account, OLD);
                }
                r.join("one").await;
                let tab = r.console().await;
                let id = r.h.app.tab().exec.query_id;
                if mine == Mine::Edit {
                    r.h.meta_db("one", DbEvent::Catalog(Ok(catalog())));
                    r.h.meta_db("one", DbEvent::Keys(Ok(shop_keys())));
                    r.tab_says(tab, DbEvent::Failed { id, error: gone(), cancelled: false });
                    edits::answer(&mut r.h);
                    r.h.keys("le");
                    edits::structure(&mut r.h, edits::named());
                    r.h.key(KeyCode::Esc);
                    edits::type_cell(&mut r.h, "z@x");
                    assert!(r.edited(), "{what}: {}", r.h.screen(200, 45));
                } else {
                    r.tab_says(tab, DbEvent::Failed { id, error: gone(), cancelled: false });
                }
                match stands {
                    Stands::Open => {}
                    Stands::TabThere => r.h.meta_db("one", DbEvent::Lost { error: gone() }),
                    _ => r.lose_all().await,
                }
                match stands {
                    Stands::NotOpen => {
                        r.h.explore("one");
                        r.h.command("conn.disconnect");
                        r.confirm().await;
                    }
                    Stands::Refused => {
                        r.enter_one().await;
                        let error = DbError::Server(ServerMessage::from("password authentication failed".to_string()));
                        r.h.meta_db("one", DbEvent::ConnectFailed { error, auth: true });
                        r.escape().await;
                    }
                    _ => {}
                }
                let at = |r: &Run, name: &str| r.h.app.profiles.iter().position(|p| p.name == name).unwrap();
                match mine {
                    Mine::Text => r.h.app.tabs.get_mut(tab).unwrap().editor = Editor::new("select 'typed'"),
                    Mine::Other => {
                        let i = at(&r, "two");
                        r.h.app.profiles[i].statement_cache = !r.h.app.profiles[i].statement_cache;
                    }
                    Mine::Own => {
                        let i = at(&r, "one");
                        r.h.app.profiles[i].statement_cache = !r.h.app.profiles[i].statement_cache;
                    }
                    #[cfg(unix)]
                    Mine::Setting => {
                        use std::os::unix::fs::PermissionsExt;
                        let mode = |m| std::fs::set_permissions(&r.dir, std::fs::Permissions::from_mode(m)).unwrap();
                        mode(0o500);
                        r.h.command("set theme=nord");
                        mode(0o700);
                    }
                    _ => {}
                }
                match stored {
                    true => r.edit("host=db user=u", &format!("host=db user=u password={NEW}")),
                    false => r.edit(OLD, NEW),
                }
                let new = |r: &Run| r.h.driver.logins.lock().unwrap().iter().filter(|l| l.contains(NEW)).count();
                let mut restarted = false;
                if stands == Stands::Open {
                    let one = r.one();
                    r.h.app.tabs.open(TabKind::Console, Some(one), Editor::new("select 2"));
                    r.run_here().await;
                } else {
                    r.enter_one().await;
                }
                let mut steps = Vec::new();
                while new(&r) == 0 && steps.len() < 5 {
                    let said: Vec<String> =
                        r.h.app.notices.iter().map(|n| n.render(&r.h.app.i18n).to_string()).collect();
                    let screen = r.h.screen(320, 45);
                    let says = |w: &str| screen.contains(w) || said.iter().any(|s| s.contains(w));
                    if r.asked() && screen.contains("password: ") {
                        steps.push("y");
                        r.confirm().await;
                    } else if says("Disconnect it if it is still in use, then connect")
                        || says("disconnect and connect again")
                    {
                        steps.push("disconnect, connect");
                        r.escape().await;
                        r.h.explore("one");
                        r.h.command("conn.disconnect");
                        r.confirm().await;
                        r.enter_one().await;
                    } else if says("Type the new one when the server refuses it, or restart datarig") {
                        steps.push("restart");
                        restarted = true;
                        r.again().await;
                        r.enter_one().await;
                    } else {
                        steps.push("no advice");
                        break;
                    }
                }
                let kept = restarted
                    || match mine {
                        Mine::Nothing | Mine::Own => true,
                        Mine::Text => r.h.app.tabs.get(tab).unwrap().editor.text() == "select 'typed'",
                        Mine::Edit => r.edited(),
                        Mine::Other => !r.h.app.profiles[at(&r, "two")].statement_cache,
                        #[cfg(unix)]
                        Mine::Setting => r.h.app.theme_name == "nord",
                    };
                if new(&r) == 0 || !kept || restarted != (mine == Mine::Own) {
                    wrong.push(format!("{what}: {steps:?}, kept: {kept}, new: {}", new(&r)));
                }
                r.no_password(&what);
            }
        }
    }
    assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
}

/// Beside a tab that still has its session there can be no question, with a change of this window that is not saved
/// neither: it is said to disconnect. After that it asks, and takes the new password.
#[tokio::test(flavor = "multi_thread")]
async fn beside_a_tab_that_is_there_it_says_to_disconnect_first() {
    for unsaved in [false, true] {
        let mut r = Run::quick(&format!("first{unsaved}"), |text| file(text, false)).await;
        r.join("one").await;
        let tab = r.console().await;
        let id = r.h.app.tabs.get(tab).unwrap().exec.query_id;
        r.tab_says(tab, DbEvent::Failed { id, error: gone(), cancelled: false });
        r.h.meta_db("one", DbEvent::Lost { error: gone() });
        r.edit(OLD, NEW);
        if unsaved {
            r.h.app.profiles[1].database = "not saved".into();
        }
        let before = r.logins();
        for turn in 0..2 {
            r.h.explore("one");
            r.h.key(KeyCode::Enter);
            r.settle().await;
            let screen = r.h.screen(320, 45);
            assert!(screen.contains("Disconnect it if it is still in use, then connect"), "{turn}: {screen}");
            assert!(r.h.overlay_kind().is_none() && r.has_session(tab) && r.logins() == before, "{turn}: {screen}");
        }
        r.h.explore("one");
        r.h.command("conn.disconnect");
        r.settle().await;
        assert!(!r.has_session(tab), "{}", r.h.screen(200, 45));
        r.h.explore("one");
        r.h.key(KeyCode::Enter);
        r.settle().await;
        assert_eq!((r.h.overlay_kind(), r.logins()), (Some(OverlayKind::Confirm), before));
        r.read();
        r.h.keys("y");
        r.settle().await;
        let sent = r.h.driver.logins.lock().unwrap()[before..].to_vec();
        assert!(!sent.is_empty() && sent.iter().all(|l| l.contains(NEW)), "{sent:?}");
        r.no_password("after y");
    }
}

/// How the server answers the sessions that are asked for after the loss.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Answer {
    Lets,
    Fails,
    /// It refuses the login, and the user types a password in the prompt.
    AsksAgain,
    /// The user stops waiting.
    Cancelled,
}

/// The explorer's session and one tab's are gone; two tabs have theirs, one with a transaction open, and so has another
/// connection. Whatever the user does and the server says, twice: those stay. With the file as it was the explorer comes
/// back; with another password in it the old one is not sent.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_closes_a_session_that_is_there() {
    let ways: Vec<Door> = WAYS.into_iter().filter(|(way, _)| *way != "a reconnect").collect();
    let mut wrong = Vec::new();
    for tunnel in [false, true] {
        for changed in [false, true] {
            for answer in [Answer::Lets, Answer::Fails, Answer::AsksAgain, Answer::Cancelled] {
                for (n, (way, go)) in ways.iter().enumerate() {
                    let what = format!("tunnel: {tunnel}, changed: {changed}, {answer:?}, {way}");
                    let tag = format!("mixed-{tunnel}{changed}{answer:?}{n}");
                    let mut r = Run::quick(&tag, |text| file(text, tunnel)).await;
                    let hops = Arc::new(Hops::default());
                    r.h.app.set_tunnels(hops.clone());
                    r.join("two").await;
                    r.join("one").await;
                    let (idle, busy, lost) = (r.console().await, r.console().await, r.console().await);
                    r.tab_says(busy, DbEvent::TxOpen(true));
                    let lost_says = || DbEvent::Lost { error: gone() };
                    r.tab_says(lost, lost_says());
                    r.h.meta_db("one", lost_says());
                    r.settle().await;
                    // In the order they were opened: two's, one's, and the three consoles.
                    let there = [0, 2, 3];
                    let at = r.h.app.tabs.iter().position(|t| t.id == lost).unwrap();
                    if changed {
                        r.edit(OLD, NEW);
                    }
                    let before = r.old_logins();
                    for turn in 0..2 {
                        r.h.app.tabs.activate(at);
                        r.h.explore("one");
                        go(&mut r.h);
                        r.settle().await;
                        match answer {
                            Answer::Lets => r.new_ones(|| DbEvent::Connected).await,
                            Answer::Fails => r.new_ones(|| DbEvent::ConnectFailed { error: gone(), auth: false }).await,
                            Answer::Cancelled => {
                                r.h.app.cancel();
                                r.settle().await;
                            }
                            Answer::AsksAgain => {
                                let error = || {
                                    DbError::Server(ServerMessage::from("password authentication failed".to_string()))
                                };
                                r.new_ones(|| DbEvent::ConnectFailed { error: error(), auth: true }).await;
                                if r.h.overlay_kind() == Some(OverlayKind::Password) {
                                    r.read();
                                    r.h.type_text("typed");
                                    r.h.key(KeyCode::Enter);
                                    r.settle().await;
                                }
                            }
                        }
                        r.escape().await;
                        let closed: Vec<usize> = there.into_iter().filter(|i| r.h.session_closed(*i)).collect();
                        if !closed.is_empty() || !r.has_session(idle) || !r.has_session(busy) {
                            wrong.push(format!("{what}, turn {turn}: closed {closed:?}"));
                            break;
                        }
                        // A test has a tunnel of its own, which goes with it.
                        if tunnel && hops.0.lock().unwrap()[0].0.load(Ordering::SeqCst) > 0 {
                            wrong.push(format!("{what}, turn {turn}: the tunnel under them is closed"));
                            break;
                        }
                        if changed && r.old_logins() > before {
                            wrong.push(format!("{what}, turn {turn}: the old password"));
                            break;
                        }
                    }
                    if !changed && answer == Answer::Lets && *way == "Enter in the explorer" {
                        assert!(r.h.app.conns.is_connected(r.one()), "{what}: {}", r.h.screen(200, 45));
                        assert!(r.old_logins() > before, "{what}");
                    }
                    // Then the user's own disconnect: it asks about the transaction, and leaves nothing.
                    r.h.explore("one");
                    r.h.command("conn.disconnect");
                    if r.has_session(busy) {
                        assert_eq!(r.h.overlay_kind(), Some(OverlayKind::Confirm), "{what}");
                        r.read();
                        r.h.keys("y");
                    }
                    r.settle().await;
                    let tunnel_left = tunnel && hops.0.lock().unwrap()[0].0.load(Ordering::SeqCst) == 0;
                    if r.has_session(idle) || r.has_session(busy) || tunnel_left {
                        wrong.push(format!("{what}, then a disconnect: something is left"));
                    }
                    r.no_password(&what);
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} cells:\n{}", wrong.len(), wrong.join("\n"));
}
