//! A SQLite file that was moved, deleted or replaced while a session has it open
//! ([`datarig_core::held::Astray`]): what is said of it, and the look before sessions close.
//!
//! The files the library left beside the path are only named, never touched: they may hold
//! committed rows, and another program may use them by now.

use super::*;
use datarig_core::held::{self, Astray};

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

/// What the files left beside the path can do, and what helps.
pub(super) fn left(a: &Astray) -> Option<Msg> {
    let (files, path) = (a.beside.join(", "), a.path.clone());
    (!a.beside.is_empty()).then_some(match a.replaced {
        true => Msg::DbFileLeftReplaced { files, path },
        false => Msg::DbFileLeftGone { files, path },
    })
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
