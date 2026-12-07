//! The threads that parse and classify PostgreSQL text: long-lived, each with the classifier's
//! [`STACK`] and named [`THREAD`], kept and reused for every job.
//!
//! libpg_query sets itself up once on each thread that parses, and that setup takes a pthread key
//! of the process that it never gives back. A process has a fixed number of keys (512 on macOS,
//! about 1024 on Linux), so a new thread for each reading ran a long session out of them: a
//! library that needed its first key late then failed, and some crash. Here the keys are as many
//! as the most jobs that ever ran at once: a job takes an idle thread, or starts one when every
//! thread is busy, so a caller never waits behind another caller's job.
//!
//! A job that panics reads as not done (`None`), and its thread ends instead of taking another
//! job. A job that runs on one of these threads runs in place (a reading that reads another text
//! does not wait for a thread of its own). The per-reading caps of the classifier
//! ([`super::QUERY_TEXTS`]) start at zero for each job.

use super::{QUERY_TEXTS, STACK, THREAD};
use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Sender, channel, sync_channel};
use std::sync::{Arc, Mutex};

/// A job, with its answer sent back to whoever waits for it.
type Job = Box<dyn FnOnce() + Send>;

/// The threads waiting for a job. The lock is held only to take or give back one.
static IDLE: Mutex<Vec<Sender<Job>>> = Mutex::new(Vec::new());

thread_local! {
    /// This thread is one of the workers.
    static ON_WORKER: Cell<bool> = const { Cell::new(false) };
}

/// `job` on a worker; `None` when it panicked or no thread could start (the caller treats it as
/// a text it could not read). The caller waits for it, as for a thread of its own. Only this
/// shell is compiled for each kind of job; the work is in [`run_job`], compiled once.
pub(crate) fn run<R: Send + 'static>(job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let slot = Arc::new(Mutex::new(None));
    let out = Arc::clone(&slot);
    let job: Job = Box::new(move || {
        let r = job();
        *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
    });
    if !run_job(job) {
        return None;
    }
    slot.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// [`run`]'s work: `job` in place on a worker, or on an idle or new worker; whether it ran to
/// its end (it did not panic, and a thread could start).
fn run_job(job: Job) -> bool {
    if ON_WORKER.with(Cell::get) {
        return catch_unwind(AssertUnwindSafe(job)).is_ok();
    }
    let (answer, answered) = sync_channel(1);
    let job: Job = Box::new(move || {
        let _ = answer.send(catch_unwind(AssertUnwindSafe(job)).is_ok());
    });
    let Some(worker) = idle().or_else(start) else { return false };
    if worker.send(job).is_err() {
        return false;
    }
    let done = answered.recv().unwrap_or(false);
    // A thread whose job panicked ends: it gets no more jobs.
    if done {
        IDLE.lock().unwrap_or_else(|e| e.into_inner()).push(worker);
    }
    done
}

/// An idle worker, when there is one.
fn idle() -> Option<Sender<Job>> {
    IDLE.lock().unwrap_or_else(|e| e.into_inner()).pop()
}

/// A new worker; `None` when the thread cannot start. It runs jobs until its sender is dropped.
fn start() -> Option<Sender<Job>> {
    let (jobs, inbox) = channel::<Job>();
    let thread = std::thread::Builder::new().name(THREAD.to_string()).stack_size(STACK);
    thread
        .spawn(move || {
            ON_WORKER.with(|w| w.set(true));
            for job in inbox {
                QUERY_TEXTS.with(|q| q.set((0, 0)));
                job();
            }
        })
        .ok()?;
    Some(jobs)
}

#[cfg(test)]
mod tests;
