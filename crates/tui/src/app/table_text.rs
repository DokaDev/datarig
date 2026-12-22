//! The explorer's texts of the table or view under its cursor: its name, its name with its schema
//! and its columns, copied (`y y`, `y q`, `y c`), and a `SELECT`, `INSERT`, `UPDATE` or `DELETE`
//! to fill in, put into an editor (`s s`, `s i`, `s u`, `s d`). Nothing of it is ever run: what
//! the statements hold, and why one that is not filled in changes no row, is
//! [`datarig_core::sql::template`]'s.
//!
//! A statement goes into the active tab when that is a console, or a file from disk, on the same
//! connection and database: below the statement under its cursor ([`Editor::put_statement`]).
//! Else into a new console in the table's database and schema: a saved query is saved by itself,
//! and a console of another connection must never get a statement meant for this one.
//!
//! The columns come from the table's structure: the one the explorer holds, else read once. The
//! answer is taken only for the request it was asked by, on the same connection, and only while
//! the user is still in the explorer: it never puts text under what is being typed.

use super::explorer::{Row, RowKind};
use super::*;
use crate::widgets::tree::{Group, Node, Structure};
use datarig_core::driver::SessionContext;
use datarig_core::driver::structure::TableStructure;
use datarig_core::sql::template::{self, NoTemplate, Statement};

/// A text of the explorer's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableText {
    /// Its name as it is, without quotes.
    Name,
    /// Its name with its schema, as SQL.
    Qualified,
    /// Its columns as a list, as SQL.
    Columns,
    /// A statement to fill in.
    Template(Statement),
}

impl TableText {
    /// The letter that picks it in its submenu, the last of its keys.
    pub(super) fn key(self) -> char {
        match self {
            TableText::Name => 'y',
            TableText::Qualified => 'q',
            TableText::Columns => 'c',
            TableText::Template(Statement::Select) => 's',
            TableText::Template(Statement::Insert) => 'i',
            TableText::Template(Statement::Update) => 'u',
            TableText::Template(Statement::Delete) => 'd',
        }
    }
}

/// A text asked for that waits for its table's structure.
#[derive(Clone, Debug)]
pub(super) struct Asked {
    what: TableText,
    table: TableAt,
    /// The profile's connection attempt it was asked on.
    generation: u64,
}

/// A table or view of the explorer: where it is, and the context of a console opened for it.
#[derive(Clone, Debug)]
struct TableAt {
    profile: ProfileId,
    /// Its database when it is another one than the profile's own.
    database: Option<String>,
    schema: String,
    name: String,
    context: SessionContext,
}

impl App {
    /// Whether `row` is a view (materialised or not).
    pub(super) fn explorer_view_row(&self, row: &Row) -> bool {
        let node = match row.kind {
            RowKind::Node(_, n) | RowKind::AuxNode(_, _, n) => n,
            _ => return false,
        };
        matches!(node, Node::Object(_, Group::Views, _))
    }

    /// The keys and menu items of a table's texts, on `row`.
    pub(super) fn table_text(&mut self, row: &Row, what: TableText) {
        let (Some((profile, database, schema, name)), Some((_, context))) =
            (self.explorer_table(row), self.console_here_context(row))
        else {
            return self.flash(Notice::new(Label::ExplorerTextNoTable, Level::Info));
        };
        // A later request is the one that counts.
        self.table_text_asked = None;
        let d = self.profile_language(Some(profile)).dialect();
        match what {
            TableText::Name => return self.copy_table_name(name),
            TableText::Qualified => return self.copy_table_name(template::qualified_name(d, &schema, &name)),
            TableText::Template(s) if s != Statement::Select && self.explorer_view_row(row) => {
                return self.no_template(NoTemplate::View, &name);
            }
            TableText::Columns | TableText::Template(_) => {}
        }
        let tree = match database.as_deref() {
            None => self.conns.get(profile).map(|c| &c.tree),
            Some(db) => self.conns.aux(profile, db).map(|a| &a.tree),
        };
        let held = tree.and_then(|t| t.structures.get(&(schema.clone(), name.clone()))).map(|v| &v.structure);
        let loading = matches!(held, Some(Structure::Loading));
        let read = match held {
            Some(Structure::Loaded(st)) => Some(st.clone()),
            _ => None,
        };
        let at = TableAt { profile, database, schema, name, context };
        if let Some(st) = read {
            return self.table_text_ready(what, &at, &st);
        }
        if !self.structure_on(profile) {
            return self.no_template(NoTemplate::NoColumns, &at.name);
        }
        let generation = self.conns.get(profile).map_or(0, |c| c.generation);
        let (database, schema, name) = (at.database.clone(), at.schema.clone(), at.name.clone());
        self.table_text_asked = Some(Asked { what, table: at, generation });
        self.flash(Notice::new(Msg::ExplorerColumnsReading { table: name.clone() }, Level::Info));
        if loading {
            return;
        }
        let action = crate::widgets::tree::TreeAction::LoadStructure { schema, name };
        match database {
            None => self.tree_action(profile, action),
            Some(db) => {
                self.ensure_aux(profile, &db);
                self.aux_tree_action(profile, &db, action);
            }
        }
    }

    /// The structure of `schema.table` came, or why it could not be read: the text that waits for
    /// it is made, when it is asked for on this connection still and the explorer still has the
    /// keys.
    pub(super) fn table_text_came(
        &mut self,
        profile: ProfileId,
        database: Option<&str>,
        schema: &str,
        table: &str,
        result: Result<&TableStructure, &str>,
    ) {
        let generation = self.conns.get(profile).map_or(0, |c| c.generation);
        let Some(asked) = self.table_text_asked.take_if(|a| {
            a.table.profile == profile
                && a.table.database.as_deref() == database
                && a.table.schema == schema
                && a.table.name == table
        }) else {
            return;
        };
        if asked.generation != generation {
            return;
        }
        let table = table.to_string();
        let st = match result {
            Ok(st) => st.clone(),
            Err(error) => {
                let failed = Msg::ExplorerColumnsFailed { table, error: error.to_string() };
                return self.flash(Notice::new(failed, Level::Error));
            }
        };
        if self.focus != Focus::Tree || self.explorer.filtering || self.overlays.top().is_some() {
            let key = self.key_for(Action::Explorer(ExplorerAction::Text(asked.what)), Ctx::Explorer);
            return self.flash(Notice::new(Msg::ExplorerColumnsReady { table, key }, Level::Info));
        }
        self.table_text_ready(asked.what, &asked.table, &st);
    }

    /// `what` of table `at`, whose structure is `st`.
    fn table_text_ready(&mut self, what: TableText, at: &TableAt, st: &TableStructure) {
        let d = self.profile_language(Some(at.profile)).dialect();
        match what {
            TableText::Name => self.copy_table_name(at.name.clone()),
            TableText::Qualified => self.copy_table_name(template::qualified_name(d, &at.schema, &at.name)),
            TableText::Columns => match template::column_list(d, st) {
                Ok(list) => {
                    let (count, table) = (st.columns.len() as u64, at.name.clone());
                    self.copy_table_text(&list, |method| Msg::ExplorerColumnsCopied { count, table, method });
                }
                Err(why) => self.no_template(why, &at.name),
            },
            TableText::Template(s) => match template::template(d, s, &at.schema, &at.name, st) {
                Ok(sql) => self.put_template(s, at, &sql),
                Err(why) => self.no_template(why, &at.name),
            },
        }
    }

    /// Put `sql`, the template of `s` for table `at`, into an editor (the module says which), which
    /// gets the focus.
    fn put_template(&mut self, s: Statement, at: &TableAt, sql: &str) {
        let here = !self.tabs.is_empty() && {
            let t = self.tab();
            matches!(t.kind, TabKind::Console | TabKind::File)
                && t.profile == Some(at.profile)
                && self.other_database(t) == at.database.as_deref()
        };
        if !(here && self.tab_mut().editor.put_statement(sql)) {
            self.console_with("", Some(at.profile), at.context.clone());
            self.tab_mut().editor.put_statement(sql);
        }
        self.focus = Focus::Editor;
        self.edited();
        let table = at.name.clone();
        let done = match s {
            Statement::Select => Msg::ExplorerSelectPut { table },
            Statement::Insert => Msg::ExplorerTemplatePut { statement: "INSERT".into(), table },
            Statement::Update => Msg::ExplorerTemplatePut { statement: "UPDATE".into(), table },
            Statement::Delete => Msg::ExplorerTemplatePut { statement: "DELETE".into(), table },
        };
        self.flash(Notice::new(done, Level::Success));
    }

    /// Why table `table` has no text of the kind asked for.
    fn no_template(&mut self, why: NoTemplate, table: &str) {
        let table = table.to_string();
        let said = match why {
            NoTemplate::View => Msg::Label(Label::ExplorerNoTemplateView),
            NoTemplate::NoColumns => Msg::ExplorerNoTemplateColumns { table },
            NoTemplate::NothingToWrite => Msg::ExplorerNoTemplateNothing { table },
        };
        self.flash(Notice::new(said, Level::Warning));
    }

    /// Copy `text`, a name of the table.
    fn copy_table_name(&mut self, text: String) {
        let shown = text.clone();
        self.copy_table_text(&text, |method| Msg::ExplorerTextCopied { text: shown, method });
    }

    /// Copy `text`; `done` says so with how it went to the clipboard.
    fn copy_table_text(&mut self, text: &str, done: impl FnOnce(String) -> Msg) {
        let said = match self.deliver(text) {
            Ok(m) => Notice::new(done(self.method_text(m)), Level::Success),
            Err(msg) => Notice::new(msg, Level::Error),
        };
        self.show_status(said.clone());
        self.flash(said);
    }
}
