//! What a SQLite statement may do, read from its tokens as the library reads them
//! ([`crate::sql::lexer::sqlite`], [`crate::sql::split::split_sqlite`]), for text in
//! [`Dialect::Sqlite`](crate::sql::dialect::Dialect::Sqlite).
//!
//! **Allowlist.** A statement is a read only when it is a query (`SELECT`, `VALUES`, a `WITH`
//! whose statement is a query), an `EXPLAIN` of a query or of a write (`EXPLAIN` prepares the
//! statement and runs none of it), or a `PRAGMA` that only reads ([`PRAGMAS`]). A query that
//! calls a function that is not one of the library's built-ins ([`BUILTINS`]) is a read whose
//! [`Risk::unchecked_call`] a read-only policy refuses; `load_extension` reads a file of code
//! and is [`Danger::FileAccess`] wherever it is called. A statement of a form the classifier
//! does not know, and an empty text, are [`Danger::Unrecognized`]; a text the library cannot
//! read ([`crate::sql::lexer::sqlite::unreadable`]) is [`Danger::Unparsed`]: both ask, and a read-only policy refuses
//! them.
//!
//! **Pragmas.** `PRAGMA [schema.]name`, `PRAGMA name = value` and `PRAGMA name(value)` (the two
//! forms with a value are the same to the library) are judged by the pragma's row in
//! [`PRAGMAS`]: what it does bare, and what it does with a value. A value is a setting for most
//! pragmas and a table or a limit for the pragmas that read one (`table_info(t)`). What
//! changes the file (`user_version`) is a write, what changes only the connection a session
//! statement (a few a read-only session may change, such as `foreign_keys`), and what can turn
//! the engine's own guards off or break the file (`writable_schema`, `schema_version`,
//! `query_only`, `trusted_schema`, `journal_mode`) asks always ([`Danger::Setting`]). What names
//! a folder or a file the library then writes to (`temp_store_directory`,
//! `data_store_directory`, `lock_proxy_file`) is [`Danger::FileAccess`], as `ATTACH` is. An
//! unknown pragma does nothing in the library, silently: it is refused as unknown.
//!
//! **Files and transactions.** `ATTACH`, `DETACH` and `VACUUM INTO` read or write another file
//! ([`Danger::FileAccess`]): the driver refuses them whatever the session, so the app does not
//! send them ([`other_file`]). `BEGIN` and `SAVEPOINT` (which opens a transaction when none is
//! open) hold a lock of the file until the transaction ends, so a read-only policy refuses
//! them ([`Risk::read_write`], the only statements that set it), saying so
//! ([`ReadOnlyBlock::FileLock`](super::ReadOnlyBlock::FileLock)); `COMMIT`, `END`, `ROLLBACK` and `RELEASE` are transaction
//! control.
//!
//! **What it is not.** It reads tokens, not a parse tree: a statement the library rejects is
//! judged by its form, and the library's error stops it. The guarantee of a read-only profile
//! is the engine's own: a read-only open, `query_only` and an authorizer that refuses `ATTACH`.

use super::repeat::NotRepeatable;
use super::session_set::{Owner, SessionSet, SetProblem, judge};
use super::{Class, Danger, Explain, Form, NoWhere, Risk, TxStep};
use crate::sql::lexer::sqlite::{lex, lex_readable};
use crate::sql::lexer::{Tok, Token};
use crate::sql::split::split_sqlite_tokens;

/// The library's built-in scalar, aggregate, window, date, math and JSON functions (and the
/// FTS5 auxiliary functions), lower case, one per line in byte order. None of them writes;
/// `load_extension` and `fts3_tokenizer` are not among them.
pub const BUILTINS: &str = include_str!("sqlite_builtins.txt");

/// Every pragma of the library: its name, what it does bare and what it does with a value, one
/// per line in byte order. Each act is one of `read`, `safe` (changes the connection only,
/// harmless on a read-only session), `session` (changes the connection), `write` (changes the
/// file), `maintenance` (checkpoints, vacuums or analyses the file), `destructive` (can turn
/// the engine's guards off or break the file), `file` (names a folder or a file the library
/// writes to), `locks` (holds the file's lock) and `no` (not a form of it).
pub const PRAGMAS: &str = include_str!("sqlite_pragmas.txt");

/// The pragmas a session may start with ([`session_set`]): settings of the connection only.
const STARTUP_PRAGMAS: &[&str] = &["cache_size", "foreign_keys", "recursive_triggers", "temp_store"];

/// The pragmas that no session may set, and why, in byte order ([`refused_set`]): the driver refuses
/// a value for them on every session. They can be read.
const NOT_THE_SESSIONS: &[(&str, Owner)] = &[
    ("count_changes", Owner::RowCounts),
    ("hard_heap_limit", Owner::WholeProgram),
    ("soft_heap_limit", Owner::WholeProgram),
];

/// The pragmas that do nothing inside a transaction when they are given a value, or fail there
/// ([`Risk::no_tx_block`]): the library keeps `foreign_keys` and `journal_mode` as they were and
/// says nothing, and refuses `synchronous`.
const NOT_IN_TX: &[&str] = &["foreign_keys", "journal_mode", "synchronous"];

/// The pragmas of the file's making that write nothing when they are set: the connection keeps
/// the value for a file without tables, or for the next `VACUUM` (a rollback does not undo it).
const KEPT_FOR_LATER: &[&str] = &["encoding", "page_size"];

/// Built-ins whose value differs from one run to the next.
const VOLATILE: &[&str] = &["changes", "last_insert_rowid", "random", "randomblob", "total_changes"];

/// Built-ins that read the clock when called with no argument or with `'now'`.
const CLOCK: &[&str] = &["date", "datetime", "julianday", "strftime", "time", "timediff", "unixepoch"];

/// Keywords that are syntax before a `(` wherever they stand in a query (`IN (`, `EXISTS (`,
/// `CAST(`, …) and that no function may be named. Any other keyword before a `(` is a call
/// (but for the few forms of [`syntax_before_paren`]): the library takes most of its keywords
/// for a name where the keyword cannot stand (`replace(…)`, `match(…)`, `regexp(…)`).
const SYNTAX_BEFORE_PAREN: &[&str] = &[
    "ALL", "AND", "AS", "BETWEEN", "CASE", "CAST", "DISTINCT", "ELSE", "ESCAPE", "EXISTS", "FROM", "HAVING", "IN",
    "IS", "JOIN", "LIMIT", "NOT", "ON", "OR", "RAISE", "SELECT", "THEN", "USING", "VALUES", "WHEN", "WHERE",
];

/// What a pragma does in one of its forms ([`PRAGMAS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Read,
    Safe,
    Session,
    Write,
    Maintenance,
    Destructive,
    File,
    Locks,
    No,
}

impl Act {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "read" => Self::Read,
            "safe" => Self::Safe,
            "session" => Self::Session,
            "write" => Self::Write,
            "maintenance" => Self::Maintenance,
            "destructive" => Self::Destructive,
            "file" => Self::File,
            "locks" => Self::Locks,
            "no" => Self::No,
            _ => return None,
        })
    }

    fn risk(self) -> Risk {
        match self {
            Self::Read => Risk::of(Class::Read),
            Self::Safe => Risk::session(true),
            Self::Session => Risk::session(false),
            Self::Write => Risk::of(Class::Write),
            Self::Maintenance => Risk::of(Class::Maintenance),
            Self::Destructive => Risk::danger(Class::Session, Danger::Setting),
            Self::File => Risk::danger(Class::Session, Danger::FileAccess),
            Self::Locks => Risk::danger(Class::Session, Danger::Locks),
            Self::No => unrecognized(),
        }
    }
}

/// The row of pragma `name` (lower case): what it does bare and with a value.
fn pragma(name: &str) -> Option<(Act, Act)> {
    PRAGMAS.lines().find_map(|line| {
        let mut cols = line.split(' ');
        (cols.next()? == name).then_some(())?;
        Some((Act::parse(cols.next()?)?, Act::parse(cols.next()?)?))
    })
}

fn unrecognized() -> Risk {
    Risk::danger(Class::Unknown, Danger::Unrecognized)
}

/// A token of a statement that is not a blank or a comment, with how deep in parentheses it
/// stands.
#[derive(Clone, Copy)]
struct W<'a> {
    kind: Tok,
    text: &'a str,
    depth: usize,
}

impl W<'_> {
    fn is(&self, word: &str) -> bool {
        matches!(self.kind, Tok::Keyword | Tok::Ident) && self.text.eq_ignore_ascii_case(word)
    }
}

/// The words of one statement.
fn words<'a>(src: &'a str, toks: &[Token]) -> Vec<W<'a>> {
    let mut depth = 0usize;
    let mut out = Vec::new();
    for t in toks.iter().filter(|t| !t.is_trivia() && t.kind != Tok::Semi) {
        if t.kind == Tok::RParen {
            depth = depth.saturating_sub(1);
        }
        out.push(W { kind: t.kind, text: t.text(src), depth });
        if t.kind == Tok::LParen {
            depth += 1;
        }
    }
    out
}

/// Why a text is not read as statements.
enum Unread {
    /// The library cannot read it.
    Unreadable,
    /// It is over [`super::MAX_BYTES`].
    TooLong,
}

/// The statements of `sql`, each as its words.
fn statements(sql: &str) -> Result<Vec<Vec<W<'_>>>, Unread> {
    if super::too_long(sql) {
        return Err(Unread::TooLong);
    }
    let (toks, stop) = lex_readable(sql);
    if stop.is_some() {
        return Err(Unread::Unreadable);
    }
    Ok(split_sqlite_tokens(sql, &toks)
        .iter()
        .map(|s| {
            let inside: Vec<Token> = toks.iter().copied().filter(|t| t.start >= s.start && t.end <= s.end).collect();
            words(sql, &inside)
        })
        .collect())
}

/// The risk of `sql`: one statement or several (their worst).
pub fn classify(sql: &str) -> Risk {
    match statements(sql) {
        Err(Unread::Unreadable) => Risk::danger(Class::Unknown, Danger::Unparsed),
        Err(Unread::TooLong) => Risk::danger(Class::Unknown, Danger::TooComplex),
        Ok(stmts) => stmts.iter().map(|ws| statement(ws)).reduce(Risk::merge).unwrap_or_else(unrecognized),
    }
}

/// The words of `ws` after `EXPLAIN` or `EXPLAIN QUERY PLAN`, when it starts so.
fn explained<'a, 'b>(ws: &'b [W<'a>]) -> Option<&'b [W<'a>]> {
    let (first, rest) = ws.split_first()?;
    if !first.is("EXPLAIN") {
        return None;
    }
    Some(match rest {
        [q, p, rest @ ..] if q.is("QUERY") && p.is("PLAN") => rest,
        _ => rest,
    })
}

/// Where the statement a statement's `WITH` leads to starts ([`with_at`]).
fn main_at(ws: &[W]) -> Option<usize> {
    with_at(ws, 0).map(|w| w.main)
}

/// A `WITH` clause, read from its `WITH`.
struct With {
    /// The word its statement starts at.
    main: usize,
    /// The words that name a table with its columns declared (`c` of `c(n) AS (…)`).
    declared: Vec<usize>,
}

/// The `WITH` clause at word `at` of `ws`: `WITH [RECURSIVE] name [(columns)] AS [[NOT]
/// MATERIALIZED] (…)`, more tables after a `,`, then `SELECT`, `VALUES`, `INSERT`, `REPLACE`,
/// `UPDATE` or `DELETE`. `None` when it is not read so: its statement is not known, whatever a
/// table is named (`WITH replace AS (…) DELETE …` deletes).
fn with_at(ws: &[W], at: usize) -> Option<With> {
    let depth = ws.get(at).filter(|w| w.is("WITH"))?.depth;
    let here = |i: usize, f: &dyn Fn(&W) -> bool| ws.get(i).is_some_and(|w| w.depth == depth && f(w));
    let mut i = at + 1;
    if here(i, &|w| w.is("RECURSIVE")) {
        i += 1;
    }
    let mut declared = Vec::new();
    loop {
        if !here(i, &|w| matches!(w.kind, Tok::Ident | Tok::QuotedIdent | Tok::Keyword | Tok::Str)) {
            return None;
        }
        i += 1;
        if here(i, &|w| w.kind == Tok::LParen) {
            declared.push(i - 1);
            i = closing(ws, i)? + 1;
        }
        if !here(i, &|w| w.is("AS")) {
            return None;
        }
        i += 1;
        if here(i, &|w| w.is("NOT")) {
            i += 1;
            if !here(i, &|w| w.is("MATERIALIZED")) {
                return None;
            }
        }
        if here(i, &|w| w.is("MATERIALIZED")) {
            i += 1;
        }
        if !here(i, &|w| w.kind == Tok::LParen) {
            return None;
        }
        i = closing(ws, i)? + 1;
        if !here(i, &|w| w.kind == Tok::Comma) {
            break;
        }
        i += 1;
    }
    let main = ["SELECT", "VALUES", "INSERT", "REPLACE", "UPDATE", "DELETE"];
    here(i, &|w| main.iter().any(|k| w.is(k))).then_some(With { main: i, declared })
}

/// The word that closes the `(` at word `open` of `ws`.
fn closing(ws: &[W], open: usize) -> Option<usize> {
    let depth = ws[open].depth;
    ws.iter()
        .enumerate()
        .skip(open + 1)
        .take_while(|(_, w)| w.depth >= depth)
        .find(|(_, w)| w.kind == Tok::RParen && w.depth == depth)
        .map(|(j, _)| j)
}

/// Whether the keyword at word `i` of `ws`, before a `(`, is syntax there and names no
/// function: one of [`SYNTAX_BEFORE_PAREN`], `BY` after `ORDER`, `GROUP` or `PARTITION`,
/// `OVER` and `FILTER` after a `)` (the library reads them as names anywhere else) and
/// `MATERIALIZED` after `AS` or `NOT`.
fn syntax_before_paren(ws: &[W], i: usize) -> bool {
    let w = &ws[i];
    let prev = i.checked_sub(1).map(|p| &ws[p]);
    let after = |ks: &[&str]| prev.is_some_and(|p| ks.iter().any(|k| p.is(k)));
    SYNTAX_BEFORE_PAREN.iter().any(|k| w.is(k))
        || (w.is("BY") && after(&["ORDER", "GROUP", "PARTITION"]))
        || ((w.is("OVER") || w.is("FILTER")) && prev.is_some_and(|p| p.kind == Tok::RParen))
        || (w.is("MATERIALIZED") && after(&["AS", "NOT"]))
}

/// Whether `ws` is a query: `SELECT`, `VALUES`, or a `WITH` that leads to one.
fn is_query(ws: &[W]) -> bool {
    match ws.first() {
        Some(w) if w.is("SELECT") || w.is("VALUES") => true,
        Some(w) if w.is("WITH") => main_at(ws).is_some_and(|i| ws[i].is("SELECT") || ws[i].is("VALUES")),
        _ => false,
    }
}

/// The risk of one statement.
fn statement(ws: &[W]) -> Risk {
    if let Some(rest) = explained(ws) {
        let first = rest.first();
        let dml = first.is_some_and(|w| {
            ["SELECT", "VALUES", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE"].iter().any(|k| w.is(k))
        });
        // A pragma acts as it is prepared, and so does any statement it may be: only a query's
        // or a write's plan is a read.
        return if dml { Risk { explain: Explain::Plan, ..Risk::of(Class::Read) } } else { statement(rest) };
    }
    let Some(first) = ws.first() else { return unrecognized() };
    if !matches!(first.kind, Tok::Keyword | Tok::Ident) {
        return unrecognized();
    }
    let word = first.text.to_ascii_uppercase();
    let risk = match word.as_str() {
        "SELECT" | "VALUES" => Risk::of(Class::Read),
        "WITH" if is_query(ws) => Risk::of(Class::Read),
        "WITH" => match main_at(ws) {
            Some(at) => write(&ws[at..]),
            None => unrecognized(),
        },
        "INSERT" | "REPLACE" | "UPDATE" | "DELETE" => write(ws),
        "CREATE" => {
            let as_select =
                ws.windows(2).any(|p| p[0].is("AS") && (p[1].is("SELECT") || p[1].is("VALUES") || p[1].is("WITH")));
            let table = ws.iter().take(4).any(|w| w.is("TABLE")) && !ws.iter().take(4).any(|w| w.is("VIRTUAL"));
            Risk {
                writes: table && as_select,
                target: target_after(ws, &["TABLE", "VIEW", "INDEX", "TRIGGER"]),
                ..Risk::of(Class::Ddl)
            }
        }
        "DROP" => Risk {
            target: target_after(ws, &["TABLE", "VIEW", "INDEX", "TRIGGER"]),
            ..Risk::danger(Class::Ddl, Danger::Drop)
        },
        "ALTER" => {
            let target = target_after(ws, &["TABLE"]);
            let danger = if ws.iter().any(|w| w.is("DROP")) {
                Some(Danger::DropColumn)
            } else if ws.iter().any(|w| w.is("RENAME")) {
                Some(Danger::Rename)
            } else {
                None
            };
            Risk { danger, target, ..Risk::of(Class::Ddl) }
        }
        "VACUUM" if ws.iter().any(|w| w.is("INTO")) => Risk::danger(Class::Maintenance, Danger::FileAccess),
        "VACUUM" => Risk { no_tx_block: true, ..Risk::of(Class::Maintenance) },
        "REINDEX" | "ANALYZE" => Risk::of(Class::Maintenance),
        "ATTACH" | "DETACH" => Risk::danger(Class::Unknown, Danger::FileAccess),
        "BEGIN" | "SAVEPOINT" => Risk { read_write: true, ..Risk::of(Class::Tx) },
        "COMMIT" | "END" | "ROLLBACK" | "RELEASE" => Risk::of(Class::Tx),
        "PRAGMA" => return pragma_risk(&ws[1..]),
        _ => return unrecognized(),
    };
    // What a statement calls: `load_extension` anywhere, and functions that are not built-ins
    // where they run (not in a table's or an index's definition, which only stores them).
    let stores = word == "CREATE" || word == "ALTER";
    let calls = calls(ws);
    let mut risk = risk;
    if calls.iter().any(|c| c.name.eq_ignore_ascii_case("load_extension")) {
        risk = Risk::danger(Class::Unknown, Danger::FileAccess).merge(risk);
    }
    // A write, DDL and the rest are refused on a read-only session whatever they call.
    if !stores && risk.class == Class::Read {
        risk.unchecked_call = calls.iter().find(|c| !c.builtin).map(|c| c.written.to_string());
    }
    risk
}

/// `INSERT`, `REPLACE`, `UPDATE` and `DELETE` from their first word: the rows they change,
/// and every row when an `UPDATE` or a `DELETE` has no `WHERE` of its own.
fn write(ws: &[W]) -> Risk {
    let depth = ws[0].depth;
    let top = |k: &str| ws.iter().any(|w| w.depth == depth && w.is(k));
    let first = ws[0].text.to_ascii_uppercase();
    let target = match first.as_str() {
        "INSERT" | "REPLACE" => target_after(ws, &["INTO"]),
        "DELETE" => target_after(ws, &["FROM"]),
        _ => {
            // `UPDATE [OR conflict] name`.
            let skip = if ws.get(1).is_some_and(|w| w.is("OR")) { 3 } else { 1 };
            name_at(ws, skip)
        }
    };
    let mut risk = Risk::writing(Class::Write, target);
    if (first == "UPDATE" || first == "DELETE") && !top("WHERE") {
        risk.danger = Some(if first == "UPDATE" { Danger::UpdateAll } else { Danger::DeleteAll });
        risk.no_where = Some(NoWhere::Missing);
    }
    risk
}

/// The (maybe schema-qualified) name after the first of `words`, past `IF [NOT] EXISTS`.
fn target_after(ws: &[W], words: &[&str]) -> Option<String> {
    let at = ws.iter().position(|w| words.iter().any(|k| w.is(k)))?;
    let mut i = at + 1;
    if ws.get(i).is_some_and(|w| w.is("IF")) {
        i += if ws.get(i + 1).is_some_and(|w| w.is("NOT")) { 3 } else { 2 };
    }
    name_at(ws, i)
}

/// The name at word `i` of `ws`, with its schema when it has one (`main.t`), as written.
fn name_at(ws: &[W], i: usize) -> Option<String> {
    let name = |w: &W| matches!(w.kind, Tok::Ident | Tok::QuotedIdent | Tok::Keyword);
    let a = ws.get(i).filter(|w| name(w))?;
    match (ws.get(i + 1), ws.get(i + 2)) {
        (Some(d), Some(b)) if d.kind == Tok::Dot && name(b) => Some(format!("{}.{}", a.text, b.text)),
        _ => Some(a.text.to_string()),
    }
}

/// A call of a function in a statement.
struct Call<'a> {
    /// As written.
    written: &'a str,
    /// Its name, unquoted.
    name: String,
    builtin: bool,
    /// Its arguments, as words.
    args: Vec<W<'a>>,
}

/// Whether `name` (any case) is a built-in function, or the table function of a pragma that
/// reads (`pragma_table_info`).
fn builtin(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if let Some(p) = lower.strip_prefix("pragma_") {
        return pragma(p).is_some_and(|(bare, value)| bare == Act::Read || value == Act::Read);
    }
    BUILTINS.lines().any(|b| b == lower)
}

/// The function calls of a statement: a name followed by `(` (a quoted name and a keyword
/// too), but for a keyword that is syntax there ([`syntax_before_paren`]), a type after `AS`
/// (`CAST(a AS DECIMAL(10, 2))`) and the column list of a table a `WITH` names (`WITH c(n) AS
/// (…)`, at any depth, when the clause is read whole: else the list is taken for a call).
fn calls<'a>(ws: &[W<'a>]) -> Vec<Call<'a>> {
    let mut out = Vec::new();
    let declared: Vec<usize> =
        (0..ws.len()).filter(|&i| ws[i].is("WITH")).filter_map(|i| with_at(ws, i)).flat_map(|w| w.declared).collect();
    for (i, w) in ws.iter().enumerate() {
        if ws.get(i + 1).is_none_or(|n| n.kind != Tok::LParen) {
            continue;
        }
        let named = match w.kind {
            Tok::Ident | Tok::QuotedIdent => true,
            Tok::Keyword => !syntax_before_paren(ws, i),
            _ => false,
        };
        if !named || (i > 0 && ws[i - 1].is("AS")) || declared.contains(&i) {
            continue;
        }
        let close = ws[i + 2..].iter().position(|x| x.kind == Tok::RParen && x.depth == w.depth).map(|p| i + 2 + p);
        let name = crate::sql::ident::sqlite::unquote(w.text).unwrap_or_else(|| w.text.to_string());
        let args = ws[i + 2..close.unwrap_or(ws.len())].to_vec();
        out.push(Call { written: w.text, builtin: builtin(&name), name, args });
    }
    out
}

/// A `PRAGMA` from the words after it.
fn pragma_risk(ws: &[W]) -> Risk {
    let Some((name, value)) = pragma_parts(ws) else { return unrecognized() };
    let Some((bare, with)) = pragma(&name) else { return unrecognized() };
    let risk = if value.is_some() { with.risk() } else { bare.risk() };
    let no_tx_block = name == "wal_checkpoint" || (value.is_some() && NOT_IN_TX.contains(&name.as_str()));
    Risk { no_tx_block, ..risk }
}

/// Whether `sql` is one `PRAGMA`.
pub fn is_pragma(sql: &str) -> bool {
    statements(sql).is_ok_and(|s| matches!(s.as_slice(), [ws] if ws.first().is_some_and(|w| w.is("PRAGMA"))))
}

/// Where `sql` runs on a session that commits by hand while no transaction is open
/// ([`super::Classifier::tx_step`]). Opening one takes the file's write lock, so a query never
/// does, whatever it calls (`random()`, `datetime('now')`): the library has no query that writes,
/// and the driver has it say so of the statement before it runs. Of the rest as
/// [`super::tx_step`] tells.
pub(super) fn tx_step(sql: &str) -> TxStep {
    let Ok(stmts) = statements(sql) else { return TxStep::Opens };
    let [ws] = stmts.as_slice() else { return TxStep::Opens };
    let risk = statement(ws);
    if is_query(ws) && risk.danger.is_none() {
        return TxStep::ReadOutside;
    }
    if ws.first().is_some_and(|w| w.is("PRAGMA"))
        && let Some((name, Some(_))) = pragma_parts(&ws[1..])
        && KEPT_FOR_LATER.contains(&name.as_str())
    {
        return TxStep::Outside;
    }
    super::tx_step(&risk, form(sql) == Some(Form::Plain), false)
}

/// The name of a pragma (lower case, unquoted, without its schema) and its value's words, if it
/// has one: `[schema.]name`, `= value` or `(value)`, and nothing after.
fn pragma_parts<'a, 'b>(ws: &'b [W<'a>]) -> Option<(String, Option<&'b [W<'a>]>)> {
    // The library takes a name in single quotes here too (`PRAGMA 'cache_size'`).
    let is_name = |w: &W| matches!(w.kind, Tok::Ident | Tok::QuotedIdent | Tok::Keyword | Tok::Str);
    let rest = match ws {
        [s, d, n, rest @ ..] if is_name(s) && d.kind == Tok::Dot && is_name(n) => (n, rest),
        [n, rest @ ..] if is_name(n) => (n, rest),
        _ => return None,
    };
    let (n, rest) = rest;
    let name = crate::sql::ident::sqlite::unquote(n.text)?.to_ascii_lowercase();
    let value = match rest {
        [] => None,
        [eq, v @ ..] if eq.kind == Tok::Op && eq.text == "=" && !v.is_empty() => Some(v),
        [open, v @ .., close] if open.kind == Tok::LParen && close.kind == Tok::RParen && close.depth == open.depth => {
            Some(v)
        }
        _ => return None,
    };
    Some((name, value))
}

/// Whether a statement of `sql` is about another file or folder than the session's own database:
/// `ATTACH`, `DETACH`, `VACUUM INTO`, or a `PRAGMA` that names one with a value
/// (`temp_store_directory`), also in an `EXPLAIN`, which prepares it and so sets the pragma. The
/// driver refuses each of them on every session.
pub fn other_file(sql: &str) -> bool {
    let one = |ws: &[W]| match ws.first() {
        Some(w) if w.is("ATTACH") || w.is("DETACH") => true,
        Some(w) if w.is("VACUUM") || w.is("PRAGMA") => statement(ws).danger == Some(Danger::FileAccess),
        _ => false,
    };
    statements(sql).is_ok_and(|s| s.iter().any(|ws| one(explained(ws).unwrap_or(ws))))
}

/// The first pragma that a statement of `sql` gives a value and no session may set, and why
/// ([`NOT_THE_SESSIONS`]), also in an `EXPLAIN`, which prepares it and so sets it.
pub fn refused_set(sql: &str) -> Option<(String, Owner)> {
    statements(sql).ok()?.iter().find_map(|ws| {
        let ws = explained(ws).unwrap_or(ws);
        ws.first().filter(|w| w.is("PRAGMA"))?;
        let (name, _) = pragma_parts(&ws[1..]).filter(|(_, value)| value.is_some())?;
        owner_of(&name).map(|owner| (name, owner))
    })
}

/// Why no session may set pragma `name` (lower case).
fn owner_of(name: &str) -> Option<Owner> {
    NOT_THE_SESSIONS.iter().find(|(n, _)| *n == name).map(|(_, owner)| *owner)
}

/// Whether `sql` is one `VACUUM` of the file in place: `VACUUM` alone or with the name of a
/// schema, and nothing after (`VACUUM INTO` writes another file).
pub fn plain_vacuum(sql: &str) -> bool {
    let Ok(stmts) = statements(sql) else { return false };
    let [ws] = stmts.as_slice() else { return false };
    match ws.as_slice() {
        [v] => v.is("VACUUM"),
        [v, name] => v.is("VACUUM") && matches!(name.kind, Tok::Ident | Tok::QuotedIdent) && !name.is("INTO"),
        _ => false,
    }
}

/// Whether the app may run `sql` again or count its rows: one query that calls only built-ins
/// whose values do not change from one run to the next.
pub fn repeatable(sql: &str) -> Result<(), NotRepeatable> {
    let stmts = statements(sql).map_err(|_| NotRepeatable::Unreadable)?;
    let [ws] = stmts.as_slice() else { return Err(NotRepeatable::NotOne) };
    if !is_query(ws) {
        return Err(NotRepeatable::NotSelect);
    }
    let risk = statement(ws);
    if risk.danger.is_some() || risk.writes || risk.read_write {
        return Err(NotRepeatable::Writes);
    }
    if risk.unchecked_call.is_some() {
        return Err(NotRepeatable::UserFunction);
    }
    if let Some(w) = ws.iter().find(|w| w.is("CURRENT_DATE") || w.is("CURRENT_TIME") || w.is("CURRENT_TIMESTAMP")) {
        return Err(NotRepeatable::Volatile(w.text.to_string()));
    }
    for c in calls(ws) {
        let lower = c.name.to_ascii_lowercase();
        let now =
            || c.args.is_empty() || c.args.iter().any(|a| a.kind == Tok::Str && a.text.eq_ignore_ascii_case("'now'"));
        if VOLATILE.contains(&lower.as_str()) || (CLOCK.contains(&lower.as_str()) && now()) {
            return Err(NotRepeatable::Volatile(c.written.to_string()));
        }
    }
    Ok(())
}

/// The form of `sql` when it is exactly one statement the library reads, as far as
/// [`tx_step`] needs it: a query, a plain read (an `EXPLAIN` of a query or
/// of a write, which prepares the statement and runs none of it, and a `PRAGMA` that only
/// reads) or anything else; `None` for several statements, none, a text the library cannot read
/// and one over [`super::MAX_BYTES`].
fn form(sql: &str) -> Option<Form> {
    let stmts = statements(sql).ok()?;
    let [ws] = stmts.as_slice() else { return None };
    if is_query(ws) {
        return Some(Form::Query);
    }
    let risk = statement(ws);
    let plan = explained(ws).is_some() && risk.explain == Explain::Plan;
    let pragma = ws.first().is_some_and(|w| w.is("PRAGMA")) && risk.class == Class::Read;
    Some(if plan || pragma { Form::Plain } else { Form::Other })
}

/// Whether the query `sql` sorts its rows at the top (an `ORDER BY` outside its parentheses).
pub fn ordered(sql: &str) -> bool {
    let Ok(stmts) = statements(sql) else { return false };
    let [ws] = stmts.as_slice() else { return false };
    ws.windows(2).any(|p| p[0].depth == 0 && p[0].is("ORDER") && p[1].is("BY"))
}

/// The query that counts the rows of `sql`, when it may run again ([`repeatable`]).
pub fn count_query(sql: &str) -> Result<String, NotRepeatable> {
    repeatable(sql)?;
    let toks = lex(sql);
    let end = toks.iter().rev().find(|t| !t.is_trivia() && t.kind != Tok::Semi).map_or(0, |t| t.end);
    let start = toks.iter().find(|t| !t.is_trivia()).map_or(0, |t| t.start);
    let text = format!("SELECT COUNT(*) FROM (\n{}\n) AS datarig_count", &sql[start..end]);
    repeatable(&text)?;
    Ok(text)
}

/// Whether `sql` may be a statement a SQLite session starts with: one `PRAGMA` that sets one
/// of the connection's own settings ([`STARTUP_PRAGMAS`]) to one value (a word, a number, a
/// signed number or a string).
pub fn session_set(sql: &str) -> Result<SessionSet, SetProblem> {
    let stmts = statements(sql).map_err(|_| SetProblem::Unread)?;
    let [ws] = stmts.as_slice() else { return Err(SetProblem::NotOne) };
    let risk = statement(ws);
    judge(&risk)?;
    if matches!(risk.class, Class::Write | Class::Ddl | Class::Maintenance) {
        return Err(SetProblem::Writes);
    }
    let set = ws.first().filter(|w| w.is("PRAGMA")).and_then(|_| pragma_parts(&ws[1..]));
    let Some((name, Some(value))) = set else { return Err(SetProblem::NotSet) };
    if let Some(owner) = owner_of(&name) {
        return Err(SetProblem::AppOwned { name, owner });
    }
    let one = match value {
        [v] => matches!(v.kind, Tok::Number | Tok::Str | Tok::Ident | Tok::Keyword),
        [sign, v] => sign.kind == Tok::Op && (sign.text == "-" || sign.text == "+") && v.kind == Tok::Number,
        _ => false,
    };
    if !one || !STARTUP_PRAGMAS.contains(&name.as_str()) {
        return Err(SetProblem::NotSet);
    }
    let value: Vec<&str> = value.iter().map(|w| w.text).collect();
    Ok(SessionSet { risk, per_transaction: None, settings: vec![(name, value.concat())] })
}

#[cfg(test)]
mod tests;
