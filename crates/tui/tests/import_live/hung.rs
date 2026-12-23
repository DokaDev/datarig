//! A line that hangs (#1106): it carries nothing any more, and nobody closes it. The session still ends in time,
//! and closes its connection.

use super::run::{Imports, Proxy, through};
use super::{Conn, SessionRole};
use datarig_core::driver::{CancelFailure, ConnectOptions, DbError, DbEvent, EditFormat, Keep};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

/// An engine's own words.
pub struct Words<'a> {
    pub begin: &'a str,
    /// Gives up behind a lock after a second.
    pub wait_briefly: &'a str,
    /// A statement that takes a minute.
    pub minute: &'a str,
    /// The longest a session that is left takes to close its connection under a statement.
    pub gives_up: Duration,
}

/// A session on a line of its own, with a transaction that holds row 0 of a table.
struct Hung<'a> {
    im: &'a Imports<'a>,
    w: &'a Words<'a>,
    line: Proxy,
    conn: Conn,
    write: String,
}

impl<'a> Hung<'a> {
    async fn new(im: &'a Imports<'a>, w: &'a Words<'a>, table: &str, keep: Option<&Keep>) -> Self {
        println!("{table}");
        im.new_table(table).await;
        let (address, at) = through(&im.server.cfg);
        let line = Proxy::to(address).await;
        let mut opts = ConnectOptions::new(100, SessionRole::Query, &format!("hung-{}", std::process::id()));
        if let Some(keep) = keep {
            opts = opts.kept(keep.kept());
        }
        let mut conn = Conn::open_with(im.server.driver, &at(line.port), SessionRole::Query, opts).await;
        // A session keeps what it prepared for a statement that comes again.
        for _ in 0..8 {
            conn.must("SELECT 1").await;
        }
        conn.must(w.begin).await;
        let write = format!("UPDATE {} SET v = 'mine' WHERE n = 0", im.named(table));
        conn.must(&write).await;
        let hung = Self { im, w, line, conn, write };
        assert!(hung.locked().await);
        hung
    }

    /// Whether another session waits for the row.
    async fn locked(&self) -> bool {
        let mut other = self.im.session().await;
        other.must(self.w.wait_briefly).await;
        other.must(self.w.begin).await;
        let got = other.run(&self.write).await;
        let _ = other.run("ROLLBACK").await;
        got.is_err()
    }

    async fn runs(&mut self) {
        self.conn.begin(self.w.minute);
        tokio::time::sleep(SECOND).await;
    }

    /// The connection is closed within `most`.
    async fn closed(&self, most: Duration) {
        let start = Instant::now();
        while self.line.session_open() {
            assert!(start.elapsed() < most, "the connection is still open");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        println!("  closed after {:?}", start.elapsed());
    }

    /// The row is free within `most`.
    async fn free(&self, most: Duration) {
        let start = Instant::now();
        while self.locked().await {
            assert!(start.elapsed() < most, "the row is still locked");
        }
        println!("  free after {:?}", start.elapsed());
    }
}

/// The app leaves while the line hangs, with a transaction open that does nothing, then with a statement running in
/// it. What the server still has of it ends once the line is back.
pub async fn is_closed(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    for running in [false, true] {
        let mut h = Hung::new(im, w, &format!("{prefix}left_{running}"), None).await;
        if running {
            h.runs().await;
        }
        h.line.hang(true);
        drop(std::mem::replace(&mut h.conn, im.session().await));
        h.closed(if running { w.gives_up } else { 3 * SECOND }).await;
        assert!(h.locked().await, "the server knows nothing of it yet");
        h.line.hang(false);
        h.free(12 * SECOND).await;
    }
}

/// What PostgreSQL's session does more: the cancel of a statement goes on its own connection, and the server does
/// not look whether the client of a running statement is still there.
pub async fn postgres_cancels(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    assert_eq!(im.server.format, EditFormat::Postgres);

    // The whole line hangs: the session gives the statement up, and stops it once the line is back.
    // What it sent meanwhile is lost.
    let mut h = Hung::new(im, w, &format!("{prefix}all"), None).await;
    h.runs().await;
    h.line.loses.store(true, Ordering::SeqCst);
    h.line.hang(true);
    let start = Instant::now();
    h.conn.session.cancel();
    let error = loop {
        match h.conn.next().await {
            DbEvent::Lost { error } => break error,
            DbEvent::CancelUnconfirmed { .. } => panic!("said of a session that goes on"),
            _ => {}
        }
    };
    assert_eq!(error, DbError::CancelNotTaken(CancelFailure::NotAnswered(10 * SECOND)));
    assert!((9 * SECOND..12 * SECOND).contains(&start.elapsed()), "{:?}", start.elapsed());
    h.closed(SECOND).await;
    assert!(h.locked().await, "the server knows nothing of it");
    h.line.hang(false);
    h.free(12 * SECOND).await;
    let tries = h.line.opened();
    tokio::time::sleep(6 * SECOND).await;
    assert_eq!(h.line.opened(), tries, "the server took it: no more of them");

    // Only the session's connection hangs: the server takes the cancel, and its answer never comes.
    let mut h = Hung::new(im, w, &format!("{prefix}old"), None).await;
    h.runs().await;
    h.line.new_ones_pass();
    h.line.hang(true);
    h.conn.session.cancel();
    h.free(3 * SECOND).await;
    drop(std::mem::replace(&mut h.conn, im.session().await));
    h.closed(3 * SECOND).await;
    let tries = h.line.opened();
    tokio::time::sleep(6 * SECOND).await;
    assert_eq!(h.line.opened(), tries, "the server took it");

    // The profile is deleted: nothing is sent for it any more.
    let keep = Keep::default();
    let mut h = Hung::new(im, w, &format!("{prefix}deleted"), Some(&keep)).await;
    h.runs().await;
    h.line.hang(true);
    drop(std::mem::replace(&mut h.conn, im.session().await));
    h.closed(3 * SECOND).await;
    drop(keep);
    let tries = h.line.opened();
    tokio::time::sleep(7 * SECOND).await;
    assert_eq!(h.line.opened(), tries);
    // It would run for its minute.
    let name = format!("datarig-{}-hung-{}", SessionRole::Query.tag(), std::process::id());
    im.sql(&format!("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = '{name}'")).await;
    h.free(3 * SECOND).await;
}

/// A line that carries everything: one cancel is sent, the session goes on after it, and says goodbye at its end.
pub async fn postgres_on_a_good_line(im: &Imports<'_>, w: &Words<'_>, prefix: &str) {
    let mut h = Hung::new(im, w, &format!("{prefix}good"), None).await;
    h.runs().await;
    h.conn.session.cancel();
    loop {
        match h.conn.next().await {
            DbEvent::Failed { cancelled, .. } => break assert!(cancelled),
            DbEvent::Lost { error } => panic!("{error:?}"),
            _ => {}
        }
    }
    h.conn.must("ROLLBACK").await;
    tokio::time::sleep(12 * SECOND).await;
    assert_eq!(h.conn.must("SELECT 1").await, [[Some("1".to_string())]]);
    assert_eq!((h.line.opened(), h.line.open()), (2, 1), "the session and one cancel");

    // It leaves a transaction that does nothing, then a statement that runs.
    for running in [false, true] {
        let mut h = Hung::new(im, w, &format!("{prefix}leaves_{running}"), None).await;
        if running {
            h.runs().await;
        }
        drop(std::mem::replace(&mut h.conn, im.session().await));
        h.closed(SECOND).await;
        assert_eq!(h.line.last(), b"X\0\0\0\x04", "Terminate");
        h.free(3 * SECOND).await;
        tokio::time::sleep(6 * SECOND).await;
        assert_eq!(h.line.opened(), 1 + usize::from(running));
    }
}
