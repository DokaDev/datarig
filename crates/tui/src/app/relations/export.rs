//! `e` in a Relations tab: the export dialog ([`ExportForm`] with its relations part) writes the
//! links as Mermaid, Markdown with Mermaid, or D2 (`datarig_core::relations::export`), to a file
//! or the clipboard. Scope: the focused table and its neighbours, its schema, or every table of
//! the keys read. Columns: every one, the keys only, or none. The dialog says what the export
//! holds as the fields change, warns before an export Mermaid's default limits refuse, and says
//! for how many tables the column types are not known.
//!
//! Nothing is sent to the server: the links are the keys already read, the types those
//! completion already read. A file is written as a result export's is ([`App::start_text_export`]):
//! on a writer thread, in the home folder when the default folder is missing, and a file in the
//! way is replaced only once that is confirmed.

use super::RelationsState;
use crate::app::copy::Intent;
use crate::app::export::{TextJob, expand_path, file_stem};
use crate::app::export_form::{ExportField, ExportForm};
use crate::app::*;
use crate::widgets::list_picker::Entry;
use datarig_core::relations::export::{self as rx, Columns, Counts, Scope, Types};

/// The text formats of an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphFormat {
    Mermaid,
    /// Mermaid in a fenced block of a Markdown file.
    Markdown,
    D2,
}

impl GraphFormat {
    pub const ALL: [GraphFormat; 3] = [GraphFormat::Mermaid, GraphFormat::Markdown, GraphFormat::D2];

    pub fn extension(self) -> &'static str {
        match self {
            GraphFormat::Mermaid => "mmd",
            GraphFormat::Markdown => "md",
            GraphFormat::D2 => "d2",
        }
    }

    pub fn label(self) -> Label {
        match self {
            GraphFormat::Mermaid => Label::RelationsExportFormatMermaid,
            GraphFormat::Markdown => Label::RelationsExportFormatMarkdown,
            GraphFormat::D2 => Label::RelationsExportFormatD2,
        }
    }
}

const COLUMNS: [Columns; 3] = [Columns::Every, Columns::Keys, Columns::Names];

fn columns_label(c: Columns) -> Label {
    match c {
        Columns::Every => Label::RelationsExportColumnsEvery,
        Columns::Keys => Label::RelationsExportColumnsKeys,
        Columns::Names => Label::RelationsExportColumnsNames,
    }
}

/// The relations part of the export dialog.
#[derive(Clone, Debug)]
pub struct RelationsExport {
    /// The scopes offered (the focused table's, its schema's, every one) with their labels.
    pub scopes: Vec<(Scope, String)>,
    pub scope: usize,
    pub format: GraphFormat,
    pub columns: Columns,
    /// To the clipboard, else to the file of the path field.
    pub clipboard: bool,
    /// What the export holds with the fields as they are, and its Mermaid text's length.
    pub counts: Counts,
    pub length: usize,
}

impl RelationsExport {
    /// The fields shown, in order, the buttons last.
    pub fn fields(&self) -> Vec<ExportField> {
        use ExportField::*;
        let mut v = vec![Tables, Format, Columns, To];
        if !self.clipboard {
            v.push(Path);
        }
        v.extend([Export, Cancel]);
        v
    }

    /// Mermaid's default limits refuse the export.
    pub fn over_limits(&self) -> bool {
        self.format != GraphFormat::D2 && rx::over_mermaid_limits(self.counts.links, self.length)
    }
}

impl App {
    /// The keys, graph and column types of the active Relations tab, once its links are read.
    fn relations_export_source(
        &self,
    ) -> Option<(&datarig_core::driver::keys::KeyCatalog, &datarig_core::relations::Graph, Types)> {
        let t = self.tab();
        if !self.relations_shown() || self.relations_state(t) != RelationsState::Shown {
            return None;
        }
        let keys = self.tab_keys(t);
        let (k, g) = (keys.catalog()?, keys.graph()?);
        let types = Types::from_catalog(self.conns.catalog_in(t.profile, self.other_database(t)), k.names());
        Some((k, g, types))
    }

    /// `e`: the export dialog over the active Relations tab, the focused table's scope first.
    pub(super) fn open_relations_export(&mut self) {
        if self.exporting(self.tab().id) {
            return self.flash(Notice::new(Label::ExportBusyTab, Level::Warning));
        }
        let Some((k, _, _)) = self.relations_export_source() else {
            return self.flash(Notice::new(Label::RelationsExportNothing, Level::Info));
        };
        let t = self.tab();
        let Some(r) = t.doc.relations.as_ref() else { return };
        let focused = match self.relations_focus() {
            Some(datarig_core::relations::Node::Table(id)) => Some(id),
            Some(_) => None,
            None => k.table_id(&r.start.schema, &r.start.name),
        };
        let say = |m: Msg| self.i18n.msg(&m).to_string();
        let mut scopes = Vec::new();
        if let Some(t) = focused.and_then(|id| Some((id, k.table(id)?))) {
            let (id, table) = t;
            let name = format!("{}.{}", table.schema, table.name);
            scopes.push((Scope::Around(id), say(Msg::RelationsExportScopeAround { name })));
            let schema = table.schema.clone();
            scopes.push((Scope::Schema(schema.clone()), say(Msg::RelationsExportScopeSchema { schema })));
        }
        scopes.push((Scope::Every, say(Msg::Label(Label::RelationsExportScopeEvery))));
        let profile = t.profile.and_then(|id| self.profile(id)).map(|p| p.name.clone()).unwrap_or_default();
        let folder = if self.home().is_some() { "~/Downloads/".to_string() } else { String::new() };
        let part = RelationsExport {
            scopes,
            scope: 0,
            format: GraphFormat::Mermaid,
            columns: Columns::Keys,
            clipboard: false,
            counts: Counts::default(),
            length: 0,
        };
        let form = ExportForm::for_relations(
            t.id,
            Intent::of(t),
            profile.clone(),
            folder,
            file_stem(&format!("{profile}-relations")),
            datarig_core::local_time::file_stamp(std::time::SystemTime::now()),
            part,
        );
        self.overlays.close(OverlayKind::WhichKey);
        self.overlays.push(Overlay::Export(Box::new(form)));
        self.relations_export_count();
    }

    /// The text of `r`'s export, from the keys as they are now.
    fn relations_export_text(&self, r: &RelationsExport) -> Option<(String, Counts)> {
        let (k, g, types) = self.relations_export_source()?;
        let scope = &r.scopes.get(r.scope)?.0;
        let d = match r.format {
            GraphFormat::D2 => rx::d2(k, g, scope, r.columns, &types),
            GraphFormat::Mermaid | GraphFormat::Markdown => rx::mermaid(k, g, scope, r.columns, &types),
        };
        let text = if r.format == GraphFormat::Markdown { rx::markdown(&d.text) } else { d.text };
        Some((text, d.counts))
    }

    /// What `r`'s export holds, and the length of its Mermaid text (for the limits).
    fn relations_export_measure(&self, r: &RelationsExport) -> Option<(Counts, usize)> {
        let (k, g, types) = self.relations_export_source()?;
        let d = rx::mermaid(k, g, &r.scopes.get(r.scope)?.0, r.columns, &types);
        Some((d.counts, rx::mermaid_length(&d.text)))
    }

    /// Count what the dialog's export holds, as its fields are now.
    fn relations_export_count(&mut self) {
        let Some(r) = self.overlays.export_form().and_then(|f| f.relations.as_deref()) else { return };
        let Some((counts, length)) = self.relations_export_measure(r) else { return };
        if let Some(r) = self.overlays.export_form_mut().and_then(|f| f.relations.as_deref_mut()) {
            (r.counts, r.length) = (counts, length);
        }
    }

    /// The entries of choice field `field` (each value's index in its list), and the current one's.
    pub(in crate::app) fn relations_export_choices(
        &self,
        r: &RelationsExport,
        field: ExportField,
    ) -> (Vec<Entry<usize>>, Option<usize>) {
        let label = |l: Label| self.i18n.label(l).to_string();
        let (names, at): (Vec<(String, String)>, usize) = match field {
            ExportField::Tables => (r.scopes.iter().map(|(_, s)| (s.clone(), String::new())).collect(), r.scope),
            ExportField::Format => (
                GraphFormat::ALL.iter().map(|f| (label(f.label()), format!(".{}", f.extension()))).collect(),
                GraphFormat::ALL.iter().position(|f| *f == r.format).unwrap_or(0),
            ),
            ExportField::Columns => (
                COLUMNS.iter().map(|c| (label(columns_label(*c)), String::new())).collect(),
                COLUMNS.iter().position(|c| *c == r.columns).unwrap_or(0),
            ),
            ExportField::To => (
                [Label::RelationsExportToFile, Label::RelationsExportToClipboard]
                    .iter()
                    .map(|l| (label(*l), String::new()))
                    .collect(),
                usize::from(r.clipboard),
            ),
            _ => return (Vec::new(), None),
        };
        (names.into_iter().enumerate().map(|(i, (n, hint))| Entry::new(i, n, hint)).collect(), Some(at))
    }

    /// Choice field `field` of the relations dialog takes value `i` of its list.
    pub(in crate::app) fn relations_export_set(&mut self, field: ExportField, i: usize) {
        let Some(f) = self.overlays.export_form_mut() else { return };
        let Some(r) = f.relations.as_deref_mut() else { return };
        match field {
            ExportField::Tables if i < r.scopes.len() => r.scope = i,
            ExportField::Format => {
                if let Some(new) = GraphFormat::ALL.get(i).copied() {
                    let old = std::mem::replace(&mut r.format, new);
                    f.rename_extension(old.extension(), new.extension());
                }
            }
            ExportField::Columns => r.columns = COLUMNS.get(i).copied().unwrap_or(r.columns),
            ExportField::To => r.clipboard = i == 1,
            _ => {}
        }
        f.error = None;
        self.relations_export_count();
    }

    /// The value choice field `field` shows.
    pub(crate) fn relations_export_value(&self, r: &RelationsExport, field: ExportField) -> String {
        let (entries, at) = self.relations_export_choices(r, field);
        at.and_then(|i| entries.into_iter().nth(i)).map(|e| e.label).unwrap_or_default()
    }

    /// The notes under field `field`: what the scope holds, Mermaid's limits, the types.
    pub(crate) fn relations_export_notes(&self, r: &RelationsExport, field: ExportField) -> Vec<Notice> {
        let c = &r.counts;
        let n = |n: usize| datarig_i18n::fmt_count(n as u64);
        match field {
            ExportField::Tables => {
                let m = Msg::RelationsExportCounts { tables: n(c.tables), links: n(c.links), stubs: n(c.stubs) };
                vec![Notice::new(m, Level::Info)]
            }
            ExportField::Format if r.over_limits() => {
                let m = Msg::RelationsExportLimits { links: n(c.links), chars: n(r.length) };
                vec![Notice::new(m, Level::Warning)]
            }
            ExportField::Format if r.format != GraphFormat::D2 => {
                vec![Notice::new(Label::RelationsExportMultiWord, Level::Info)]
            }
            ExportField::Columns if c.untyped > 0 && r.columns != Columns::Names => {
                vec![Notice::new(Msg::RelationsExportUntyped { count: c.untyped as u64 }, Level::Info)]
            }
            _ => Vec::new(),
        }
    }

    /// Export: the text to the clipboard or a new file; what is wrong stays in the dialog, at
    /// the field to change.
    pub(in crate::app) fn relations_export_submit(&mut self) {
        let Some(f) = self.overlays.export_form() else { return };
        let Some(r) = f.relations.as_deref() else { return };
        let Some((text, counts)) = self.relations_export_text(r) else {
            self.close_export_dialog();
            return self.flash(Notice::new(Label::RelationsExportNothing, Level::Warning));
        };
        let format = self.i18n.label(r.format.label()).to_string();
        let links = datarig_i18n::fmt_count(counts.links as u64);
        if r.clipboard {
            self.close_export_dialog();
            let done = match self.deliver(&text) {
                Ok(m) => Notice::new(
                    Msg::RelationsExportCopied { format, links, method: self.method_text(m) },
                    Level::Success,
                ),
                Err(msg) => Notice::new(msg, Level::Error),
            };
            self.show_status(done.clone());
            return self.flash(done);
        }
        let typed = f.path.text().trim().to_string();
        let default_path = typed == f.default_text();
        let tab = f.tab;
        let Some(path) = expand_path(&typed, self.home().as_deref(), &self.export_folder()) else {
            if let Some(f) = self.overlays.export_form_mut() {
                f.focus = ExportField::Path;
                f.error = Some((ExportField::Path, Notice::new(Label::ExportDialogNoPath, Level::Error)));
            }
            return;
        };
        // Written as an export's file is: on a writer thread, in the home folder when the
        // default folder is missing, asking before it replaces a file.
        self.close_export_dialog();
        let fallback = if default_path { self.home() } else { None };
        let done =
            Box::new(move |path| Msg::RelationsExportWritten { format: format.clone(), links: links.clone(), path });
        self.start_text_export(TextJob { tab, text, path, fallback, done }, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(format: GraphFormat, links: usize, length: usize) -> RelationsExport {
        RelationsExport {
            scopes: vec![(Scope::Every, String::new())],
            scope: 0,
            format,
            columns: Columns::Keys,
            clipboard: false,
            counts: Counts { links, ..Counts::default() },
            length,
        }
    }

    #[test]
    fn the_limits_warn_for_mermaid_only() {
        assert!(!part(GraphFormat::Mermaid, 500, 50_000).over_limits());
        assert!(part(GraphFormat::Mermaid, 501, 10).over_limits());
        assert!(part(GraphFormat::Markdown, 1, 50_001).over_limits());
        assert!(!part(GraphFormat::D2, 5_000, 900_000).over_limits(), "D2 has no such limit");
    }

    #[test]
    fn the_clipboard_has_no_path_field() {
        let mut r = part(GraphFormat::D2, 0, 0);
        assert!(r.fields().contains(&ExportField::Path));
        r.clipboard = true;
        assert_eq!(
            r.fields(),
            vec![
                ExportField::Tables,
                ExportField::Format,
                ExportField::Columns,
                ExportField::To,
                ExportField::Export,
                ExportField::Cancel
            ]
        );
    }
}
