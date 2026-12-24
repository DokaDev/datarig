//! The rows of a file whose key is asked for ([`EditSql::ask`]): once while the file is checked
//! ([`DbCommand::AskKeys`]), and once more in the import's transaction, before the rows that are not there go in.
//!
//! [`EditSql::ask`]: crate::edit::EditSql::ask
//! [`DbCommand::AskKeys`]: crate::driver::DbCommand::AskKeys

use super::{ImportError, ImportPlan, LOOK, ON_THE_WAY};
use crate::edit::{TableColumn, format};
use crate::import::answered;
use std::sync::Arc;
use tokio::sync::mpsc::{Receiver, Sender, channel, error::TryRecvError};
use tokio::sync::{Mutex, oneshot};

/// A row of the file, by its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRow {
    /// Its number in the file, from 1, and the line it starts on.
    pub row: u64,
    pub line: u64,
    /// Its value for each column of the key, as [`EditSql::value`](crate::edit::EditSql::value) writes it.
    pub key: Vec<String>,
}

/// Rows of the file that are asked for together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyRows {
    /// The reads that ask for them.
    pub sql: Vec<String>,
    /// The number and the line of each.
    rows: Vec<(u64, u64)>,
}

impl KeyRows {
    /// What the server's `answers` say of each row: whether its key is in the table.
    pub fn there(&self, answers: &[Vec<Option<String>>]) -> Result<Vec<bool>, ImportError> {
        answered(answers, self.rows.len()).ok_or(ImportError::NoAnswer)
    }

    /// The rows with what was said of them at the check, to be asked for again. `None`: it was not said of each.
    pub fn told(self, there: Vec<bool>) -> Option<AskedRows> {
        (there.len() == self.rows.len()).then_some(AskedRows { rows: self, there })
    }
}

/// Rows that were asked for at the check. Those that were there are left out, and the others follow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskedRows {
    rows: KeyRows,
    there: Vec<bool>,
}

impl AskedRows {
    /// The reads that ask for them.
    pub fn sql(&self) -> &[String] {
        &self.rows.sql
    }

    /// The last of its rows, when they are the ones after row `before` of the file, with none missing.
    pub(super) fn follows(&self, before: u64) -> Option<u64> {
        let mut last = before;
        for (row, _) in &self.rows.rows {
            last = last.checked_add(1).filter(|next| next == row)?;
        }
        Some(last)
    }

    /// Whether the server's `answers` say of every row what was said at the check: the numbers of the rows that go in,
    /// and how many are left out.
    pub(super) fn again(&self, answers: &[Vec<Option<String>>]) -> Result<(Vec<u64>, u64), ImportError> {
        let now = self.rows.there(answers)?;
        let mut all = self.rows.rows.iter().zip(self.there.iter().zip(&now));
        if let Some((&(row, line), (_, &there))) = all.find(|(_, (then, now))| then != now) {
            return Err(ImportError::KeyElse { row, line, there });
        }
        let new: Vec<u64> = self.rows.rows.iter().zip(&now).filter(|(_, there)| !**there).map(|(r, _)| r.0).collect();
        let left_out = (now.len() - new.len()) as u64;
        Ok((new, left_out))
    }
}

impl ImportPlan {
    /// The question for `rows` by the key the plan has. `None`: it has none, or not each row has a value for each of
    /// its columns, which NULL is not.
    pub fn ask(&self, rows: &[KeyRow]) -> Option<KeyRows> {
        let key = self.key.as_ref()?.columns.as_ref().ok()?;
        let columns: Option<Vec<&TableColumn>> =
            key.iter().map(|&i| self.target.columns.get(i).map(|c| &c.column)).collect();
        let values: Vec<Vec<String>> = rows.iter().map(|r| r.key.clone()).collect();
        let sql = format(self.place.format).ask(&self.target.table, self.target.kind, &columns?, &values)?;
        Some(KeyRows { sql, rows: rows.iter().map(|r| (r.row, r.line)).collect() })
    }
}

/// The most bytes and rows that are asked for together: as many as a full statement of an import has.
const MOST_BYTES: usize = crate::import::STATEMENT_BYTES;
const MOST_ROWS: usize = 1_000;
/// The most bytes of whole rows that wait for the answer to a question: a few full statements.
const MOST_WAITING: usize = 8 * MOST_BYTES;

/// Puts the rows of a file together into questions. Both readings of the file cut them alike.
pub struct KeyBatches {
    rows: Vec<KeyRow>,
    bytes: usize,
    /// What the rows are in whole, which are kept until the answer comes.
    waiting: usize,
    /// What a row takes in a question besides its values, and the most bytes a question may have.
    around: usize,
    most: usize,
}

impl KeyBatches {
    /// For questions by the key of `plan`; `None`: it has none.
    pub fn new(plan: &ImportPlan) -> Option<Self> {
        let width = plan.key.as_ref()?.columns.as_ref().ok()?.len();
        let one = KeyRow { row: 1, line: 1, key: vec!["1".into(); width] };
        // Its number in the question may have more digits.
        let around = plan.ask(&[one])?.sql.iter().map(String::len).sum::<usize>() + 8;
        let most = plan.place.most_bytes.map_or(MOST_BYTES, |most| most.min(MOST_BYTES));
        Some(Self { rows: Vec::new(), bytes: 0, waiting: 0, around, most })
    }

    /// Add the next row, which is `whole` bytes long with all its values. The rows before it, when they are a full
    /// question.
    pub fn push(&mut self, row: KeyRow, whole: usize) -> Option<Vec<KeyRow>> {
        let bytes = self.around + row.key.iter().map(String::len).sum::<usize>();
        let full = self.rows.len() >= MOST_ROWS
            || self.bytes + bytes > self.most
            || self.waiting.saturating_add(whole) > MOST_WAITING;
        let before = if full { self.end() } else { None };
        self.bytes += bytes;
        self.waiting = self.waiting.saturating_add(whole);
        self.rows.push(row);
        before
    }

    /// The last question's rows, after the last row.
    pub fn end(&mut self) -> Option<Vec<KeyRow>> {
        (self.bytes, self.waiting) = (0, 0);
        Some(std::mem::take(&mut self.rows)).filter(|rows| !rows.is_empty())
    }
}

/// Which rows of a file, by their numbers from 1, were in the table at the check: a bit for each.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowsThere {
    bits: Vec<u64>,
    count: u64,
}

impl RowsThere {
    pub fn add(&mut self, row: u64) {
        let (word, bit) = Self::at(row);
        if self.bits.len() <= word {
            self.bits.resize(word + 1, 0);
        }
        self.count += u64::from(self.bits[word] & bit == 0);
        self.bits[word] |= bit;
    }

    pub fn has(&self, row: u64) -> bool {
        let (word, bit) = Self::at(row);
        self.bits.get(word).is_some_and(|w| w & bit != 0)
    }

    pub fn count(&self) -> u64 {
        self.count
    }

    fn at(row: u64) -> (usize, u64) {
        ((row / 64) as usize, 1 << (row % 64))
    }
}

/// Rows to ask for, and where their answer goes.
#[derive(Debug)]
pub struct KeyQuestion {
    pub rows: KeyRows,
    answer: oneshot::Sender<Vec<bool>>,
}

impl KeyQuestion {
    /// The server's `answers` go to the reader of the file.
    pub fn answered(self, answers: &[Vec<Option<String>>]) -> Result<(), ImportError> {
        let there = self.rows.there(answers)?;
        // A reader that is gone wants no answer, and sends no other question.
        let _ = self.answer.send(there);
        Ok(())
    }
}

/// The reader's end of the questions of a check ([`key_channel`]).
#[derive(Clone, Debug)]
pub struct KeyAsker(Sender<KeyQuestion>);

impl KeyAsker {
    /// Whether the key of each of `rows` is in the table, for a reader on a thread of its own. `None`: the session ended
    /// first, and [`DbEvent::KeysAsked`](crate::driver::DbEvent::KeysAsked) says why.
    pub fn ask_blocking(&self, rows: KeyRows) -> Option<Vec<bool>> {
        let (answer, said) = oneshot::channel();
        self.0.blocking_send(KeyQuestion { rows, answer }).ok()?;
        said.blocking_recv().ok()
    }

    /// [`KeyAsker::ask_blocking`] for a task.
    pub async fn ask(&self, rows: KeyRows) -> Option<Vec<bool>> {
        let (answer, said) = oneshot::channel();
        self.0.send(KeyQuestion { rows, answer }).await.ok()?;
        said.await.ok()
    }
}

/// The session's end of the questions of a check. A clone reads from the same end.
#[derive(Clone, Debug)]
pub struct KeyQuestions(Incoming<KeyQuestion>);

impl KeyQuestions {
    /// The next question; `None` when there is none any more, or `stop` says so meanwhile.
    pub async fn next(&self, stop: impl Fn() -> bool) -> Option<KeyQuestion> {
        self.0.next(stop).await
    }

    /// [`KeyQuestions::next`] for a session on a thread of its own.
    pub fn next_blocking(&self, stop: impl Fn() -> bool) -> Option<KeyQuestion> {
        self.0.next_blocking(stop)
    }
}

/// The way from the reader of a file that is checked to the session that asks for its keys. The session ends once the
/// asker is dropped.
pub fn key_channel() -> (KeyAsker, KeyQuestions) {
    let (tx, rx) = channel(ON_THE_WAY);
    (KeyAsker(tx), KeyQuestions(Incoming::new(rx)))
}

/// What comes to a session from the reader of a file, which it waits for without missing a stop.
#[derive(Debug)]
pub(super) struct Incoming<T>(Arc<Mutex<Receiver<T>>>);

impl<T> Clone for Incoming<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Incoming<T> {
    pub(super) fn new(rx: Receiver<T>) -> Self {
        Self(Arc::new(Mutex::new(rx)))
    }

    pub(super) async fn next(&self, stop: impl Fn() -> bool) -> Option<T> {
        let mut rows = self.0.lock().await;
        while !stop() {
            if let Ok(next) = tokio::time::timeout(LOOK, rows.recv()).await {
                return next.filter(|_| !stop());
            }
        }
        None
    }

    pub(super) fn next_blocking(&self, stop: impl Fn() -> bool) -> Option<T> {
        while !stop() {
            match self.0.try_lock().map(|mut rows| rows.try_recv()) {
                Ok(Ok(next)) => return Some(next),
                Ok(Err(TryRecvError::Disconnected)) => return None,
                Ok(Err(TryRecvError::Empty)) | Err(_) => std::thread::sleep(std::time::Duration::from_millis(1)),
            }
        }
        None
    }
}
