//! The work of an import on the file, each on a thread of its own: its first rows ([`head`]), the
//! check of every row ([`check`]), and the second reading, which sends the rows on ([`send`]).
//! Nothing of the file but what is shown on screen leaves these.

use super::*;
use datarig_core::driver::{
    Beside, ImportBatch, ImportGate, ImportPlan, KeyAsker, KeyBatches, KeyRow, KeyRows, RowsThere,
};
use datarig_core::edit::format;
use datarig_core::fault::Fault;
use datarig_core::held::{self, UserFile};
use datarig_core::import::json::{Form, NotRead, Object, Objects, WhyNot};
use datarig_core::import::{
    Charset, Checker, Format, Found, KeyToAsk, Keys, Line, MAX_ROW_BYTES, MOST_SHOWN, Mapping, ReadError, Reader, Row,
    Statements, Twice, Whole, Why,
};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Mutex;

/// The rows of the file the dialog shows and looks at to find its delimiter.
pub(super) const HEAD_ROWS: usize = 100;
/// The most of them shown.
pub const PREVIEW_ROWS: usize = 12;
/// How much of the file they are read from.
const HEAD_BYTES: u64 = 1 << 20;
/// How much at most, when that has no whole row: a header line and a row as long as they may be, in
/// UTF-16.
const MOST_HEAD_BYTES: u64 = 4 * MAX_ROW_BYTES as u64 + HEAD_BYTES;
/// How often a worker says how far it is.
const EVERY: Duration = Duration::from_millis(100);
/// How much of the example statement is kept.
const EXAMPLE: usize = 2_000;

/// The delimiters looked for, the likeliest first.
pub const DELIMITERS: [char; 4] = [',', '\t', ';', '|'];

/// What a worker of the import says ([`AppEvent::Import`]).
#[derive(Debug)]
pub struct ImportEvent {
    /// The import it works for, and which work of it: an answer of another is late.
    pub(super) import: u64,
    pub(super) work: u64,
    pub(super) news: News,
}

pub(super) enum News {
    Head(Result<Head, FileError>),
    /// The check read this many bytes.
    Read(u64),
    /// It read this many bytes a second time, for the rows with the same key.
    ReadAgain(u64),
    Checked(Result<Checked, FileError>),
    /// Its start is not the one shown before the check: as it is now.
    Other(Result<Head, FileError>),
    /// The objects of the file have more keys than its start: all of them, in the file's order, and the row
    /// of the first new one.
    Late {
        keys: Vec<String>,
        row: u64,
    },
    /// The rows up to this one are on their way.
    Sent(u64),
    /// The second reading stopped, and why.
    Stopped(FileError),
}

/// It holds rows of the file: only its kind goes anywhere.
impl std::fmt::Debug for News {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            News::Head(_) => "Head",
            News::Read(_) => "Read",
            News::ReadAgain(_) => "ReadAgain",
            News::Checked(_) => "Checked",
            News::Other(_) => "Other",
            News::Late { .. } => "Late",
            News::Sent(_) => "Sent",
            News::Stopped(_) => "Stopped",
        })
    }
}

/// Why the file gives no rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// It cannot be opened.
    Open(Fault),
    /// It is a SQLite database that a session has open ([`datarig_core::held`]).
    OpenDatabase(PathBuf),
    /// It is a folder, a pipe or a device.
    NotAFile,
    /// It cannot be read as the options say.
    Read(Unread),
    /// It is not the file that was checked any more.
    Changed,
    /// The session that says which rows are in the table ended: it says why ([`DbEvent::KeysAsked`]).
    NotAsked,
    /// The worker ended without an answer.
    Internal,
}

/// Where the file cannot be read, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    Text(ReadError),
    Json(NotRead),
}

impl Unread {
    /// Another encoding may read the file.
    pub fn of_charset(&self) -> bool {
        match self {
            Unread::Text(e) => e.why.of_charset(),
            Unread::Json(e) => matches!(&e.why, WhyNot::Source(why) if why.of_charset()),
        }
    }
}

/// How the file is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Values with a delimiter between them.
    Text(Format),
    /// Objects, put together as said (`None`: there is none).
    Json(Charset, Option<Form>),
}

impl Layout {
    pub fn charset(&self) -> Charset {
        match self {
            Layout::Text(f) => f.charset,
            Layout::Json(charset, _) => *charset,
        }
    }

    pub fn is_json(&self) -> bool {
        matches!(self, Layout::Json(..))
    }
}

/// A value of the file as it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// The object has no such key.
    Missing,
    Null,
    Text(String),
}

/// The start of the file.
#[derive(Clone)]
pub struct Head {
    pub bytes: u64,
    pub layout: Layout,
    /// The delimiter was found, not chosen.
    pub found: bool,
    /// The names in the header line, or the keys of the objects read so far.
    pub names: Option<Vec<String>>,
    /// Its columns.
    pub width: usize,
    /// A value per column, as many as were known at the row: a key that comes later is missing.
    pub rows: Vec<Vec<Shown>>,
    /// Where it can be read no further, when that is this near its start.
    pub error: Option<Unread>,
}

impl Head {
    /// Value `k` of row `row`.
    pub fn value(&self, row: usize, k: usize) -> Option<&Shown> {
        self.rows.get(row).map(|r| r.get(k).unwrap_or(&Shown::Missing))
    }
}

/// The rows of a file, whatever it is.
enum Rows<R> {
    Text(Reader<R>),
    Json(Objects<R>),
}

/// One of them.
enum Record {
    Row(Row),
    Object(Object),
}

impl<R: Read> Rows<R> {
    fn new(input: R, layout: &Layout) -> Result<Self, Unread> {
        Ok(match layout {
            Layout::Text(f) => Rows::Text(Reader::new(input, f.clone()).map_err(Unread::Text)?),
            Layout::Json(charset, _) => Rows::Json(Objects::new(input, *charset)),
        })
    }

    fn next(&mut self) -> Option<Result<Record, Unread>> {
        match self {
            Rows::Text(r) => r.next().map(|r| r.map(Record::Row).map_err(Unread::Text)),
            Rows::Json(o) => o.next().map(|o| o.map(Record::Object).map_err(Unread::Json)),
        }
    }

    fn names(&self) -> Option<&[String]> {
        match self {
            Rows::Text(r) => r.names(),
            Rows::Json(o) => Some(o.keys()),
        }
    }

    fn bytes(&self) -> u64 {
        match self {
            Rows::Text(r) => r.bytes(),
            Rows::Json(o) => o.bytes(),
        }
    }

    fn whole(&self) -> Option<Whole> {
        match self {
            Rows::Text(r) => r.whole(),
            Rows::Json(o) => o.whole(),
        }
    }
}

impl Record {
    fn put(&self, c: &mut Checker) -> Option<Line> {
        match self {
            Record::Row(r) => c.line(r),
            Record::Object(o) => c.object(o),
        }
    }

    /// The start of its text in the file's columns `from`.
    fn texts(&self, from: &[usize]) -> Vec<String> {
        let text = |k: usize| match self {
            Record::Row(r) => r.values.get(k).and_then(Option::as_deref),
            Record::Object(o) => o.get(k).map(|m| o.raw(m)),
        };
        from.iter().map(|k| text(*k).unwrap_or_default().chars().take(MOST_SHOWN).collect()).collect()
    }

    fn shown(&self) -> Vec<Shown> {
        match self {
            Record::Row(r) => r.values.iter().map(|v| v.clone().map_or(Shown::Null, Shown::Text)).collect(),
            Record::Object(o) => {
                let mut out = Vec::new();
                for m in &o.members {
                    if out.len() <= m.key {
                        out.resize(m.key + 1, Shown::Missing);
                    }
                    let null = m.kind == datarig_core::import::json::Kind::Null;
                    out[m.key] = if null { Shown::Null } else { Shown::Text(o.text(m).into_owned()) };
                }
                out
            }
        }
    }
}

/// A file every row of which was read, and what was found.
pub struct Checked {
    pub(super) file: Arc<UserFile>,
    pub layout: Layout,
    pub whole: Whole,
    pub found: Found,
    /// The rows that are in the table already, and the first that is not, when the import leaves the others out.
    pub there: RowsThere,
    pub(super) first_new: Option<KeyRow>,
    /// The first [`SKIPPED_SHOWN`] of those that are there: their numbers, and the file's text for each column of the key.
    pub skipped: Vec<(u64, Vec<String>)>,
    /// The start of the first statement, and how many rows a full one has at most.
    pub example: String,
    pub batch: u64,
}

impl Checked {
    /// How many rows go in.
    pub fn new_rows(&self) -> u64 {
        self.whole.rows.saturating_sub(self.there.count())
    }
}

/// The most rows left out that are named on the review, which has a line for them.
const SKIPPED_SHOWN: usize = 40;

/// The rows of a statement on its way, and the lines they are on: `(first, last, lines)`.
pub(super) type OnTheWay = Arc<Mutex<VecDeque<(u64, u64, (u64, u64))>>>;

/// Where a worker sends its events, and that it sends its last one even when it panics.
pub(super) struct Teller {
    pub(super) out: Out,
    pub(super) import: u64,
    pub(super) work: u64,
    /// What it answers when it ends without an answer.
    pub(super) last: Option<News>,
}

impl Teller {
    fn say(&self, news: News) {
        self.out.send(AppEvent::Import(ImportEvent { import: self.import, work: self.work, news }));
    }

    fn answer(mut self, news: News) {
        self.last = None;
        self.say(news);
    }
}

impl Teller {
    /// Nothing more to say: the session does.
    fn done(mut self) {
        self.last = None;
    }
}

impl Drop for Teller {
    fn drop(&mut self) {
        if let Some(news) = self.last.take() {
            self.say(news);
        }
    }
}

/// Where the events of the workers go.
#[derive(Clone)]
pub(super) enum Out {
    App(tokio::sync::mpsc::UnboundedSender<AppEvent>),
    Local(std::sync::mpsc::Sender<AppEvent>),
}

impl Out {
    fn send(&self, ev: AppEvent) {
        match self {
            Out::App(tx) => drop(tx.send(ev)),
            Out::Local(tx) => drop(tx.send(ev)),
        }
    }
}

/// The options as the dialog has them; `delimiter: None`: to be found. Those of a delimited file say nothing
/// for one of JSON.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub(super) json: bool,
    pub(super) delimiter: Option<char>,
    pub(super) header: bool,
    pub(super) null: Option<String>,
    pub(super) charset: Charset,
}

fn open(path: &Path) -> Result<(UserFile, u64), FileError> {
    let fault = |e: std::io::Error| match held::is_held(&e) {
        true => FileError::OpenDatabase(path.to_path_buf()),
        false => FileError::Open(Fault::io_at(&e, path)),
    };
    // Looked at before it is opened: a pipe nobody writes to would never open.
    let meta = std::fs::metadata(path).map_err(fault)?;
    if !meta.is_file() {
        return Err(FileError::NotAFile);
    }
    Ok((held::open(path).map_err(fault)?, meta.len()))
}

/// The first rows of the file at `path`.
pub(super) fn head(t: Teller, path: &Path, options: &Options) {
    let head = read_head(path, options);
    t.answer(News::Head(head));
}

fn read_head(path: &Path, options: &Options) -> Result<Head, FileError> {
    let (file, bytes) = open(path)?;
    let (mut start, mut most) = (Vec::new(), HEAD_BYTES);
    loop {
        let more = (&*file).take(most - start.len() as u64).read_to_end(&mut start);
        more.map_err(|e| FileError::Open(Fault::io_at(&e, path)))?;
        let read = start.len() as u64;
        let head = match options.json {
            true => head_json(&start, read == bytes, bytes, options.charset),
            false => head_of(&start, read == bytes, bytes, path, options),
        };
        // Its first row may be longer than this piece.
        if !head.rows.is_empty() || read < most || most == MOST_HEAD_BYTES {
            return Ok(head);
        }
        most = (most * 2).min(MOST_HEAD_BYTES);
    }
}

/// The first objects of a file of `bytes` bytes that starts with `start` (`whole`: which is all of it).
fn head_json(start: &[u8], whole: bool, bytes: u64, charset: Charset) -> Head {
    let mut objects = Objects::new(Cursor::new(start), charset);
    let (mut rows, mut error) = (Vec::new(), None);
    while rows.len() < HEAD_ROWS {
        match objects.next() {
            Some(Ok(o)) => rows.push(Record::Object(o).shown()),
            // What the piece ends in is not wrong.
            Some(Err(e))
                if !whole && matches!(e.why, WhyNot::Unfinished | WhyNot::Source(Why::NotUtf8 | Why::NotUtf16)) =>
            {
                break;
            }
            Some(Err(e)) => {
                error = Some(Unread::Json(e));
                break;
            }
            None => break,
        }
    }
    let names = objects.keys().to_vec();
    let layout = Layout::Json(charset, objects.form());
    Head { bytes, layout, found: false, width: names.len(), names: Some(names), rows, error }
}

/// [`head_as`] with the delimiter chosen, or the one found.
fn head_of(start: &[u8], whole: bool, bytes: u64, path: &Path, options: &Options) -> Head {
    let of =
        |delimiter| Format { delimiter, header: options.header, null: options.null.clone(), charset: options.charset };
    let head = |delimiter| head_as(start, whole, bytes, of(delimiter));
    if let Some(delimiter) = options.delimiter {
        return head(delimiter);
    }
    let usual = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tsv")) { '\t' } else { ',' };
    // The one that splits every row alike, into the most columns.
    let split = DELIMITERS.iter().map(|d| head(*d)).filter(|h| h.error.is_none() && h.width > 1);
    let best = split.reduce(|a, b| if b.width > a.width { b } else { a });
    Head { found: true, ..best.unwrap_or_else(|| head(usual)) }
}

/// The first rows of a file of `bytes` bytes that starts with `start` (`whole`: which is all of it).
fn head_as(start: &[u8], whole: bool, bytes: u64, format: Format) -> Head {
    let mut out = Head {
        bytes,
        layout: Layout::Text(format.clone()),
        found: false,
        names: None,
        width: 0,
        rows: Vec::new(),
        error: None,
    };
    let mut reader = match Reader::new(Cursor::new(start), format) {
        Ok(r) => r,
        Err(e) => return Head { error: Some(Unread::Text(e)), ..out },
    };
    out.names = reader.names().map(<[String]>::to_vec);
    while out.rows.len() < HEAD_ROWS {
        match reader.next() {
            Some(Ok(row)) => out.rows.push(Record::Row(row).shown()),
            // The last row of a piece of the file may be a piece of a row, whether it reads or not.
            None if !whole => {
                out.rows.pop();
                break;
            }
            Some(Err(_)) if !whole && reader.bytes() == start.len() as u64 => break,
            Some(Err(e)) => {
                out.error = Some(Unread::Text(e));
                break;
            }
            None => break,
        }
    }
    out.width = out.names.as_ref().map(Vec::len).or(out.rows.first().map(Vec::len)).unwrap_or(0);
    out
}

/// What the rows of a file are checked for and written as.
#[derive(Clone)]
pub(super) struct Job {
    pub(super) target: Arc<Target>,
    pub(super) mapping: Mapping,
    pub(super) place: ImportPlace,
    beside: Beside,
    /// The unique keys the file fills ([`Target::keys_filled`]).
    keys: Vec<Vec<usize>>,
    /// The key by which a row that is in the table is left out.
    by: Option<KeyToAsk>,
}

impl Job {
    pub(super) fn new(facts: &ImportFacts, target: &Arc<Target>, mapping: &Mapping, by: Option<KeyToAsk>) -> Self {
        let (place, beside) = (facts.place.clone(), facts.beside.clone());
        let keys = target.keys_filled(&facts.structure, &beside, mapping);
        Self { target: target.clone(), mapping: mapping.clone(), place, beside, keys, by }
    }

    /// The checker of its rows.
    fn checker<'a>(&'a self, sql: &'a dyn datarig_core::edit::EditSql) -> Result<Checker<'a>, FileError> {
        let checker = Checker::new(self.place.dialect, sql, &self.target, &self.mapping, self.place.most_bytes);
        let checker = checker.map_err(|_| FileError::Internal)?.without(self.place.zero_dates);
        Ok(if let Some(key) = self.key() { checker.by_key(key) } else { checker })
    }

    /// The table's columns of the key by which rows are left out.
    fn key(&self) -> Option<&[usize]> {
        self.by.as_ref().and_then(|k| k.columns.as_deref().ok())
    }

    /// Rows that are in the table are left out.
    pub(super) fn leaves_out(&self) -> bool {
        self.by.is_some()
    }

    pub(super) fn plan(&self) -> ImportPlan {
        ImportPlan {
            target: self.target.clone(),
            filled: self.mapping.pairs().map(|(i, _)| i).collect(),
            place: self.place.clone(),
            beside: self.beside.clone(),
            key: self.by.clone(),
        }
    }
}

/// The file as it was when the user chose which of its columns goes where.
pub(super) struct Seen {
    pub(super) options: Options,
    pub(super) layout: Layout,
    names: Option<Vec<String>>,
    /// The rows shown: without names only they say which column is which.
    rows: Vec<Vec<Shown>>,
}

impl Seen {
    pub(super) fn new(options: Options, head: &Head) -> Self {
        let rows = head.rows.iter().take(PREVIEW_ROWS).cloned().collect();
        Self { options, layout: head.layout.clone(), names: head.names.clone(), rows }
    }
}

/// The rows of a reading that leaves some out, until they are a full question: both readings ask for the same rows
/// together.
struct Waiting {
    plan: ImportPlan,
    batches: KeyBatches,
    lines: VecDeque<Line>,
}

/// The rows of a question, and what is sent of them.
type Part = (KeyRows, Vec<Line>);

impl Waiting {
    /// `None`: the import leaves no row out.
    fn new(job: &Job) -> Result<Option<Self>, FileError> {
        let plan = job.plan();
        if plan.key.is_none() {
            return Ok(None);
        }
        let batches = KeyBatches::new(&plan).ok_or(FileError::Internal)?;
        Ok(Some(Self { plan, batches, lines: VecDeque::new() }))
    }

    /// Add the next row. The question before it, when it is full.
    fn push(&mut self, line: Line) -> Result<Option<Part>, FileError> {
        let full = self.batches.push(line.by_key(), line.bytes());
        let part = self.part(full);
        self.lines.push_back(line);
        part
    }

    fn end(&mut self) -> Result<Option<Part>, FileError> {
        let last = self.batches.end();
        self.part(last)
    }

    fn part(&mut self, rows: Option<Vec<KeyRow>>) -> Result<Option<Part>, FileError> {
        let Some(rows) = rows else { return Ok(None) };
        let question = self.plan.ask(&rows).ok_or(FileError::Internal)?;
        Ok(Some((question, self.lines.drain(..rows.len()).collect())))
    }
}

/// Read the whole file at `path` and check every value, until `stop`. `asker`: the session that says which rows are in
/// the table, for a job that leaves them out. A file whose start is
/// not the one that was `seen` is not checked: its values could go into the wrong columns.
pub(super) fn check(t: Teller, path: &Path, seen: &Seen, job: &Job, asker: Option<KeyAsker>, stop: &ImportGate) {
    let read = || {
        let (file, _) = open(path)?;
        let sql = format(job.place.format);
        let mut reader = Rows::new(&file, &seen.layout).map_err(FileError::Read)?;
        if !seen.layout.is_json() && reader.names() != seen.names.as_deref() {
            return Ok(Seeing::Other);
        }
        let mut checker = job.checker(&*sql)?;
        if !job.keys.is_empty() {
            checker = checker.with_keys(Keys::new(job.keys.clone()));
        }
        // The first statement, kept to show how the rows are sent.
        let mut first = Some(Statements::new(&checker, &job.target));
        let (mut example, mut batch) = (String::new(), 0);
        let mut goes = |line: Line, first: &mut Option<Statements>| {
            if let Some(statement) = first.as_mut().and_then(|s| s.push(line)) {
                (example, batch) = (statement.sql.chars().take(EXAMPLE).collect(), statement.rows);
                *first = None;
            }
        };
        let mut waiting = Waiting::new(job)?;
        let (mut there, mut first_new) = (RowsThere::default(), None);
        // The file's columns of the key, and the text the waiting rows have for them, until enough are to be shown.
        let key: Vec<usize> = job.key().unwrap_or_default().iter().filter_map(|c| job.mapping.from(*c)).collect();
        let (mut texts, mut skipped) = (VecDeque::new(), Vec::new());
        // The rows of a question that are not in the table.
        let mut asked = |(question, lines): Part, texts: &mut VecDeque<(u64, Vec<String>)>| {
            let said = asker.as_ref().and_then(|a| a.ask_blocking(question)).ok_or(FileError::NotAsked)?;
            let (old, new): (Vec<_>, Vec<_>) = lines.into_iter().zip(said).partition(|(_, is_there)| *is_there);
            old.iter().for_each(|(line, _)| there.add(line.number()));
            let last = old.iter().chain(&new).map(|(line, _)| line.number()).max().unwrap_or(0);
            while let Some((row, text)) = texts.pop_front_if(|(row, _)| *row <= last) {
                if skipped.len() < SKIPPED_SHOWN && there.has(row) {
                    skipped.push((row, text));
                }
            }
            let new: Vec<Line> = new.into_iter().map(|(line, _)| line).collect();
            first_new = first_new.take().or(new.first().map(Line::by_key));
            Ok::<_, FileError>((new, skipped.len() < SKIPPED_SHOWN))
        };
        let mut names_more = true;
        let mut said = Instant::now();
        let mut seen_rows = seen.rows.iter();
        while let Some(record) = reader.next() {
            let record = record.map_err(FileError::Read)?;
            if seen_rows.next().is_some_and(|s| *s != record.shown()) {
                return Ok(Seeing::Other);
            }
            let line = record.put(&mut checker);
            match (&mut waiting, line) {
                // A file with a problem is not imported: its rows are only looked at from there on.
                (Some(w), Some(line)) if checker.found.problem_count == 0 => {
                    if names_more {
                        texts.push_back((line.number(), record.texts(&key)));
                    }
                    if let Some(part) = w.push(line)? {
                        let (new, more) = asked(part, &mut texts)?;
                        names_more = more;
                        for mut line in new {
                            checker.found.goes_in(&mut line);
                            goes(line, &mut first);
                        }
                    }
                }
                (None, Some(line)) => goes(line, &mut first),
                (Some(_), Some(_)) | (_, None) => {}
            }
            if said.elapsed() >= EVERY {
                said = Instant::now();
                t.say(News::Read(reader.bytes()));
                if stop.stopped() {
                    return Err(FileError::Internal);
                }
            }
        }
        let names = reader.names().unwrap_or_default();
        // The keys come with the objects: those of the start have to be the ones shown.
        let same = |seen: &[String]| names.get(..seen.len()) == Some(seen);
        if seen_rows.next().is_some() || !seen.names.as_deref().is_none_or(same) {
            return Ok(Seeing::Other);
        }
        if let Some(late) = checker.found.late {
            return Ok(Seeing::Late { keys: names.to_vec(), row: late.row });
        }
        if checker.found.problem_count == 0
            && let Some(part) = waiting.as_mut().map(Waiting::end).transpose()?.flatten()
        {
            for mut line in asked(part, &mut texts)?.0 {
                checker.found.goes_in(&mut line);
                goes(line, &mut first);
            }
        }
        if let Some(statement) = first.and_then(|mut s| s.end()) {
            (example, batch) = (statement.sql.chars().take(EXAMPLE).collect(), statement.rows);
        }
        let whole = reader.whole().ok_or(FileError::Internal)?;
        let (mut found, keys) = checker.done();
        if let Some(keys) = keys {
            found.add(twice(&t, &file, seen, job, stop, keys, whole)?);
        }
        let file = Arc::new(file);
        Ok(Seeing::Same(Box::new(Checked {
            file,
            layout: seen.layout.clone(),
            whole,
            found,
            there,
            first_new,
            skipped,
            example,
            batch,
        })))
    };
    let news = match read() {
        Ok(Seeing::Same(checked)) => News::Checked(Ok(*checked)),
        Ok(Seeing::Late { keys, row }) => News::Late { keys, row },
        Ok(Seeing::Other) => News::Other(read_head(path, &seen.options)),
        Err(e) => News::Checked(Err(e)),
    };
    t.answer(news);
}

/// Read the checked file again for the rows with a key of an earlier one, as far as there is more to find: both rows
/// of what it says are read here.
fn twice(
    t: &Teller,
    mut file: &File,
    seen: &Seen,
    job: &Job,
    stop: &ImportGate,
    keys: Keys,
    whole: Whole,
) -> Result<Twice, FileError> {
    file.seek(SeekFrom::Start(0)).map_err(|_| FileError::Changed)?;
    let sql = format(job.place.format);
    let changed = |_| FileError::Changed;
    let mut reader = Rows::new(file, &seen.layout).map_err(changed)?;
    let checker = Checker::new(job.place.dialect, &*sql, &job.target, &job.mapping, job.place.most_bytes);
    let mut checker = checker.map_err(|_| FileError::Internal)?.with_keys(keys);
    t.say(News::ReadAgain(0));
    let mut said = Instant::now();
    while let Some(record) = reader.next() {
        record.map_err(changed)?.put(&mut checker);
        if checker.settled() {
            return Ok(checker.twice());
        }
        if said.elapsed() >= EVERY {
            said = Instant::now();
            t.say(News::ReadAgain(reader.bytes()));
            if stop.stopped() {
                return Err(FileError::Internal);
            }
        }
    }
    if reader.whole() == Some(whole) { Ok(checker.twice()) } else { Err(FileError::Changed) }
}

/// Whether a file that was read is the one that was seen.
enum Seeing {
    Same(Box<Checked>),
    Other,
    /// It is, and it has more keys further on.
    Late {
        keys: Vec<String>,
        row: u64,
    },
}

/// Read the checked file again and send its rows to the session, then its end: only when it is the
/// same file still, and nobody stopped it.
pub(super) fn send(
    t: Teller,
    checked: &Checked,
    job: &Job,
    tx: tokio::sync::mpsc::Sender<ImportBatch>,
    gate: &ImportGate,
    ways: &OnTheWay,
) {
    // `Ok`: all sent, stopped, or the session ended, which says why itself.
    let read = || -> Result<(), FileError> {
        let mut file = &*checked.file;
        file.seek(SeekFrom::Start(0)).map_err(|_| FileError::Changed)?;
        let sql = format(job.place.format);
        let changed = |_| FileError::Changed;
        let mut reader = Rows::new(file, &checked.layout).map_err(changed)?;
        let mut checker = job.checker(&*sql)?;
        let mut waiting = Waiting::new(job)?;
        let mut statements = Statements::new(&checker, &job.target);
        let mut lines = VecDeque::new();
        let mut said = Instant::now();
        let mut sent = 0;
        let mut hand = |statement: datarig_core::import::Statement, lines: &mut VecDeque<u64>| {
            let (first, last, rows) = (statement.first, statement.last, statement.rows);
            let of: Vec<u64> = lines.drain(..(rows as usize).min(lines.len())).collect();
            if let (Ok(mut w), Some(a), Some(b)) = (ways.lock(), of.first(), of.last()) {
                w.push_back((first, last, (*a, *b)));
                // The channel holds two, and one is at the server.
                while w.len() > 5 {
                    w.pop_front();
                }
            }
            let taken = tx.blocking_send(ImportBatch::Rows(statement)).is_ok();
            sent += rows;
            if taken && said.elapsed() >= EVERY {
                said = Instant::now();
                t.say(News::Sent(sent));
            }
            taken
        };
        // Whether the session takes more.
        let mut goes = |line: Line, lines: &mut VecDeque<u64>, statements: &mut Statements| {
            lines.push_back(line.line());
            statements.push(line).is_none_or(|statement| hand(statement, lines))
        };
        // Asked for again before those that were not there go in, which are these. `None`: the session ended.
        let again = |(question, part): Part| -> Result<Option<Vec<Line>>, FileError> {
            let there: Vec<bool> = part.iter().map(|l| checked.there.has(l.number())).collect();
            let new = part.into_iter().zip(&there).filter(|(_, there)| !**there).map(|(line, _)| line).collect();
            let asked = question.told(there).ok_or(FileError::Internal)?;
            Ok(tx.blocking_send(ImportBatch::Asked(asked)).is_ok().then_some(new))
        };
        while let Some(record) = reader.next() {
            if gate.stopped() {
                return Ok(());
            }
            let line = record.map_err(changed)?.put(&mut checker).ok_or(FileError::Changed)?;
            let part = match &mut waiting {
                Some(w) => w.push(line)?,
                None if goes(line, &mut lines, &mut statements) => None,
                None => return Ok(()),
            };
            if let Some(part) = part {
                let Some(new) = again(part)? else { return Ok(()) };
                if !new.into_iter().all(|line| goes(line, &mut lines, &mut statements)) {
                    return Ok(());
                }
            }
        }
        if let Some(part) = waiting.as_mut().map(Waiting::end).transpose()?.flatten() {
            let Some(new) = again(part)? else { return Ok(()) };
            if !new.into_iter().all(|line| goes(line, &mut lines, &mut statements)) {
                return Ok(());
            }
        }
        if let Some(statement) = statements.end()
            && !hand(statement, &mut lines)
        {
            return Ok(());
        }
        if reader.whole() != Some(checked.whole) {
            return Err(FileError::Changed);
        }
        if gate.stopped() {
            return Ok(());
        }
        // The session passes the gate itself, once the server put the last row in.
        let _ = tx.blocking_send(ImportBatch::End { rows: checked.whole.rows });
        t.say(News::Sent(checked.new_rows()));
        Ok(())
    };
    // Said before the statements end, so that it is known when the session's answer comes.
    match read() {
        Ok(()) => t.done(),
        Err(why) => t.answer(News::Stopped(why)),
    }
    drop(tx);
}

#[cfg(test)]
mod tests;
