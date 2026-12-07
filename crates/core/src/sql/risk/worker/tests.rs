use super::*;
use std::sync::{Arc, Barrier};
use std::thread::ThreadId;

fn here() -> ThreadId {
    std::thread::current().id()
}

/// Jobs one after another run on the classifier's threads, not the caller's, and reuse them: 50
/// jobs run on far fewer threads than 50. Which thread each takes depends on the other tests
/// running at the same time (each gives its thread back to the same pool), so only the count is
/// checked; there are never more threads than callers at once, which the test threads bound.
#[test]
fn jobs_one_after_another_reuse_a_thread() {
    assert_ne!(run(here).unwrap(), here());
    assert_eq!(run(|| std::thread::current().name().map(str::to_string)).unwrap().as_deref(), Some(THREAD));
    let mut threads: Vec<ThreadId> = Vec::new();
    for _ in 0..50 {
        let t = run(here).unwrap();
        if !threads.contains(&t) {
            threads.push(t);
        }
    }
    assert!(threads.len() < 25, "{} threads for 50 jobs: a new one for each, not reused", threads.len());
}

/// A job that panics reads as not done; its thread ends and the next job still runs.
#[test]
fn a_panicking_job_is_not_done_and_its_thread_ends() {
    let (tx, rx) = std::sync::mpsc::channel();
    let out: Option<()> = run(move || {
        tx.send(here()).unwrap();
        panic!("a test panic on the classifier's thread");
    });
    assert_eq!(out, None);
    let panicked = rx.recv().unwrap();
    for _ in 0..50 {
        assert_ne!(run(here), Some(panicked), "a thread whose job panicked took another");
    }
    assert_eq!(run(|| 2 + 2), Some(4));
}

/// A job that runs another runs it in place: no second thread, no wait for one.
#[test]
fn a_job_inside_a_job_runs_in_place() {
    let (outer, inner) = run(|| (here(), run(here).unwrap())).unwrap();
    assert_eq!(outer, inner);
    assert_eq!(run(|| run(|| -> () { panic!("inner") })).unwrap(), None, "the inner panic is the inner job's");
}

/// Jobs of several callers at once run at once: a caller never waits behind another's job.
#[test]
fn jobs_of_several_callers_run_at_once() {
    let barrier = Arc::new(Barrier::new(2));
    let callers: Vec<_> = (0..2)
        .map(|_| {
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                run(move || {
                    // Each waits until the other job runs too.
                    barrier.wait();
                    here()
                })
            })
        })
        .collect();
    let threads: Vec<_> = callers.into_iter().map(|c| c.join().unwrap().unwrap()).collect();
    assert_ne!(threads[0], threads[1]);
}

/// The classifier's per-reading caps start at zero in every job.
#[test]
fn each_job_starts_with_the_caps_at_zero() {
    for _ in 0..20 {
        let seen = run(|| {
            let seen = QUERY_TEXTS.with(Cell::get);
            QUERY_TEXTS.with(|q| q.set((3, 99)));
            seen
        });
        assert_eq!(seen, Some((0, 0)));
    }
}
