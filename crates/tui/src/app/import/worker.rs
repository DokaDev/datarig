//! The work of an import on the file, each on a thread of its own: its first rows ([`head`]), the
//! check of every row ([`check`]), and the second reading, which sends the rows on ([`send`]).
//! Nothing of the file but what is shown on screen leaves these.

use super::*;
use datarig_core::driver::{Beside, ImportBatch, ImportPlan};
use datarig_core::edit::format;
use datarig_core::fault::Fault;
use datarig_core::import::{Checker, Format, Found, MAX_ROW_BYTES, Mapping, ReadError, Reader, Row, Statements, Whole};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};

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
    Checked(Result<Checked, FileError>),
    /// Its start is not the one shown before the check: as it is now.
    Other(Result<Head, FileError>),
    /// The rows up to this one are on their way.
    Sent(u64),
    /// Every row was handed over: the server is told to commit now.
    Committing,
    /// The second reading stopped, and why.
    Stopped(FileError),
}

/// It holds rows of the file: only its kind goes anywhere.
impl std::fmt::Debug for News {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            News::Head(_) => "Head",
            News::Read(_) => "Read",
            News::Checked(_) => "Checked",
            News::Other(_) => "Other",
            News::Sent(_) => "Sent",
            News::Committing => "Committing",
            News::Stopped(_) => "Stopped",
        })
    }
}

/// Why the file gives no rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    /// It cannot be opened.
    Open(Fault),
    /// It is a folder, a pipe or a device.
    NotAFile,
    /// It cannot be read as the options say.
    Read(ReadError),
    /// It is not the file that was checked any more.
    Changed,
    /// The worker ended without an answer.
    Internal,
}

/// The start of the file.
#[derive(Clone)]
pub struct Head {
    pub bytes: u64,
    pub format: Format,
    /// The delimiter was found, not chosen.
    pub found: bool,
    pub names: Option<Vec<String>>,
    /// Its columns.
    pub width: usize,
    pub rows: Vec<Row>,
    /// Where it can be read no further, when that is this near its start.
    pub error: Option<ReadError>,
}

/// A file every row of which was read, and what was found.
pub struct Checked {
    pub(super) file: Arc<File>,
    pub(super) format: Format,
    pub whole: Whole,
    pub found: Found,
    /// The start of the first statement, and how many rows a full one has at most.
    pub example: String,
    pub batch: u64,
    /// The first row's values.
    pub(super) first: Vec<Option<String>>,
}

/// Whether the rows may still be taken back.
#[derive(Clone, Default)]
pub(super) struct Gate(Arc<AtomicU8>);

const OPEN: u8 = 0;
const STOPPED: u8 = 1;
const ENDED: u8 = 2;

impl Gate {
    /// Stop: `false` when the server was told to commit already.
    pub(super) fn stop(&self) -> bool {
        self.0.compare_exchange(OPEN, STOPPED, Ordering::SeqCst, Ordering::SeqCst) != Err(ENDED)
    }

    /// From now on nothing stops it: `false` when it was stopped before.
    fn end(&self) -> bool {
        self.0.compare_exchange(OPEN, ENDED, Ordering::SeqCst, Ordering::SeqCst).is_ok()
    }

    pub(super) fn stopped(&self) -> bool {
        self.0.load(Ordering::SeqCst) == STOPPED
    }

    pub(super) fn ended(&self) -> bool {
        self.0.load(Ordering::SeqCst) == ENDED
    }
}

/// The rows of a statement on its way, and the lines they are on: `(first, rows, lines)`.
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

/// The options as the dialog has them; `delimiter: None`: to be found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Options {
    pub(super) delimiter: Option<char>,
    pub(super) header: bool,
    pub(super) null: Option<String>,
}

fn open(path: &Path) -> Result<(File, u64), FileError> {
    let fault = |e: std::io::Error| FileError::Open(Fault::io_at(&e, path));
    // Looked at before it is opened: a pipe nobody writes to would never open.
    let meta = std::fs::metadata(path).map_err(fault)?;
    if !meta.is_file() {
        return Err(FileError::NotAFile);
    }
    Ok((File::open(path).map_err(fault)?, meta.len()))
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
        let more = (&file).take(most - start.len() as u64).read_to_end(&mut start);
        more.map_err(|e| FileError::Open(Fault::io_at(&e, path)))?;
        let read = start.len() as u64;
        let head = head_of(&start, read == bytes, bytes, path, options);
        // Its first row may be longer than this piece.
        if !head.rows.is_empty() || read < most || most == MOST_HEAD_BYTES {
            return Ok(head);
        }
        most = (most * 2).min(MOST_HEAD_BYTES);
    }
}

/// [`head_as`] with the delimiter chosen, or the one found.
fn head_of(start: &[u8], whole: bool, bytes: u64, path: &Path, options: &Options) -> Head {
    let of = |delimiter| Format { delimiter, header: options.header, null: options.null.clone() };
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
    let mut out =
        Head { bytes, format: format.clone(), found: false, names: None, width: 0, rows: Vec::new(), error: None };
    let mut reader = match Reader::new(Cursor::new(start), format) {
        Ok(r) => r,
        Err(e) => return Head { error: Some(e), ..out },
    };
    out.names = reader.names().map(<[String]>::to_vec);
    while out.rows.len() < HEAD_ROWS {
        match reader.next() {
            Some(Ok(row)) => out.rows.push(row),
            // The last row of a piece of the file may be a piece of a row, whether it reads or not.
            None if !whole => {
                out.rows.pop();
                break;
            }
            Some(Err(_)) if !whole && reader.bytes() == start.len() as u64 => break,
            Some(Err(e)) => {
                out.error = Some(e);
                break;
            }
            None => break,
        }
    }
    out.width = out.names.as_ref().map(Vec::len).or(out.rows.first().map(|r| r.values.len())).unwrap_or(0);
    out
}

/// What the rows of a file are checked for and written as.
#[derive(Clone)]
pub(super) struct Job {
    pub(super) target: Arc<Target>,
    pub(super) mapping: Mapping,
    pub(super) place: ImportPlace,
    beside: Beside,
}

impl Job {
    pub(super) fn new(facts: &ImportFacts, target: &Arc<Target>, mapping: &Mapping) -> Self {
        let (place, beside) = (facts.place.clone(), facts.beside.clone());
        Self { target: target.clone(), mapping: mapping.clone(), place, beside }
    }

    pub(super) fn plan(&self) -> ImportPlan {
        ImportPlan {
            target: self.target.clone(),
            filled: self.mapping.pairs().map(|(i, _)| i).collect(),
            place: self.place.clone(),
            beside: self.beside.clone(),
        }
    }
}

/// The file as it was when the user chose which of its columns goes where.
pub(super) struct Seen {
    pub(super) options: Options,
    pub(super) format: Format,
    names: Option<Vec<String>>,
    /// The rows shown: without names only they say which column is which.
    rows: Vec<Vec<Option<String>>>,
}

impl Seen {
    pub(super) fn new(options: Options, head: &Head) -> Self {
        let rows = head.rows.iter().take(PREVIEW_ROWS).map(|r| r.values.clone()).collect();
        Self { options, format: head.format.clone(), names: head.names.clone(), rows }
    }
}

/// Read the whole file at `path` and check every value, until `stop`. A file whose start is
/// not the one that was `seen` is not checked: its values could go into the wrong columns.
pub(super) fn check(t: Teller, path: &Path, seen: &Seen, job: &Job, stop: &Gate) {
    let read = || {
        let (file, _) = open(path)?;
        let sql = format(job.place.format);
        let mut reader = Reader::new(&file, seen.format.clone()).map_err(FileError::Read)?;
        if reader.names() != seen.names.as_deref() {
            return Ok(None);
        }
        let mut checker = Checker::new(job.place.dialect, &*sql, &job.target, &job.mapping, job.place.most_bytes)
            .map_err(|_| FileError::Internal)?;
        // The first statement, kept to show how the rows are sent.
        let mut first = Some(Statements::new(&checker, &job.target));
        let (mut example, mut batch, mut values) = (String::new(), 0, None);
        let mut said = Instant::now();
        let mut seen_rows = seen.rows.iter();
        while let Some(row) = reader.next() {
            let row = row.map_err(FileError::Read)?;
            if seen_rows.next().is_some_and(|s| *s != row.values) {
                return Ok(None);
            }
            let line = checker.line(&row);
            values.get_or_insert(row.values);
            if let (Some(s), Some(line)) = (first.as_mut(), line)
                && let Some(statement) = s.push(line)
            {
                (example, batch) = (statement.sql.chars().take(EXAMPLE).collect(), statement.rows);
                first = None;
            }
            if said.elapsed() >= EVERY {
                said = Instant::now();
                t.say(News::Read(reader.bytes()));
                if stop.stopped() {
                    return Err(FileError::Internal);
                }
            }
        }
        if seen_rows.next().is_some() {
            return Ok(None);
        }
        if let Some(statement) = first.and_then(|mut s| s.end()) {
            (example, batch) = (statement.sql.chars().take(EXAMPLE).collect(), statement.rows);
        }
        let whole = reader.whole().ok_or(FileError::Internal)?;
        let found = checker.found;
        let (file, first) = (Arc::new(file), values.unwrap_or_default());
        Ok(Some(Checked { file, format: seen.format.clone(), whole, found, example, batch, first }))
    };
    let news = match read() {
        Ok(Some(checked)) => News::Checked(Ok(checked)),
        Ok(None) => News::Other(read_head(path, &seen.options)),
        Err(e) => News::Checked(Err(e)),
    };
    t.answer(news);
}

/// Read the checked file again and send its rows to the session, then its end: only when it is the
/// same file still, and `gate` lets it.
pub(super) fn send(
    t: Teller,
    checked: &Checked,
    job: &Job,
    tx: tokio::sync::mpsc::Sender<ImportBatch>,
    gate: &Gate,
    ways: &OnTheWay,
) {
    // `Ok`: all sent, stopped, or the session ended, which says why itself.
    let read = || -> Result<(), FileError> {
        let mut file = &*checked.file;
        file.seek(SeekFrom::Start(0)).map_err(|_| FileError::Changed)?;
        let sql = format(job.place.format);
        let changed = |_| FileError::Changed;
        let mut reader = Reader::new(file, checked.format.clone()).map_err(changed)?;
        let mut checker = Checker::new(job.place.dialect, &*sql, &job.target, &job.mapping, job.place.most_bytes)
            .map_err(|_| FileError::Internal)?;
        let mut statements = Statements::new(&checker, &job.target);
        let mut lines = VecDeque::new();
        let mut said = Instant::now();
        let mut hand = |statement: datarig_core::import::Statement, lines: &mut VecDeque<u64>| {
            let (first, rows) = (statement.first, statement.rows);
            let of: Vec<u64> = lines.drain(..(rows as usize).min(lines.len())).collect();
            if let (Ok(mut w), Some(a), Some(b)) = (ways.lock(), of.first(), of.last()) {
                w.push_back((first, rows, (*a, *b)));
                // The channel holds two, and one is at the server.
                while w.len() > 5 {
                    w.pop_front();
                }
            }
            let taken = tx.blocking_send(ImportBatch::Rows(statement)).is_ok();
            if taken && said.elapsed() >= EVERY {
                said = Instant::now();
                t.say(News::Sent(first + rows - 1));
            }
            taken
        };
        for row in reader.by_ref() {
            if gate.stopped() {
                return Ok(());
            }
            let row = row.map_err(changed)?;
            let line = checker.line(&row).ok_or(FileError::Changed)?;
            lines.push_back(row.line);
            if let Some(statement) = statements.push(line)
                && !hand(statement, &mut lines)
            {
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
        if !gate.end() {
            return Ok(());
        }
        t.say(News::Committing);
        let _ = tx.blocking_send(ImportBatch::End { rows: checked.whole.rows });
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
