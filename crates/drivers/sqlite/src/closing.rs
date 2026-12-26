//! What the program waits for as it ends: the sessions that may write, each until its connection
//! closed. Closing one rolls back its open transaction, or the write it was stopped in. A process
//! that ends before the library did that leaves the file with a part of it and a journal beside
//! it, which a read-only profile cannot open.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

static WRITERS: Mutex<usize> = Mutex::new(0);
static CLOSED: Condvar = Condvar::new();

/// The commits given up as the app was gone while they waited for the file: the numbers of their
/// `EndTx`, or of the run of a typed `COMMIT`.
static GIVEN_UP: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// Commit `id` is given up, and rolled back as the session closes.
pub(crate) fn give_up(id: u64) {
    GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner).push(id);
}

/// How the sessions ended ([`wait_closed`]).
#[derive(Debug)]
pub struct Closed {
    /// How many have not closed their file yet.
    pub open: usize,
    /// The commits given up as nobody was there to hear of them, by their numbers.
    pub given_up: Vec<u64>,
}

fn writers() -> MutexGuard<'static, usize> {
    WRITERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session that may write, counted until this is dropped: after its connection closed.
pub(crate) struct Writer(());

impl Writer {
    pub(crate) fn new() -> Self {
        *writers() += 1;
        Self(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        *writers() -= 1;
        CLOSED.notify_all();
    }
}

/// Waits until every session of the process that may write has closed its file, for `limit` at
/// most, and says how they ended. The app has dropped them before: one still held never closes.
pub fn wait_closed(limit: Duration) -> Closed {
    let (left, _) = CLOSED.wait_timeout_while(writers(), limit, |n| *n > 0).unwrap_or_else(PoisonError::into_inner);
    let given_up = std::mem::take(&mut *GIVEN_UP.lock().unwrap_or_else(PoisonError::into_inner));
    Closed { open: *left, given_up }
}
