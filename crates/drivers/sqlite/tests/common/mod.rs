//! What the SQLite file tests share: a scratch folder per test under the system's temporary
//! folder (removed when the test ends), files made in it, and sessions of the driver on them.
//! No server and no environment variable: the tests run everywhere.

#![allow(dead_code)]

use datarig_core::driver::{ConnectOptions, DbCommand, DbEvent, Driver, PagingMode, Session, SessionRole, TxRule};
use datarig_core::profile::ConnectionConfig;
use datarig_driver_sqlite::SqliteDriver;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use std::{fs, process};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// A scratch folder, removed with what it holds when dropped.
pub struct Scratch(PathBuf);

impl Scratch {
    /// A new one each time, also for the same `tag`: on Windows one cannot be removed as long as a session
    /// that is about to end has a file in it open.
    pub fn new(tag: &str) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("datarig-sqlite-{}-{n}-{tag}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// A database file `name` made by the library with `sql` run on it.
    pub fn db(&self, name: &str, sql: &str) -> PathBuf {
        let path = self.0.join(name);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(sql).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A SQLite profile of the file at `path`.
pub fn profile(path: &Path) -> ConnectionConfig {
    ConnectionConfig {
        name: "it-sqlite".into(),
        driver: "sqlite".into(),
        path: Some(path.to_str().unwrap().to_string()),
        ..ConnectionConfig::default()
    }
}

/// A session of `role` on `cfg` and its events.
pub fn connect(
    cfg: &ConnectionConfig,
    role: SessionRole,
    opts: ConnectOptions,
) -> (Session, UnboundedReceiver<DbEvent>) {
    let (events, rx) = unbounded_channel();
    let session = SqliteDriver.connect(cfg, role, opts, events);
    (session, rx)
}

/// Options of a query session with pages of `page` rows.
pub fn options(page: usize) -> ConnectOptions {
    ConnectOptions::new(page, SessionRole::Query, "it")
}

/// The next event but the storage classes said of a page's values (`DbEvent::Classes`, right
/// before each page: [`next_any`] reads them too), failing after 10 s.
pub async fn next(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    loop {
        match next_any(rx).await {
            DbEvent::Classes { .. } | DbEvent::FileRead(_) => continue,
            ev => return ev,
        }
    }
}

/// The next event, whatever it is, failing after 10 s.
pub async fn next_any(rx: &mut UnboundedReceiver<DbEvent>) -> DbEvent {
    match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
        Ok(Some(ev)) => ev,
        Ok(None) => panic!("the session's events ended"),
        Err(_) => panic!("no event within 10 s"),
    }
}

/// A query session on `cfg` that connected: the events up to `Connected` are checked.
pub async fn query(cfg: &ConnectionConfig, opts: ConnectOptions) -> (Session, UnboundedReceiver<DbEvent>) {
    let (session, mut rx) = connect(cfg, SessionRole::Query, opts);
    connected(&mut rx).await;
    (session, rx)
}

/// `Server`, `Encryption` and `Connected`, in that order.
pub async fn connected(rx: &mut UnboundedReceiver<DbEvent>) {
    match next(rx).await {
        DbEvent::Server(_) => {}
        other => panic!("not the server's facts first: {other:?}"),
    }
    assert!(matches!(next(rx).await, DbEvent::Encryption(_)));
    assert!(matches!(next(rx).await, DbEvent::Connected));
}

/// Run `statements` as run `id`, its result held (`PagingMode::Hold`).
pub fn execute(session: &Session, id: u64, statements: &[&str]) {
    execute_max(session, id, statements, None);
}

pub fn execute_max(session: &Session, id: u64, statements: &[&str], max_rows: Option<u64>) {
    execute_in(session, id, statements, max_rows, PagingMode::Hold);
}

/// Run `statements` as run `id`, its result paged in `paging`.
pub fn execute_in(session: &Session, id: u64, statements: &[&str], max_rows: Option<u64>, paging: PagingMode) {
    session.send(DbCommand::Execute {
        id,
        statements: statements.iter().map(|s| s.to_string()).collect(),
        paging,
        tx: TxRule::Auto,
        max_rows,
    });
}

/// The events up to and with the one `last` matches.
pub async fn until(rx: &mut UnboundedReceiver<DbEvent>, last: impl Fn(&DbEvent) -> bool) -> Vec<DbEvent> {
    let mut out = Vec::new();
    loop {
        let ev = next(rx).await;
        let done = last(&ev);
        out.push(ev);
        if done {
            return out;
        }
    }
}

/// The run's answer (`Page`, `Done` or `Failed` of `id`) and every event before it.
pub async fn answer(rx: &mut UnboundedReceiver<DbEvent>, id: u64) -> Vec<DbEvent> {
    until(rx, |ev| {
        matches!(ev, DbEvent::Page { id: i, .. } | DbEvent::Done { id: i, .. } | DbEvent::Failed { id: i, .. } if *i == id)
    })
    .await
}

/// A file's bytes, to check nothing changed them.
pub fn bytes(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap()
}
