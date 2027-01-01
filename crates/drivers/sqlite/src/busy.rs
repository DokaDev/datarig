//! Waiting for a file another connection locks. The library's own wait (`sqlite3_busy_timeout`)
//! cannot be stopped: a `COMMIT` that waits for a reader goes on waiting after a cancel, and
//! after the app dropped the session, and commits once the reader is gone. This one waits in the
//! same steps and as long, and gives up as soon as it is asked to stop: the commit is then
//! refused as for any lock, with the transaction open.
//!
//! The handler has no state of its own (`rusqlite` takes a plain function), so the session's
//! thread keeps it: one thread, one connection.
//!
//! **`PRAGMA busy_timeout`.** In the library it would put the library's wait in the place of this
//! one, for good, as soon as it is compiled (an `EXPLAIN` of it too), and read alone it would say 0,
//! the library's own time. So the library never gets to it: it asks the authorizer first, in
//! whatever form and place the pragma is written, and that takes the user's time for this wait
//! ([`authorize`]) and has the library pass over it. [`prepare`] gives the row it answers with.
//! The table `pragma_busy_timeout`, which can only read, is refused: it would say 0.

use rusqlite::hooks::{AuthAction, Authorization};
use rusqlite::{Connection, Statement};
use std::cell::{Cell, RefCell};
use std::time::Duration;

/// Asked before each step of a wait.
type Stop = Box<dyn Fn() -> bool>;

struct Wait {
    total: Duration,
    waited: Duration,
    stop: Stop,
}

thread_local! {
    /// The wait of this thread's session; `None` before it is installed.
    static WAIT: RefCell<Option<Wait>> = const { RefCell::new(None) };
    /// The statement being compiled is a `PRAGMA busy_timeout`.
    static ASKED: Cell<bool> = const { Cell::new(false) };
    /// It reads the table that is refused.
    static REFUSED: Cell<bool> = const { Cell::new(false) };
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

/// What an error says of a statement that was refused as it reads the table `pragma_busy_timeout`.
pub(crate) const TABLE: &str = "pragma_busy_timeout";

/// What the library may do with `action` as far as the wait goes; `None`: it is not about it, or this
/// wait is not installed.
pub(crate) fn authorize(action: &AuthAction<'_>) -> Option<Authorization> {
    WAIT.with_borrow_mut(|w| {
        let w = w.as_mut()?;
        match action {
            AuthAction::Pragma { pragma_name, pragma_value } if pragma_name.eq_ignore_ascii_case("busy_timeout") => {
                if let Some(time) = pragma_value.and_then(time) {
                    w.total = time;
                }
                ASKED.set(true);
                Some(Authorization::Ignore)
            }
            AuthAction::Read { table_name, .. } if table_name.eq_ignore_ascii_case("pragma_busy_timeout") => {
                REFUSED.set(true);
                Some(Authorization::Deny)
            }
            _ => None,
        }
    })
}

/// The time `PRAGMA busy_timeout = value` sets, `value` read as the library reads it
/// (`sqlite3GetInt32`): below 0 is no wait, and what is no number of 32 bits sets nothing.
fn time(value: &str) -> Option<Duration> {
    let digits = |s: &str, radix| -> String { s.chars().take_while(|c| c.is_digit(radix)).collect() };
    let hex = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X")).map(|h| digits(h, 16));
    if let Some(h) = hex.filter(|h| !h.is_empty()) {
        return i32::from_str_radix(&h, 16).ok().and_then(|ms| u64::try_from(ms).ok()).map(Duration::from_millis);
    }
    let (below, number) = match value.strip_prefix('-') {
        Some(number) => (true, number),
        None => (false, value.strip_prefix('+').unwrap_or(value)),
    };
    let ms: u64 = digits(number, 10).parse().ok()?;
    match below {
        true => (ms <= 1 << 31).then_some(Duration::ZERO),
        false => (ms < 1 << 31).then(|| Duration::from_millis(ms)),
    }
}

/// Statement `sql` of the user's, compiled. A `PRAGMA busy_timeout` answers with the time that is in
/// force, set by it or not; one that does not compile sets nothing.
pub(crate) fn prepare<'c>(conn: &'c Connection, sql: &str) -> rusqlite::Result<Statement<'c>> {
    let before = WAIT.with_borrow(|w| w.as_ref().map(|w| w.total));
    ASKED.set(false);
    REFUSED.set(false);
    let stmt = conn.prepare(sql);
    // The library names the table only when a column of it is read.
    if REFUSED.take() && stmt.is_err() {
        let denied = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_AUTH);
        return Err(rusqlite::Error::SqliteFailure(denied, Some(TABLE.to_string())));
    }
    if !ASKED.take() {
        return stmt;
    }
    match stmt {
        // Its program is shown, not run: it is empty.
        Ok(stmt) if stmt.is_explain() != 0 => Ok(stmt),
        Ok(_) => conn.prepare(&format!("SELECT {} AS timeout", total(conn)?.as_millis())),
        Err(e) => {
            if let Some(before) = before {
                set(conn, before)?;
            }
            Err(e)
        }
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

/// What `f` reads of `conn`, which waits for no lock meanwhile.
pub(crate) fn at_once<T>(conn: &Connection, f: impl FnOnce() -> rusqlite::Result<T>) -> rusqlite::Result<T> {
    let usual = total(conn)?;
    set(conn, Duration::ZERO)?;
    let read = f();
    set(conn, usual)?;
    read
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The number a value of the pragma is, against the library's own reading of it.
    #[test]
    fn a_time_is_read_as_the_library_reads_it() {
        let conn = Connection::open_in_memory().unwrap();
        let decimal = ["0", "7", "0100", "+5", "-5", "2147483647", "2147483648", "-2147483648", "-2147483649"];
        let more = ["99999999999", "99999999999999999999999", "00000000000000000000009", "12abc", "abc", "1.9", "1e3"];
        let hex = ["0x10", "0X1f", "0x", "0xg", "0xffffffff", "0x7fffffff", "0x0000000000001", "0x1ffffffff", "-0x10"];
        for value in decimal.into_iter().chain(more).chain(hex).chain(["", " 5", "-", "+", "--5"]) {
            conn.busy_timeout(Duration::from_millis(3)).unwrap();
            let library: i64 = conn.query_row(&format!("PRAGMA busy_timeout = '{value}'"), [], |r| r.get(0)).unwrap();
            let ours = time(value).unwrap_or(Duration::from_millis(3));
            assert_eq!(ours.as_millis(), u128::try_from(library).unwrap(), "{value:?}");
        }
    }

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
