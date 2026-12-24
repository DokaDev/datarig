//! The dialog's fields, lists and buttons, its keys and its mouse.

use super::*;
use crate::app::export::expand_path;
use crate::app::export_path_pick::PathCompletion;
use crate::app::picker::Picker;
use crate::widgets::list_picker::{Entry, ListPicker, Outcome};
use crate::widgets::text_input::InputResult;
use datarig_core::import::{CHOICES, Charset};
use ratatui::layout::Position;

/// A field of the first step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileField {
    Path,
    /// Delimited text or JSON.
    Format,
    /// The encoding.
    Charset,
    Delimiter,
    /// Another delimiter than the ones of the list.
    DelimiterText,
    Header,
    Null,
    /// The text that is NULL.
    NullText,
}

/// Where the keys act.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Field(FileField),
    /// The columns, or the problems.
    List,
    /// What becomes of a row whose key is there.
    Key,
    Button(usize),
}

/// What a click on the dialog hits, as its renderer drew it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Field(FileField),
    /// A value to pick from a list, or the checkbox.
    Value(FileField),
    Input(FileField),
    Browse,
    /// A row of the list.
    Row(usize),
    /// What becomes of a row whose key is there.
    Key,
}

/// What a list of the import picks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Format,
    Charset,
    Delimiter,
    Null,
    /// The file's column for this column of the table.
    Column(usize),
    /// The key by which a row that is there is left out, or that it stops the import.
    Key,
}

/// What is NULL in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NullIs {
    /// An empty field without quotes.
    #[default]
    Empty,
    /// A field without quotes that is the text typed.
    Text,
    /// Nothing: an empty field is an empty text.
    Nothing,
}

const NULLS: [NullIs; 3] = [NullIs::Empty, NullIs::Text, NullIs::Nothing];

/// The delimiter chosen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Between {
    /// The one found in the file.
    #[default]
    Found,
    /// One of [`DELIMITERS`].
    One(char),
    /// The one typed.
    Typed,
}

/// The first step: the file, and how it is read.
#[derive(Default)]
pub struct FileForm {
    pub path: TextInput,
    pub completion: Option<PathCompletion>,
    /// Chosen to be JSON, or not to be, for files whose names end so; else the end of the name tells.
    json: Option<(bool, String)>,
    pub charset: Charset,
    pub between: Between,
    pub delimiter: TextInput,
    /// The one found in the file, when it was looked for.
    pub found: Option<char>,
    pub no_header: bool,
    pub null: NullIs,
    pub null_text: TextInput,
    /// The file and the options its start was read with, and what came of it (`None`: being read).
    pub(super) read: Option<(PathBuf, Options)>,
    pub head: Option<Result<Head, FileError>>,
    pub error: Option<(FileField, Notice)>,
}

impl FileForm {
    /// The fields shown, in order.
    pub fn fields(&self) -> Vec<FileField> {
        let mut v = vec![FileField::Path, FileField::Format, FileField::Charset];
        if self.json() {
            return v;
        }
        v.push(FileField::Delimiter);
        if self.between == Between::Typed {
            v.push(FileField::DelimiterText);
        }
        v.extend([FileField::Header, FileField::Null]);
        if self.null == NullIs::Text {
            v.push(FileField::NullText);
        }
        v
    }

    pub fn input_mut(&mut self, f: FileField) -> Option<&mut TextInput> {
        match f {
            FileField::Path => Some(&mut self.path),
            FileField::DelimiterText => Some(&mut self.delimiter),
            FileField::NullText => Some(&mut self.null_text),
            FileField::Format | FileField::Charset | FileField::Delimiter | FileField::Header | FileField::Null => None,
        }
    }

    /// The end of the file's name, in lower case.
    fn ending(&self) -> String {
        let path = Path::new(self.path.text().trim());
        path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
    }

    /// The file is read as JSON.
    pub fn json(&self) -> bool {
        let ending = self.ending();
        match &self.json {
            Some((json, of)) if *of == ending => *json,
            _ => matches!(ending.as_str(), "json" | "jsonl" | "ndjson"),
        }
    }

    /// The start of the file was read.
    pub(super) fn took(&mut self, head: Result<Head, FileError>) {
        if let Ok(h) = &head
            && h.found
            && let Layout::Text(format) = &h.layout
        {
            self.found = Some(format.delimiter);
        }
        self.head = Some(head);
    }

    /// The options as they are, or what is wrong with them.
    fn options(&self) -> Result<Options, (FileField, Label)> {
        let json = self.json();
        let delimiter = match self.between {
            _ if json => None,
            Between::Found => None,
            Between::One(c) => Some(c),
            Between::Typed => {
                let mut chars = self.delimiter.text().chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Some(c),
                    _ => return Err((FileField::DelimiterText, Label::ImportOneCharacter)),
                }
            }
        };
        let null = match self.null {
            NullIs::Empty => Some(String::new()),
            NullIs::Text => Some(self.null_text.text().to_string()),
            NullIs::Nothing => None,
        };
        Ok(Options { json, delimiter, header: !self.no_header, null, charset: self.charset })
    }
}

impl App {
    /// The buttons of the dialog as it is now.
    pub fn import_buttons(&self) -> Vec<Localized> {
        let Some(i) = self.import() else { return Vec::new() };
        let label = |l: Label| self.i18n.label(l);
        match i.step {
            Step::File => vec![label(Label::DialogButtonNext), label(Label::DialogButtonCancel)],
            Step::Columns => {
                [Label::DialogButtonCheckFile, Label::DialogButtonBack, Label::DialogButtonCancel].map(label).into()
            }
            Step::Check if i.ready() => {
                let count = i.checked().map_or(0, |c| c.new_rows());
                vec![label(Label::DialogButtonBack), self.i18n.msg(&Msg::ImportButton { count })]
            }
            Step::Check if i.all_there() => vec![label(Label::DialogButtonBack)],
            Step::Check if matches!(i.check, Some(Check::Reading { .. })) => vec![label(Label::DialogButtonStop)],
            Step::Check => {
                [Label::DialogButtonBack, Label::DialogButtonCheckAgain, Label::DialogButtonCancel].map(label).into()
            }
            Step::Run if i.run.as_ref().is_some_and(|r| r.committing) && !self.import_unanswered() => {
                vec![label(Label::DialogButtonHide)]
            }
            Step::Run if self.import_unanswered() => {
                vec![label(Label::DialogButtonHide), label(Label::DialogButtonStopWaiting)]
            }
            Step::Run => vec![label(Label::DialogButtonHide), label(Label::DialogButtonStop)],
            Step::Ended => {
                let mut v = vec![label(Label::DialogButtonClose)];
                match i.ended.as_ref().map(|e| &e.report) {
                    Some(Report::Failed { failure, .. }) if failure.left == Left::Unknown => {
                        if self.import_decided_by().is_some_and(|a| a.sql.is_some()) {
                            v.push(label(Label::DialogButtonOpenConsole));
                        }
                    }
                    Some(Report::Failed { .. } | Report::Stopped { closed: false } | Report::NoAnswer) => {
                        v.push(label(Label::DialogButtonBackToImport));
                    }
                    _ => {}
                }
                v
            }
        }
    }

    fn import_press(&mut self, button: usize) {
        let Some(i) = self.import() else { return };
        match (i.step, button) {
            (Step::File | Step::Columns, 0) => self.import_next(),
            (Step::File, _) | (Step::Columns | Step::Check, 2) => self.close_import(),
            (Step::Columns, _) => self.import_back(),
            (Step::Check, 0) => self.import_back(),
            (Step::Check, _) if i.ready() => self.import_start(),
            (Step::Check, _) => self.import_check(),
            (Step::Run, 0) | (Step::Ended, 0) => self.close_import(),
            (Step::Run, _) => self.ask_import_stop(),
            (Step::Ended, _) => match self.import_decided_by().and_then(|a| a.sql) {
                Some(sql) => {
                    let (id, db) = (i.profile, i.database.clone());
                    let context = self.session_context(id, db, None);
                    self.close_import();
                    self.console_with(&sql, Some(id), context);
                }
                None => self.import_back(),
            },
        }
    }

    /// Read the start of the file, unless it was read with the options as they are now. `false`:
    /// an option is wrong, which is said at its field.
    pub(super) fn import_look(&mut self) -> bool {
        let (home, folder, out) = (self.home(), self.export_folder(), self.import_out());
        let Some(i) = self.import.as_deref_mut() else { return false };
        let f = &mut i.form;
        f.error = None;
        let options = match f.options() {
            Ok(o) => o,
            Err((field, why)) => {
                f.error = Some((field, Notice::new(why, Level::Error)));
                i.focus = Focus::Field(field);
                return false;
            }
        };
        let Some(path) = expand_path(f.path.text(), home.as_deref(), &folder) else {
            f.error = Some((FileField::Path, Notice::new(Label::ImportNoFile, Level::Error)));
            i.focus = Focus::Field(FileField::Path);
            return false;
        };
        // The same file again is read again when it could not be read: it may be there now.
        let failed = matches!(&f.head, Some(Err(_))) || i.head().is_some_and(|h| h.error.is_some());
        let of = Some((path.clone(), options.clone()));
        if i.form.read == of && !failed {
            return true;
        }
        (i.form.read, i.form.head, i.form.found) = (of, None, None);
        let work = i.work();
        let last = Some(News::Head(Err(FileError::Internal)));
        let teller = Teller { out, import: i.id, work, last };
        let _ = std::thread::Builder::new()
            .name("datarig-import".into())
            .spawn(move || worker::head(teller, &path, &options));
        true
    }

    /// An option changed, or the path was left: the start of the file is read with it, when there
    /// is a path.
    fn import_look_again(&mut self) {
        if self.import().is_some_and(|i| !i.form.path.text().trim().is_empty()) {
            self.import_look();
        }
    }

    /// The file browser picked `path`.
    pub(in crate::app) fn import_file_picked(&mut self, path: &Path) {
        let shown = crate::app::key_picker::shown(path, self.home().as_deref());
        if let Some(i) = self.import.as_deref_mut().filter(|i| i.step == Step::File) {
            i.form.path.set(&shown);
            i.form.completion = None;
            i.focus = Focus::Button(0);
            self.import_look();
        }
    }

    /// `d` fields or buttons on, around the ends.
    pub(in crate::app) fn import_step_focus(&mut self, d: isize) {
        let buttons = self.import_buttons().len();
        let Some(i) = self.import.as_deref_mut() else { return };
        let mut all: Vec<Focus> = match i.step {
            Step::File => i.form.fields().into_iter().map(Focus::Field).collect(),
            Step::Columns if i.keys_to_choose().is_empty() => vec![Focus::List],
            Step::Columns => vec![Focus::List, Focus::Key],
            _ => Vec::new(),
        };
        // The review starts with `y` only.
        if !i.ready() {
            all.extend((0..buttons).map(Focus::Button));
        }
        let Some(n) = Some(all.len() as isize).filter(|n| *n > 0) else { return };
        let at = all.iter().position(|f| *f == i.focus).unwrap_or(0) as isize;
        let left = std::mem::replace(&mut i.focus, all[(at + d).rem_euclid(n) as usize]);
        if matches!(left, Focus::Field(f) if f != FileField::Header) {
            self.import_look_again();
        }
    }

    /// The list a choice of the import is picked from, and where it is now.
    fn import_choices(&self, what: Choice) -> (Vec<Entry<usize>>, usize) {
        let label = |l: Label| self.i18n.label(l).to_string();
        let Some(i) = self.import() else { return (Vec::new(), 0) };
        match what {
            Choice::Format => {
                let all = [Label::ImportFormatText, Label::ImportFormatJson].map(label);
                let all = all.into_iter().enumerate().map(|(k, l)| Entry::new(k, l, String::new())).collect();
                (all, usize::from(i.form.json()))
            }
            Choice::Charset => {
                let entry = |(k, c): (usize, &Charset)| Entry::new(k, self.import_charset(*c), self.import_script(*c));
                let all = charsets();
                (
                    all.iter().enumerate().map(entry).collect(),
                    all.iter().position(|c| *c == i.form.charset).unwrap_or(0),
                )
            }
            Choice::Delimiter => {
                let mut v = vec![Entry::new(0, label(Label::ImportDelimiterFound), String::new())];
                v.extend(
                    DELIMITERS
                        .iter()
                        .enumerate()
                        .map(|(k, d)| Entry::new(k + 1, self.import_delimiter(*d), String::new())),
                );
                v.push(Entry::new(5, label(Label::ImportDelimiterOther), String::new()));
                let at = match i.form.between {
                    Between::Found => 0,
                    Between::One(c) => DELIMITERS.iter().position(|d| *d == c).map_or(0, |k| k + 1),
                    Between::Typed => 5,
                };
                (v, at)
            }
            Choice::Null => {
                let v = NULLS.iter().enumerate().map(|(k, n)| Entry::new(k, label(null_label(*n)), String::new()));
                (v.collect(), NULLS.iter().position(|n| *n == i.form.null).unwrap_or(0))
            }
            Choice::Column(c) => {
                let mut v = vec![Entry::new(0, label(Label::ImportNotFilled), String::new())];
                let Some(h) = i.head() else { return (v, 0) };
                v.extend((0..h.width).map(|k| {
                    let value = h.value(0, k).map(|v| self.import_shown(v));
                    let value = value.map(|v| crate::text::clip(&v, 30)).unwrap_or_default();
                    Entry::new(k + 1, self.import_column(k), value)
                }));
                (v, i.mapping.as_ref().and_then(|m| m.from(c)).map_or(0, |k| k + 1))
            }
            Choice::Key => {
                let keys = i.keys_to_choose();
                let all = std::iter::once(None).chain(keys.iter().map(Some));
                let all = all.enumerate().map(|(n, k)| Entry::new(n, self.import_if_there(k), String::new()));
                (all.collect(), keys.iter().position(|k| Some(k) == i.by.as_ref()).map_or(0, |n| n + 1))
            }
        }
    }

    fn import_open_list(&mut self, what: Choice) {
        let (entries, at) = self.import_choices(what);
        let takes =
            |i: &Import, c: usize| i.target().is_some_and(|t| t.columns.get(c).is_some_and(|c| c.takes().is_ok()));
        if matches!(what, Choice::Column(c) if !self.import().is_some_and(|i| takes(i, c))) {
            return;
        }
        let list = ListPicker::new(entries, None, Some(&at)).with_max_width(72);
        self.overlays.push(Overlay::Picker(Picker::Import { what, list }));
    }

    /// What the list of `what` did.
    pub(in crate::app) fn import_choice_picked(&mut self, what: Choice, out: Outcome<usize>) {
        if out == Outcome::Pending {
            return;
        }
        self.overlays.close(OverlayKind::Picker);
        if let Outcome::Picked(k) = out {
            self.import_choose(what, k);
        }
    }

    fn import_choose(&mut self, what: Choice, k: usize) {
        let Some(i) = self.import.as_deref_mut() else { return };
        match what {
            Choice::Column(c) => return self.import_set(c, k.checked_sub(1)),
            Choice::Key => {
                let by = k.checked_sub(1).and_then(|k| i.keys_to_choose().into_iter().nth(k));
                return self.import_leave_out(by);
            }
            Choice::Format => i.form.json = Some((k == 1, i.form.ending())),
            Choice::Charset => i.form.charset = charsets().get(k).copied().unwrap_or_default(),
            Choice::Delimiter => {
                i.form.between = match k.checked_sub(1) {
                    None => Between::Found,
                    Some(k) => DELIMITERS.get(k).map_or(Between::Typed, |d| Between::One(*d)),
                };
                if i.form.between == Between::Typed {
                    i.focus = Focus::Field(FileField::DelimiterText);
                    return;
                }
            }
            Choice::Null => {
                i.form.null = NULLS.get(k).copied().unwrap_or_default();
                if i.form.null == NullIs::Text {
                    i.focus = Focus::Field(FileField::NullText);
                    return;
                }
            }
        }
        self.import_look_again();
    }

    /// `Enter`, `Space` (`d` 0), `←` or `→` (`d`) on a field that is no text.
    fn import_field_key(&mut self, f: FileField, d: isize) {
        let what = match f {
            FileField::Format => Choice::Format,
            FileField::Charset => Choice::Charset,
            FileField::Delimiter => Choice::Delimiter,
            FileField::Null => Choice::Null,
            FileField::Header => {
                if let Some(i) = self.import.as_deref_mut() {
                    i.form.no_header = !i.form.no_header;
                }
                return self.import_look_again();
            }
            FileField::Path | FileField::DelimiterText | FileField::NullText => return,
        };
        if d == 0 {
            return self.import_open_list(what);
        }
        if self.import_choose_next(what, d) {
            // Stepping through the values stays on the field.
            if let Some(i) = self.import.as_deref_mut() {
                i.focus = Focus::Field(f);
            }
        }
    }

    /// Choose what is `d` further on in the list of `what`. `false`: it ends there.
    fn import_choose_next(&mut self, what: Choice, d: isize) -> bool {
        let (entries, at) = self.import_choices(what);
        let next = at.checked_add_signed(d).filter(|k| *k < entries.len());
        if let Some(k) = next {
            self.import_choose(what, k);
        }
        next.is_some()
    }

    /// The cursor of the list, or the text shown, `d` rows on.
    fn import_scroll(&mut self, d: isize) {
        let Some(i) = self.import.as_deref_mut() else { return };
        let problems = i.checked().map_or(0, |c| c.found.problems.len());
        let rows = match i.step {
            Step::Columns => i.target().map_or(0, |t| t.columns.len()),
            Step::Check => problems,
            _ => 0,
        };
        if rows == 0 {
            // The renderer stops it at the end.
            i.top = i.top.saturating_add_signed(d);
            return;
        }
        i.at = i.at.saturating_add_signed(d).min(rows - 1);
        if i.step == Step::Columns {
            i.focus = Focus::List;
        }
    }

    /// Keys of the import's dialog (`overlay.import`).
    pub(in crate::app) fn import_key(&mut self, key: KeyEvent, repeat: bool) {
        let Some(i) = self.import() else { return self.overlays.close(OverlayKind::Import) };
        let (step, focus, ready) = (i.step, i.focus, i.ready());
        let page = i.shown.max(2) as isize - 1;
        if let Focus::Field(f) = focus {
            return self.import_form_key(f, key);
        }
        match key.code {
            KeyCode::Esc => match step {
                Step::File | Step::Run | Step::Ended => self.close_import(),
                Step::Columns | Step::Check => self.import_back(),
            },
            KeyCode::Char('y') if ready && !repeat => self.import_start(),
            KeyCode::Char('c') if matches!(step, Step::Check | Step::Ended) => self.import_copy(),
            KeyCode::Char('j') => self.import_scroll(1),
            KeyCode::Char('k') => self.import_scroll(-1),
            KeyCode::Down if step != Step::File => self.import_scroll(1),
            KeyCode::Up if step != Step::File => self.import_scroll(-1),
            KeyCode::PageDown => self.import_scroll(page),
            KeyCode::PageUp => self.import_scroll(-page),
            KeyCode::Home => self.import_scroll(isize::MIN / 2),
            KeyCode::End if step == Step::Columns || step == Step::Check => self.import_scroll(isize::MAX / 2),
            KeyCode::Left if focus == Focus::Key => drop(self.import_choose_next(Choice::Key, -1)),
            KeyCode::Right if focus == Focus::Key => drop(self.import_choose_next(Choice::Key, 1)),
            KeyCode::Tab | KeyCode::Right | KeyCode::Down => self.import_step_focus(1),
            KeyCode::BackTab | KeyCode::Left | KeyCode::Up => self.import_step_focus(-1),
            KeyCode::Enter | KeyCode::Char(' ') if !repeat => match focus {
                Focus::List => {
                    let at = i.at;
                    let filled = i.mapping.as_ref().is_some_and(|m| m.from(at).is_some());
                    match key.code {
                        KeyCode::Char(' ') if filled => self.import_set(at, None),
                        _ => self.import_open_list(Choice::Column(at)),
                    }
                }
                Focus::Key => self.import_open_list(Choice::Key),
                Focus::Button(b) => self.import_press(b),
                Focus::Field(_) => {}
            },
            _ => {}
        }
    }

    fn import_form_key(&mut self, f: FileField, key: KeyEvent) {
        if key.code == KeyCode::Tab && f == FileField::Path && self.export_path_complete() {
            return;
        }
        let Some(i) = self.import.as_deref_mut() else { return };
        let typed = i.form.input_mut(f).is_some();
        match key.code {
            KeyCode::Esc => self.close_import(),
            KeyCode::Tab | KeyCode::Down => self.import_step_focus(1),
            KeyCode::BackTab | KeyCode::Up => self.import_step_focus(-1),
            KeyCode::Enter if typed => self.import_next(),
            KeyCode::Enter | KeyCode::Char(' ') if !typed => self.import_field_key(f, 0),
            KeyCode::Left if !typed => self.import_field_key(f, -1),
            KeyCode::Right if !typed => self.import_field_key(f, 1),
            _ => {
                if let Some(input) = i.form.input_mut(f)
                    && input.handle_key(&key) == InputResult::Changed
                {
                    i.form.error = None;
                    i.go_on = false;
                }
            }
        }
    }

    pub(in crate::app) fn import_paste(&mut self, text: &str) {
        let Some(i) = self.import.as_deref_mut() else { return };
        if let Focus::Field(f) = i.focus
            && let Some(input) = i.form.input_mut(f)
        {
            input.insert_str(text);
            i.form.error = None;
        }
    }

    /// The mouse on the dialog: a field, a value and a row act on the press, a button on the
    /// release over it, the wheel scrolls.
    pub(in crate::app) fn import_mouse(&mut self, m: MouseEvent) {
        let (x, y, now) = (m.column, m.row, self.now());
        match m.kind {
            MouseEventKind::ScrollDown => return self.import_scroll(3),
            MouseEventKind::ScrollUp => return self.import_scroll(-3),
            _ => {}
        }
        let Some(b) = self.overlays.import_mut() else { return };
        let (pressed, over) = (b.press(m.kind, x, y, now), b.at(x, y).is_some());
        if let Some(b) = pressed {
            return self.import_press(b);
        }
        if m.kind != MouseEventKind::Down(MouseButton::Left) || over {
            return;
        }
        let Some(i) = self.import.as_deref_mut() else { return };
        let hit = i.hits.iter().rev().find(|(r, _)| r.contains(Position::new(x, y))).map(|h| h.1);
        match hit {
            Some(Hit::Field(f)) => i.focus = Focus::Field(f),
            Some(Hit::Input(f)) => {
                i.focus = Focus::Field(f);
                if let Some(input) = i.form.input_mut(f) {
                    input.click(x, y);
                }
            }
            Some(Hit::Value(f)) => {
                i.focus = Focus::Field(f);
                self.import_field_key(f, 0);
            }
            Some(Hit::Key) => {
                i.focus = Focus::Key;
                self.import_open_list(Choice::Key);
            }
            Some(Hit::Browse) => self.open_import_file_pick(),
            // A row's click selects it; one on the row the cursor is on opens its list.
            Some(Hit::Row(at)) => {
                let again = i.at == at && i.focus == Focus::List;
                i.at = at;
                if i.step == Step::Columns {
                    i.focus = Focus::List;
                    if again {
                        self.import_open_list(Choice::Column(at));
                    }
                }
            }
            None => {}
        }
    }

    /// `Ctrl+O` and `[Browse…]`: the file in a tree.
    pub(in crate::app) fn open_import_file_pick(&mut self) {
        if self.import().is_some_and(|i| i.step == Step::File) {
            self.open_file_pick(crate::app::key_picker::SqlPick::Import);
        }
    }
}

/// The encodings to choose from, as the list has them.
fn charsets() -> Vec<Charset> {
    let unicode = [Charset::ByMark, Charset::Utf16Le, Charset::Utf16Be];
    unicode.into_iter().chain(CHOICES.iter().map(|c| Charset::Old(c.0))).collect()
}

pub fn null_label(n: NullIs) -> Label {
    match n {
        NullIs::Empty => Label::ImportNullEmpty,
        NullIs::Text => Label::ImportNullText,
        NullIs::Nothing => Label::ImportNullNothing,
    }
}
