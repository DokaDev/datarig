//! A SQLite file that was moved, deleted or replaced while a session has it open
//! ([`datarig_core::held::Astray`]): what is said of it, and the look before sessions close.
//!
//! The files the library left beside the path are only named, never touched: they may hold
//! committed rows, and another program may use them by now.

use super::*;
use datarig_core::driver::{DbError, ImportError};
use datarig_core::held::{self, Astray, At};

/// The steps that put it right, which no short text can say safely.
const GUIDE: &str = "https://dokadev.github.io/datarig/guide/sqlite.html#file-gone";

/// How long closed sessions are waited for, to look at what they left ([`App::wal_look_tick`]).
const LOOK_FOR: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(100);

/// Nothing is written, or committed.
pub(super) fn refused(a: &Astray) -> Msg {
    let (path, guide) = (a.path.clone(), GUIDE.to_string());
    match a.at {
        At::Another => Msg::DbFileReplaced { path, guide },
        At::Changed => Msg::DbFileChangedAway { path, guide },
        At::Nothing | At::Here => Msg::DbFileGone { path, guide },
    }
}

/// It was committed, into the file that is not at the path any more.
pub(super) fn committed(a: &Astray) -> Msg {
    let path = a.path.clone();
    match a.at {
        At::Another => Msg::DbFileReplacedCommitted { path },
        At::Changed => Msg::DbFileChangedAwayCommitted { path, guide: GUIDE.to_string() },
        At::Nothing | At::Here => Msg::DbFileGoneCommitted { path },
    }
}

/// What the files left beside the path are, and what not to do with them.
pub(super) fn left(a: &Astray) -> Option<Msg> {
    let (files, path, guide) = (a.beside.join(", "), a.path.clone(), GUIDE.to_string());
    (!a.beside.is_empty()).then_some(match a.at {
        At::Another => Msg::DbFileLeftReplaced { files, path, guide },
        At::Nothing | At::Changed => Msg::DbFileLeftGone { files, path, guide },
        // The `-shm` file beside it holds no rows.
        At::Here => Msg::DbWalStays { file: a.beside[0].clone(), path, guide },
    })
}

/// What stays beside the files that were open, to be printed once the terminal is given back and
/// the sessions had their time to close.
pub fn parting_words(i18n: &I18n) -> Vec<String> {
    held::left(None).iter().filter_map(left).map(|m| i18n.msg(&m).to_string()).collect()
}

/// The file at the path is not opened, for those files.
pub(super) fn not_opened(a: &Astray) -> Msg {
    Msg::DbFileNotOpened { files: a.beside.join(", "), path: a.path.clone(), guide: GUIDE.to_string() }
}

/// An import stopped for the file at the path, not for its rows.
pub(super) fn of_the_file(why: &ImportError) -> bool {
    matches!(
        why,
        ImportError::Db(DbError::FileAstray { .. } | DbError::OldFilesBeside(_) | DbError::DatabaseFile { .. })
    )
}

impl App {
    /// What stays beside the file of profile `id` once its sessions closed, when the path leads
    /// elsewhere. A `-journal` file goes with the session's transaction.
    pub(super) fn left_beside(&self, id: ProfileId) -> Option<Msg> {
        let mut astray = held::astray(Path::new(self.profile(id)?.path.as_deref()?))?;
        astray.beside.retain(|name| !name.ends_with("-journal"));
        left(&astray)
    }

    /// The sessions of profile `id` were told to close. What they leave beside the file is known
    /// once they have ([`App::wal_look_tick`]).
    pub(super) fn look_what_stays(&mut self, id: ProfileId) {
        let Some(path) = self.profile(id).and_then(|p| p.path.as_deref()).map(PathBuf::from) else { return };
        if held::is_open(&path) && !self.wal_looks.iter().any(|l| l.0 == path) {
            self.wal_looks.push((path, id, self.now() + LOOK_FOR));
        }
    }

    pub(super) fn wal_look_due(&self, now: Instant) -> Option<Instant> {
        (!self.wal_looks.is_empty()).then(|| now + LOOK_EVERY)
    }

    /// A file in its place whose `-wal` file still has rows once its sessions closed: another
    /// program was at it. Said, as whoever moves or copies the file alone leaves them behind. (One
    /// that is not in its place was said as the profile disconnected.)
    pub(super) fn wal_look_tick(&mut self, now: Instant) {
        for (path, id, until) in std::mem::take(&mut self.wal_looks) {
            let closing = self.files_open(id);
            if closing || held::is_open(&path) {
                // Not closed yet, or connected again.
                if closing || now < until {
                    self.wal_looks.push((path, id, until));
                }
                continue;
            }
            let Some(a) = held::left(Some(&path)).into_iter().find(|a| a.at == At::Here) else { continue };
            let Some(m) = left(&a) else { continue };
            let notice = Notice::new(m, Level::Warning);
            for t in self.tabs.iter_mut().filter(|t| t.profile == Some(id)) {
                t.exec.run.notes.push(notice.clone());
            }
            self.show_status(notice.clone());
            self.flash(notice);
        }
    }
}
