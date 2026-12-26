//! A table's structure read once more when a lock was in the way: an edit's start and an export
//! need it, and a lock is often there for a moment only (the server's own clean-up of the table).
//!
//! The metadata session is shared (the explorer, completion, every tab of the profile), so it
//! never waits for such a lock. On an engine whose session answers at once
//! ([`Capabilities::structure_at_once`]) the app waits instead: [`AGAIN`] after the answer the
//! structure is asked for once more, and that answer counts, whatever it is. Until then the edit
//! key and the export go on waiting, as they do for the first answer. The explorer, the filter's
//! checks and the table's text hear the first answer: that a table is locked is news there.
//!
//! [`Capabilities::structure_at_once`]: datarig_core::driver::Capabilities::structure_at_once

use super::App;
use datarig_core::driver::structure::TableStructure;
use datarig_core::driver::{DbCommand, DbError, Session};
use datarig_core::profile::ProfileId;
use datarig_i18n::Label;
use std::time::{Duration, Instant};

/// How long after a lock was in the way the structure is asked for again.
pub const AGAIN: Duration = Duration::from_millis(500);

/// The ticket of a wait whose second read was not sent yet: later than any answer.
const NOT_SENT: u64 = u64::MAX;

/// A structure that is read once more.
#[derive(Debug)]
pub(super) struct Again {
    profile: ProfileId,
    /// Another database of the profile (`None`: its own).
    database: Option<String>,
    /// The metadata session the first answer came from: the profile's attempt, or the id of the
    /// other database's session. Another one never answers for it.
    session: u64,
    schema: String,
    table: String,
    step: Step,
    /// The export dialog waits for it in the explorer's tree, which still says that it is read.
    tree: bool,
}

#[derive(Debug)]
enum Step {
    /// Asked for again at this time.
    Due(Instant),
    /// Asked for again: which `LoadStructure` of its session that was.
    Asked(u64),
}

impl Again {
    fn is(&self, profile: ProfileId, database: Option<&str>, schema: &str, table: &str) -> bool {
        self.profile == profile && self.database.as_deref() == database && self.schema == schema && self.table == table
    }
}

impl App {
    /// The open metadata session of `profile`'s `database` (`None`: its own), and what tells it
    /// from the ones before.
    fn structure_session(&self, profile: ProfileId, database: Option<&str>) -> Option<(&Session, u64)> {
        match database {
            None => self.conns.get(profile).and_then(|c| Some((c.meta.as_ref()?, c.generation))),
            Some(db) => self.conns.aux(profile, db).and_then(|a| Some((a.session.as_ref()?, a.id))),
        }
    }

    /// A structure came from the metadata session of `profile`'s `database`: which request's
    /// answer it is. Once for each answer.
    pub(super) fn structure_answer(&self, profile: ProfileId, database: Option<&str>) -> u64 {
        self.structure_session(profile, database).map_or(0, |(s, _)| s.structure_answered())
    }

    /// The structure of `schema.table` came as `answer` ([`App::structure_answer`]): whether the
    /// edits and the exports that wait for it do not hear it, as a lock was in the way and it is
    /// read once more.
    pub(super) fn structure_held(
        &mut self,
        profile: ProfileId,
        database: Option<&str>,
        schema: &str,
        table: &str,
        answer: u64,
        result: Result<&TableStructure, &DbError>,
    ) -> bool {
        let Some((at_once, session)) =
            self.structure_session(profile, database).map(|(s, id)| (s.caps.structure_at_once, id))
        else {
            return false;
        };
        let known = self.structures_again.iter().position(|a| a.is(profile, database, schema, table));
        // One of a session that is gone: its answer does not come.
        let known = match known {
            Some(i) if self.structures_again[i].session != session => {
                self.structures_again.remove(i);
                None
            }
            known => known,
        };
        if let Some(i) = known
            && matches!(self.structures_again[i].step, Step::Asked(ticket) if answer >= ticket)
        {
            self.structures_again.remove(i);
            return false;
        }
        if !at_once || !matches!(result, Err(DbError::Locked)) {
            return false;
        }
        let tree = self.export_dialog_awaits(profile, database, schema, table);
        let exports =
            self.export_awaits(profile, database, schema, table) || self.tables_await(profile, database, schema, table);
        let ticket = match known.map(|i| &self.structures_again[i].step) {
            Some(Step::Asked(ticket)) => *ticket,
            Some(Step::Due(_)) | None => NOT_SENT,
        };
        let mut edits = false;
        for w in self.edit_waits(profile, database, schema, table).filter(|w| w.ticket == answer) {
            w.ticket = ticket;
            edits = true;
        }
        match known {
            Some(i) => self.structures_again[i].tree |= tree,
            None if tree || exports || edits => {
                let step = Step::Due(self.now() + AGAIN);
                let (schema, table) = (schema.to_string(), table.to_string());
                let database = database.map(str::to_string);
                self.structures_again.push(Again { profile, database, session, schema, table, step, tree });
            }
            None => return false,
        }
        true
    }

    /// The explorer's tree does not hear that `schema.table` is locked: the export dialog waits
    /// for it there, and it is read once more.
    pub(super) fn structure_tree_held(
        &self,
        profile: ProfileId,
        database: Option<&str>,
        schema: &str,
        table: &str,
    ) -> bool {
        self.structures_again.iter().any(|a| a.tree && a.is(profile, database, schema, table))
    }

    /// The structures whose second read is due are asked for, those that something still waits
    /// for and whose session is still the one that answered.
    pub(super) fn structures_again_tick(&mut self, now: Instant) {
        let due = |a: &Again| matches!(a.step, Step::Due(at) if at <= now);
        while let Some(i) = self.structures_again.iter().position(due) {
            let mut a = self.structures_again.remove(i);
            let (profile, database) = (a.profile, a.database.as_deref());
            let same = self.structure_session(profile, database).is_some_and(|(_, id)| id == a.session);
            let waits = a.tree
                || self.export_awaits(profile, database, &a.schema, &a.table)
                || self.tables_await(profile, database, &a.schema, &a.table)
                || self.edit_waits(profile, database, &a.schema, &a.table).any(|w| w.ticket == NOT_SENT);
            if !same {
                self.structure_tree_locked(&a);
                continue;
            }
            if !waits {
                continue;
            }
            let Some((session, _)) = self.structure_session(profile, database) else { continue };
            session.send(DbCommand::LoadStructure { schema: a.schema.clone(), table: a.table.clone() });
            let ticket = session.structures_asked();
            for w in self.edit_waits(profile, database, &a.schema, &a.table).filter(|w| w.ticket == NOT_SENT) {
                w.ticket = ticket;
            }
            self.touch_profile(profile);
            a.step = Step::Asked(ticket);
            self.structures_again.push(a);
        }
    }

    /// `a` is not read again: the explorer's tree, which did not hear the first answer, does.
    fn structure_tree_locked(&mut self, a: &Again) {
        let why = self.i18n.label(Label::TreeStructureLocked).to_string();
        let tree = match &a.database {
            None => self.conns.get_mut(a.profile).map(|c| &mut c.tree),
            Some(db) => self.conns.aux_mut(a.profile, db).map(|x| &mut x.tree),
        };
        if let Some(tree) = tree.filter(|t| a.tree && t.structure_awaited(&a.schema, &a.table)) {
            tree.set_structure(&a.schema, &a.table, Err(why));
        }
    }

    /// When the next structure is asked for again.
    pub(super) fn structures_again_due(&self) -> Option<Instant> {
        let due = |a: &Again| match a.step {
            Step::Due(at) => Some(at),
            Step::Asked(_) => None,
        };
        self.structures_again.iter().filter_map(due).min()
    }
}
