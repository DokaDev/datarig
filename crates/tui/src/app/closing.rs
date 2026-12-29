//! Files that closed connections still have open. A session on a file closes it on its own thread, and
//! may write to it until then: rows of the `-wal` file go into the database, a transaction is rolled
//! back. So a connection is said to be disconnected, closed or deleted once its files are closed
//! ([`App::say_closed`]), as whoever reads that may move or copy the file. A connection to a server
//! has none, and it is said at once.

use super::*;
use datarig_core::driver::Files;

/// How long nothing is said while a file is being closed. It is over long before that, but for a
/// slow drive or a big transaction.
const MOMENT: Duration = Duration::from_millis(500);

/// What a connection was in as it ended, which its file has to be closed for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inside {
    Nothing,
    /// A transaction: it is rolled back.
    Tx,
    /// A commit on its way.
    Commit,
}

impl Inside {
    pub(super) fn of(tx: bool, commit: bool) -> Self {
        match (commit, tx) {
            (true, _) => Self::Commit,
            (false, true) => Self::Tx,
            (false, false) => Self::Nothing,
        }
    }
}

/// Where it is said that a connection is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SayIn {
    /// The status bar, and for a moment over it.
    Both,
    Status,
    Flash,
}

/// What is said of a connection once its files are closed.
struct Farewell {
    profile: ProfileId,
    say: Notice,
    place: SayIn,
    /// Said instead when it takes longer than [`MOMENT`].
    still: Notice,
    since: Instant,
    told: bool,
}

#[derive(Default)]
pub(super) struct Closings {
    /// The files of connections that ended, until they are closed.
    files: Vec<(ProfileId, Files)>,
    farewells: Vec<Farewell>,
}

impl App {
    /// The sessions of profile `id` were told to close: what they have open is waited for.
    pub(super) fn files_closing(&mut self, id: ProfileId) {
        let Some(c) = self.conns.get_mut(id) else { return };
        let files = std::mem::take(&mut c.files);
        if !files.end() {
            return;
        }
        self.closings.files.push((id, files.clone()));
        if let Some(tx) = self.tx.clone() {
            tokio::spawn(async move {
                files.closed().await;
                let _ = tx.send(AppEvent::FilesClosed);
            });
        }
    }

    /// Whether a connection of profile `id` that ended still has a file open.
    pub fn files_open(&self, id: ProfileId) -> bool {
        self.closings.files.iter().any(|(p, f)| *p == id && f.any())
    }

    /// What is said while the files of profile `id`, disconnected, take long to close.
    pub fn still_closing(&self, id: ProfileId) -> Option<&Notice> {
        self.closings.farewells.iter().find(|f| f.profile == id && f.told).map(|f| &f.still)
    }

    /// Says `say` of profile `id` (`name`), whose sessions were told to close, once its files are
    /// closed: at once when it has none open.
    pub(super) fn say_closed(&mut self, id: ProfileId, name: String, inside: Inside, say: Notice, place: SayIn) {
        self.closings.farewells.retain(|f| f.profile != id);
        if !self.files_open(id) {
            return self.say_in(say, place);
        }
        let still = match inside {
            Inside::Nothing => Notice::new(Msg::ConnStillClosing { name }, Level::Info),
            Inside::Tx => Notice::new(Msg::ConnStillClosingTx { name }, Level::Warning),
            Inside::Commit => Notice::new(Msg::ConnStillClosingCommit { name }, Level::Warning),
        };
        let since = self.now();
        self.closings.farewells.push(Farewell { profile: id, say, place, still, since, told: false });
    }

    fn say_in(&mut self, m: Notice, place: SayIn) {
        if place != SayIn::Flash {
            self.show_status(m.clone());
        }
        if place != SayIn::Status {
            self.flash(m);
        }
    }

    /// Profile `id` connects again: nobody waits for its file to be closed any more. What was lost
    /// with the connection before is still said.
    pub(super) fn opened_again(&mut self, id: ProfileId) {
        let Some(i) = self.closings.farewells.iter().position(|f| f.profile == id) else { return };
        let f = self.closings.farewells.remove(i);
        self.unsay(&f.still);
        if f.say.level != Level::Info && f.say.level != Level::Success {
            self.flash(f.say);
        }
    }

    /// Takes `still` from the status bar.
    fn unsay(&mut self, still: &Notice) -> bool {
        let there = self.status.as_ref() == Some(still);
        if there {
            self.status = None;
        }
        if self.transient.as_ref().is_some_and(|(m, _)| m == still) {
            self.transient = None;
        }
        there
    }

    pub(super) fn closing_due(&self) -> Option<Instant> {
        self.closings.farewells.iter().filter(|f| !f.told).map(|f| f.since + MOMENT).min()
    }

    /// Says what files that closed were waited for, and which take long.
    pub(super) fn closing_tick(&mut self, now: Instant) {
        self.closings.files.retain(|(_, f)| f.any());
        for mut f in std::mem::take(&mut self.closings.farewells) {
            if !self.files_open(f.profile) {
                // Not left in the status bar when what follows only flashes.
                let place = if self.unsay(&f.still) { SayIn::Both } else { f.place };
                self.say_in(f.say, place);
                continue;
            }
            if !f.told && now.saturating_duration_since(f.since) >= MOMENT {
                f.told = true;
                self.show_status(f.still.clone());
            }
            self.closings.farewells.push(f);
        }
    }
}
