//! Waiting for a file another connection locks. The library's own wait (`sqlite3_busy_timeout`)
//! cannot be stopped: a `COMMIT` that waits for a reader goes on waiting after a cancel, and
//! after the app dropped the session, and commits once the reader is gone. This one waits in the
//! same steps and as long, and gives up as soon as it is asked to stop: the commit is then
//! refused as for any lock, with the transaction open.
//!
//! The handler has no state of its own (`rusqlite` takes a plain function), so the session's
//! thread keeps it: one thread, one connection. A `PRAGMA busy_timeout` of the user's puts the
//! library's wait back for the rest of the session ([`library`]), as only that one says its time.

use rusqlite::Connection;
use std::cell::RefCell;
use std::time::Duration;

/// Asked before each step of a wait.
type Stop = Box<dyn Fn() -> bool>;

struct Wait {
    total: Duration,
    waited: Duration,
    stop: Stop,
}

thread_local! {
    /// The wait of this thread's session; `None` while the library's is used.
    static WAIT: RefCell<Option<Wait>> = const { RefCell::new(None) };
}

/// The library's steps in milliseconds (`sqliteDefaultBusyCallback`); the last one repeats.
const STEPS: [u64; 12] = [1, 2, 5, 10, 15, 20, 25, 25, 25, 50, 50, 100];

/// The next step after `waited` of `total`, the `tries`th of this lock; `None`: over.
fn step(tries: usize, waited: Duration, total: Duration) -> Option<Duration> {
    let step = Duration::from_millis(STEPS[tries.min(STEPS.len() - 1)]);
    Some(step.min(total.saturating_sub(waited))).filter(|s| !s.is_zero())
}

fn look(tries: i32) -> bool {
    let next = WAIT.with_borrow_mut(|w| {
        let w = w.as_mut()?;
        if tries <= 0 {
            w.waited = Duration::ZERO;
        }
        if (w.stop)() {
            return None;
        }
        let next = step(usize::try_from(tries).unwrap_or(0), w.waited, w.total)?;
        w.waited += next;
        Some(next)
    });
    let Some(next) = next else { return false };
    std::thread::sleep(next);
    // Asked while it slept: not tried once more, which could commit.
    !WAIT.with_borrow(|w| w.as_ref().is_none_or(|w| (w.stop)()))
}

/// `conn`, this thread's, waits `total` for a lock from now on, until `stop`.
pub(crate) fn install(conn: &mut Connection, total: Duration, stop: Stop) -> rusqlite::Result<()> {
    WAIT.set(Some(Wait { total, waited: Duration::ZERO, stop }));
    conn.busy_handler(Some(look))
}

/// The library's wait back, as long as ours.
pub(crate) fn library(conn: &Connection) -> rusqlite::Result<()> {
    match WAIT.take() {
        Some(w) => conn.busy_timeout(w.total),
        None => Ok(()),
    }
}

/// How long `conn` waits.
pub(crate) fn total(conn: &Connection) -> rusqlite::Result<Duration> {
    match WAIT.with_borrow(|w| w.as_ref().map(|w| w.total)) {
        Some(total) => Ok(total),
        None => {
            let ms: i64 = conn.pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
            Ok(Duration::from_millis(u64::try_from(ms).unwrap_or(0)))
        }
    }
}

/// `conn` waits `total` from now on.
pub(crate) fn set(conn: &Connection, total: Duration) -> rusqlite::Result<()> {
    let own = WAIT.with_borrow_mut(|w| w.as_mut().map(|w| w.total = total).is_some());
    if own { Ok(()) } else { conn.busy_timeout(total) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole wait is the time given, in the library's steps, the last one cut.
    #[test]
    fn it_waits_as_long_as_the_library_does() {
        for total in [0, 1, 40, 250, 1_000, 5_000].map(Duration::from_millis) {
            let (mut waited, mut tries) = (Duration::ZERO, 0);
            while let Some(s) = step(tries, waited, total) {
                assert!(s <= Duration::from_millis(100));
                waited += s;
                tries += 1;
            }
            assert_eq!(waited, total);
            assert!(tries < 80, "{tries} looks in {total:?}");
        }
    }
}
