//! Changes that wait while their tab's session ends. Where that session stood ([`Place`]: server, table, user and the
//! settings that values are read and written by) is asked as soon as something waits. Once the tab has a session
//! again on the same profile and database, the changes go over to it, and their Apply compares first, in its own
//! transaction, where this one stands ([`datarig_core::edit::Expect::Place`]): elsewhere nothing is applied, and it
//! says what is another one. The checks of each row are as ever.
//!
//! They stay refused, as before, when it was not told, and when the session ended with changes of its own that were
//! not committed: a new row may be one that stands on them.

use super::*;
use datarig_core::driver::DbCommand;
use datarig_core::edit::{Hidden, Moved, Place, Step, place_of};
use std::sync::Arc;

/// Where the session stood that read a result's rows, for the changes that wait.
#[derive(Debug, Default)]
pub struct Stand {
    /// The question that was sent and for which revision of the changes.
    asked: Option<(u64, u64)>,
    place: Option<Arc<Place>>,
    /// The session has a transaction open in which something was changed.
    dirty: bool,
    /// The changes went over to another session.
    moved: bool,
}

impl EditState {
    /// Where the session stood that read the rows is known.
    pub fn place_known(&self) -> bool {
        self.stand.place.is_some()
    }

    /// The changes wait for another session than the one that read their rows.
    pub fn moved(&self) -> bool {
        self.stand.moved
    }

    /// The steps as they are sent: first where the session stands, when it is another one.
    pub(super) fn with_place(&self, steps: Vec<Step>) -> Vec<Step> {
        match (&self.stand.place, steps.first()) {
            (Some(place), Some(first)) if self.stand.moved => {
                let place = place.step(first.origin);
                [place].into_iter().chain(steps).collect()
            }
            _ => steps,
        }
    }

    /// Whether the changes may go out on another session.
    fn may_move(&self) -> bool {
        self.stand.place.is_some()
            && !self.stand.dirty
            && !self.batch.is_empty()
            && self.applying.is_none()
            && !self.apply_unknown
    }
}

impl App {
    /// After every event: asks the active tab's session where it stands once its shown result has changes that wait,
    /// and takes changes over to a session that came after theirs.
    pub(super) fn sweep_stand(&mut self) {
        if self.tabs.is_empty() {
            return;
        }
        let t = self.tab();
        let Some(now) = self.edit_bound(t) else { return };
        let ready = t.exec.session.is_some() && t.exec.state == SessionState::Ready;
        let Some(rs) = rows_of(t).filter(|rs| ready && !rs.edit.batch.is_empty()) else { return };
        let Some(bound) = &rs.edit.bound else { return };
        let (tab, revision) = (t.id, rs.edit.batch.revision());
        if *bound != now {
            if bound.same_place(&now) && rs.edit.may_move() {
                let Some(rs) = rows_of_mut(self.tab_mut()) else { return };
                rs.edit.bound = Some(now);
                rs.edit.stand.moved = true;
                // What was counted was counted there.
                rs.edit.checks = Checks::default();
            }
            return;
        }
        let dirty = t.exec.user_tx() && t.exec.tx.as_ref().is_none_or(|x| x.changes > 0);
        // Asked again for other changes, when it could not be told.
        let ask = !rs.edit.stand.moved
            && rs.edit.stand.place.is_none()
            && rs.edit.stand.asked.is_none_or(|(_, r)| r != revision)
            && !self.tab_busy(tab);
        let asks = match (&rs.edit.target, self.tab_edit_format(tab)) {
            (Target::Ready(target), Some(format)) if ask => place_of(target, &*edit::format(format)),
            _ => Vec::new(),
        };
        let id = self.query_seq + 1;
        let Some(rs) = rows_of_mut(self.tab_mut()) else { return };
        rs.edit.stand.dirty = dirty;
        if !asks.is_empty() {
            rs.edit.stand.asked = Some((id, revision));
            self.query_seq = id;
            self.send_tab(tab, DbCommand::LoadPlace { id, asks });
        }
    }

    /// Where tab `tab`'s session stands came for question `qid`.
    pub(in crate::app) fn stand_came(&mut self, tab: TabId, qid: u64, place: Option<Place>) {
        let Some(t) = self.tabs.get_mut(tab) else { return };
        let asked = |rs: &&mut ResultSet| rs.edit.stand.asked.is_some_and(|(id, _)| id == qid);
        if let Some(rs) = t.row_results_mut().find(asked) {
            rs.edit.stand.place = place.map(Arc::new);
        }
    }

    /// An Apply is asked for while the tab has no session: one is opened when the changes may go out on another (the
    /// Apply goes on once it is there), else it says that they are kept and how to copy them. Whether that was so.
    pub(super) fn apply_without_session(&mut self) -> bool {
        let t = self.tab();
        let Some(rs) = rows_of(t).filter(|rs| !rs.edit.batch.is_empty() && !rs.edit.apply_unknown) else {
            return false;
        };
        if t.exec.session.is_some() || self.tab_busy(t.id) {
            return false;
        }
        let same = self.edit_bound(t).zip(rs.edit.bound.as_ref()).is_some_and(|(now, b)| b.same_place(&now));
        let Some(profile) = t.profile else { return false };
        let (tab, result, revision, may) = (t.id, rs.id, rs.edit.batch.revision(), same && rs.edit.may_move());
        if !may {
            let (key, copy) = self.keys_to_copy();
            self.flash(Notice::new(Msg::EditConnectionLostPending { key, copy }, Level::Info));
            return true;
        }
        // As a run does: the whole connection first, when it was closed.
        let closed = self.conns.get(profile).is_none_or(|c| c.connects_first());
        if closed {
            if self.conns.state(profile) != NodeState::Connecting {
                self.connect(profile);
            }
        } else if !self.open_query_session(tab) {
            return true;
        }
        self.apply_opens = Some(ApplyOpens { tab, result, revision, opened: !closed });
        self.flash(Notice::new(Label::EditAskConnecting, Level::Info));
        true
    }

    /// The keys that open the changes and copy them as SQL.
    pub(super) fn keys_to_copy(&self) -> (String, String) {
        let key = self.key_for(Action::Edit(EditAction::Preview), Ctx::Grid);
        (key, self.key_for(Action::Changes(ChangesAction::CopySql), Ctx::Changes))
    }

    /// After every event: an Apply that waits for its tab's session goes on once it is there, and ends when the
    /// changes, the tab or the session went.
    pub(super) fn sweep_apply_opens(&mut self) {
        let Some(w) = &self.apply_opens else { return };
        let t = self.tab();
        let current = t.id == w.tab
            && !self.modal_open()
            && rows_of(t).is_some_and(|rs| rs.id == w.result && rs.edit.batch.revision() == w.revision);
        let (tab, profile, opened) = (t.id, t.profile, w.opened);
        if !current {
            self.apply_opens = None;
        } else if t.exec.session.is_none() {
            match profile.map(|p| self.conns.state(p)) {
                Some(NodeState::Connecting) => {}
                // The tab's own session, once the connection is there.
                Some(NodeState::Connected) if !opened && self.open_query_session(tab) => {
                    if let Some(w) = &mut self.apply_opens {
                        w.opened = true;
                    }
                }
                _ => self.apply_opens = None,
            }
        } else if t.exec.state == SessionState::Ready {
            self.apply_opens = None;
            self.apply_request();
        }
    }

    /// Why an Apply found its session elsewhere than the one that read the rows, in words.
    pub(super) fn moved_text(&self, why: &Moved) -> Msg {
        let (key, copy) = self.keys_to_copy();
        let label = |l| self.i18n.label(l).to_string();
        let shown = |v: &Option<String>| match v {
            Some(v) => crate::text::escape_controls(v),
            None => label(Label::EditMovedNone),
        };
        match why {
            Moved::NoTable => Msg::EditFailedMoved { what: label(Label::EditMovedTable), key, copy },
            Moved::Hidden(h) => {
                let what = label(match h {
                    Hidden::Trigger => Label::EditMovedTrigger,
                    Hidden::RowSecurity => Label::EditMovedRowSecurity,
                    Hidden::Default => Label::EditMovedDefault,
                    Hidden::Temporary => Label::EditMovedTemporary,
                });
                Msg::EditFailedMovedHidden { what, key, copy }
            }
            Moved::Other { name, was, now } => match thing(name) {
                Some(what) => Msg::EditFailedMoved { what: label(what), key, copy },
                None => {
                    let name = crate::text::escape_controls(name);
                    let change = Msg::EditMovedSetting { name, was: shown(was), now: shown(now) };
                    Msg::EditFailedMovedSetting { change: self.i18n.msg(&change).to_string(), key, copy }
                }
            },
        }
    }
}

/// What a fact is, when it is no setting whose values say something to the user.
fn thing(name: &str) -> Option<Label> {
    Some(match name {
        "server" | "standby" | "read_only" => Label::EditMovedServer,
        "database" | "file" => Label::EditMovedDatabase,
        "table" => Label::EditMovedTable,
        "columns" | "constraints" | "keys" | "definition" | "temporary triggers" => Label::EditMovedDefinition,
        "schema_version" => Label::EditMovedSchema,
        "user" | "login" | "roles" | "current_user" | "session_user" => Label::EditMovedUser,
        _ => return None,
    })
}

/// An Apply that waits for its tab's session to open.
#[derive(Debug)]
pub struct ApplyOpens {
    tab: TabId,
    result: u64,
    revision: u64,
    /// The tab's session was asked for: one that did not open is not asked for again.
    opened: bool,
}
