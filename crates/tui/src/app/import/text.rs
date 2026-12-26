//! What the dialog says: the review, the problems and the report, a line each.

use super::*;
use crate::text::{clip, clip_escaped, escape_controls, width};
use datarig_core::driver::structure::{StructureGroup, TriggerEvent};
use datarig_core::edit::WhileOpen;
use datarig_core::import::json::{NotRead, WhyNot};
use datarig_core::import::{
    CHOICES, Charset, KeyToAsk, MAX_COLUMNS, MAX_ROW_BYTES, NotAsked, NotFilled, Problem, ReadError, Script,
    TargetColumn, Unfit, Why,
};

/// How a line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Plain,
    Muted,
    Good,
    Warning,
    Error,
    /// A statement, or the server's words.
    Code,
    /// The environment, in its color.
    Environment,
    /// Items, a line break between two: as many as fit on one line.
    Items,
}

/// A line of the review or of the report (an empty one is a blank line).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Say {
    /// What the line is about, in the labels' column.
    pub label: Option<Label>,
    pub text: String,
    pub look: Look,
}

/// How to find out what became of an import whose commit had no answer.
pub(super) struct Asked {
    pub(super) sql: Option<String>,
    how: datarig_core::edit::Decided,
    /// The file fills a unique key, but a query by it could miss a row that is there: it is not asked by.
    unsure_key: bool,
}

/// The lines as they are put together.
struct Lines<'a> {
    app: &'a App,
    out: Vec<Say>,
}

impl Lines<'_> {
    fn text(&mut self, text: impl Into<String>, look: Look) {
        self.out.push(Say { label: None, text: text.into(), look });
    }

    fn say(&mut self, m: impl Into<Msg>, look: Look) {
        let text = self.app.i18n.msg(&m.into()).to_string();
        self.text(text, look);
    }

    fn fact(&mut self, label: Label, text: impl Into<String>, look: Look) {
        self.out.push(Say { label: Some(label), text: text.into(), look });
    }

    /// A blank line, unless there is one or nothing above.
    fn blank(&mut self) {
        if self.out.last().is_some_and(|l| !l.text.is_empty()) {
            self.text("", Look::Plain);
        }
    }
}

/// The most columns whose missing keys the review names.
const MISSING_SHOWN: usize = 4;

/// The most columns of the text on each side of an error in a JSON file.
const NEAR_W: usize = 32;

/// The most text of one value on a line.
const VALUE_W: usize = 60;

/// What to warn of before `rows` rows go in in one transaction.
fn many(rows: u64, open: WhileOpen) -> &'static [Label] {
    match open {
        _ if rows <= MANY_ROWS => &[],
        WhileOpen::TableReads => &[Label::ImportManyRows, Label::ImportManyRowsMemory],
        WhileOpen::SameKeys { .. } | WhileOpen::EveryWrite => &[Label::ImportManyRows],
    }
}

impl App {
    fn text_of(&self, m: impl Into<Msg>) -> String {
        self.i18n.msg(&m.into()).to_string()
    }

    /// A value of the file as the previews show it.
    pub fn import_value(&self, v: Option<&str>) -> String {
        match v {
            None => "NULL".into(),
            Some("") => "''".into(),
            // Long text is cut before it is looked at.
            Some(t) => escape_controls(&t.chars().take(200).collect::<String>()),
        }
    }

    /// A value of the start of the file.
    pub fn import_shown(&self, v: &Shown) -> String {
        match v {
            Shown::Missing => self.text_of(Label::ImportKeyMissing),
            Shown::Null => self.import_value(None),
            Shown::Text(t) => self.import_value(Some(t)),
        }
    }

    /// The file's column `k`: its name, with its place where the name alone does not tell it.
    pub fn import_column(&self, k: usize) -> String {
        let place = (k + 1).to_string();
        let names = self.import().and_then(|i| i.head()).and_then(|h| h.names.as_ref());
        let name = names.and_then(|n| n.get(k)).filter(|n| !n.trim().is_empty());
        match (name, names) {
            (Some(name), Some(names)) if names.iter().filter(|n| *n == name).count() > 1 => {
                self.text_of(Msg::ImportColumnTwice { name: escape_controls(name), place })
            }
            (Some(name), _) => escape_controls(name),
            (None, _) => self.text_of(Msg::ImportColumnPlace { place }),
        }
    }

    /// The name of encoding `c`.
    pub fn import_charset(&self, c: Charset) -> String {
        c.name().map_or_else(|| self.text_of(Label::ImportCharsetByMark), str::to_string)
    }

    /// Where encoding `c` is used.
    pub fn import_script(&self, c: Charset) -> String {
        let label = match c {
            Charset::ByMark => Label::ImportCharsetByMarkHint,
            Charset::Utf16Le | Charset::Utf16Be => Label::ImportCharsetNoMark,
            Charset::Old(old) => match CHOICES.iter().find(|c| c.0 == old).map(|c| c.2) {
                Some(Script::Korean) => Label::ImportScriptKorean,
                Some(Script::Japanese) => Label::ImportScriptJapanese,
                Some(Script::SimplifiedChinese) => Label::ImportScriptSimplifiedChinese,
                Some(Script::TraditionalChinese) => Label::ImportScriptTraditionalChinese,
                Some(Script::WesternEuropean) => Label::ImportScriptWesternEuropean,
                Some(Script::CentralEuropean) => Label::ImportScriptCentralEuropean,
                Some(Script::Cyrillic) => Label::ImportScriptCyrillic,
                Some(Script::Greek) => Label::ImportScriptGreek,
                Some(Script::Turkish) => Label::ImportScriptTurkish,
                Some(Script::Hebrew) => Label::ImportScriptHebrew,
                Some(Script::Arabic) => Label::ImportScriptArabic,
                Some(Script::Baltic) => Label::ImportScriptBaltic,
                Some(Script::Vietnamese) => Label::ImportScriptVietnamese,
                Some(Script::Thai) => Label::ImportScriptThai,
                None => return String::new(),
            },
        };
        self.text_of(label)
    }

    /// Delimiter `d` in words.
    pub fn import_delimiter(&self, d: char) -> String {
        match d {
            '\t' => self.i18n.label(Label::ImportDelimiterTab).to_string(),
            ',' => self.i18n.label(Label::ImportDelimiterComma).to_string(),
            ';' => self.i18n.label(Label::ImportDelimiterSemicolon).to_string(),
            d => d.to_string(),
        }
    }

    /// What becomes of a column of the table the file does not fill, and whether that stops the
    /// import.
    pub fn import_unfilled(&self, c: &TargetColumn) -> (String, bool) {
        let label = |l: Label| self.i18n.label(l).to_string();
        match c.takes() {
            Err(NotFilled::Set(_)) => (label(Label::ImportSetByTable), false),
            Err(NotFilled::Type) => (label(Label::ImportTypeNotFilled), c.required()),
            Ok(()) if c.required() => (label(Label::ImportNeedsValue), true),
            Ok(()) if c.numbered() => (label(Label::ImportNumbered), false),
            Ok(()) => match c.column.column.left_out() {
                Some(d) => (self.text_of(Msg::ImportDefault { value: clip(&escape_controls(d), 40) }), false),
                None => (label(Label::ImportFilledNull), false),
            },
        }
    }

    /// The table column's name in the table.
    fn import_table_column(&self, c: usize) -> String {
        let t = self.import().and_then(Import::target);
        t.and_then(|t| t.columns.get(c)).map(|c| escape_controls(c.name())).unwrap_or_default()
    }

    /// Why the file's value of problem `p` cannot be stored.
    pub fn import_why(&self, p: &Problem) -> String {
        let column = || self.import()?.target()?.columns.get(p.column?);
        let m = match (&p.why, column()) {
            (Unfit::Null, _) => Label::ImportWhyNull.into(),
            (Unfit::Invalid(e), Some(c)) => App::invalid_msg(&c.column, e.clone()),
            (Unfit::Invalid(_), None) => Label::ImportWhyValue.into(),
            (Unfit::NotJson, _) => Label::ImportWhyJson.into(),
            (Unfit::Missing, _) => Label::ImportWhyMissing.into(),
            (Unfit::Nested, _) => Label::ImportWhyNested.into(),
            (Unfit::Element, _) => Label::ImportWhyElement.into(),
            (Unfit::BitsAsNumber, _) => Label::ImportWhyBits.into(),
            (Unfit::RowTooLong { most }, _) => Msg::ImportWhyRowLong { size: crate::text::human_bytes(*most as u64) },
            (Unfit::KeyTwice { row, line, .. }, _) => {
                Msg::ImportWhyKeyTwice { row: datarig_i18n::fmt_count(*row), line: datarig_i18n::fmt_count(*line) }
            }
            (Unfit::NoKey, _) => Label::ImportWhyNoKey.into(),
            (Unfit::ZeroDate, _) => Label::ImportWhyZeroDate.into(),
        };
        self.text_of(m)
    }

    /// Row, line, column and value of problem `p`.
    pub fn import_problem(&self, p: &Problem) -> [String; 4] {
        let columns = match &p.why {
            Unfit::KeyTwice { columns, .. } => &columns[..],
            _ => p.column.as_slice(),
        };
        let column = columns.iter().map(|c| self.import_table_column(*c)).collect::<Vec<_>>().join(", ");
        let value = if columns.is_empty() { String::new() } else { self.import_value(p.value.as_deref()) };
        [datarig_i18n::fmt_count(p.row), datarig_i18n::fmt_count(p.line), column, value]
    }

    /// Why the file cannot be read.
    pub fn import_file_error(&self, e: &FileError) -> String {
        match e {
            FileError::Open(fault) => {
                let error = self.reason_text(&crate::app::fault_reason(fault));
                self.text_of(Msg::ImportNotOpened { error })
            }
            FileError::OpenDatabase(path) => {
                let error = self.held_text(path);
                self.text_of(Msg::ImportNotOpened { error })
            }
            FileError::NotAFile => self.text_of(Label::ImportNotAFile),
            FileError::Read(e) => self.import_unread(e),
            FileError::Changed => self.text_of(Label::ImportFileChanged),
            FileError::NotAsked => self.text_of(Label::ImportNotAsked),
            FileError::Internal => self.text_of(Label::ImportFileInternal),
        }
    }

    pub fn import_unread(&self, e: &Unread) -> String {
        match e {
            Unread::Text(e) => self.import_read_error(e),
            Unread::Json(e) => self.import_not_json(e),
        }
    }

    /// The file's text around the place where it is not JSON, with a mark under that place; `None` for
    /// another error.
    pub fn import_near(&self, e: &Unread) -> Option<[String; 2]> {
        let Unread::Json(NotRead { near: Some(near), .. }) = e else { return None };
        // What is next to the place stays where a control character takes several columns.
        let mut before = near.before.as_str();
        while width(&escape_controls(before)) > NEAR_W {
            before = &before[before.chars().next().map_or(0, char::len_utf8)..];
        }
        let before = escape_controls(before);
        let mark = format!("{}^", " ".repeat(width(&before)));
        let text = before + &clip_escaped(&escape_controls(&near.after), NEAR_W);
        (!text.is_empty()).then_some([text, mark])
    }

    fn import_not_json(&self, e: &NotRead) -> String {
        let most = crate::text::human_bytes(MAX_ROW_BYTES as u64);
        let why = match &e.why {
            WhyNot::Source(why) => return self.import_read_error(&ReadError { line: e.line, why: why.clone() }),
            WhyNot::Start => return self.text_of(Label::ImportJsonStart),
            WhyNot::NotAnObject => Label::ImportJsonNotObject.into(),
            WhyNot::Syntax => Label::ImportJsonSyntax.into(),
            WhyNot::Unfinished => Label::ImportJsonUnfinished.into(),
            WhyNot::AfterArray => Label::ImportJsonAfter.into(),
            WhyNot::SameLine => Label::ImportJsonSameLine.into(),
            WhyNot::KeyTwice(key) => Msg::ImportJsonKeyTwice { key: clip(&escape_controls(key), VALUE_W) },
            WhyNot::HalfPair => Label::ImportJsonHalfPair.into(),
            WhyNot::TooManyKeys => Msg::ImportJsonManyKeys { most: datarig_i18n::fmt_count(MAX_COLUMNS as u64) },
            WhyNot::TooLong => Msg::ImportJsonTooLong { most },
        };
        let n = datarig_i18n::fmt_count;
        let (row, line, character) = (n(e.row), n(e.line), n(e.character));
        self.text_of(Msg::ImportJsonAt { row, line, character, why: self.text_of(why) })
    }

    fn import_read_error(&self, e: &ReadError) -> String {
        use datarig_core::export::stream::BadDelimited;
        let line = datarig_i18n::fmt_count(e.line);
        let count = |n: usize| datarig_i18n::fmt_count(n as u64);
        let m = match &e.why {
            Why::Format(BadDelimited::Delimiter) => Label::ExportBadDelimiter.into(),
            Why::Format(BadDelimited::Null) => Label::ExportBadNull.into(),
            Why::Io { kind, .. } => {
                let error = self.reason_text(&datarig_i18n::io_reason(*kind));
                Msg::ImportReadIo { line, error }
            }
            Why::NotUtf8 => Msg::ImportNotUtf8 { line },
            Why::NotUtf16 => Msg::ImportNotUtf16 { line },
            Why::NotIn(c) => Msg::ImportNotIn { line, name: self.import_charset(*c) },
            Why::OtherMark(c) => Msg::ImportOtherMark { name: self.import_charset(*c) },
            Why::Utf32 => Label::ImportUtf32.into(),
            Why::NoHeader => Label::ImportNoHeader.into(),
            Why::TooManyColumns { columns } => {
                Msg::ImportTooManyColumns { columns: count(*columns), most: count(MAX_COLUMNS) }
            }
            Why::Width { want, got } => Msg::ImportWidth { line, want: count(*want), got: count(*got) },
            Why::OpenQuote => Msg::ImportOpenQuote { line },
            Why::AfterQuote => Msg::ImportAfterQuote { line },
            Why::LoneCr => Msg::ImportLoneCr { line },
            Why::TooLong { quote } => {
                let most = crate::text::human_bytes(MAX_ROW_BYTES as u64);
                match quote {
                    Some(q) => Msg::ImportTooLongQuote { line, most, quote: datarig_i18n::fmt_count(*q) },
                    None => Msg::ImportTooLong { line, most },
                }
            }
        };
        self.text_of(m)
    }

    /// The names of the file's columns that are not imported.
    pub fn import_left_out(&self) -> Vec<String> {
        let unused = self.import().and_then(|i| i.mapping.as_ref()).map(Mapping::unused).unwrap_or_default();
        unused.into_iter().map(|k| self.import_column(k)).collect()
    }

    /// The review of a file whose rows can all be stored. What has to be known before `y` comes first,
    /// as a small screen shows no more: the warnings, that it is all or none and commits by itself;
    /// then where the rows go; the statement and the locks last.
    pub fn import_review(&self) -> Vec<Say> {
        let mut l = Lines { app: self, out: Vec::new() };
        let Some(i) = self.import() else { return l.out };
        let (Table::Ready(facts, t), Some(c), Some(m)) = (&i.about, i.checked(), &i.mapping) else { return l.out };
        let (rows, found, sql) = (c.new_rows(), &c.found, format(facts.place.format));
        let by = i.by.as_ref();
        match by {
            Some(k) => self.import_skips(&mut l, k, c),
            None => l.say(Msg::ImportReady { count: rows }, Look::Good),
        }
        self.import_missing_keys(&mut l, t, m, &found.missing);
        if found.wrapped > 0 {
            l.say(Msg::ImportWrapped { count: found.wrapped }, Look::Warning);
        }
        many(rows, sql.while_open()).iter().for_each(|m| l.say(*m, Look::Warning));
        if found.unsure_count > 0 {
            l.say(Msg::ImportUnsure { count: found.unsure_count }, Look::Warning);
            for u in &found.unsure {
                let (row, column) = (datarig_i18n::fmt_count(u.row), self.import_table_column(u.column));
                let value = clip(&escape_controls(&u.number), VALUE_W);
                l.say(Msg::ImportUnsureOne { row, column, value }, Look::Warning);
            }
        }
        if let Some(tab) = self.file_holder(Some(i.profile), None) {
            l.say(Msg::ImportFileHeld { tab }, Look::Error);
        } else if self.tabs.iter().any(|t| t.profile == Some(i.profile) && t.exec.user_tx()) {
            l.say(Label::ImportOpenTx, Look::Warning);
        }
        if !self.import_numbers().is_empty() {
            l.say(Label::ImportSequenceStays, Look::Warning);
        }
        if found.keys_left_out {
            l.say(Label::ImportKeysLeftOut, Look::Plain);
        }
        if by.is_some() {
            l.say(Label::ImportKeysAgain, Look::Plain);
            let others = self.import_other_keys();
            if !others.is_empty() {
                let names = clip(&others.join("; "), VALUE_W);
                l.say(Msg::ImportOtherKeys { names }, Look::Plain);
            }
            l.say(Msg::ImportAllOrNoneOf { count: rows }, Look::Plain);
        } else {
            l.say(Label::ImportAllOrNone, Look::Plain);
        }
        l.say(Label::ImportCommitsItself, Look::Plain);
        l.blank();
        l.fact(Label::ImportFactConnection, escape_controls(&i.connection), Look::Plain);
        if let Some(name) = self.environment_name(i.profile) {
            l.fact(Label::ImportFactEnvironment, escape_controls(&name), Look::Environment);
        }
        l.fact(Label::ImportFactTable, self.import_into(), Look::Plain);
        let session = [
            facts.place.user.as_ref().map(|user| Msg::ImportUser { user: escape_controls(user) }),
            facts.place.time_zone.as_ref().map(|zone| Msg::ImportTimeZone { zone: escape_controls(zone) }),
        ];
        let session: Vec<String> = session.into_iter().flatten().map(|m| self.text_of(m)).collect();
        if !session.is_empty() {
            l.fact(Label::ImportFactSession, session.join(" · "), Look::Plain);
        }
        l.fact(
            Label::ImportFactFile,
            [escape_controls(&i.file()), crate::text::human_bytes(c.whole.bytes)]
                .into_iter()
                .chain(c.layout.charset().name().map(str::to_string))
                .chain(by.map(|_| self.text_of(Msg::ImportFileRows { count: c.whole.rows })))
                .collect::<Vec<_>>()
                .join(" · "),
            Look::Plain,
        );
        if let Some(k) = by {
            l.fact(Label::ImportFactSkippedBy, self.import_key_name(k), Look::Plain);
        }
        if !c.skipped.is_empty() {
            let value = |v: &String| clip_escaped(&self.import_value(Some(v)), VALUE_W);
            let row = |(row, key): &(u64, Vec<String>)| {
                let key = key.iter().map(value).collect::<Vec<_>>().join(", ");
                format!("{} ({key})", datarig_i18n::fmt_count(*row))
            };
            let more = (c.there.count() > c.skipped.len() as u64).then(|| "…".to_string());
            let rows: Vec<String> = c.skipped.iter().map(row).chain(more).collect();
            l.fact(Label::ImportFactSkipped, rows.join("\n"), Look::Items);
        }
        let filled = m.pairs().count();
        l.fact(
            Label::ImportFactColumns,
            self.text_of(Msg::ImportColumns { filled: filled.to_string(), all: t.columns.len().to_string() }),
            Look::Plain,
        );
        let out = self.import_left_out();
        if !out.is_empty() {
            l.fact(Label::ImportFactLeftOut, out.join(", "), Look::Plain);
        }
        if found.nulls > 0 {
            l.fact(Label::ImportFactNull, self.text_of(Msg::ImportNulls { count: found.nulls }), Look::Plain);
        }
        let fires =
            |t: &&datarig_core::driver::structure::Trigger| t.enabled && t.events.contains(&TriggerEvent::Insert);
        let own =
            facts.structure.triggers.iter().filter(fires).filter(|t| !facts.beside.replica_only.contains(&t.name));
        let own = own.map(|t| {
            let name = escape_controls(&t.name);
            match t.definition.is_empty() {
                true => self.text_of(Msg::ImportTriggerTextHidden { name }),
                false => name,
            }
        });
        // Those of the partitions alone: the rows that go there meet them too.
        let below = facts.beside.partitions.iter().filter(|t| t.own && t.enabled);
        let below = below.map(|t| escape_controls(&format!("{} ({})", t.name, t.partition)));
        let triggers: Vec<String> = own.chain(below).collect();
        if facts.structure.hidden.contains(&StructureGroup::Triggers) {
            l.fact(Label::ImportFactTriggers, self.text_of(Label::ImportTriggersHidden), Look::Plain);
        } else if !triggers.is_empty() {
            l.fact(Label::ImportFactTriggers, clip(&triggers.join(", "), 400), Look::Plain);
        }
        if found.missing.len() > MISSING_SHOWN {
            l.blank();
            self.import_lacks(&mut l, t, m, &found.missing[MISSING_SHOWN..], Look::Plain);
        }
        l.blank();
        l.text(clip(&escape_controls(&c.example), 160), Look::Code);
        if rows > c.batch {
            l.say(Msg::ImportBatches { count: c.batch }, Look::Muted);
        }
        l.blank();
        l.say(
            match sql.while_open() {
                WhileOpen::SameKeys { cleanup: false } => Label::ImportOpenSameKeys,
                WhileOpen::SameKeys { cleanup: true } => Label::ImportOpenSameKeysCleanup,
                WhileOpen::TableReads => Label::ImportOpenReads,
                WhileOpen::EveryWrite => Label::ImportOpenWrites,
            },
            Look::Plain,
        );
        l.out
    }

    /// What becomes of a row whose key is there: it stops the import, or is left out by `by`.
    pub fn import_if_there(&self, by: Option<&KeyToAsk>) -> String {
        match by {
            None => self.text_of(Label::ImportIfThereStop),
            Some(k) => self.text_of(Msg::ImportIfThereSkip { key: self.import_key_name(k) }),
        }
    }

    /// The columns of key `k`.
    fn import_key_columns(&self, k: &KeyToAsk) -> String {
        let columns = k.columns.as_deref().unwrap_or_default();
        clip(&columns.iter().map(|c| self.import_table_column(*c)).collect::<Vec<_>>().join(", "), VALUE_W)
    }

    /// Key `k`: its columns, and whether it is the primary one.
    fn import_key_name(&self, k: &KeyToAsk) -> String {
        let columns = self.import_key_columns(k);
        self.text_of(match k.primary {
            true => Msg::ImportKeyPrimary { columns },
            false => Msg::ImportKeyUnique { columns },
        })
    }

    /// Why no key can say which rows are there.
    pub fn import_no_key(&self) -> String {
        let Some(i) = self.import() else { return String::new() };
        let why: Vec<NotAsked> = i.keys().into_iter().filter_map(|k| k.columns.err()).collect();
        // What another choice of the columns changes is said first.
        let first = why.iter().find(|w| matches!(w, NotAsked::NotFilled(_))).or(why.first());
        let hidden = |g: &StructureGroup| {
            matches!(g, StructureGroup::PrimaryKey | StructureGroup::Indexes | StructureGroup::UniqueConstraints)
        };
        let m = match first {
            None if matches!(&i.about, Table::Ready(f, _) if f.structure.hidden.iter().any(hidden)) => {
                Label::ImportNoKeyHidden.into()
            }
            None => Label::ImportNoKeyNone.into(),
            Some(NotAsked::Trigger) => Label::ImportNoKeyTrigger.into(),
            Some(NotAsked::TriggersHidden) => Label::ImportNoKeyTriggersHidden.into(),
            Some(NotAsked::Expression) => Label::ImportNoKeyExpression.into(),
            Some(NotAsked::Partial) => Label::ImportNoKeyPartial.into(),
            Some(NotAsked::NotHeld) => Label::ImportNoKeyNotHeld.into(),
            Some(NotAsked::OtherRules) => Label::ImportNoKeyOtherRules.into(),
            Some(NotAsked::NotFilled(c)) => Msg::ImportNoKeyNotFilled { column: self.import_table_column(*c) },
            Some(NotAsked::Type(c)) => Msg::ImportNoKeyType { column: self.import_table_column(*c) },
        };
        self.text_of(m)
    }

    /// The columns of each other unique key that the file fills, in whole or in part: a row whose key is new may still
    /// be refused by one.
    fn import_other_keys(&self) -> Vec<String> {
        let Some(i) = self.import() else { return Vec::new() };
        let (Table::Ready(facts, t), Some(m), Some(by)) = (&i.about, &i.mapping, &i.by) else { return Vec::new() };
        let chosen = by.columns.as_deref().unwrap_or_default();
        let filled = |name: &String| m.pairs().any(|(c, _)| t.columns[c].name() == name);
        let mut out = Vec::new();
        for k in i.keys().iter().filter(|k| *k != by) {
            // Two rows with the same values in more columns have them in the chosen ones too.
            if k.columns.as_ref().is_ok_and(|c| chosen.iter().all(|k| c.contains(k))) {
                continue;
            }
            let index = facts.structure.indexes.iter().find(|x| Some(&x.name) == k.index.as_ref());
            let names = match index {
                Some(x) if x.key_columns.iter().all(|c| c.as_ref().is_some_and(|c| !filled(c))) => continue,
                Some(x) => {
                    let name = |(text, column): (&String, &Option<String>)| column.clone().unwrap_or(text.clone());
                    x.columns.iter().zip(&x.key_columns).map(name).collect()
                }
                None => match &facts.structure.primary_key {
                    Some(p) if p.columns.iter().any(filled) => p.columns.clone(),
                    _ => continue,
                },
            };
            let names = escape_controls(&names.join(", "));
            if !out.contains(&names) {
                out.push(names);
            }
        }
        out
    }

    /// What an import by key `k` does with the rows of the file: how many go in, how many are left out and why, and
    /// that nothing else of these is looked at.
    fn import_skips(&self, l: &mut Lines, k: &KeyToAsk, c: &Checked) {
        let (columns, table) = (self.import_key_columns(k), self.import().map(Import::name).unwrap_or_default());
        let table = escape_controls(&table);
        l.say(Label::ImportFits, Look::Good);
        let new = self.text_of(Msg::ImportGoIn { count: c.new_rows() });
        let count = c.there.count();
        if count == 0 {
            return l.text(format!("{new} {}", self.text_of(Msg::ImportNoneThere { columns, table })), Look::Plain);
        }
        l.text(format!("{new} {}", self.text_of(Msg::ImportSkipped { count, columns, table })), Look::Plain);
        l.say(Label::ImportOnlyKey, Look::Plain);
    }

    /// What is said when the keys of all rows are in the table.
    pub fn import_all_there(&self) -> Vec<Say> {
        let mut l = Lines { app: self, out: Vec::new() };
        if let Some((i, c)) = self.import().and_then(|i| Some((i, i.checked()?))) {
            let columns = i.by.as_ref().map(|k| self.import_key_columns(k)).unwrap_or_default();
            let table = escape_controls(&i.name());
            l.say(Msg::ImportAllThere { count: c.whole.rows, columns, table }, Look::Plain);
            l.say(Label::ImportOnlyKeys, Look::Muted);
        }
        l.out
    }

    /// What becomes of the rows that lack a key, a line for each of the first few columns, and how many more there
    /// are: these come further down.
    fn import_missing_keys(&self, l: &mut Lines, t: &Target, m: &Mapping, missing: &[(usize, u64)]) {
        self.import_lacks(l, t, m, &missing[..missing.len().min(MISSING_SHOWN)], Look::Warning);
        if let Some(count) = missing.len().checked_sub(MISSING_SHOWN).filter(|n| *n > 0) {
            l.say(Msg::ImportLacksMore { count: count as u64 }, Look::Warning);
        }
    }

    /// A line for each column of `missing`.
    fn import_lacks(&self, l: &mut Lines, t: &Target, m: &Mapping, missing: &[(usize, u64)], look: Look) {
        for (column, count) in missing {
            let (Some(c), Some(k)) = (t.columns.get(*column), m.from(*column)) else { continue };
            let (count, key) = (*count, clip(&self.import_column(k), VALUE_W));
            // A column the table numbers is no part of these: a row that lacks its key is a problem.
            l.say(
                match c.column.column.left_out() {
                    Some(d) => Msg::ImportLacksKeyDefault { count, key, value: clip(&escape_controls(d), 40) },
                    None => Msg::ImportLacksKey { count, key },
                },
                look,
            );
        }
    }

    /// `database / schema.table`.
    pub fn import_into(&self) -> String {
        let Some(i) = self.import() else { return String::new() };
        let name = escape_controls(&i.name());
        if i.place.is_empty() { name } else { format!("{} / {name}", escape_controls(&i.place)) }
    }

    /// The statements that make the table number its next rows after the file's.
    fn import_numbers(&self) -> Vec<String> {
        let Some(i) = self.import() else { return Vec::new() };
        let (Table::Ready(facts, t), Some(m)) = (&i.about, &i.mapping) else { return Vec::new() };
        let sql = format(facts.place.format);
        m.pairs().filter_map(|(c, _)| sql.number_after(&t.table, &t.columns[c].column.column)).collect()
    }

    /// The query that says what became of an import whose commit had no answer, and how its answer is read.
    /// `None`: no such import.
    pub(super) fn import_decided_by(&self) -> Option<Asked> {
        let i = self.import()?;
        let failed =
            matches!(i.ended.as_ref()?.report, Report::Failed { ref failure, .. } if failure.left == Left::Unknown);
        let (Table::Ready(facts, t), Some(c)) = (&i.about, i.checked().filter(|_| failed)) else {
            return None;
        };
        let sql = format(facts.place.format);
        let s = &facts.structure;
        let held = |i: &&datarig_core::driver::structure::Index| i.unique && i.valid && i.predicate.is_none();
        let indexes =
            s.indexes.iter().filter(held).filter_map(|i| i.key_columns.iter().cloned().collect::<Option<Vec<_>>>());
        let keys = s.primary_key.iter().map(|k| k.columns.clone()).chain(indexes);
        // The first row that was sent, where rows were left out: only by its key.
        let by = i.by.as_ref().and_then(|k| k.columns.as_ref().ok());
        let sent = by.zip(c.first_new.as_ref()).map(|(k, row)| -> Vec<_> { k.iter().copied().zip(&row.key).collect() });
        let first: Vec<(usize, &String)> = match by {
            Some(_) => sent.unwrap_or_default(),
            None => c.found.first.iter().flatten().map(|(c, v)| (*c, v)).collect(),
        };
        // The condition of a column that row fills, where one finds that row for sure.
        let part = |name: &String| {
            let at = t.columns.iter().position(|c| c.name() == name)?;
            let (_, value) = first.iter().find(|(c, _)| *c == at)?;
            Some(sql.found_by(&t.columns[at].column, value))
        };
        let filled: Vec<Vec<Option<String>>> =
            keys.filter(|k| !k.is_empty()).filter_map(|k| k.iter().map(part).collect()).collect();
        // A trigger may give the row another key than the file has.
        let kept = !s.hidden.contains(&StructureGroup::Triggers)
            && !s.triggers.iter().any(|t| t.enabled && t.events.contains(&TriggerEvent::Insert))
            && facts.beside.partitions.is_empty();
        let sure = filled.iter().filter(|_| kept).find_map(|k| k.iter().cloned().collect::<Option<Vec<_>>>());
        let key = sure.map(|k| k.join(" AND "));
        let user = facts.place.user.as_deref();
        let mark = i.run.as_ref().and_then(|r| r.mark.as_deref()).map(|id| datarig_core::edit::Mark { id, user });
        let (sql, how) = sql.decided(&t.table, key.as_deref(), mark.as_ref());
        Some(Asked { sql, how, unsure_key: key.is_none() && !filled.is_empty() })
    }

    /// The report of an import that ended.
    pub fn import_report(&self) -> Vec<Say> {
        use datarig_core::edit::Decided;
        let mut l = Lines { app: self, out: Vec::new() };
        let Some((i, e)) = self.import().and_then(|i| Some((i, i.ended.as_ref()?))) else { return l.out };
        let table = escape_controls(&i.name());
        let sent = i.run.as_ref().is_some_and(|r| r.sent > 0);
        match &e.report {
            Report::Done { rows } => {
                let (file, elapsed) = (escape_controls(&i.file()), e.elapsed);
                l.say(Msg::ImportDone { count: *rows, table, file, elapsed }, Look::Good);
                let skipped = i.checked().map_or(0, |c| c.there.count());
                if let Some(k) = i.by.as_ref().filter(|_| skipped > 0) {
                    l.say(Msg::ImportWereSkipped { count: skipped, columns: self.import_key_columns(k) }, Look::Plain);
                }
                l.blank();
                if self.import_shown_in_tab(i) {
                    l.say(Label::ImportReadAgain, Look::Plain);
                }
                let numbers = self.import_numbers();
                if !numbers.is_empty() {
                    l.say(Label::ImportSequenceMove, Look::Warning);
                    l.blank();
                    numbers.into_iter().for_each(|n| l.text(format!("{n};"), Look::Code));
                }
            }
            Report::Stopped { closed } => {
                l.say(Msg::ImportNothingKept { table }, Look::Plain);
                l.blank();
                l.say(if *closed { Label::ImportClosed } else { Label::ImportWasStopped }, Look::Plain);
                self.import_not_given_back(&mut l, sent);
            }
            Report::NoAnswer => {
                l.say(Msg::ImportNothingKept { table }, Look::Plain);
                l.blank();
                l.say(Label::ImportNoAnswer, Look::Plain);
            }
            // The file at the path: no server, and nothing of the rows to correct.
            Report::Failed { failure, .. } if file_gone::of_the_file(&failure.why) => {
                let ImportError::Db(error) = &failure.why else { return l.out };
                if !matches!(error, DbError::FileAstray { committed: true, .. }) {
                    l.say(Msg::ImportNothingKept { table }, Look::Plain);
                    l.blank();
                }
                l.text(self.db_error_text(error), Look::Error);
                if let DbError::FileAstray { astray, .. } = error
                    && let Some(left) = file_gone::left(astray)
                {
                    l.blank();
                    l.say(left, Look::Warning);
                }
            }
            Report::Failed { failure, source, lines } => match &failure.left {
                Left::Unknown => {
                    // SQLite: no server goes on with it, so it is decided already.
                    let of_file = match &failure.why {
                        ImportError::Db(DbError::WriteUnknown(error)) => {
                            Some(Msg::ImportUnknownFileWhy { error: escape_controls(error) })
                        }
                        _ => None,
                    };
                    match of_file.clone() {
                        Some(why) => l.say(why, Look::Error),
                        None => l.say(Label::ImportUnknownWhy, Look::Error),
                    }
                    l.blank();
                    let count = i.run.as_ref().map_or(0, |r| r.total);
                    l.say(Msg::ImportUnknownEither { count }, Look::Plain);
                    let asked = self.import_decided_by();
                    let (how, unsure_key) = asked.as_ref().map_or((Decided::Nothing, false), |a| (a.how, a.unsure_key));
                    if let Some(sql) = asked.and_then(|a| a.sql) {
                        l.say(Label::ImportUnknownLook, Look::Plain);
                        l.blank();
                        l.text(format!("{sql};"), Look::Code);
                        l.blank();
                    }
                    let (answer, twice) = match how {
                        Decided::Now | Decided::Waits if of_file.is_some() => (Label::ImportUnknownFileAnswer, false),
                        _ if of_file.is_some() => (Label::ImportUnknownFileNoKey, false),
                        Decided::Status => (Label::ImportUnknownStatus, false),
                        Decided::Waits => (Label::ImportUnknownWaits, false),
                        Decided::Now => (Label::ImportUnknownNow, false),
                        Decided::Session => (Label::ImportUnknownSession, true),
                        Decided::WaitsOnly => (Label::ImportUnknownWaitsOnly, true),
                        Decided::Nothing => (Label::ImportUnknownNoKey, true),
                    };
                    l.say(answer, Look::Plain);
                    if twice {
                        l.blank();
                        let why = if unsure_key { Label::ImportUnknownKeyUnsure } else { Label::ImportUnknownTwice };
                        l.say(why, Look::Warning);
                    }
                }
                left => {
                    l.say(Msg::ImportNothingKept { table: table.clone() }, Look::Plain);
                    if let Left::Elsewhere(words) = left {
                        l.say(Label::ImportElsewhere, Look::Error);
                        words.iter().for_each(|w| l.text(escape_controls(w), Look::Code));
                    }
                    l.blank();
                    self.import_failure(&mut l, failure, source.as_ref(), *lines);
                    self.import_not_given_back(&mut l, sent);
                }
            },
        }
        // Nothing followed the last blank line.
        while l.out.last().is_some_and(|s| s.text.is_empty()) {
            l.out.pop();
        }
        l.out
    }

    /// An open tab shows the table's rows.
    fn import_shown_in_tab(&self, i: &Import) -> bool {
        self.tabs.iter().any(|t| {
            t.profile == Some(i.profile)
                && t.is_table()
                && t.doc.table.as_ref().is_some_and(|t| t.schema == i.table.schema && t.name == i.table.name)
                && self.other_database(t) == i.database.as_deref()
        })
    }

    /// What a rollback does not give back.
    fn import_not_given_back(&self, l: &mut Lines, sent: bool) {
        let Some(i) = self.import().filter(|_| sent) else { return };
        let (Table::Ready(facts, t), Some(m)) = (&i.about, &i.mapping) else { return };
        let sql = format(facts.place.format);
        // Numbers the file gives are its own; the ones the table gave are used up.
        let gives = |c: &TargetColumn| c.numbered() || sql.number_after(&t.table, &c.column.column).is_some();
        let numbered = t.columns.iter().enumerate().any(|(k, c)| m.from(k).is_none() && gives(c));
        let cleanup = matches!(format(facts.place.format).while_open(), WhileOpen::SameKeys { cleanup: true });
        if numbered || cleanup {
            l.blank();
        }
        if numbered {
            l.say(Label::ImportNumbersUsed, Look::Muted);
        }
        if cleanup {
            l.say(Label::ImportDeadRows, Look::Muted);
        }
    }

    /// Why the server did not say which rows of the file that was checked are in the table.
    pub fn import_not_asked(&self) -> Vec<Say> {
        let mut l = Lines { app: self, out: Vec::new() };
        if let Some(f) = self.import().and_then(|i| i.not_asked.as_deref()) {
            self.import_failure(&mut l, f, None, None);
        }
        l.out
    }

    fn import_failure(&self, l: &mut Lines, f: &ImportFailure, source: Option<&FileError>, lines: Option<(u64, u64)>) {
        let n = datarig_i18n::fmt_count;
        match &f.why {
            ImportError::Db(e) => {
                match (f.row, f.at, lines) {
                    _ if f.lost => l.say(Label::ImportLost, Look::Error),
                    (Some((row, line)), ..) => l.say(Msg::ImportRefusedRow { row: n(row), line: n(line) }, Look::Error),
                    (_, Some((first, last)), Some((a, b))) => l.say(
                        Msg::ImportRefusedRows { first: n(first), last: n(last), from: n(a), to: n(b) },
                        Look::Error,
                    ),
                    _ => l.say(Label::ImportStoppedBy, Look::Error),
                }
                l.blank();
                // The server's words, which may be of several lines.
                let error = self.db_error_text(e);
                error.lines().for_each(|w| l.text(escape_controls(w), Look::Code));
                l.blank();
                if f.taken_alone {
                    l.say(Label::ImportEarlierRow, Look::Plain);
                } else if f.key && f.row.is_none() {
                    l.say(Label::ImportTakenKey, Look::Plain);
                }
                l.say(if f.lost { Label::ImportLostAgain } else { Label::ImportCorrect }, Look::Plain);
            }
            ImportError::Source => {
                l.text(self.import_file_error(source.unwrap_or(&FileError::Changed)), Look::Error);
            }
            ImportError::Rows { sent, answered } => {
                l.say(Msg::ImportOtherCount { sent: n(*sent), answered: n(*answered) }, Look::Error);
                l.say(Label::ImportOtherCountWhy, Look::Plain);
            }
            ImportError::StoredElse(s) => {
                let value = |v: &Option<String>| clip(&self.import_value(v.as_deref()), VALUE_W);
                let (row, column) = (n(s.row), self.import_table_column(s.column));
                l.say(Msg::ImportStoredElse { row, column }, Look::Error);
                l.fact(Label::ImportFactInFile, value(&s.sent), Look::Plain);
                l.fact(Label::ImportFactStored, value(&s.stored), Look::Plain);
            }
            ImportError::TableChanged => l.say(Label::ImportTableChanged, Look::Error),
            ImportError::KeyChanged => l.say(Label::ImportKeyChanged, Look::Error),
            ImportError::KeyElse { row, line, there } => {
                let (row, line) = (n(*row), n(*line));
                let said = if *there { Msg::ImportKeyCame { row, line } } else { Msg::ImportKeyGone { row, line } };
                l.say(said, Look::Error);
            }
            ImportError::NoAnswer => l.say(Label::ImportKeyNoAnswer, Look::Error),
            ImportError::Database { got } => l.say(Msg::ImportOtherDatabase { got: escape_controls(got) }, Look::Error),
            ImportError::SessionChanged => l.say(Label::ImportSessionChanged, Look::Error),
            ImportError::NoRollback(engine) => {
                l.say(Msg::ImportNoRollback { engine: escape_controls(engine) }, Look::Error)
            }
            ImportError::NotLocked => {
                l.say(Label::ImportNotLocked, Look::Error);
                l.blank();
                l.say(Label::ImportNotLockedHelp, Look::Plain);
            }
            ImportError::TransactionGone => l.say(Label::ImportTransactionGone, Look::Error),
        }
    }

    /// `c`: the problems, or the report, to the clipboard.
    pub(super) fn import_copy(&mut self) {
        let Some(i) = self.import() else { return };
        let lines: Vec<String> = match (i.step, i.checked()) {
            (Step::Ended, _) => self.import_report().into_iter().map(|s| s.text).collect(),
            (_, Some(c)) if c.found.problem_count > 0 => {
                let row =
                    |p| self.import_problem(p).into_iter().chain([self.import_why(p)]).collect::<Vec<_>>().join("\t");
                c.found.problems.iter().map(row).collect()
            }
            _ => return,
        };
        let n = match self.deliver(&(lines.join("\n") + "\n")) {
            Ok(_) => Notice::new(Label::ImportCopied, Level::Info),
            Err(m) => Notice::new(m, Level::Error),
        };
        self.flash(n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn over_a_million_rows_are_warned_of() {
        assert!(many(1_000_000, WhileOpen::TableReads).is_empty());
        assert_eq!(many(1_000_001, WhileOpen::SameKeys { cleanup: true }), [Label::ImportManyRows]);
        let memory = [Label::ImportManyRows, Label::ImportManyRowsMemory];
        assert_eq!(many(1_000_001, WhileOpen::TableReads), memory);
    }
}
