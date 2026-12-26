//! A SQLite file that was moved, deleted or replaced while a session has it open
//! ([`datarig_core::held::Astray`]): what is said of it, and the look before sessions close.
//!
//! The files the library left beside the path are only named, never touched: they may hold
//! committed rows, and another program may use them by now.

use super::*;
use datarig_core::driver::{DbError, ImportError};
use datarig_core::held::{self, Astray};

/// The steps that put it right, which no short text can say safely.
const GUIDE: &str = "https://dokadev.github.io/datarig/guide/sqlite.html#file-gone";

/// Nothing is written, or committed.
pub(super) fn refused(a: &Astray) -> Msg {
    let path = a.path.clone();
    if a.replaced { Msg::DbFileReplaced { path } } else { Msg::DbFileGone { path } }
}

/// It was committed, into the file that is not at the path any more.
pub(super) fn committed(a: &Astray) -> Msg {
    let path = a.path.clone();
    if a.replaced { Msg::DbFileReplacedCommitted { path } } else { Msg::DbFileGoneCommitted { path } }
}

/// What the files left beside the path are, and what not to do with them.
pub(super) fn left(a: &Astray) -> Option<Msg> {
    let (files, path, guide) = (a.beside.join(", "), a.path.clone(), GUIDE.to_string());
    (!a.beside.is_empty()).then_some(match a.replaced {
        true => Msg::DbFileLeftReplaced { files, path, guide },
        false => Msg::DbFileLeftGone { files, path, guide },
    })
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

    /// The same for every profile, to be printed once the terminal is given back.
    pub fn parting_words(&self) -> Vec<String> {
        let left = self.profiles.iter().filter_map(|p| self.left_beside(p.id));
        left.map(|m| self.i18n.msg(&m).to_string()).collect()
    }
}
