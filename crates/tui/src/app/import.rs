//! Importing a file into a table that is there (#362): the file and how it is read, which of its
//! columns goes where, the check of every row, and then all rows, or none.
//!
//! **One import at a time**, from the dialog that opens it to its report ([`Import`]); the dialog
//! can be hidden while the rows go in. It is held to the connection, the database and the table it
//! was opened on, whatever the tabs and the explorer show later, and ends when that connection
//! closes.
//!
//! The table is read by a short session of its own ([`DbCommand::PrepareImport`]), which ends with
//! the answer. An import that leaves out the rows that are in the table asks for their keys while the file is
//! checked, in another one ([`DbCommand::AskKeys`]). The file is read twice: the check reads all of it and writes nothing; the second
//! reading, after `y`, sends the same rows ([`worker::send`]) to another session of its own, in one
//! transaction ([`DbCommand::Import`]). It commits only when that reading gave the very bytes of the
//! check and the server counted every row. The import commits by itself, also where a tab commits
//! by hand.
//!
//! **What is said where.** The values of the file and the server's words, which may hold them, are
//! on screen only. The Messages get the file's name, the table, the count and the time.

mod form;
mod text;
mod worker;

pub use form::{Between, Choice, FileField, FileForm, Focus, Hit, NullIs, null_label};
pub use text::{Look, Say};
pub use worker::{Checked, DELIMITERS, FileError, Head, ImportEvent, Layout, PREVIEW_ROWS, Shown, Unread};

use super::*;
use datarig_core::driver::structure::TriggerEvent;
use datarig_core::driver::{
    DbError, ImportError, ImportFacts, ImportFailure, ImportGate, ImportPlace, Left, import_channel, key_channel,
};
use datarig_core::edit::{TableRef, format};
use datarig_core::import::{KeyToAsk, Mapping, NotATarget, NotReady, Target};
use datarig_core::profile::ConnectionConfig;
use std::sync::Arc;
use worker::{Job, News, OnTheWay, Options, Out, Seen, Teller};

/// Over so many rows the review warns of what one transaction of them holds on the server. A
/// number chosen, not measured.
pub const MANY_ROWS: u64 = 1_000_000;

/// The most keys that turned up late that are named.
const LATE_SHOWN: usize = 4;

/// Where an import is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// 1 of 3: the file and how it is read.
    File,
    /// 2 of 3: which of its columns goes where.
    Columns,
    /// 3 of 3: every row is checked; then its problems, or the review.
    Check,
    /// The rows go in.
    Run,
    /// The report.
    Ended,
}

/// What is known of the table.
pub enum Table {
    /// Being read.
    Reading,
    Ready(Box<ImportFacts>, Arc<Target>),
    /// Nothing can be imported into it, or it could not be read.
    Refused(Notice),
}

/// The check of the file.
pub enum Check {
    /// `read` bytes of it so far; `again`: for the second time, for the rows with the same key.
    Reading {
        read: u64,
        again: bool,
    },
    Done(Arc<Checked>),
    Failed(FileError),
}

/// The rows going in.
pub struct Run {
    pub started: Instant,
    /// The rows handed over so far, of all.
    pub sent: u64,
    pub total: u64,
    /// The server is committing: it is too late to stop.
    pub committing: bool,
    /// Since when.
    commit_at: Option<Instant>,
    /// What names its transaction to the server ([`DbEvent::ImportCommitting`]).
    mark: Option<String>,
    /// It failed, no row is kept, and the session looks for the row the server refused.
    pub searching: bool,
    /// The user asked it to stop.
    pub stopping: bool,
    stop_at: Option<Instant>,
    gate: ImportGate,
    ways: OnTheWay,
    /// Why the second reading of the file stopped.
    source: Option<FileError>,
}

/// How an import ended.
pub enum Report {
    /// Every row is in the table.
    Done { rows: u64 },
    /// Stopped by the user, or because its connection was closed: no row is kept.
    Stopped { closed: bool },
    /// The user stopped it, and the server did not answer: its connection was closed. No commit was sent,
    /// so no row is kept.
    NoAnswer,
    /// Not every row could go in, so none did; or it is not known ([`Left::Unknown`]).
    Failed {
        failure: Box<ImportFailure>,
        source: Option<FileError>,
        /// The lines of the rows of the statement it stopped at.
        lines: Option<(u64, u64)>,
    },
}

/// The report of an import that ended.
pub struct Ended {
    pub report: Report,
    pub elapsed: Duration,
}

/// The import, from the dialog that opens it to its report ([`App::import`]).
pub struct Import {
    id: u64,
    pub profile: ProfileId,
    /// The connection's name, for the review.
    pub connection: String,
    cfg: ConnectionConfig,
    /// The database chosen in the explorer (`None`: the profile's own).
    database: Option<String>,
    /// The database as the review names it (empty where there is none).
    pub place: String,
    pub table: TableRef,
    pub step: Step,
    pub form: FileForm,
    pub about: Table,
    /// The table was read before an import into it: read again before the next check.
    old: bool,
    /// The table as it was before it is read again: the columns chosen hold for that one only.
    before: Option<Arc<Target>>,
    /// The step goes on once the table and the start of the file are read.
    go_on: bool,
    pub mapping: Option<Mapping>,
    /// What the mapping was made for: the names in the header line, or the count of columns.
    mapped: Option<(Option<Vec<String>>, usize)>,
    /// The table's columns that several columns of the file are named like.
    pub twice: Vec<datarig_core::import::SameName>,
    /// The key by which a row that is in the table already is left out; `None`: every row goes in.
    pub by: Option<KeyToAsk>,
    pub check: Option<Check>,
    /// Why the session of the check did not say which rows are there.
    pub not_asked: Option<Box<ImportFailure>>,
    checking: ImportGate,
    pub run: Option<Run>,
    pub ended: Option<Ended>,
    session: Option<Session>,
    generation: u64,
    /// The last work given to a worker: an answer of another is late.
    work: u64,
    /// Where the keys act.
    pub focus: Focus,
    /// The row of the list (the columns, the problems) the cursor is on, and the first one shown.
    pub at: usize,
    pub top: usize,
    /// How many of its rows are shown.
    pub shown: usize,
    /// What the last step did not like, under the list.
    pub error: Option<Notice>,
    /// Where the renderer drew what can be clicked (most specific last).
    pub hits: Vec<(Rect, Hit)>,
}

impl Import {
    /// The check read so far.
    fn reads(&mut self, read: u64, again: bool) {
        if let Some(check @ Check::Reading { .. }) = &mut self.check {
            *check = Check::Reading { read, again };
        }
    }

    /// It does something on the server or with the file.
    pub fn busy(&self) -> bool {
        self.run.is_some() && self.ended.is_none()
    }

    /// Its session, as the driver's events name it.
    pub fn session_now(&self) -> (EventTarget, u64) {
        (EventTarget::Import(self.id), self.generation)
    }

    /// Session `generation` of import `id` is its session now.
    pub fn is(&self, id: u64, generation: u64) -> bool {
        self.id == id && self.generation == generation && self.session.is_some()
    }

    /// `schema.table`, as the titles name it.
    pub fn name(&self) -> String {
        if self.table.schema.is_empty() {
            self.table.name.clone()
        } else {
            format!("{}.{}", self.table.schema, self.table.name)
        }
    }

    /// The file's name, without its folder.
    pub fn file(&self) -> String {
        let path = self.form.read.as_ref().map(|(p, _)| p.as_path());
        path.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    pub fn target(&self) -> Option<&Arc<Target>> {
        match &self.about {
            Table::Ready(_, t) => Some(t),
            _ => None,
        }
    }

    /// The names of the file's columns: those of its header line, else their places.
    pub fn head(&self) -> Option<&Head> {
        self.form.head.as_ref().and_then(|h| h.as_ref().ok())
    }

    /// Why the table takes no import, as the first step says it.
    pub fn refused(&self) -> Option<&Notice> {
        match &self.about {
            Table::Refused(n) => Some(n),
            _ => None,
        }
    }

    pub fn checked(&self) -> Option<&Arc<Checked>> {
        match &self.check {
            Some(Check::Done(c)) => Some(c),
            _ => None,
        }
    }

    /// Every row was checked, none has a problem, and there are some to go in: `y` imports.
    pub fn ready(&self) -> bool {
        let fine = |c: &Arc<Checked>| c.found.problem_count == 0 && c.new_rows() > 0;
        self.step == Step::Check && self.checked().is_some_and(fine)
    }

    /// Every row was checked, and the keys of all of them are in the table: there is nothing to import.
    pub fn all_there(&self) -> bool {
        let there = |c: &Arc<Checked>| c.found.problem_count == 0 && c.whole.rows > 0 && c.new_rows() == 0;
        self.step == Step::Check && self.checked().is_some_and(there)
    }

    /// The unique keys of the table, and which of them can say whether a row of the file is there.
    pub(super) fn keys(&self) -> Vec<KeyToAsk> {
        let (Table::Ready(facts, target), Some(mapping)) = (&self.about, &self.mapping) else { return Vec::new() };
        let filled: Vec<usize> = mapping.pairs().map(|(k, _)| k).collect();
        target.keys_to_ask(&facts.structure, &facts.beside, &filled, &*format(facts.place.format))
    }

    /// The keys to choose from: one for the same columns as another says the same.
    pub fn keys_to_choose(&self) -> Vec<KeyToAsk> {
        let mut out: Vec<KeyToAsk> = Vec::new();
        for k in self.keys() {
            if k.columns.is_ok() && out.iter().all(|o| o.columns != k.columns) {
                out.push(k);
            }
        }
        out
    }

    /// A key that can say no more which rows are there is not left chosen without a word.
    fn hold_key(&mut self) {
        if self.by.as_ref().is_some_and(|k| k.columns.is_err() || !self.keys().contains(k)) {
            self.by = None;
            self.error.get_or_insert(Notice::new(Label::ImportKeyDropped, Level::Warning));
        }
    }

    fn go_to(&mut self, step: Step, focus: Focus) {
        (self.step, self.focus) = (step, focus);
        (self.at, self.top, self.shown) = (0, 0, 0);
        self.error = None;
        self.hits.clear();
    }

    /// Its session says which rows of the file that is checked are in the table.
    fn asking(&self) -> bool {
        self.by.is_some() && matches!(self.check, Some(Check::Reading { .. })) && self.session.is_some()
    }

    /// The check, if one runs, is over, and so is the session it asks.
    fn stop_check(&mut self) {
        self.checking.stop();
        if self.asking()
            && let Some(s) = self.session.take()
        {
            s.close();
        }
    }

    fn work(&mut self) -> u64 {
        self.work += 1;
        self.work
    }
}

/// How long the server may take to answer a stop, or a commit before the user may leave it.
const NO_ANSWER: Duration = Duration::from_secs(10);

/// The commit was sent, and nobody waits for its answer any more.
fn unknown() -> Report {
    let failure = ImportFailure {
        why: ImportError::Db(DbError::Closed),
        at: None,
        row: None,
        taken_alone: false,
        key: false,
        left: Left::Unknown,
        lost: true,
    };
    Report::Failed { failure: Box::new(failure), source: None, lines: None }
}

/// Where the import's workers send their events, headless.
#[derive(Default)]
pub(super) struct Imports {
    seq: u64,
    local: Option<(std::sync::mpsc::Sender<AppEvent>, std::sync::mpsc::Receiver<AppEvent>)>,
    /// It ended while its dialog was hidden: `:import` shows the report.
    unseen: bool,
}

impl App {
    /// The import that is open, runs, or ended last.
    pub fn import(&self) -> Option<&Import> {
        self.import.as_deref()
    }

    /// [`App::import`], for what its dialog keeps as it is drawn.
    pub fn import_mut(&mut self) -> Option<&mut Import> {
        self.import.as_deref_mut()
    }

    /// Rows go into a table.
    pub fn importing(&self) -> bool {
        self.import().is_some_and(Import::busy)
    }

    /// An import is open on profile `id`: its connection is in use.
    pub(super) fn import_on(&self, id: ProfileId) -> bool {
        self.import().is_some_and(|i| i.profile == id && i.ended.is_none())
    }

    /// The import's file is being checked.
    pub(super) fn import_checking(&self) -> bool {
        self.import().is_some_and(|i| matches!(i.check, Some(Check::Reading { .. })))
    }

    fn import_out(&mut self) -> Out {
        match &self.tx {
            Some(tx) => Out::App(tx.clone()),
            None => Out::Local(self.imports.local.get_or_insert_with(std::sync::mpsc::channel).0.clone()),
        }
    }

    /// Headless (without the event loop's channel): hand the workers' events to the app, waiting
    /// up to `wait` for the first one. How many came.
    pub fn pump_import(&mut self, wait: Duration) -> usize {
        let mut evs = Vec::new();
        if let Some((_, rx)) = &self.imports.local {
            evs.extend(rx.recv_timeout(wait));
            evs.extend(rx.try_iter());
        }
        let n = evs.len();
        evs.into_iter().for_each(|ev| self.on_app_event(ev));
        n
    }

    /// The table of the explorer's row under the cursor, when it is one (no view).
    pub(super) fn import_table(&self, row: &explorer::Row) -> Option<(ProfileId, Option<String>, TableRef)> {
        use crate::widgets::tree::{Group, Node};
        let table = |n: &Node| matches!(n, Node::Object(_, Group::Tables, _));
        let is = match &row.kind {
            explorer::RowKind::Node(_, n) | explorer::RowKind::AuxNode(_, _, n) => table(n),
            _ => false,
        };
        let (id, db, schema, name) = self.explorer_table(row).filter(|_| is)?;
        Some((id, db, TableRef { schema, name }))
    }

    /// `:import`, the explorer's `I` and its menu: the import that runs (or its report, when it was
    /// not seen), else the dialog for the table under the explorer's cursor.
    pub(super) fn import_action(&mut self) {
        if self.import_to_show() {
            return self.show_import();
        }
        let row = self.explorer_row().filter(|_| self.focus == super::Focus::Tree);
        let Some((id, db, table)) = row.and_then(|r| self.import_table(&r)) else {
            return self.flash(Notice::new(Label::ImportNotHere, Level::Info));
        };
        if self.read_only(id) {
            return self.flash(Notice::new(Label::ImportReadOnly, Level::Warning));
        }
        self.open_import(id, db, table);
    }

    /// An import runs, or its report was not seen.
    pub(super) fn import_to_show(&self) -> bool {
        self.importing() || self.imports.unseen
    }

    /// The dialog for `table` of profile `id`, in `database` (`None`: the profile's own); the table is
    /// read at once.
    pub fn open_import(&mut self, id: ProfileId, database: Option<String>, table: TableRef) {
        if self.importing() {
            return self.show_import();
        }
        self.drop_import();
        let cfg = self.conns.get(id).filter(|c| c.connected).and_then(|c| c.resolved().cloned());
        let Some(cfg) = cfg else {
            return self.flash(Notice::new(Label::ImportNotConnected, Level::Warning));
        };
        if self.profile_capabilities(Some(id)).is_none_or(|c| c.edit.is_none()) {
            return self.flash(Notice::new(Label::ImportUnsupported, Level::Warning));
        }
        let place = match (&database, self.schema_only(Some(id))) {
            (Some(db), false) => db.clone(),
            (None, false) => self.own_database(id),
            (_, true) => String::new(),
        };
        self.imports.seq += 1;
        self.import = Some(Box::new(Import {
            id: self.imports.seq,
            profile: id,
            connection: self.profile(id).map(|p| p.name.clone()).unwrap_or_default(),
            cfg,
            database,
            place,
            table,
            step: Step::File,
            form: FileForm::default(),
            about: Table::Reading,
            old: false,
            before: None,
            go_on: false,
            mapping: None,
            mapped: None,
            twice: Vec::new(),
            by: None,
            check: None,
            not_asked: None,
            checking: ImportGate::default(),
            run: None,
            ended: None,
            session: None,
            generation: 0,
            work: 0,
            focus: Focus::Field(FileField::Path),
            at: 0,
            top: 0,
            shown: 0,
            error: None,
            hits: Vec::new(),
        }));
        self.show_import();
        self.import_read_table();
    }

    /// The dialog of the import, as it is now.
    pub(super) fn show_import(&mut self) {
        self.imports.unseen = false;
        if self.import.is_none() || self.overlays.is_open(OverlayKind::Import) {
            return;
        }
        self.overlays.close(OverlayKind::WhichKey);
        self.overlays.close(OverlayKind::Commands);
        self.overlays.push(Overlay::Import(Default::default()));
    }

    /// Close the dialog: a running import goes on, any other is over.
    pub(super) fn close_import(&mut self) {
        self.overlays.close(OverlayKind::Import);
        if !self.importing() {
            self.drop_import();
        }
    }

    fn drop_import(&mut self) {
        if let Some(i) = self.import.take() {
            i.checking.stop();
            if let Some(s) = i.session {
                s.close();
            }
        }
    }

    /// Open a session of the import's own on its connection.
    fn import_session(&mut self) -> Result<(), Notice> {
        let generation = self.tabs.next_generation();
        let Some(i) = self.import.as_deref() else {
            return Err(Notice::new(Label::ImportNotConnected, Level::Warning));
        };
        let (id, cfg) = (i.id, i.cfg.clone());
        self.session_checks(&cfg)?;
        let context = self.session_context(i.profile, i.database.clone(), None);
        let session = self.open_session(&cfg, SessionRole::Query, EventTarget::Import(id), generation, context);
        let Some(session) = session else { return Err(Notice::new(Label::ImportNotConnected, Level::Warning)) };
        if let Some(i) = self.import.as_deref_mut() {
            if let Some(before) = i.session.replace(session) {
                before.close();
            }
            i.generation = generation;
        }
        Ok(())
    }

    /// Ask a session of its own what the table is.
    fn import_read_table(&mut self) {
        let opened = self.import_session();
        let Some(i) = self.import.as_deref_mut() else { return };
        i.old = false;
        i.before = i.target().cloned().or(i.before.take());
        i.about = match opened {
            Ok(()) => Table::Reading,
            Err(n) => {
                i.go_on = false;
                Table::Refused(n)
            }
        };
        if let (Table::Reading, Some(s)) = (&i.about, &i.session) {
            s.send(DbCommand::PrepareImport { id: i.id, table: i.table.clone() });
        }
    }

    /// The session's answer about the table.
    fn import_prepared(&mut self, result: Result<Box<ImportFacts>, DbError>) {
        let about = match result {
            Err(e) => {
                let error = self.db_error_text(&e);
                Table::Refused(Notice::new(Msg::ImportTableUnread { error }, Level::Error))
            }
            Ok(facts) => {
                let sql = format(facts.place.format);
                let Some(table) = self.import().map(|i| i.table.clone()) else { return };
                let target = Target::new(table, &facts.structure, &facts.columns, &*sql);
                let target = target.map(|t| t.beside(&facts.beside));
                match (&facts.no_rollback, target) {
                    (Some(engine), _) => {
                        let engine = engine.clone();
                        Table::Refused(Notice::new(Msg::ImportNoRollback { engine }, Level::Error))
                    }
                    (None, Ok(_)) if facts.structure.rules_for(TriggerEvent::Insert).next().is_some() => {
                        let names = facts.structure.rules_for(TriggerEvent::Insert).map(|r| r.name.as_str());
                        let names = crate::text::escape_controls(&names.collect::<Vec<_>>().join(", "));
                        Table::Refused(Notice::new(Msg::ImportRules { names }, Level::Error))
                    }
                    (None, Ok(t)) => Table::Ready(facts, Arc::new(t)),
                    (None, Err(why)) => Table::Refused(Notice::new(
                        match why {
                            NotATarget::Kind(_) => Label::ImportNotATable,
                            NotATarget::Triggers => Label::ImportTriggersRefused,
                            NotATarget::Changed => Label::ImportTableChanging,
                            NotATarget::NoColumn => Label::ImportNoColumn,
                        },
                        Level::Error,
                    )),
                }
            }
        };
        let Some(i) = self.import.as_deref_mut() else { return };
        if let Some(s) = i.session.take() {
            s.close();
        }
        // Why is said at the first step, where the next try is made too.
        if matches!(about, Table::Refused(_)) {
            (i.about, i.go_on) = (about, false);
            if i.step != Step::File {
                i.go_to(Step::File, Focus::Button(0));
            }
            return;
        }
        // Read again and another one: which column goes where is chosen again.
        if let (Table::Ready(facts, _), Some(before)) = (&about, i.before.take())
            && !before.same_columns(&facts.structure)
        {
            (i.mapping, i.mapped) = (None, None);
            if i.step != Step::File {
                i.go_on = false;
                i.about = about;
                self.import_map();
                if let Some(i) = self.import.as_deref_mut() {
                    i.check = None;
                    i.go_to(Step::Columns, Focus::List);
                    i.error = Some(Notice::new(Label::ImportTableOther, Level::Warning));
                    i.hold_key();
                }
                return;
            }
        }
        i.about = about;
        self.import_went_on();
    }

    /// The step that waited for the table or the start of the file goes on.
    fn import_went_on(&mut self) {
        let Some(i) = self.import.as_deref_mut() else { return };
        if !std::mem::take(&mut i.go_on) {
            return;
        }
        // What was read is taken as it is: only a key reads a file that failed again.
        match i.step {
            Step::File => self.import_file_read(),
            Step::Columns => self.import_check(),
            Step::Check | Step::Run | Step::Ended => {}
        }
    }

    /// The step's own button (Next, Check the file, …): on to the next step, or what is missing.
    pub(super) fn import_next(&mut self) {
        let Some(i) = self.import.as_deref_mut() else { return };
        // A key asks for another try: the table may be another one, or the server back.
        if i.step == Step::File && matches!(i.about, Table::Refused(_)) {
            if self.import_look() {
                if let Some(i) = self.import.as_deref_mut() {
                    i.go_on = true;
                }
                self.import_read_table();
            }
            return;
        }
        match i.step {
            Step::File => self.import_file_done(),
            Step::Columns => self.import_check(),
            Step::Check | Step::Run | Step::Ended => {}
        }
    }

    /// Back to the step before.
    pub(super) fn import_back(&mut self) {
        let Some(i) = self.import.as_deref_mut() else { return };
        i.go_on = false;
        match i.step {
            Step::File => self.close_import(),
            Step::Columns => i.go_to(Step::File, Focus::Button(0)),
            Step::Check => {
                i.stop_check();
                i.check = None;
                i.go_to(Step::Columns, Focus::List);
            }
            // A stopped or failed import: the table may be another one by now.
            Step::Ended => {
                (i.ended, i.run, i.check, i.old) = (None, None, None, true);
                i.go_to(Step::Columns, Focus::Button(0));
            }
            Step::Run => {}
        }
    }

    /// The file's step is done: once its start and the table are read, the columns.
    fn import_file_done(&mut self) {
        if self.import_look() {
            self.import_file_read();
        }
    }

    /// The columns, when the start of the file and the table were read; else what is missing.
    fn import_file_read(&mut self) {
        let Some(i) = self.import.as_deref_mut() else { return };
        match &i.form.head {
            // Being read: this step goes on with the answer.
            None => i.go_on = true,
            Some(Err(_)) => i.focus = Focus::Field(FileField::Path),
            // Where its encoding is chosen, when that is what is wrong.
            Some(Ok(h)) if h.error.as_ref().is_some_and(Unread::of_charset) => {
                i.focus = Focus::Field(FileField::Charset);
            }
            Some(Ok(h)) if h.error.is_some() || h.rows.is_empty() => {}
            Some(Ok(_)) => match &i.about {
                Table::Reading => i.go_on = true,
                Table::Refused(_) => {}
                Table::Ready(..) => {
                    self.import_map();
                    if let Some(i) = self.import.as_deref_mut() {
                        let whole = i.mapping.as_ref().zip(i.target()).is_some_and(|(m, t)| m.missing(t).is_empty());
                        let some = i.mapping.as_ref().is_some_and(|m| m.pairs().next().is_some());
                        let focus = if whole && some { Focus::Button(0) } else { Focus::List };
                        i.go_to(Step::Columns, focus);
                        i.hold_key();
                    }
                }
            },
        }
    }

    /// Which column goes where, by the names or the places, unless that was chosen for a file of
    /// the same columns.
    fn import_map(&mut self) {
        let Some(i) = self.import.as_deref_mut() else { return };
        let (Some(t), Some(h)) = (i.target().cloned(), i.head()) else { return };
        let of = (h.names.clone(), h.width);
        if i.mapping.is_some() && i.mapped.as_ref() == Some(&of) {
            return;
        }
        i.twice.clear();
        let mapping = match &of.0 {
            None => Mapping::by_place(of.1, &t),
            Some(names) => {
                let mut names = names.clone();
                loop {
                    match Mapping::by_name(&names, &t) {
                        Ok(m) => break m,
                        // Several have the column's name: the user says which, if any. A name with a
                        // NUL is no column's.
                        Err(same) => {
                            same.from.iter().for_each(|k| names[*k] = "\0".into());
                            i.twice.push(same);
                        }
                    }
                }
            }
        };
        (i.mapping, i.mapped) = (Some(mapping), Some(of));
    }

    /// Take the values of the table's column `column` from the file's column `from`, or from none.
    pub(super) fn import_set(&mut self, column: usize, from: Option<usize>) {
        let Some(i) = self.import.as_deref_mut() else { return };
        let Some(t) = i.target().cloned() else { return };
        if let Some(m) = i.mapping.as_mut()
            && m.set(column, from, &t)
        {
            i.twice.retain(|s| s.column != column);
            i.error = None;
            i.hold_key();
        }
    }

    /// Leave out the rows whose key `by` is in the table already; `None`: every row goes in.
    pub fn import_leave_out(&mut self, by: Option<KeyToAsk>) {
        if let Some(i) = self.import.as_deref_mut().filter(|i| i.step == Step::Columns) {
            i.by = by;
            i.error = None;
        }
    }

    /// Check every row of the file: nothing is written.
    pub(super) fn import_check(&mut self) {
        let out = self.import_out();
        let Some(i) = self.import.as_deref_mut() else { return };
        // The table may have changed since the last import.
        if i.old {
            i.go_on = true;
            return self.import_read_table();
        }
        let (Table::Ready(facts, target), Some(mapping), Some((path, options)), Some(Ok(head))) =
            (&i.about, &i.mapping, &i.form.read, &i.form.head)
        else {
            return;
        };
        let missing = mapping.missing(target);
        let not_ready = if mapping.pairs().next().is_none() {
            Some(NotReady::NoColumn)
        } else {
            (!missing.is_empty()).then_some(NotReady::Missing(missing))
        };
        match not_ready {
            Some(NotReady::NoColumn) => {
                i.error = Some(Notice::new(Label::ImportNothingChosen, Level::Error));
                i.focus = Focus::List;
                return;
            }
            Some(NotReady::Missing(columns)) => {
                let names: Vec<&str> = columns.iter().map(|c| target.columns[*c].name()).collect();
                let count = names.len() as u64;
                let names = crate::text::escape_controls(&names.join(", "));
                i.error = Some(Notice::new(Msg::ImportMissing { count, names }, Level::Error));
                (i.focus, i.at) = (Focus::List, columns[0]);
                return;
            }
            None => {}
        }
        // The key that was chosen may not be there any more, or the file not fill it now.
        if i.by.as_ref().is_some_and(|k| k.columns.is_err() || !i.keys().contains(k)) {
            i.error = None;
            return i.hold_key();
        }
        let job = Job::new(facts, target, mapping, i.by.clone());
        let (path, seen) = (path.clone(), Seen::new(options.clone(), head));
        i.stop_check();
        i.not_asked = None;
        let asker = if job.leaves_out() {
            let opened = self.import_session();
            let Some(i) = self.import.as_deref_mut() else { return };
            if let Err(n) = opened {
                i.error = Some(n);
                return;
            }
            let (asker, questions) = key_channel();
            if let Some(s) = &i.session {
                s.send(DbCommand::AskKeys { id: i.id, plan: Box::new(job.plan()), questions });
            }
            Some(asker)
        } else {
            None
        };
        let Some(i) = self.import.as_deref_mut() else { return };
        let gate = ImportGate::default();
        i.checking = gate.clone();
        let work = i.work();
        let teller = Teller { out, import: i.id, work, last: Some(News::Checked(Err(FileError::Internal))) };
        i.go_to(Step::Check, Focus::Button(0));
        i.check = Some(Check::Reading { read: 0, again: false });
        // One that does not start says so as it ends.
        let _ = std::thread::Builder::new()
            .name("datarig-import".into())
            .spawn(move || worker::check(teller, &path, &seen, &job, asker, &gate));
    }

    /// `y` on the review: every row, or none, on a session of its own.
    pub(super) fn import_start(&mut self) {
        let Some(i) = self.import.as_deref().filter(|i| i.ready()) else { return };
        if self.read_only(i.profile) {
            let n = Notice::new(Label::ImportReadOnly, Level::Error);
            if let Some(i) = self.import.as_deref_mut() {
                i.error = Some(n);
            }
            return;
        }
        // The import writes on a session of its own, which would only wait for that tab.
        if let Some(tab) = self.import.as_deref().and_then(|i| self.file_holder(Some(i.profile), None)) {
            if let Some(i) = self.import.as_deref_mut() {
                i.error = Some(Notice::new(Msg::ImportFileHeld { tab }, Level::Error));
            }
            return;
        }
        let opened = self.import_session();
        let (now, out) = (self.now(), self.import_out());
        let Some(i) = self.import.as_deref_mut() else { return };
        if let Err(n) = opened {
            i.error = Some(n);
            return;
        }
        let work = i.work();
        let (Table::Ready(facts, target), Some(mapping), Some(checked)) = (&i.about, &i.mapping, i.checked().cloned())
        else {
            return;
        };
        let job = Job::new(facts, target, mapping, i.by.clone());
        let gate = ImportGate::default();
        let (tx, rows) = import_channel(gate.clone());
        if let Some(s) = &i.session {
            s.send(DbCommand::Import { id: i.id, plan: Box::new(job.plan()), rows });
        }
        let run = Run {
            started: now,
            sent: 0,
            total: checked.new_rows(),
            committing: false,
            commit_at: None,
            mark: None,
            searching: false,
            stopping: false,
            stop_at: None,
            gate,
            ways: OnTheWay::default(),
            source: None,
        };
        let (gate, ways) = (run.gate.clone(), run.ways.clone());
        let teller = Teller { out, import: i.id, work, last: Some(News::Stopped(FileError::Internal)) };
        i.old = true;
        i.go_to(Step::Run, Focus::Button(0));
        i.run = Some(run);
        // One that does not start drops the statements' end, and the session answers that.
        let _ = std::thread::Builder::new()
            .name("datarig-import".into())
            .spawn(move || worker::send(teller, &checked, &job, tx, &gate, &ways));
    }

    /// An event of the import's session (its generation checked).
    pub(super) fn import_session_event(&mut self, ev: DbEvent) {
        let now = self.now();
        let id = self.import().map(|i| i.id);
        match ev {
            DbEvent::ImportPrepared { id: of, result } if Some(of) == id => self.import_prepared(result),
            DbEvent::KeysAsked { id: of, result } if Some(of) == id && !self.importing() => {
                if let Some(i) = self.import.as_deref_mut() {
                    if let Some(s) = i.session.take() {
                        s.close();
                    }
                    i.not_asked = result.err();
                }
            }
            // Every statement went well: from here on nothing stops it.
            DbEvent::ImportCommitting { id: of, mark } if Some(of) == id => {
                if let Some(i) = self.import.as_deref_mut()
                    && let Some(r) = i.run.as_mut().filter(|_| i.ended.is_none())
                {
                    (r.committing, r.sent, r.commit_at) = (true, r.total, Some(now));
                    r.mark = mark;
                    i.focus = Focus::Button(0);
                }
            }
            DbEvent::ImportSearching { id: of } if Some(of) == id => {
                if let Some(r) = self.import.as_deref_mut().and_then(|i| i.run.as_mut()) {
                    r.searching = true;
                }
            }
            DbEvent::Imported { id: of, result } if Some(of) == id => self.import_answered(result),
            DbEvent::Lost { error, .. } | DbEvent::ConnectFailed { error, .. } => {
                if self.importing() {
                    // An import says itself what a connection lost under it left: this one never began.
                    let failure = ImportFailure { lost: true, ..ImportFailure::before(ImportError::Db(error)) };
                    self.import_answered(Err(Box::new(failure)));
                } else if let Some(i) = self.import.as_deref_mut().filter(|i| i.asking()) {
                    let failure = ImportFailure { lost: true, ..ImportFailure::before(ImportError::Db(error)) };
                    (i.not_asked, i.session) = (Some(Box::new(failure)), None);
                } else if self.import().is_some_and(|i| matches!(i.about, Table::Reading)) {
                    self.import_prepared(Err(error));
                }
            }
            _ => {}
        }
    }

    /// A worker of the import answered.
    pub(super) fn on_import_event(&mut self, ev: ImportEvent) {
        let ImportEvent { import, work, news } = ev;
        let Some(i) = self.import.as_deref_mut().filter(|i| i.id == import && i.work == work) else { return };
        match news {
            News::Head(head) => {
                i.form.took(head);
                self.import_went_on();
            }
            // A stopped check: the next one finds the same.
            News::Other(_) if i.step != Step::Check => {}
            News::Other(head) => {
                let fine = head.as_ref().is_ok_and(|h| h.error.is_none() && !h.rows.is_empty());
                i.form.took(head);
                i.check = None;
                // Why it cannot be read is said at the first step.
                if !fine {
                    return i.go_to(Step::File, Focus::Button(0));
                }
                i.go_to(Step::Columns, Focus::List);
                i.error = Some(Notice::new(Label::ImportFileOther, Level::Warning));
                self.import_map();
                if let Some(i) = self.import.as_deref_mut() {
                    i.hold_key();
                }
            }
            News::Late { .. } if i.step != Step::Check => {}
            News::Late { keys, row } => {
                i.check = None;
                i.go_to(Step::Columns, Focus::List);
                let (Some(t), Some(m), Some(Ok(h))) = (i.target().cloned(), &mut i.mapping, &mut i.form.head) else {
                    return;
                };
                let late = keys.len() - h.width;
                let mut names: Vec<String> = keys[h.width..]
                    .iter()
                    .take(LATE_SHOWN)
                    .map(|k| crate::text::clip_escaped(&crate::text::escape_controls(k), 40))
                    .collect();
                if late > LATE_SHOWN {
                    names.push("…".into());
                }
                m.grow(&keys, &t);
                (h.width, h.names) = (keys.len(), Some(keys));
                i.mapped = Some((h.names.clone(), h.width));
                let names = names.join(", ");
                let row = datarig_i18n::fmt_count(row);
                let m = Msg::ImportLateKeys { count: late as u64, row, names };
                i.error = Some(Notice::new(m, Level::Warning));
            }
            News::Read(read) => i.reads(read, false),
            News::ReadAgain(read) => i.reads(read, true),
            News::Checked(checked) => {
                (i.at, i.top) = (0, 0);
                i.check = Some(match checked {
                    Ok(c) => Check::Done(Arc::new(c)),
                    Err(e) => Check::Failed(e),
                });
            }
            News::Sent(rows) => {
                if let Some(r) = &mut i.run {
                    r.sent = rows;
                }
            }
            News::Stopped(why) => {
                if let Some(r) = &mut i.run {
                    r.source = Some(why);
                }
            }
        }
    }

    /// The session's one answer to the import.
    fn import_answered(&mut self, result: Result<u64, Box<ImportFailure>>) {
        let Some(i) = self.import.as_deref_mut() else { return };
        let Some(r) = i.run.as_mut().filter(|_| i.ended.is_none()) else { return };
        // The reader stops at its next statement.
        r.gate.stop();
        let report = match result {
            Ok(rows) => Report::Done { rows },
            Err(f) if r.stopping && f.left == Left::Nothing => Report::Stopped { closed: false },
            Err(failure) => {
                let way = r.ways.lock().ok().and_then(|w| w.iter().find(|w| Some((w.0, w.1)) == failure.at).copied());
                Report::Failed { failure, source: r.source.take(), lines: way.map(|w| w.2) }
            }
        };
        self.import_ended(report);
    }

    /// The import ended: its report, the status bar and the Messages, which name no value.
    fn import_ended(&mut self, report: Report) {
        let now = self.now();
        let generation = self.tabs.next_generation();
        let Some(i) = self.import.as_deref_mut() else { return };
        let elapsed = i.run.as_ref().map(|r| now.saturating_duration_since(r.started)).unwrap_or_default();
        let (table, file) = (crate::text::escape_controls(&i.name()), crate::text::escape_controls(&i.file()));
        let skipped = i.checked().map_or(0, |c| c.there.count());
        let said = match &report {
            Report::Done { rows } if skipped > 0 => {
                let skipped = datarig_i18n::fmt_count(skipped);
                Notice::new(Msg::ImportDoneSkipped { count: *rows, skipped, table, file, elapsed }, Level::Success)
            }
            Report::Done { rows } => {
                Notice::new(Msg::ImportDone { count: *rows, table, file, elapsed }, Level::Success)
            }
            Report::Stopped { .. } | Report::NoAnswer => {
                Notice::new(Msg::ImportStopped { table, file, elapsed }, Level::Warning)
            }
            Report::Failed { failure, .. } if failure.left == Left::Unknown => {
                Notice::new(Msg::ImportUnknown { table, file, elapsed }, Level::Error)
            }
            Report::Failed { failure, .. }
                if matches!(failure.why, ImportError::Db(DbError::FileAstray { committed: true, .. })) =>
            {
                Notice::new(Msg::ImportNotInFile { table, file, elapsed }, Level::Error)
            }
            Report::Failed { .. } => Notice::new(Msg::ImportFailed { table, file, elapsed }, Level::Error),
        };
        if let Some(s) = i.session.take() {
            s.close();
        }
        // A late word of its session is dropped.
        i.generation = generation;
        let fine = matches!(report, Report::Done { .. });
        i.ended = Some(Ended { report, elapsed });
        i.go_to(Step::Ended, Focus::Button(0));
        self.show_status(said.clone());
        self.notices.push(said.clone());
        if !self.overlays.is_open(OverlayKind::Import) {
            self.imports.unseen = true;
            // What went wrong is not left to a line that fades: its report opens by itself.
            if !fine {
                self.overlays.push_own(Overlay::Import(Default::default()), false);
            }
        }
        self.flash(said);
    }

    /// Ask before the import is stopped; too late once the server commits.
    pub(super) fn ask_import_stop(&mut self) {
        let Some(r) = self.import().filter(|i| i.busy()).and_then(|i| i.run.as_ref()) else { return };
        if self.import_unanswered() {
            self.make_way_for_question();
            let text = Label::ImportLeaveText;
            return self.confirm(Label::ImportLeaveTitle, text, Label::ImportLeaveKeys, ConfirmAction::ImportLeave);
        }
        if r.committing || r.gate.committing() {
            return self.flash(Notice::new(Label::ImportTooLate, Level::Warning));
        }
        if r.stopping {
            return;
        }
        self.make_way_for_question();
        self.confirm(Label::ImportStopTitle, Label::ImportStopText, Label::ImportStopKeys, ConfirmAction::ImportStop);
    }

    /// `Ctrl+C` while the import's dialog is on top: stops what it does; `false`: not that dialog.
    pub(super) fn import_cancel_key(&mut self) -> bool {
        if self.overlays.top().is_none_or(|o| o.kind() != OverlayKind::Import) {
            return false;
        }
        match self.import().map(|i| (i.busy(), i.step)) {
            Some((true, _)) => self.ask_import_stop(),
            Some((_, Step::Check)) => self.import_back(),
            _ => self.close_import(),
        }
        true
    }

    /// The commit was sent so long ago that the server, or the line to it, may never answer.
    pub fn import_unanswered(&self) -> bool {
        let at = self.import().filter(|i| i.busy()).and_then(|i| i.run.as_ref()).and_then(|r| r.commit_at);
        at.is_some_and(|at| self.now().saturating_duration_since(at) >= NO_ANSWER)
    }

    /// `y` on the question: stop the import, unless its commit went out while the question was open.
    pub(super) fn import_stop_confirmed(&mut self) {
        if !self.stop_import() && self.importing() {
            self.flash(Notice::new(Label::ImportTooLate, Level::Warning));
        }
    }

    /// `y` on the question: wait no longer for the answer to the commit.
    pub(super) fn import_leave_confirmed(&mut self) {
        if self.import_unanswered() {
            self.import_ended(unknown());
        }
    }

    /// Stop the rows going in, unless the server commits already (`false`): none is kept.
    pub(super) fn stop_import(&mut self) -> bool {
        let now = self.now();
        let Some(i) = self.import.as_deref_mut().filter(|i| i.busy()) else { return false };
        let Some(r) = i.run.as_mut() else { return false };
        if !r.gate.stop() {
            r.committing = true;
            return false;
        }
        (r.stopping, r.stop_at) = (true, r.stop_at.or(Some(now)));
        if let Some(s) = &i.session {
            s.cancel();
        }
        true
    }

    /// Profile `id`'s sessions close (a disconnect, a delete, a quit): so does the import's, and
    /// an import not started yet is over.
    pub(super) fn import_session_closed(&mut self, id: ProfileId) {
        if !self.import_on(id) {
            return;
        }
        if !self.importing() {
            self.overlays.close(OverlayKind::Import);
            return self.drop_import();
        }
        let stopped = self.stop_import() || self.import().and_then(|i| i.run.as_ref()).is_some_and(|r| r.stopping);
        let report = if stopped { Report::Stopped { closed: true } } else { unknown() };
        self.import_ended(report);
    }

    /// The stop question goes once there is nothing to stop, and a stop the server does not answer ends
    /// the import: the gate keeps the session from a commit, so closing it leaves no row.
    pub(super) fn follow_import_stop(&mut self) {
        let stopped = self.import().filter(|i| i.busy()).and_then(|i| i.run.as_ref()).and_then(|r| r.stop_at);
        if stopped.is_some_and(|at| self.now().saturating_duration_since(at) >= NO_ANSWER) {
            self.import_ended(Report::NoAnswer);
        }
        let asked = self
            .overlays
            .confirm()
            .is_some_and(|c| matches!(c.action, ConfirmAction::ImportStop | ConfirmAction::ImportLeave));
        if asked && !self.importing() {
            self.overlays.close(OverlayKind::Confirm);
        }
    }

    /// What quitting or disconnecting does to the import that runs, on profile `id` if one is
    /// given.
    pub(super) fn import_at_risk(&self, id: Option<ProfileId>) -> Option<Msg> {
        let i = self.import().filter(|i| i.busy() && id.is_none_or(|id| i.profile == id))?;
        let table = crate::text::escape_controls(&i.name());
        let committing = i.run.as_ref().is_some_and(|r| r.committing);
        Some(if committing { Msg::ImportRiskCommitting { table } } else { Msg::ImportRisk { table } })
    }

    /// The status bar's line while rows go in, and its shorter form.
    pub fn import_status_line(&self) -> Option<(Localized, String)> {
        let i = self.import().filter(|i| i.busy())?;
        let r = i.run.as_ref()?;
        let table = crate::text::escape_controls(&i.name());
        let percent = (r.sent * 100 / r.total.max(1)).to_string();
        let long = self.i18n.msg(&Msg::ImportStatus { table, percent: percent.clone() });
        Some((long, self.i18n.msg(&Msg::ImportStatusShort { percent }).to_string()))
    }

    /// The status bar shows the import: a click on it shows its dialog.
    pub(super) fn import_status_shown(&self) -> bool {
        let said = |m: &Msg| {
            matches!(
                m,
                Msg::ImportDone { .. }
                    | Msg::ImportDoneSkipped { .. }
                    | Msg::ImportStopped { .. }
                    | Msg::ImportFailed { .. }
                    | Msg::ImportUnknown { .. }
                    | Msg::ImportNotInFile { .. }
            )
        };
        self.importing() || (self.import.is_some() && self.status.as_ref().is_some_and(|s| said(&s.msg)))
    }
}
