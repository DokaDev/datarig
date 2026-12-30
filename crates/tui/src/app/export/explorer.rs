//! The explorer's export of tables, as the user sees it: `Export tables…` in a row's menu,
//! `Space r e` or `:export` with the explorer focused, on a table, a view, the Tables or Views
//! group or a schema (MySQL and MariaDB: a database). The export dialog opens in its tables form
//! ([`TablesForm`]): the tables of the schema, preselected from what was chosen, ticked on or off
//! in a checklist ([`Checklist`]); the format and its options as a tab's export has them; a
//! folder (a file for one table). Under the tables it says what the export will read: the
//! server's estimates, the partitions left out because their table's file holds their rows (read
//! from the server as the dialog opens), how each table is read (its key is read ahead on the
//! metadata session for up to [`READ_AHEAD`] tables), that the files do not share one moment in
//! time, and the environment's rule. Under the folder: the files' names, and the names that had
//! to change.
//!
//! Export waits until it is read which tables are partitions of others, then looks on a worker for
//! the files already there (only possible in a folder the user picked) and asks once before
//! replacing them (`Enter` keeps them), then asks once what the job asks to agree to (views, a
//! read-only or prod-like environment; `Enter` cancels), then starts the job
//! ([`App::start_tables_export`]). The dialog becomes its progress view: a line per table, the
//! counts and the time; `Esc` hides it (the status bar counts on, a click on it, `:export` or the
//! explorer's `Show export` shows it again), `Ctrl+C` or Stop asks before it stops the job. At the
//! end it is the job's summary until closed; ended while hidden, the status bar and the Messages
//! say so and the summary can be shown again until the next export.

use super::*;
use crate::app::explorer::{Row as ExplorerRow, RowKind};
use crate::app::export_form::{ExportField, ExportForm};
use crate::app::overlay::{Confirm, ConfirmAction};
use crate::widgets::text_input::InputResult;
use crate::widgets::tree::{Children as Listed, Group, Node, Structure, Tree};
use datarig_core::driver::{Children, SchemaObjects};
use datarig_core::export::tables::{Chosen, Entry, Kind as TableKind, LeftOut, file_names, preselect, untick_children};
use ratatui::layout::Position;
use std::collections::HashSet;
use std::path::Path;

/// The most ticked tables whose keys the dialog reads ahead; above it, how each table is read is
/// said to be chosen as it starts.
pub const READ_AHEAD: usize = 50;

/// The file names the folder's note lists before `…`.
const NAMES_SHOWN: usize = 4;

/// The partitions a note of a table left out lists before `…`.
const LEFT_OUT_SHOWN: usize = 3;

/// What the explorer's cursor chose to export.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Picked {
    Object(String),
    Tables,
    Views,
    Schema,
}

impl Picked {
    fn chosen(&self) -> Chosen<'_> {
        match self {
            Picked::Object(name) => Chosen::Object(name),
            Picked::Tables => Chosen::Tables,
            Picked::Views => Chosen::Views,
            Picked::Schema => Chosen::Schema,
        }
    }
}

/// What an explorer row exports.
#[derive(Clone, Debug)]
struct Target {
    profile: ProfileId,
    /// Another database's node (not the profile's own).
    database: Option<String>,
    schema: String,
    picked: Picked,
}

/// Which tables are parts of others, as read when the dialog opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Parts {
    /// Asked with this id.
    Reading(u64),
    Read,
    /// Why it could not be read.
    Failed(String),
}

/// The tables form of the export dialog.
pub struct TablesForm {
    pub profile: ProfileId,
    pub database: Option<String>,
    pub schema: String,
    /// The connection and database, as the Tables field's hint says them.
    pub place: String,
    /// Every table, then every view, of the schema; ticked: exported.
    pub entries: Vec<Entry>,
    /// The entries left out because a ticked table's read has their rows.
    pub left_out: Vec<LeftOut>,
    pub parts: Parts,
    /// It was opened on one object: while that one alone is ticked, it is written to a file.
    single: bool,
    /// The folder's (or file's) stem of the default path.
    stem: String,
    pub checklist: Option<Checklist>,
    /// It shows the job's progress (and at its end, its summary).
    pub progress: Option<TablesProgress>,
    /// Export was pressed: what waits for the check of the files there or for an answer.
    pending: Option<Pending>,
}

/// An export asked for, waiting for the files' check or for the user's answer.
struct Pending {
    req: TablesRequest,
    check: u64,
    found: Vec<PathBuf>,
}

/// The progress view's own state.
#[derive(Clone, Debug, Default)]
pub struct TablesProgress {
    /// The first table line shown, once the user scrolled (`None`: it follows the table being
    /// written).
    pub scroll: Option<usize>,
    /// The table lines as last drawn: the first, and how many fit.
    pub shown: (usize, usize),
}

/// The checklist over the dialog: the ticks as changed so far (applied on `Enter`).
pub struct Checklist {
    pub ticks: Vec<bool>,
    pub filter: TextInput,
    /// The filter has the keyboard.
    pub filtering: bool,
    /// The selected entry, among those shown.
    pub at: usize,
    /// The first line drawn (entries and the Views heading).
    pub top: usize,
    /// How many lines fit, as last drawn.
    pub page: usize,
    /// Where each entry was drawn (its index), for the mouse.
    pub hits: Vec<(Rect, usize)>,
    pub area: Rect,
}

/// A line of the checklist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckLine {
    /// The heading before the views.
    Views,
    Entry(usize),
}

impl Checklist {
    /// The entries the filter shows, in order.
    pub fn shown(&self, entries: &[Entry]) -> Vec<usize> {
        let q = self.filter.text().trim().to_lowercase();
        (0..entries.len()).filter(|i| q.is_empty() || entries[*i].name.to_lowercase().contains(&q)).collect()
    }

    /// The lines drawn: the entries shown, the Views heading before the first view.
    pub fn lines(&self, entries: &[Entry]) -> Vec<CheckLine> {
        let mut out = Vec::new();
        let mut heading = false;
        for i in self.shown(entries) {
            if !heading && is_view(&entries[i].kind) {
                heading = true;
                out.push(CheckLine::Views);
            }
            out.push(CheckLine::Entry(i));
        }
        out
    }

    fn step(&mut self, n: usize, d: isize) {
        if n == 0 {
            self.at = 0;
            return;
        }
        self.at = (self.at as isize + d).clamp(0, n as isize - 1) as usize;
    }
}

impl TablesForm {
    /// The entries ticked.
    pub fn ticked(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.ticked)
    }

    /// One table is written to a file (opened on it, and it alone is ticked).
    pub fn one(&self) -> bool {
        self.single && self.ticked().count() == 1
    }

    /// The progress view of the job.
    pub fn in_progress(&self) -> bool {
        self.progress.is_some()
    }

    /// The default path: `<folder><stem>-<stamp>/`, or for one table its file.
    pub fn default_text(&self, folder: &str, stamp: &str, ext: &str) -> String {
        match self.ticked().next().filter(|_| self.one()) {
            Some(e) => format!("{folder}{}-{stamp}.{ext}", file_stem(&e.name)),
            None => format!("{folder}{}-{stamp}/", self.stem),
        }
    }
}

/// A view (anything listed that is not a table): never read by a key.
fn is_view(k: &TableKind) -> bool {
    matches!(k, TableKind::View | TableKind::Materialized | TableKind::Foreign)
}

/// `names` joined for a sentence, cut after `max` with `…`.
fn listed(names: &[String], max: usize) -> String {
    let mut s = names.iter().take(max).cloned().collect::<Vec<_>>().join(", ");
    if names.len() > max {
        s.push_str(", …");
    }
    s
}

/// `d` as `m:ss`, `h:mm:ss` from an hour.
pub fn clock(d: Duration) -> String {
    let s = d.as_secs();
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", (s / 60) % 60, s % 60),
    }
}

impl App {
    /// What explorer row `r` exports: a table, a view, the Tables or Views group or a schema
    /// of a database's tree (its objects listed or not).
    fn explorer_export_target(&self, r: &ExplorerRow) -> Option<Target> {
        let (profile, database, node) = match &r.kind {
            RowKind::Node(id, n) => (*id, None, *n),
            RowKind::AuxNode(id, db, n) => (*id, Some(db.clone()), *n),
            _ => return None,
        };
        let tree = self.export_tree(profile, database.as_deref())?;
        let (i, picked) = match node {
            Node::Schema(i) => (i, Picked::Schema),
            Node::Group(i, Group::Tables) => (i, Picked::Tables),
            Node::Group(i, Group::Views) => (i, Picked::Views),
            Node::Object(i, g, j) => (i, Picked::Object(tree.object_name(i, g, j)?.1)),
            _ => return None,
        };
        let schema = tree.schemas.get(i)?.name.clone();
        Some(Target { profile, database, schema, picked })
    }

    /// The schema tree of profile `id`'s database `db` (`None`: its own).
    fn export_tree(&self, id: ProfileId, db: Option<&str>) -> Option<&Tree> {
        match db {
            None => self.conns.get(id).map(|c| &c.tree),
            Some(d) => self.conns.aux(id, d).map(|a| &a.tree),
        }
    }

    /// The label of the explorer menu's export item on row `r`, `None` where it is not offered.
    pub(in crate::app) fn explorer_export_label(&self, r: &ExplorerRow) -> Option<Label> {
        if self.tables_exporting() || self.exports.tables_unseen {
            return Some(Label::MenuShowExport);
        }
        let t = self.explorer_export_target(r)?;
        let view = |name: &str| {
            self.export_tree(t.profile, t.database.as_deref())
                .and_then(|tree| tree.schemas.iter().find(|s| s.name == t.schema))
                .is_some_and(|s| matches!(&s.children, Listed::Loaded { views, .. } if views.iter().any(|v| v == name)))
        };
        Some(match &t.picked {
            Picked::Object(name) if view(name) => Label::MenuExportView,
            Picked::Object(_) => Label::MenuExportTable,
            Picked::Views => Label::MenuExportViews,
            Picked::Tables | Picked::Schema => Label::MenuExportTables,
        })
    }

    /// `Space r e`, the menu's item or `:export` with the explorer focused: the progress view
    /// while a job runs (its summary when it ended hidden and was not shown since), else the tables form for the row under the cursor (or why not).
    pub(in crate::app) fn explorer_export(&mut self) {
        if self.tables_exporting() || self.exports.tables_unseen {
            return self.show_tables_export();
        }
        let target = self.explorer_row().and_then(|r| self.explorer_export_target(&r));
        let Some(t) = target else {
            return self.flash(Notice::new(Label::ExportTablesNotHere, Level::Warning));
        };
        self.open_tables_form(t);
    }

    /// The tables form for `t`, once its schema's objects are listed (else they are asked for,
    /// and the user is told to try again).
    fn open_tables_form(&mut self, t: Target) {
        let listed = self.export_tree(t.profile, t.database.as_deref()).and_then(|tree| {
            let s = tree.schemas.iter().find(|s| s.name == t.schema)?;
            match &s.children {
                Listed::Loaded { tables, views, materialized, stats, changing, .. } => Some(Ok(SchemaObjects {
                    tables: tables.clone(),
                    views: views.clone(),
                    materialized: materialized.clone(),
                    stats: stats.clone(),
                    changing: *changing,
                })),
                Listed::Loading => Some(Err(false)),
                Listed::NotLoaded | Listed::Failed(_) => Some(Err(true)),
            }
        });
        let objects = match listed {
            Some(Ok(o)) => o,
            Some(Err(ask)) => {
                if ask {
                    self.export_list_objects(&t);
                }
                let m = Msg::ExportTablesListing { schema: t.schema.clone() };
                return self.flash(Notice::new(m, Level::Info));
            }
            None => return self.flash(Notice::new(Label::ExportTablesNotHere, Level::Warning)),
        };
        let entries = preselect(t.picked.chosen(), &objects);
        if !entries.iter().any(|e| e.ticked) {
            let m = Msg::ExportTablesNoneListed { schema: t.schema.clone() };
            return self.flash(Notice::new(m, Level::Warning));
        }
        let profile = self.profile(t.profile);
        // A database file's stem (SQLite), else the schema (MySQL and MariaDB: the database).
        let stem = profile
            .and_then(|p| p.path.as_deref())
            .and_then(|p| Path::new(p).file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| t.schema.clone());
        let database = t.database.clone().unwrap_or_else(|| self.own_database(t.profile));
        let place = format!("{} / {database}", profile.map(|p| p.name.as_str()).unwrap_or_default());
        self.exports.seq += 1;
        let ask = self.exports.seq;
        let part = TablesForm {
            profile: t.profile,
            database: t.database.clone(),
            schema: t.schema.clone(),
            place,
            entries,
            left_out: Vec::new(),
            parts: Parts::Reading(ask),
            single: matches!(t.picked, Picked::Object(_)),
            stem: file_stem(&stem),
            checklist: None,
            progress: None,
            pending: None,
        };
        let folder = if self.home().is_some() { "~/Downloads/".to_string() } else { String::new() };
        let stamp = datarig_core::local_time::file_stamp(std::time::SystemTime::now());
        let form = ExportForm::for_tables(crate::app::copy::Intent::of(self.tab()), folder, stamp, part);
        self.overlays.close(OverlayKind::WhichKey);
        self.overlays.close(OverlayKind::Commands);
        self.overlays.push(Overlay::Export(Box::new(form)));
        self.export_meta_send(t.profile, t.database.as_deref(), DbCommand::LoadChildren { id: ask, schema: t.schema });
        self.tables_read_keys();
    }

    /// Ask for the objects of `t`'s schema, as opening it does.
    fn export_list_objects(&mut self, t: &Target) {
        let action = crate::widgets::tree::TreeAction::LoadObjects(t.schema.clone());
        let tree = match &t.database {
            None => self.conns.get_mut(t.profile).map(|c| &mut c.tree),
            Some(db) => self.conns.aux_mut(t.profile, db).map(|a| &mut a.tree),
        };
        if let Some(s) = tree.and_then(|tree| tree.schemas.iter_mut().find(|s| s.name == t.schema)) {
            s.children = Listed::Loading;
        }
        match &t.database {
            None => self.tree_action(t.profile, action),
            Some(db) => self.aux_tree_action(t.profile, &db.clone(), action),
        }
    }

    /// Send `cmd` on the metadata session of profile `id`'s database `db` (`None`: its own).
    fn export_meta_send(&mut self, id: ProfileId, db: Option<&str>, cmd: DbCommand) {
        match db {
            None => self.send_meta(id, cmd),
            Some(d) => {
                self.ensure_aux(id, d);
                if let Some(s) = self.conns.aux(id, d).and_then(|a| a.session.as_ref()) {
                    s.send(cmd);
                }
            }
        }
    }

    /// The structures of the ticked tables (up to [`READ_AHEAD`]) the tree has not read are
    /// asked for: the dialog says how each will be read.
    fn tables_read_keys(&mut self) {
        let Some(t) = self.overlays.export_form().and_then(|f| f.tables.as_deref()) else { return };
        let ticked: Vec<String> = t.ticked().filter(|e| !is_view(&e.kind)).map(|e| e.name.clone()).collect();
        let (pid, db, schema) = (t.profile, t.database.clone(), t.schema.clone());
        if ticked.len() > READ_AHEAD || !self.structure_on(pid) {
            return;
        }
        for name in ticked {
            let key = (schema.clone(), name.clone());
            let tree = match &db {
                None => self.conns.get_mut(pid).map(|c| &mut c.tree),
                Some(d) => self.conns.aux_mut(pid, d).map(|a| &mut a.tree),
            };
            let Some(tree) = tree else { return };
            // Read already, or being read (a failure is read again).
            if tree.structures.get(&key).is_some_and(|v| !matches!(v.structure, Structure::Failed(_))) {
                continue;
            }
            tree.structure_loading(&schema, &name);
            self.export_meta_send(pid, db.as_deref(), DbCommand::LoadStructure { schema: schema.clone(), table: name });
        }
    }

    /// The export dialog that is open waits for the structure of `schema.table` in `profile`'s
    /// `database`, to say how its rows will be read.
    pub(in crate::app) fn export_dialog_awaits(
        &self,
        profile: ProfileId,
        database: Option<&str>,
        schema: &str,
        table: &str,
    ) -> bool {
        let Some(f) = self.overlays.export_form() else { return false };
        let of_form = match f.tables.as_deref() {
            Some(t) => {
                t.profile == profile
                    && t.database.as_deref() == database
                    && t.schema == schema
                    && t.ticked().any(|e| e.name == table)
            }
            None => {
                database.is_none()
                    && self
                        .export_keyset_table(f.tab)
                        .is_some_and(|(p, t)| p == profile && t.schema == schema && t.name == table)
            }
        };
        of_form && self.export_tree(profile, database).is_some_and(|t| t.structure_awaited(schema, table))
    }

    /// The parts of the schema's tables came (`id`: the ask): the parts of a ticked table are
    /// left out, its file has their rows.
    pub(in crate::app) fn tables_children_came(&mut self, id: u64, result: Result<Children, DbError>) {
        let text = match &result {
            Err(e) => self.db_error_text(e),
            Ok(_) => String::new(),
        };
        let Some(f) = self.overlays.export_form_mut() else { return };
        let Some(t) = f.tables.as_deref_mut() else { return };
        if t.parts != Parts::Reading(id) {
            return;
        }
        // Export waited for this: it can be pressed again.
        if f.error.as_ref().is_some_and(|(_, n)| n.msg == Label::ExportTablesPartsWait.into()) {
            f.error = None;
        }
        match result {
            Ok(children) => {
                t.left_out = untick_children(&mut t.entries, &children);
                let parents: HashSet<&String> = children.values().filter_map(|a| a.first()).collect();
                for e in t.entries.iter_mut().filter(|e| e.kind == TableKind::Table && parents.contains(&e.name)) {
                    e.kind = TableKind::Partitioned;
                }
                t.parts = Parts::Read;
            }
            Err(_) => t.parts = Parts::Failed(text),
        }
    }

    /// The tables form still shows what it can export: its profile is connected.
    pub(in crate::app) fn tables_form_holds(&self, t: &TablesForm) -> bool {
        t.in_progress() || self.conns.is_connected(t.profile)
    }

    /// The structure the tree has of `name`, if it was read.
    fn export_structure(&self, t: &TablesForm, name: &str) -> Option<&Structure> {
        let tree = self.export_tree(t.profile, t.database.as_deref())?;
        tree.structures.get(&(t.schema.clone(), name.to_string())).map(|v| &v.structure)
    }

    /// The Tables field's value: how many are ticked (one table: its name).
    pub(crate) fn tables_value(&self, t: &TablesForm) -> String {
        if t.one() {
            let name = t.ticked().next().map(|e| e.name.as_str()).unwrap_or_default();
            return format!("{}.{name}", t.schema);
        }
        let count = t.ticked().count() as u64;
        let views = t.ticked().any(|e| is_view(&e.kind));
        let m = match views {
            true => Msg::ExportTablesPickedViews { count, total: t.entries.len().to_string() },
            false => {
                let total = t.entries.iter().filter(|e| !is_view(&e.kind)).count().to_string();
                Msg::ExportTablesPicked { count, total }
            }
        };
        self.i18n.msg(&m).to_string()
    }

    /// The Tables field's hint.
    pub(crate) fn tables_hint(&self, t: &TablesForm) -> String {
        match t.one() {
            true => self.i18n.label(Label::ExportTablesOneHint).to_string(),
            false => format!("{} · {}", t.schema, t.place),
        }
    }

    /// The dialog's title.
    pub(crate) fn tables_title(&self, t: &TablesForm) -> Localized {
        match t.ticked().next().filter(|_| t.one()) {
            Some(e) => self.i18n.msg(&Msg::ExportDialogTitle { name: e.name.clone() }),
            None => {
                let count = t.ticked().count() as u64;
                self.i18n.msg(&Msg::ExportTablesTitle { count, schema: t.schema.clone() })
            }
        }
    }

    /// The notes under the Tables field: the estimates, what is left out, how each table is
    /// read, that the files do not share one moment, and the environment's rule.
    pub(crate) fn tables_notes(&self, t: &TablesForm) -> Vec<Notice> {
        let info = |m: Msg| Notice::new(m, Level::Info);
        let mut out = Vec::new();
        let ticked: Vec<&Entry> = t.ticked().collect();
        let estimates: Vec<u64> = ticked.iter().filter_map(|e| e.rows).collect();
        if !estimates.is_empty() {
            let count = estimates.iter().sum();
            out.push(info(match t.one() {
                true => Msg::ExportConfirmEstimate { count },
                false => Msg::ExportTablesEstimate { count },
            }));
        }
        match &t.parts {
            Parts::Reading(_) => out.push(info(Label::ExportTablesReadingParts.into())),
            Parts::Failed(error) => {
                out.push(Notice::new(Msg::ExportTablesPartsFailed { error: error.clone() }, Level::Warning))
            }
            Parts::Read => {
                // Each table whose parts are left out (and still ticked), with them.
                let mut by: Vec<(&str, Vec<String>)> = Vec::new();
                let unticked = |n: &str| t.entries.iter().any(|e| e.name == n && !e.ticked);
                let ticked_name = |n: &str| t.entries.iter().any(|e| e.name == n && e.ticked);
                for l in t.left_out.iter().filter(|l| unticked(&l.name) && ticked_name(&l.with)) {
                    match by.iter_mut().find(|(w, _)| *w == l.with) {
                        Some((_, v)) => v.push(l.name.clone()),
                        None => by.push((&l.with, vec![l.name.clone()])),
                    }
                }
                for (parent, names) in by {
                    let m = Msg::ExportTablesLeftOut {
                        count: names.len() as u64,
                        names: listed(&names, LEFT_OUT_SHOWN),
                        parent: parent.to_string(),
                    };
                    out.push(info(m));
                }
            }
        }
        out.extend(self.tables_method_notes(t, &ticked));
        if ticked.len() > 1 {
            out.push(Notice::new(Label::ExportTablesSnapshot, Level::Warning));
        }
        let views = ticked.iter().filter(|e| is_view(&e.kind)).count() as u64;
        if views > 0 {
            out.push(Notice::new(Msg::ExportTablesViewsAsk { count: views }, Level::Warning));
        }
        let rules = self.rules_of(t.profile);
        if rules.read_only || rules.confirm.writes() {
            let environment =
                self.environment_name(t.profile).unwrap_or_else(|| datarig_core::policy::DEFAULT.to_string());
            out.push(Notice::new(Msg::ExportNoteEnvironment { environment }, Level::Warning));
        }
        out
    }

    /// How the ticked tables will be read, as far as their keys are known.
    fn tables_method_notes(&self, t: &TablesForm, ticked: &[&Entry]) -> Vec<Notice> {
        let info = |m: Msg| vec![Notice::new(m, Level::Info)];
        let tables: Vec<&&Entry> = ticked.iter().filter(|e| !is_view(&e.kind)).collect();
        let views: Vec<String> = ticked.iter().filter(|e| is_view(&e.kind)).map(|e| e.name.clone()).collect();
        if tables.len() > READ_AHEAD || (!tables.is_empty() && !self.structure_on(t.profile)) {
            return info(Label::ExportTablesMethodLater.into());
        }
        let (mut keyed, mut plain, mut reading) = (0u64, views, 0u64);
        for e in &tables {
            match self.export_structure(t, &e.name) {
                Some(Structure::Loaded(s)) if keyset::table_key(s).is_ok() => keyed += 1,
                Some(Structure::Loaded(_)) => plain.push(e.name.clone()),
                Some(Structure::Loading) => reading += 1,
                // Not known: chosen as the table starts.
                Some(Structure::Failed(_)) | None => return info(Label::ExportTablesMethodLater.into()),
            }
        }
        if reading > 0 {
            return info(match t.one() {
                true => Label::ExportReadingKey.into(),
                false => Msg::ExportTablesReadingKeys { count: reading },
            });
        }
        let one = |e: &Entry| format!("{}.{}", t.schema, e.name);
        match (keyed, plain.len()) {
            (0, 0) => Vec::new(),
            (_, 0) if t.one() => {
                info(Msg::ExportNoteKeyset { table: tables.first().map(|e| one(e)).unwrap_or_default() })
            }
            (_, 0) => info(Msg::ExportTablesMethodKeyed { count: keyed }),
            (0, n) => info(Msg::ExportTablesMethodPlain { count: n as u64 }),
            (k, n) => info(Msg::ExportTablesMethodMixed {
                count: n as u64,
                keyed: k.to_string(),
                names: listed(&plain, NAMES_SHOWN),
            }),
        }
    }

    /// The notes under the Format field: an UPDATE needs each table's key.
    pub(crate) fn tables_format_notes(&self, f: &ExportForm) -> Vec<Notice> {
        match f.format {
            ExportFormat::SqlUpdate => vec![Notice::new(Label::ExportTablesUpdateKey, Level::Info)],
            _ => Vec::new(),
        }
    }

    /// The notes under the Folder field: the files' names (the first few), and the names that
    /// had to change.
    pub(crate) fn tables_path_notes(&self, f: &ExportForm) -> Vec<Notice> {
        let Some(t) = f.tables.as_deref() else { return Vec::new() };
        if t.one() {
            return Vec::new();
        }
        let ticked: Vec<&str> = t.ticked().map(|e| e.name.as_str()).collect();
        let files = file_names(None, &ticked, f.format.extension());
        let names: Vec<String> = files.iter().map(|n| n.name.clone()).collect();
        let count = names.len() as u64;
        let names_text = listed(&names, NAMES_SHOWN);
        let new = f.path.text().trim() == f.default_text();
        let mut out = vec![Notice::new(
            match new {
                true => Msg::ExportTablesFilesNew { count, names: names_text },
                false => Msg::ExportTablesFilesIn { count, names: names_text },
            },
            Level::Info,
        )];
        let renamed: Vec<String> = ticked
            .iter()
            .zip(&files)
            .filter(|(_, n)| n.changed)
            .map(|(t, n)| {
                let m = Msg::ExportTablesRenamedOne { table: t.to_string(), file: n.name.clone() };
                self.i18n.msg(&m).to_string()
            })
            .collect();
        if !renamed.is_empty() {
            out.push(Notice::new(Msg::ExportTablesRenamed { names: renamed.join(", ") }, Level::Info));
        }
        out
    }

    /// `Enter` (or a click) on the Tables field: the checklist, with the ticks as they are.
    pub(in crate::app) fn open_tables_checklist(&mut self) {
        let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) else { return };
        t.checklist = Some(Checklist {
            ticks: t.entries.iter().map(|e| e.ticked).collect(),
            filter: TextInput::default(),
            filtering: false,
            at: 0,
            top: 0,
            page: 0,
            hits: Vec::new(),
            area: Rect::default(),
        });
    }

    /// The checklist's ticks become the dialog's: a default path follows (one table's file, or
    /// a folder), and the keys of the new ones are read.
    fn tables_checklist_done(&mut self) {
        let Some(f) = self.overlays.export_form_mut() else { return };
        let was = f.default_text();
        let Some(t) = f.tables.as_deref_mut() else { return };
        let Some(c) = t.checklist.take() else { return };
        for (e, tick) in t.entries.iter_mut().zip(c.ticks) {
            e.ticked = tick;
        }
        if f.path.text() == was {
            let now = f.default_text();
            f.set_path(&now);
        }
        f.error = None;
        self.tables_read_keys();
    }

    /// Keys of the tables form that are its own: the checklist's while it is open, the progress
    /// view's. `true`: taken.
    pub(in crate::app) fn tables_form_key(&mut self, key: KeyEvent) -> bool {
        let Some(t) = self.overlays.export_form().and_then(|f| f.tables.as_deref()) else { return false };
        if t.in_progress() {
            self.tables_progress_key(key);
            return true;
        }
        if t.checklist.is_none() {
            return false;
        }
        self.tables_checklist_key(key);
        true
    }

    fn tables_checklist_key(&mut self, key: KeyEvent) {
        let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) else { return };
        let entries = &t.entries;
        let Some(c) = t.checklist.as_mut() else { return };
        let shown = c.shown(entries);
        let n = shown.len();
        if c.filtering {
            match key.code {
                KeyCode::Esc => {
                    c.filter.set("");
                    c.filtering = false;
                }
                KeyCode::Enter | KeyCode::Tab => c.filtering = false,
                KeyCode::Down => {
                    c.filtering = false;
                    c.step(n, 1);
                }
                KeyCode::Up => c.step(n, -1),
                _ => {
                    if c.filter.handle_key(&key) == InputResult::Changed {
                        c.at = 0;
                        c.top = 0;
                    }
                }
            }
            return;
        }
        let page = c.page.max(1) as isize;
        match key.code {
            KeyCode::Esc => t.checklist = None,
            KeyCode::Enter => self.tables_checklist_done(),
            KeyCode::Char('j') | KeyCode::Down => c.step(n, 1),
            KeyCode::Char('k') | KeyCode::Up => c.step(n, -1),
            KeyCode::PageDown => c.step(n, page),
            KeyCode::PageUp => c.step(n, -page),
            KeyCode::Char('g') | KeyCode::Home => c.at = 0,
            KeyCode::Char('G') | KeyCode::End => c.at = n.saturating_sub(1),
            KeyCode::Char(' ') => {
                if let Some(i) = shown.get(c.at) {
                    c.ticks[*i] = !c.ticks[*i];
                }
            }
            // Every row shown, or none when every one is ticked already.
            KeyCode::Char('a') => {
                let all = shown.iter().all(|i| c.ticks[*i]);
                for i in &shown {
                    c.ticks[*i] = !all;
                }
            }
            KeyCode::Char('/') => c.filtering = true,
            _ => {}
        }
    }

    /// The mouse on the tables form's own parts: the checklist (a click ticks the row there, the
    /// wheel moves the selection), the progress view (its buttons, the wheel). `true`: taken.
    pub(in crate::app) fn tables_form_mouse(&mut self, m: MouseEvent) -> bool {
        let now = self.now();
        let Some(f) = self.overlays.export_form_mut() else { return false };
        let Some(t) = f.tables.as_deref_mut() else { return false };
        let (x, y) = (m.column, m.row);
        if let Some(p) = t.progress.as_mut() {
            let d = match m.kind {
                MouseEventKind::ScrollDown => 3,
                MouseEventKind::ScrollUp => -3,
                _ => 0,
            };
            if d != 0 {
                let top = p.scroll.unwrap_or(p.shown.0) as isize + d;
                p.scroll = Some(top.max(0) as usize);
                return true;
            }
            match f.buttons.press(m.kind, x, y, now) {
                Some(0) => self.tables_progress_button(false),
                Some(_) => self.tables_progress_button(true),
                None => {}
            }
            return true;
        }
        let entries = &t.entries;
        let Some(c) = t.checklist.as_mut() else { return false };
        // The wheel moves the selection a row (the list follows it), as in the list pickers.
        let n = c.shown(entries).len();
        match m.kind {
            MouseEventKind::ScrollDown => c.step(n, 1),
            MouseEventKind::ScrollUp => c.step(n, -1),
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some((_, i)) = c.hits.iter().find(|(r, _)| r.contains(Position::new(x, y))).copied() {
                    c.ticks[i] = !c.ticks[i];
                    c.at = c.shown(entries).iter().position(|s| *s == i).unwrap_or(c.at);
                }
            }
            _ => {}
        }
        true
    }

    /// Export: the request, or why not at the field to change; then the check of the files
    /// already there.
    pub(in crate::app) fn tables_form_submit(&mut self) {
        let (home, folder) = (self.home(), self.export_folder());
        let Some(f) = self.overlays.export_form() else { return };
        let Some(t) = f.tables.as_deref() else { return };
        let fail = |field: ExportField, n: Notice| -> Result<TablesRequest, Box<(ExportField, Notice)>> {
            Err(Box::new((field, n)))
        };
        let req = (|| {
            // Until it is read which tables are partitions of others, the ticks may still hold a
            // partition with its table: Export waits (read or failed, it goes on; a failure says
            // what that means under Tables).
            if matches!(t.parts, Parts::Reading(_)) {
                return fail(ExportField::Tables, Notice::new(Label::ExportTablesPartsWait, Level::Error));
            }
            let csv = f.delimited()?;
            let tables: Vec<(String, TableKind)> = t.ticked().map(|e| (e.name.clone(), e.kind.clone())).collect();
            if tables.is_empty() {
                return fail(ExportField::Tables, Notice::new(Label::ExportTablesNone, Level::Error));
            }
            let one = t.one();
            let none = if one { Label::ExportDialogNoPath } else { Label::ExportTablesNoFolder };
            let Some(path) = expand_path(f.path.text(), home.as_deref(), &folder) else {
                return fail(ExportField::Path, Notice::new(none, Level::Error));
            };
            Ok(TablesRequest {
                profile: t.profile,
                database: t.database.clone(),
                schema: t.schema.clone(),
                tables,
                format: f.format,
                csv,
                target: if one { TablesTarget::File(path) } else { TablesTarget::Folder(path) },
                replace: HashSet::new(),
                confirmed: false,
            })
        })();
        let req = match req {
            Ok(r) => r,
            Err(e) => {
                let (field, n) = *e;
                if let Some(f) = self.overlays.export_form_mut() {
                    f.focus = field;
                    f.error = Some((field, n));
                }
                return;
            }
        };
        let check = self.check_tables_targets(&req);
        if let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) {
            t.pending = Some(Pending { req, check, found: Vec::new() });
        }
    }

    /// The check of the files there answered (`check`): a question when some are, else on.
    pub(in crate::app) fn tables_targets_came(&mut self, check: u64) {
        let found = self.tables_targets_found(check).map(<[PathBuf]>::to_vec).unwrap_or_default();
        let home = self.home();
        let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) else { return };
        let Some(p) = t.pending.as_mut().filter(|p| p.check == check) else { return };
        if found.is_empty() {
            return self.tables_form_start();
        }
        p.found = found.clone();
        let (text, details) = match &p.req.target {
            TablesTarget::File(path) => {
                let path = crate::app::key_picker::shown(path, home.as_deref());
                (Msg::ExportReplaceText { path }, Vec::new())
            }
            TablesTarget::Folder(dir) => {
                let total = p.req.tables.len() as u64;
                let names: Vec<String> =
                    found.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
                let count = found.len() as u64;
                let text = Msg::ExportTablesReplaceText {
                    count,
                    total: total.to_string(),
                    folder: crate::app::key_picker::shown_folder(dir, home.as_deref()),
                    names: listed(&names, 8),
                };
                let new = total.saturating_sub(count);
                (text, if new > 0 { vec![Msg::ExportTablesReplaceNew { count: new }] } else { Vec::new() })
            }
        };
        let title = Label::ExportTablesReplaceTitle;
        self.tables_ask(title, text, details, Label::ExportReplaceKeys, ConfirmAction::TablesReplace);
    }

    /// Ask `text` (with `details`) over the dialog: it takes keys only a moment after it shows.
    fn tables_ask(&mut self, title: Label, text: Msg, details: Vec<Msg>, keys: Label, action: ConfirmAction) {
        self.make_way_for_question();
        self.overlays.push_armed(Overlay::Confirm(Confirm {
            title,
            text,
            details,
            keys,
            action,
            folder: None,
            path: None,
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
    }

    /// The question about the files there was answered: `y` replaces those, else the dialog
    /// stays as it was.
    pub(in crate::app) fn tables_replace_answered(&mut self, yes: bool) {
        let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) else { return };
        if !yes {
            t.pending = None;
            return;
        }
        if let Some(p) = t.pending.as_mut() {
            p.req.replace = p.found.iter().cloned().collect();
        }
        self.tables_form_start();
    }

    /// The question about what the job reads was answered: `y` starts it.
    pub(in crate::app) fn tables_start_answered(&mut self, yes: bool) {
        let Some(t) = self.overlays.export_form_mut().and_then(|f| f.tables.as_deref_mut()) else { return };
        match (yes, t.pending.as_mut()) {
            (true, Some(p)) => p.req.confirmed = true,
            _ => {
                t.pending = None;
                return;
            }
        }
        self.tables_form_start();
    }

    /// Start the pending export: the dialog becomes its progress view, or asks what the job
    /// asks, or says why not.
    fn tables_form_start(&mut self) {
        let Some(f) = self.overlays.export_form_mut() else { return };
        let path = f.path.text().trim().to_string();
        let Some(t) = f.tables.as_deref_mut() else { return };
        let Some(req) = t.pending.as_ref().map(|p| p.req.clone()) else { return };
        match self.start_tables_export(req) {
            Ok(()) => {
                self.exports.tables_folder = path;
                if let Some(f) = self.overlays.export_form_mut() {
                    f.focus = ExportField::Export;
                    f.error = None;
                    if let Some(t) = f.tables.as_deref_mut() {
                        t.pending = None;
                        t.progress = Some(TablesProgress::default());
                    }
                }
            }
            Err(TablesRefused::NeedsConfirm(c)) => {
                let details = c.reasons();
                let (title, text, keys) =
                    (Label::ExportTablesStartTitle, Label::ExportTablesStartText.into(), Label::ExportConfirmKeys);
                self.tables_ask(title, text, details, keys, ConfirmAction::TablesStart);
            }
            Err(e) => {
                let n = e.notice().unwrap_or_else(|| Notice::new(Label::ExportTablesNone, Level::Warning));
                if let Some(f) = self.overlays.export_form_mut() {
                    f.focus = ExportField::Tables;
                    f.error = Some((ExportField::Tables, Notice::new(n.msg, Level::Error)));
                    if let Some(t) = f.tables.as_deref_mut() {
                        t.pending = None;
                    }
                }
            }
        }
    }

    /// The folder (or file) of the explorer's last export, as the dialog had it.
    pub fn tables_export_folder(&self) -> &str {
        &self.exports.tables_folder
    }

    /// The progress view (the summary once it ended) of the explorer's export, while there is
    /// one.
    pub(in crate::app) fn show_tables_export(&mut self) {
        self.exports.tables_unseen = false;
        let Some(j) = self.tables_export() else { return };
        if self.tables_progress_open() {
            return;
        }
        let part = TablesForm {
            profile: j.profile,
            database: j.database.clone(),
            schema: j.schema.clone(),
            place: String::new(),
            entries: Vec::new(),
            left_out: Vec::new(),
            parts: Parts::Read,
            single: false,
            stem: String::new(),
            checklist: None,
            progress: Some(TablesProgress::default()),
            pending: None,
        };
        let mut form =
            ExportForm::for_tables(crate::app::copy::Intent::of(self.tab()), String::new(), String::new(), part);
        form.format = j.format;
        form.focus = ExportField::Export;
        self.overlays.close(OverlayKind::WhichKey);
        self.overlays.close(OverlayKind::Commands);
        self.overlays.push(Overlay::Export(Box::new(form)));
    }

    /// The progress view is open.
    pub fn tables_progress_open(&self) -> bool {
        self.overlays.export_form().and_then(|f| f.tables.as_deref()).is_some_and(TablesForm::in_progress)
    }

    /// The progress view is the dialog on top.
    fn tables_progress_on_top(&self) -> bool {
        self.tables_progress_open() && self.overlays.top().is_some_and(|o| o.kind() == OverlayKind::Export)
    }

    /// `Ctrl+C` while the progress view is on top asks before it stops the job; `false`: not
    /// that view.
    pub(in crate::app) fn tables_cancel_key(&mut self) -> bool {
        if !self.tables_progress_on_top() {
            return false;
        }
        if self.tables_exporting() {
            self.ask_tables_stop();
        }
        true
    }

    /// Keys of the progress view: `Esc` hides it (closes the summary), `Enter`/`Space` press
    /// the focused button, `Tab` and the arrows move between them, `j`/`k` scroll the tables.
    fn tables_progress_key(&mut self, key: KeyEvent) {
        let running = self.tables_exporting();
        let Some(f) = self.overlays.export_form_mut() else { return };
        let Some(p) = f.tables.as_deref_mut().and_then(|t| t.progress.as_mut()) else { return };
        let scroll = |p: &mut TablesProgress, d: isize| {
            let top = p.scroll.unwrap_or(p.shown.0) as isize + d;
            p.scroll = Some(top.max(0) as usize);
        };
        let page = p.shown.1.max(1) as isize;
        match key.code {
            KeyCode::Esc => self.close_export_dialog(),
            KeyCode::Enter | KeyCode::Char(' ') => {
                let stop = running && f.focus == ExportField::Cancel;
                self.tables_progress_button(stop);
            }
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l') if running => {
                f.focus = if f.focus == ExportField::Export { ExportField::Cancel } else { ExportField::Export };
            }
            KeyCode::Char('j') | KeyCode::Down => scroll(p, 1),
            KeyCode::Char('k') | KeyCode::Up => scroll(p, -1),
            KeyCode::PageDown => scroll(p, page),
            KeyCode::PageUp => scroll(p, -page),
            _ => {}
        }
    }

    /// A button of the progress view: Stop asks first; Hide (Close at the end) closes it.
    fn tables_progress_button(&mut self, stop: bool) {
        if stop && self.tables_exporting() {
            return self.ask_tables_stop();
        }
        self.close_export_dialog();
    }

    /// Ask before stopping the job: what the table being written keeps, what is not exported.
    pub(in crate::app) fn ask_tables_stop(&mut self) {
        let Some((text, details)) = self.tables_stop_text() else { return };
        let (title, keys) = (Label::ExportTablesStopTitle, Label::ExportTablesStopKeys);
        self.make_way_for_question();
        self.overlays.push(Overlay::Confirm(Confirm {
            title,
            text,
            details,
            keys,
            action: ConfirmAction::TablesStop,
            folder: None,
            path: None,
            tx: None,
            statement: None,
            buttons: Default::default(),
        }));
    }

    /// The stop question follows the job while it is open: the job goes on meanwhile, so what
    /// stopping keeps and leaves out is said as it is now; once the job ended there is nothing
    /// to stop and the question goes.
    pub(in crate::app) fn follow_tables_stop(&mut self) {
        if !self.overlays.confirm().is_some_and(|c| c.action == ConfirmAction::TablesStop) {
            return;
        }
        match self.tables_stop_text() {
            Some((text, details)) => {
                if let Some(c) = self.overlays.confirm_mut() {
                    (c.text, c.details) = (text, details);
                }
            }
            None => self.overlays.close(OverlayKind::Confirm),
        }
    }

    /// The stop question's text and details as the job is now; `None` once it ended.
    fn tables_stop_text(&self) -> Option<(Msg, Vec<Msg>)> {
        let j = self.tables_export().filter(|j| j.ended.is_none())?;
        let file = |r: &TableRun| r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let current = j.current().map(|c| &j.tables[c]);
        let text = match current {
            Some(r) => match &r.state {
                TableState::Running { rows, .. } if *rows > 0 => {
                    Msg::ExportTablesStopKept { count: *rows, file: file(r), partial: format!("{}.partial", file(r)) }
                }
                _ => Msg::ExportTablesStopNothing { file: file(r) },
            },
            None => Label::ExportTablesStopTitle.into(),
        };
        let rest: Vec<String> =
            j.tables.iter().filter(|r| r.state == TableState::Waiting).map(|r| r.name.clone()).collect();
        let details = match rest.is_empty() {
            true => Vec::new(),
            false => vec![Msg::ExportTablesStopRest { count: rest.len() as u64, names: listed(&rest, 8) }],
        };
        Some((text, details))
    }

    /// The status bar shows the explorer's export (running, or how it ended): a click on it
    /// shows its view.
    pub fn tables_status_shown(&self) -> bool {
        let Some(j) = self.tables_export() else { return false };
        j.ended.is_none()
            || self
                .status
                .as_ref()
                .is_some_and(|s| matches!(s.msg, Msg::ExportTablesEnded { .. } | Msg::ExportTablesStopped { .. }))
    }

    /// The status bar's line while the explorer's export runs, and its shorter form.
    pub fn tables_status_line(&self) -> Option<(Localized, String)> {
        let m = self.tables_export_status()?;
        let j = self.tables_export()?;
        let c = j.current()?;
        let rows = match &j.tables[c].state {
            TableState::Running { rows, .. } => *rows,
            _ => 0,
        };
        let short = Msg::ExportTablesProgressShort {
            index: (c + 1).to_string(),
            total: j.tables.len().to_string(),
            rows: crate::text::human_count(rows),
        };
        Some((self.i18n.msg(&m), self.i18n.msg(&short).to_string()))
    }

    /// The job ended (`m` says how): said in the Messages too when its view is hidden.
    pub(in crate::app) fn tables_ended_hidden(&mut self, m: &Notice) {
        if !self.tables_progress_open() {
            self.notices.push(m.clone());
            self.exports.tables_unseen = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: TableKind, ticked: bool) -> Entry {
        Entry { name: name.into(), kind, rows: None, ticked }
    }

    fn list(filter: &str) -> Checklist {
        let mut c = Checklist {
            ticks: Vec::new(),
            filter: TextInput::default(),
            filtering: false,
            at: 0,
            top: 0,
            page: 0,
            hits: Vec::new(),
            area: Rect::default(),
        };
        c.filter.set(filter);
        c
    }

    #[test]
    fn the_views_heading_comes_before_the_first_view_shown() {
        let entries = vec![
            entry("a", TableKind::Table, true),
            entry("b", TableKind::Table, true),
            entry("v", TableKind::View, false),
            entry("m", TableKind::Materialized, false),
        ];
        let c = list("");
        let lines = c.lines(&entries);
        assert_eq!(
            lines,
            vec![CheckLine::Entry(0), CheckLine::Entry(1), CheckLine::Views, CheckLine::Entry(2), CheckLine::Entry(3)]
        );
        assert_eq!(list("B").lines(&entries), vec![CheckLine::Entry(1)], "the filter ignores case");
        assert_eq!(list("m").lines(&entries), vec![CheckLine::Views, CheckLine::Entry(3)]);
    }

    #[test]
    fn one_table_is_a_file_while_it_alone_is_ticked() {
        let mut t = TablesForm {
            profile: ProfileId::new(),
            database: None,
            schema: "s".into(),
            place: String::new(),
            entries: vec![entry("a/b", TableKind::Table, true), entry("c", TableKind::Table, false)],
            left_out: Vec::new(),
            parts: Parts::Read,
            single: true,
            stem: "s".into(),
            checklist: None,
            progress: None,
            pending: None,
        };
        assert!(t.one());
        assert_eq!(t.default_text("~/Downloads/", "20261218-104214", "csv"), "~/Downloads/a_b-20261218-104214.csv");
        t.entries[1].ticked = true;
        assert!(!t.one());
        assert_eq!(t.default_text("~/Downloads/", "20261218-104214", "csv"), "~/Downloads/s-20261218-104214/");
        t.single = false;
        t.entries[1].ticked = false;
        assert!(!t.one(), "opened on a group: a folder whatever is ticked");
    }

    #[test]
    fn the_time_reads_as_a_clock() {
        assert_eq!(clock(Duration::from_secs(21)), "0:21");
        assert_eq!(clock(Duration::from_secs(72)), "1:12");
        assert_eq!(clock(Duration::from_secs(3_725)), "1:02:05");
    }

    #[test]
    fn long_lists_are_cut() {
        let names: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(listed(&names, 4), "a, b, c");
        assert_eq!(listed(&names, 2), "a, b, …");
    }
}
