//! What a SQL Server statement may do, read from its tokens as the server reads them
//! ([`crate::sql::lexer::mssql`], [`mssql_batches`], [`split_mssql`]). Not used yet.
//!
//! **Batches and statements.** Text is cut into batches at `GO` lines; a text with a `GO` line
//! the app does not cut by (a count, more on the line, one inside open text) is
//! [`Danger::Unrecognized`] whole. A batch is cut at `;`, and since T-SQL needs no `;` between
//! statements, a piece is cut again where a word at its top starts a statement
//! (`STARTS`), but for the words that go on the statement before (`INSERT … SELECT`, `UNION
//! SELECT`, `UPDATE … SET`, `ON DELETE`, `ROWS FETCH`, …). A `MERGE`, a `GRANT`, `REVOKE` or
//! `DENY`, and a batch that starts with `CREATE` or `ALTER` of a procedure, a function, a
//! trigger or a view (the whole batch is its body) are not cut.
//!
//! **Allowlist.** A statement is a read only when it is a `SELECT` (or a `WITH` whose
//! statement is one) without `INTO` (which makes a table: [`Class::Ddl`]), `OUTPUT`, `NEXT
//! VALUE FOR` (which moves a sequence), a lock hint that holds or takes exclusive locks
//! ([`LOCK_HINTS`]: a write), `OPENQUERY`, `OPENROWSET`, `OPENDATASOURCE` or a four-part name
//! (another server: [`Danger::ServerCommand`]); or a `DECLARE`, a `SET @x`, `PRINT`, `THROW`,
//! `RAISERROR` without `LOG`, and the cursor statements, which act on the batch only. A read
//! that calls a function that is not one of the server's built-ins ([`BUILTINS`]), or any
//! function by a qualified name (`dbo.f(…)`, `col.value(…)`), is a read whose
//! [`Risk::unchecked_call`] a read-only policy refuses: a scalar function can call an extended
//! procedure.
//!
//! **The rest.** `INSERT`, `UPDATE`, `DELETE` and `MERGE` (with `OUTPUT … INTO` too) are
//! writes, an `UPDATE` or `DELETE` without `WHERE` of every row, a `MERGE` that updates or
//! deletes asks; `TRUNCATE`, `CREATE`, `ALTER`, `DROP` are DDL; `GRANT`, `REVOKE`, `DENY` change
//! privileges; `EXEC`/`EXECUTE` runs a procedure ([`Class::Procedural`]), `… AT` another server;
//! `BEGIN TRAN`, `SAVE TRAN`, `COMMIT`, `ROLLBACK` are transaction control (`BEGIN DISTRIBUTED
//! TRAN` is refused); `BACKUP`, `RESTORE`, `DBCC`, `KILL`, `SHUTDOWN`, `RECONFIGURE` act on the
//! server; `SET` options are judged by their row in [`SET_OPTIONS`]; control of flow (`IF`,
//! `WHILE`, `BEGIN … END`, `TRY`, `GOTO`, `WAITFOR`, …) and any other form are
//! [`Danger::Unrecognized`]; a text the server cannot read is [`Danger::Unparsed`].
//!
//! **What it is not.** It reads tokens, not a parse tree: a statement the server rejects is
//! judged by its form, and the server's error stops it.

use super::repeat::NotRepeatable;
use super::session_set::{SessionSet, SetProblem, judge};
use super::{Class, Danger, Explain, Form, NoWhere, Risk};
use crate::sql::lexer::mssql::{lex, unreadable};
use crate::sql::lexer::{Tok, Token};
use crate::sql::split::{mssql_batches, split_mssql};

/// The server's built-in functions that may be called by a name of one part, lower case, one
/// per line in byte order. None of them writes; `OPENQUERY`, `OPENROWSET`, `OPENDATASOURCE`
/// and `OPENXML` are not among them.
pub const BUILTINS: &str = include_str!("mssql_builtins.txt");

/// The session options `SET` changes: the option (lower case, `statistics_io` for `SET
/// STATISTICS IO`), then what `ON` does, what `OFF` does and what any other value does, one per
/// line in byte order. Each act is one of `safe` (changes the session only, harmless on a
/// read-only one), `session` (changes the session), `refused` (later statements would be read,
/// run or counted otherwise than the app shows: asks always) and `no` (not a form of it).
pub const SET_OPTIONS: &str = include_str!("mssql_set_options.txt");

/// The options a session may start with ([`session_set`]).
const STARTUP_OPTIONS: &[&str] = &["deadlock_priority", "lock_timeout", "nocount", "xact_abort"];

/// Table hints that take exclusive locks or hold shared ones to the transaction's end.
pub const LOCK_HINTS: &[&str] =
    &["HOLDLOCK", "PAGLOCK", "REPEATABLEREAD", "SERIALIZABLE", "TABLOCKX", "UPDLOCK", "XLOCK"];

/// Words that start a statement where they stand at the top of a piece.
const STARTS: &[&str] = &[
    "ALTER",
    "BACKUP",
    "BEGIN",
    "BREAK",
    "BULK",
    "CHECKPOINT",
    "CLOSE",
    "COMMIT",
    "CONTINUE",
    "CREATE",
    "DBCC",
    "DEALLOCATE",
    "DECLARE",
    "DELETE",
    "DENY",
    "DROP",
    "ELSE",
    "END",
    "EXEC",
    "EXECUTE",
    "FETCH",
    "GOTO",
    "GRANT",
    "IF",
    "INSERT",
    "KILL",
    "MERGE",
    "OPEN",
    "PRINT",
    "RAISERROR",
    "READTEXT",
    "RECONFIGURE",
    "RESTORE",
    "RETURN",
    "REVERT",
    "REVOKE",
    "ROLLBACK",
    "SAVE",
    "SELECT",
    "SET",
    "SETUSER",
    "SHUTDOWN",
    "THROW",
    "TRUNCATE",
    "UPDATE",
    "UPDATETEXT",
    "USE",
    "WAITFOR",
    "WHILE",
    "WRITETEXT",
];

/// Words that are syntax before a `(` and name no function there.
const SYNTAX_BEFORE_PAREN: &[&str] = &[
    "ALL",
    "AND",
    "ANY",
    "APPLY",
    "AS",
    "AUTO",
    "BETWEEN",
    "BY",
    "CASE",
    "CHECK",
    "CLUSTERED",
    "CROSS",
    "CUBE",
    "DEFAULT",
    "DISTINCT",
    "ELSE",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FOR",
    "FROM",
    "GROUP",
    "HAVING",
    "HINT",
    "IN",
    "INDEX",
    "INTERSECT",
    "IS",
    "JOIN",
    "KEY",
    "LIKE",
    "NEXT",
    "NONCLUSTERED",
    "NOT",
    "OFFSET",
    "ON",
    "OPTION",
    "OR",
    "OVER",
    "PATH",
    "PERCENT",
    "PIVOT",
    "PRINT",
    "RAISERROR",
    "RAW",
    "ROLLUP",
    "ROOT",
    "SELECT",
    "SETS",
    "SOME",
    "SYSTEM",
    "TABLE",
    "TABLESAMPLE",
    "THEN",
    "TOP",
    "UNION",
    "UNIQUE",
    "UNPIVOT",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WITH",
    "WITHIN",
];

/// Types written with a length or a precision (`CONVERT(decimal(10, 2), x)`): no calls.
const SIZED_TYPES: &[&str] = &[
    "binary",
    "char",
    "datetime2",
    "datetimeoffset",
    "decimal",
    "float",
    "nchar",
    "numeric",
    "nvarchar",
    "time",
    "varbinary",
    "varchar",
    "vector",
];

/// Built-ins whose value differs from one run to the next.
const VOLATILE: &[&str] = &[
    "crypt_gen_random",
    "current_timestamp",
    "getdate",
    "getutcdate",
    "newid",
    "newsequentialid",
    "rand",
    "sysdatetime",
    "sysdatetimeoffset",
    "sysutcdatetime",
];

fn unrecognized() -> Risk {
    Risk::danger(Class::Unknown, Danger::Unrecognized)
}

/// What a `SET` option does in one of its forms ([`SET_OPTIONS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    Safe,
    Session,
    Refused,
    No,
}

impl Act {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "safe" => Self::Safe,
            "session" => Self::Session,
            "refused" => Self::Refused,
            "no" => Self::No,
            _ => return None,
        })
    }

    fn risk(self) -> Risk {
        match self {
            Self::Safe => Risk::session(true),
            Self::Session => Risk::session(false),
            Self::Refused => Risk::danger(Class::Session, Danger::Setting),
            Self::No => unrecognized(),
        }
    }
}

/// The row of option `name` (lower case): what `ON`, `OFF` and another value do.
fn option(name: &str) -> Option<[Act; 3]> {
    SET_OPTIONS.lines().find_map(|line| {
        let mut cols = line.split(' ');
        (cols.next()? == name).then_some(())?;
        Some([Act::parse(cols.next()?)?, Act::parse(cols.next()?)?, Act::parse(cols.next()?)?])
    })
}

/// A token of a statement that is not a blank or a comment, with how deep in parentheses it
/// stands.
#[derive(Clone, Copy, Debug)]
struct W<'a> {
    kind: Tok,
    text: &'a str,
    depth: usize,
}

impl W<'_> {
    fn is(&self, word: &str) -> bool {
        matches!(self.kind, Tok::Keyword | Tok::Ident) && self.text.eq_ignore_ascii_case(word)
    }

    fn is_any(&self, words: &[&str]) -> bool {
        words.iter().any(|w| self.is(w))
    }

    fn is_name(&self) -> bool {
        matches!(self.kind, Tok::Keyword | Tok::Ident | Tok::QuotedIdent)
    }
}

/// The words of `toks`.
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
    /// The server cannot read it.
    Unreadable,
    /// It is over [`super::MAX_BYTES`].
    TooLong,
    /// A `GO` line the app does not cut by.
    Go,
}

/// The statements of `sql`, each as its words: every batch cut at `;` and at the words that
/// start a statement (`cut`).
fn statements(sql: &str) -> Result<Vec<Vec<W<'_>>>, Unread> {
    if super::too_long(sql) {
        return Err(Unread::TooLong);
    }
    if unreadable(sql).is_some() {
        return Err(Unread::Unreadable);
    }
    let batches = mssql_batches(sql).map_err(|_| Unread::Go)?;
    let toks = lex(sql);
    let within = |from: usize, to: usize| -> Vec<Token> {
        toks.iter().copied().filter(|t| t.start >= from && t.end <= to).collect()
    };
    let mut out = Vec::new();
    for b in batches {
        let all = words(sql, &within(b.start, b.end));
        if module(&all) {
            out.push(all);
            continue;
        }
        for s in split_mssql(b.text(sql)) {
            let ws = words(sql, &within(b.start + s.start, b.start + s.end));
            let mut from = 0;
            while from < ws.len() {
                let to = cut(&ws, from);
                out.push(ws[from..to].to_vec());
                from = to;
            }
        }
    }
    Ok(out)
}

/// Whether a batch's words start with `CREATE` or `ALTER` (or `CREATE OR ALTER`) of a
/// procedure, a function, a trigger or a view: the rest of the batch is its body.
fn module(ws: &[W]) -> bool {
    let kinds = ["PROC", "PROCEDURE", "FUNCTION", "TRIGGER", "VIEW"];
    match ws {
        [c, o, a, k, ..] if c.is("CREATE") && o.is("OR") && a.is("ALTER") => k.is_any(&kinds),
        [c, k, ..] if c.is("CREATE") || c.is("ALTER") => k.is_any(&kinds),
        _ => false,
    }
}

/// Where the statement that starts at word `from` of `ws` ends: at the next word at its top
/// that starts a statement (`STARTS`) and does not go on this one.
fn cut(ws: &[W], from: usize) -> usize {
    let first = &ws[from];
    let depth = first.depth;
    if first.is("MERGE") {
        return ws.len();
    }
    let main = if first.is("WITH") { with_at(ws, from).map(|w| w.main) } else { None };
    let lead = main.map_or(first, |m| &ws[m]);
    // A `GRANT`, `REVOKE` or `DENY` lists statements it grants up to its `TO` or `FROM`.
    let scan = if first.is_any(&["GRANT", "REVOKE", "DENY"]) {
        match ws[from..].iter().position(|w| w.depth == depth && w.is_any(&["TO", "FROM"])) {
            Some(p) => from + p + 1,
            None => return ws.len(),
        }
    } else {
        from + 1
    };
    let mut set_seen = false;
    let mut query_seen = false;
    // `CASE … ELSE … END` open around the word.
    let mut cases = 0usize;
    for i in scan..ws.len() {
        let w = &ws[i];
        if w.is("CASE") {
            cases += 1;
        } else if w.is("END") && cases > 0 {
            cases -= 1;
            continue;
        } else if w.is("ELSE") && cases > 0 {
            continue;
        }
        if w.depth != depth || !w.is_any(STARTS) || Some(i) == main {
            continue;
        }
        let prev = &ws[i - 1];
        let goes_on = (w.is("SELECT") && prev.is_any(&["UNION", "ALL", "EXCEPT", "INTERSECT", "DISTINCT"]))
            || (w.is_any(&["SELECT", "EXEC", "EXECUTE"]) && lead.is("INSERT") && !query_seen)
            || (w.is("SET") && lead.is_any(&["UPDATE", "ALTER"]) && !set_seen)
            || (w.is_any(&["ALTER", "DROP"]) && lead.is("ALTER"))
            // `DROP TABLE IF EXISTS t`, `DROP EXTERNAL TABLE IF EXISTS t`.
            || (w.is("IF") && lead.is("DROP") && i <= from + 3 && ws.get(i + 1).is_some_and(|n| n.is("EXISTS")))
            || (w.is_any(&["UPDATE", "DELETE"]) && prev.is("ON"))
            || (w.is_any(&["SELECT", "UPDATE"]) && prev.is("FOR"))
            || (w.is("FETCH") && prev.is_any(&["ROWS", "ROW"]));
        if w.is("SET") {
            set_seen = true;
        }
        if w.is_any(&["SELECT", "EXEC", "EXECUTE"]) {
            query_seen = true;
        }
        if !goes_on {
            return i;
        }
    }
    ws.len()
}

/// The risk of `sql`: one statement or several (their worst). The plan action's text
/// ([`crate::sql::plan::mssql::request`]) is its statement's plan: a read that runs nothing
/// ([`Explain::Plan`]), or with `ANALYZE` the statement's own risk, run inside a transaction
/// the driver rolls back ([`Explain::Analyze`]).
pub fn classify(sql: &str) -> Risk {
    if let Some(r) = crate::sql::plan::mssql::request(sql) {
        return match r.analyze {
            false => Risk { explain: Explain::Plan, ..Risk::of(Class::Read) },
            true => Risk { explain: Explain::Analyze, ..classify(r.statement) },
        };
    }
    match statements(sql) {
        Err(Unread::Unreadable) => Risk::danger(Class::Unknown, Danger::Unparsed),
        Err(Unread::TooLong) => Risk::danger(Class::Unknown, Danger::TooComplex),
        Err(Unread::Go) => unrecognized(),
        Ok(stmts) => stmts.iter().map(|ws| statement(ws)).reduce(Risk::merge).unwrap_or_else(unrecognized),
    }
}

/// Whether `sql` holds transaction control of its own (`BEGIN`, `COMMIT`, `ROLLBACK`, `SAVE`
/// `TRANSACTION`), or may: a text not read as statements is taken to.
pub fn controls_tx(sql: &str) -> bool {
    match statements(sql) {
        Ok(stmts) => stmts.iter().any(|ws| statement(ws).class == Class::Tx),
        Err(_) => true,
    }
}

/// Whether `sql` may change how many levels the open transaction has (`@@TRANCOUNT`):
/// transaction control, a call of a procedure or of dynamic SQL (which may leave a level of its
/// own), several statements, or a text not read as statements.
pub fn may_change_levels(sql: &str) -> bool {
    match statements(sql) {
        Ok(stmts) => {
            stmts.len() > 1
                || stmts.iter().any(|ws| {
                    statement(ws).class == Class::Tx || ws.first().is_some_and(|w| w.is_any(&["EXEC", "EXECUTE"]))
                })
        }
        Err(_) => true,
    }
}

/// Whether the first statement of `sql` begins a transaction: a `BEGIN TRANSACTION`, not a `BEGIN` or `BEGIN TRY` of a
/// block. Not for a text not read as statements.
pub fn begins_tx(sql: &str) -> bool {
    let first = statements(sql).ok().and_then(|stmts| stmts.into_iter().find(|ws| !ws.is_empty()));
    first.is_some_and(|ws| ws[0].is("BEGIN") && statement(&ws).class == Class::Tx)
}

/// The first word of each statement of `sql` as [`classify`] cuts them, upper case (`(` for one
/// that starts with a parenthesis), and whether a variable comes right after it (`SET @x`);
/// `None` when the text is not read as statements.
pub fn heads(sql: &str) -> Option<Vec<(String, bool)>> {
    let stmts = statements(sql).ok()?;
    let head = |ws: &Vec<W>| {
        let first = if ws[0].kind == Tok::LParen { "(".to_string() } else { ws[0].text.to_ascii_uppercase() };
        (first, ws.get(1).is_some_and(|w| w.kind == Tok::Variable))
    };
    Some(stmts.iter().filter(|ws| !ws.is_empty()).map(head).collect())
}

/// Whether `sql` may move its session to another database: a `USE` word anywhere outside text,
/// comments and quoted names, but for the query hints `USE HINT` and `USE PLAN` inside an
/// `OPTION (…)` (a `USE` within parentheses is no statement; `USE hint` alone switches to a
/// database named so). Read from the tokens alone, not the statements, so that a text cut
/// otherwise (a `USE` in an `IF`, or after a `GO` line the app does not cut by) is caught too. A `USE` inside text that runs in a scope
/// of its own (`EXEC ('USE …')`, a procedure's body) ends with that scope, and the server takes
/// none in a procedure.
pub fn moves_database(sql: &str) -> bool {
    let ws = words(sql, &lex(sql));
    let hint = |i: usize, w: &W| w.depth > 0 && ws.get(i + 1).is_some_and(|n| n.is_any(&["HINT", "PLAN"]));
    ws.iter().enumerate().any(|(i, w)| w.is("USE") && !hint(i, w))
}

/// A `WITH` clause, read from its `WITH`.
struct With {
    /// The word its statement starts at.
    main: usize,
    /// The words that name a table with its columns declared (`c` of `c(n) AS (…)`).
    declared: Vec<usize>,
}

/// The `WITH` clause at word `at` of `ws`: `WITH name [(columns)] AS (…)`, more tables after a
/// `,`, then `SELECT`, `INSERT`, `UPDATE`, `DELETE` or `MERGE`. `None` when it is not read so:
/// its statement is not known, whatever a table is named (`WITH [delete] AS (…) DELETE …`
/// deletes).
fn with_at(ws: &[W], at: usize) -> Option<With> {
    let depth = ws.get(at).filter(|w| w.is("WITH"))?.depth;
    let here = |i: usize, f: &dyn Fn(&W) -> bool| ws.get(i).is_some_and(|w| w.depth == depth && f(w));
    let mut i = at + 1;
    let mut declared = Vec::new();
    loop {
        if !here(i, &|w| w.is_name()) {
            return None;
        }
        i += 1;
        if here(i, &|w| w.kind == Tok::LParen) {
            declared.push(i - 1);
            i = closing(ws, i)? + 1;
        }
        if !here(i, &|w| w.is("AS")) || !here(i + 1, &|w| w.kind == Tok::LParen) {
            return None;
        }
        i = closing(ws, i + 1)? + 1;
        if !here(i, &|w| w.kind == Tok::Comma) {
            break;
        }
        i += 1;
    }
    let main = ["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE"];
    here(i, &|w| w.kind == Tok::Keyword && w.is_any(&main)).then_some(With { main: i, declared })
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

/// Whether `ws` is a query: `SELECT`, or a `WITH` that leads to one.
fn is_query(ws: &[W]) -> bool {
    match ws.first() {
        Some(w) if w.is("SELECT") => true,
        Some(w) if w.is("WITH") => with_at(ws, 0).is_some_and(|m| ws[m.main].is("SELECT")),
        _ => false,
    }
}

/// The risk of one statement.
fn statement(ws: &[W]) -> Risk {
    let Some(first) = ws.first() else { return unrecognized() };
    if first.kind != Tok::Keyword && first.kind != Tok::Ident {
        return unrecognized();
    }
    let second = ws.get(1);
    let word = first.text.to_ascii_uppercase();
    let base = match word.as_str() {
        "SELECT" => Risk::of(Class::Read),
        "WITH" => match with_at(ws, 0) {
            Some(m) if ws[m.main].is("SELECT") => Risk::of(Class::Read),
            Some(m) => write(&ws[m.main..]),
            None => return unrecognized(),
        },
        "DECLARE" | "PRINT" | "THROW" | "FETCH" => Risk::of(Class::Read),
        // A cursor's: `OPEN c` (its query was judged where it was declared).
        "OPEN" | "CLOSE" | "DEALLOCATE" if ws.len() == 2 => Risk::of(Class::Read),
        "RAISERROR" if ws.iter().any(|w| w.is("LOG")) => Risk::danger(Class::Unknown, Danger::ServerCommand),
        "RAISERROR" => Risk::of(Class::Read),
        "SET" if second.is_some_and(|w| w.kind == Tok::Variable) => Risk::of(Class::Read),
        "SET" => return set_risk(&ws[1..]),
        "INSERT" | "UPDATE" | "DELETE" | "MERGE" => write(ws),
        "EXEC" | "EXECUTE" => exec(ws),
        "BEGIN" => match second {
            Some(w) if w.is("TRAN") || w.is("TRANSACTION") => Risk::of(Class::Tx),
            Some(w) if w.is("DISTRIBUTED") => Risk::danger(Class::Unknown, Danger::ServerCommand),
            _ => return unrecognized(),
        },
        "SAVE" if second.is_some_and(|w| w.is("TRAN") || w.is("TRANSACTION")) => Risk::of(Class::Tx),
        "COMMIT" | "ROLLBACK" => Risk::of(Class::Tx),
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" => ddl(ws),
        "GRANT" | "REVOKE" | "DENY" => Risk::danger(Class::Ddl, Danger::Privileges),
        "BACKUP" | "RESTORE" | "DBCC" | "KILL" | "SHUTDOWN" | "RECONFIGURE" => {
            Risk::danger(Class::Unknown, Danger::ServerCommand)
        }
        "CHECKPOINT" => Risk::of(Class::Maintenance),
        "USE" => Risk::session(false),
        _ => return unrecognized(),
    };
    let stores = matches!(word.as_str(), "CREATE" | "ALTER" | "DROP" | "TRUNCATE");
    if stores {
        return base;
    }
    base.merge(marks(ws))
}

/// What the words of a statement that is not DDL do wherever they stand: `INTO` after a
/// query's `SELECT` (it makes a table), `OUTPUT`, `NEXT VALUE FOR`, lock hints, other servers,
/// and the functions it calls that are not built-ins (only on a read: a write is refused on a
/// read-only session whatever it calls).
fn marks(ws: &[W]) -> Risk {
    let mut risk = Risk::of(Class::Read);
    let query = is_query(ws) || ws[0].is_any(&["DECLARE", "SET", "PRINT", "THROW", "RAISERROR", "FETCH", "OPEN"]);
    for (i, w) in ws.iter().enumerate() {
        let next = |k: usize| ws.get(i + k);
        if w.is("INTO") && query && next(1).is_some_and(|n| n.kind != Tok::Variable) {
            risk = risk.merge(Risk { writes: true, target: name_at(ws, i + 1), ..Risk::of(Class::Ddl) });
        } else if (w.is("OUTPUT") && !ws[0].is_any(&["EXEC", "EXECUTE"]))
            || (w.is("NEXT") && next(1).is_some_and(|n| n.is("VALUE")) && next(2).is_some_and(|n| n.is("FOR")))
        {
            // Rows returned from a write, or a sequence moved on.
            risk = risk.merge(Risk { writes: true, ..Risk::of(Class::Write) });
        } else if w.is_any(LOCK_HINTS) || (w.is("FOR") && next(1).is_some_and(|n| n.is("UPDATE"))) {
            risk = risk.merge(Risk::of(Class::Write));
        } else if w.is_any(&["OPENQUERY", "OPENROWSET", "OPENDATASOURCE"]) || four_part(ws, i) {
            risk = risk.merge(Risk::danger(Class::Unknown, Danger::ServerCommand));
        } else if w.is_any(&["RECEIVE", "SEND"])
            || (w.is_any(&["GET", "MOVE"]) && next(1).is_some_and(|n| n.is("CONVERSATION")))
            || (w.is_any(&["ENABLE", "DISABLE"]) && next(1).is_some_and(|n| n.is("TRIGGER")))
        {
            risk = risk.merge(unrecognized());
        }
    }
    if risk.class == Class::Read && query {
        risk.unchecked_call = calls(ws).into_iter().find(|c| !c.builtin).map(|c| c.written.to_string());
    }
    risk
}

/// Whether a name of four parts starts at word `i` of `ws` (`server.db.schema.table`, parts
/// left out too: `server...table`): a table of another server.
fn four_part(ws: &[W], i: usize) -> bool {
    if !ws[i].is_name() || (i > 0 && ws[i - 1].kind == Tok::Dot) {
        return false;
    }
    let (mut j, mut dots) = (i + 1, 0);
    while ws.get(j).is_some_and(|w| w.kind == Tok::Dot) {
        dots += 1;
        j += 1;
        if ws.get(j).is_some_and(W::is_name) {
            j += 1;
        }
    }
    dots >= 3
}

/// `INSERT`, `UPDATE`, `DELETE` and `MERGE` from their first word: the rows they change, and
/// every row when an `UPDATE` or a `DELETE` has no `WHERE` of its own.
fn write(ws: &[W]) -> Risk {
    let depth = ws[0].depth;
    let top = |k: &str| ws.iter().any(|w| w.depth == depth && w.is(k));
    let first = ws[0].text.to_ascii_uppercase();
    if first == "UPDATE" && ws.get(1).is_some_and(|w| w.is("STATISTICS")) {
        return Risk::of(Class::Maintenance);
    }
    // `TOP (n)` before the target.
    let skip_top = |i: usize| {
        if ws.get(i).is_some_and(|w| w.is("TOP")) && ws.get(i + 1).is_some_and(|w| w.kind == Tok::LParen) {
            closing(ws, i + 1).map_or(i, |c| c + 1 + usize::from(ws.get(c + 1).is_some_and(|w| w.is("PERCENT"))))
        } else {
            i
        }
    };
    let target = match first.as_str() {
        "INSERT" | "MERGE" => {
            let i = skip_top(1);
            name_at(ws, if ws.get(i).is_some_and(|w| w.is("INTO")) { i + 1 } else { i })
        }
        "DELETE" => {
            let i = skip_top(1);
            name_at(ws, if ws.get(i).is_some_and(|w| w.is("FROM")) { i + 1 } else { i })
        }
        _ => name_at(ws, skip_top(1)),
    };
    let mut risk = Risk::writing(Class::Write, target);
    if (first == "UPDATE" || first == "DELETE") && !top("WHERE") {
        risk.danger = Some(if first == "UPDATE" { Danger::UpdateAll } else { Danger::DeleteAll });
        risk.no_where = Some(NoWhere::Missing);
    }
    if first == "MERGE" && ws.windows(2).any(|p| p[0].is("THEN") && (p[1].is("UPDATE") || p[1].is("DELETE"))) {
        risk.danger = Some(Danger::Merge);
    }
    if first == "INSERT" && ws.iter().any(|w| w.depth == depth && w.is_any(&["EXEC", "EXECUTE"])) {
        risk = risk.merge(Risk::danger(Class::Procedural, Danger::Procedural));
    }
    risk
}

/// `EXEC`/`EXECUTE`: a procedure, `sp_executesql` or a string run; `… AT` another server;
/// `EXECUTE AS` changes who the session is.
fn exec(ws: &[W]) -> Risk {
    if ws.get(1).is_some_and(|w| w.is("AS")) {
        return unrecognized();
    }
    let at =
        ws.iter().enumerate().any(|(i, w)| w.depth == 0 && w.is("AT") && ws.get(i + 1).is_some_and(|n| n.is_name()));
    if at {
        return Risk::danger(Class::Unknown, Danger::ServerCommand);
    }
    Risk::danger(Class::Procedural, Danger::Procedural)
}

/// `CREATE`, `ALTER`, `DROP` and `TRUNCATE`.
fn ddl(ws: &[W]) -> Risk {
    let objects =
        ["TABLE", "VIEW", "INDEX", "TRIGGER", "PROCEDURE", "PROC", "FUNCTION", "SCHEMA", "DATABASE", "SEQUENCE"];
    let target = target_after(ws, &objects);
    match ws[0].text.to_ascii_uppercase().as_str() {
        "DROP" => Risk { target, ..Risk::danger(Class::Ddl, Danger::Drop) },
        "TRUNCATE" => Risk { writes: true, target, ..Risk::danger(Class::Ddl, Danger::Truncate) },
        "ALTER" => {
            let drops = ws.windows(2).any(|p| p[0].is("DROP") && p[1].is("COLUMN"));
            let danger = if drops {
                Some(Danger::DropColumn)
            } else if ws.iter().skip(1).any(|w| w.is("DROP")) {
                Some(Danger::Drop)
            } else if ws.windows(2).any(|p| p[0].is("ALTER") && p[1].is("COLUMN")) {
                // A new type may round or cut every value of the column.
                Some(Danger::AlterColumnType)
            } else {
                None
            };
            Risk { danger, target, ..Risk::of(Class::Ddl) }
        }
        _ => Risk { target, ..Risk::of(Class::Ddl) },
    }
}

/// The (maybe qualified) name after the first of `words`, past `IF [NOT] EXISTS`.
fn target_after(ws: &[W], words: &[&str]) -> Option<String> {
    let at = ws.iter().position(|w| w.is_any(words))?;
    let mut i = at + 1;
    if ws.get(i).is_some_and(|w| w.is("IF")) {
        i += if ws.get(i + 1).is_some_and(|w| w.is("NOT")) { 3 } else { 2 };
    }
    name_at(ws, i)
}

/// The name at word `i` of `ws`, with its qualifiers when it has them (`dbo.t`), as written.
fn name_at(ws: &[W], i: usize) -> Option<String> {
    let first = ws.get(i).filter(|w| w.is_name() || w.kind == Tok::Variable)?;
    let mut out = first.text.to_string();
    let mut j = i + 1;
    while ws.get(j).is_some_and(|w| w.kind == Tok::Dot) && ws.get(j + 1).is_some_and(W::is_name) {
        out.push('.');
        out.push_str(ws[j + 1].text);
        j += 2;
    }
    Some(out)
}

/// A call of a function in a statement.
struct Call<'a> {
    /// As written (the last part of a qualified name).
    written: &'a str,
    /// Its name, unquoted, lower case.
    name: String,
    builtin: bool,
}

/// The function calls of a statement: a name followed by `(` (a quoted name and a keyword
/// too), but for a word that is syntax there ([`SYNTAX_BEFORE_PAREN`]), a type with its size
/// ([`SIZED_TYPES`]), a name after `AS` (`CAST(a AS decimal(10, 2))`, `AS d(a, b)`), an
/// `INTO` or `TABLE` target, and the column list of a table a `WITH` declares. A name of more
/// than one part (`dbo.f(…)`, `col.value(…)`, `geography::Point(…)`) is never a built-in.
fn calls<'a>(ws: &[W<'a>]) -> Vec<Call<'a>> {
    let declared: Vec<usize> =
        (0..ws.len()).filter(|&i| ws[i].is("WITH")).filter_map(|i| with_at(ws, i)).flat_map(|w| w.declared).collect();
    let mut out = Vec::new();
    for (i, w) in ws.iter().enumerate() {
        if ws.get(i + 1).is_none_or(|n| n.kind != Tok::LParen) || !w.is_name() {
            continue;
        }
        let prev = i.checked_sub(1).map(|p| &ws[p]);
        let qualified = prev.is_some_and(|p| p.kind == Tok::Dot || (p.kind == Tok::Op && p.text == "::"));
        if !qualified
            && (w.is_any(SYNTAX_BEFORE_PAREN)
                || SIZED_TYPES.iter().any(|t| w.is(t))
                || prev.is_some_and(|p| p.is_any(&["AS", "INTO", "TABLE"]))
                || declared.contains(&i))
        {
            continue;
        }
        let name = crate::sql::ident::mssql::unquote(w.text).unwrap_or_else(|| w.text.to_string()).to_ascii_lowercase();
        // A built-in is called by its bare name only.
        let builtin = !qualified && w.kind != Tok::QuotedIdent && BUILTINS.lines().any(|b| b == name);
        out.push(Call { written: w.text, name, builtin });
    }
    out
}

/// A `SET` of session options from the words after `SET`: `TRANSACTION ISOLATION LEVEL …`,
/// `STATISTICS IO|TIME|XML|PROFILE ON|OFF`, `IDENTITY_INSERT table ON|OFF`, one or more
/// options separated by `,` then `ON` or `OFF`, or one option and its value.
fn set_risk(ws: &[W]) -> Risk {
    match set_parts(ws) {
        Some(parts) => parts.into_iter().map(|(_, _, r)| r).reduce(Risk::merge).unwrap_or_else(unrecognized),
        None => unrecognized(),
    }
}

/// Each option a `SET` (its words after `SET`) changes: its name, its value as written and its
/// risk. `None` when the statement is not read so.
fn set_parts(ws: &[W]) -> Option<Vec<(String, String, Risk)>> {
    if let [t, i, l, level @ ..] = ws
        && t.is("TRANSACTION")
        && i.is("ISOLATION")
        && l.is("LEVEL")
    {
        let level: Vec<String> = level.iter().map(|w| w.text.to_ascii_uppercase()).collect();
        let level = level.join(" ");
        let risk = match level.as_str() {
            "READ UNCOMMITTED" | "READ COMMITTED" | "SNAPSHOT" => Risk::session(true),
            "REPEATABLE READ" | "SERIALIZABLE" => Risk::session(false),
            _ => return None,
        };
        return Some(vec![("transaction_isolation_level".to_string(), level, risk)]);
    }
    let (names, value): (Vec<String>, &[W]) = match ws {
        [s, kind, value @ ..] if s.is("STATISTICS") => {
            (vec![format!("statistics_{}", kind.text.to_ascii_lowercase())], value)
        }
        [n, _table @ .., value] if n.is("IDENTITY_INSERT") => {
            (vec!["identity_insert".to_string()], std::slice::from_ref(value))
        }
        _ => {
            let mut names = Vec::new();
            let mut i = 0;
            loop {
                let w = ws.get(i).filter(|w| w.kind == Tok::Keyword || w.kind == Tok::Ident)?;
                names.push(w.text.to_ascii_lowercase());
                i += 1;
                if ws.get(i).is_some_and(|w| w.kind == Tok::Comma) {
                    i += 1;
                } else {
                    break;
                }
            }
            (names, &ws[i..])
        }
    };
    let on_off = match value {
        [v] if v.is("ON") => Some(0),
        [v] if v.is("OFF") => Some(1),
        _ => None,
    };
    if names.len() > 1 && on_off.is_none() {
        return None;
    }
    let one_value = match value {
        [v] => matches!(v.kind, Tok::Number | Tok::Str | Tok::Ident | Tok::Keyword | Tok::Variable),
        [sign, v] => sign.kind == Tok::Op && sign.text == "-" && v.kind == Tok::Number,
        _ => false,
    };
    if !one_value {
        return None;
    }
    let written: String = value.iter().map(|w| w.text).collect();
    names
        .into_iter()
        .map(|name| {
            let acts = option(&name)?;
            let risk = acts[on_off.unwrap_or(2)].risk();
            Some((name, written.clone(), risk))
        })
        .collect()
}

/// Whether the app may run `sql` again or count its rows: one query that calls only built-ins
/// whose values do not change from one run to the next, with no variable.
pub fn repeatable(sql: &str) -> Result<(), NotRepeatable> {
    let stmts = statements(sql).map_err(|_| NotRepeatable::Unreadable)?;
    let [ws] = stmts.as_slice() else { return Err(NotRepeatable::NotOne) };
    if !is_query(ws) {
        return Err(NotRepeatable::NotSelect);
    }
    let risk = statement(ws);
    if risk.class != Class::Read || risk.danger.is_some() || risk.writes {
        return Err(NotRepeatable::Writes);
    }
    if risk.unchecked_call.is_some() {
        return Err(NotRepeatable::UserFunction);
    }
    if let Some(w) = ws.iter().find(|w| w.kind == Tok::Variable || w.is("CURRENT_TIMESTAMP") || w.is("TABLESAMPLE")) {
        return Err(NotRepeatable::Volatile(w.text.to_string()));
    }
    if let Some(c) = calls(ws).into_iter().find(|c| VOLATILE.contains(&c.name.as_str())) {
        return Err(NotRepeatable::Volatile(c.written.to_string()));
    }
    Ok(())
}

/// The form of `sql` when it is exactly one statement the server reads, as far as
/// [`super::Classifier::tx_step`] needs it: a query (`SELECT`, or a `WITH` whose statement is
/// one), one that calls a built-in whose value is of the moment ([`VOLATILE`]: it runs inside
/// the transaction), or anything else; `None` for several statements, none, a text the server
/// cannot read, one cut by a `GO` line and one over [`super::MAX_BYTES`].
pub(super) fn form(sql: &str) -> Option<Form> {
    let stmts = statements(sql).ok()?;
    let [ws] = stmts.as_slice() else { return None };
    if calls(ws).iter().any(|c| VOLATILE.contains(&c.name.as_str())) {
        return Some(Form::Opens);
    }
    Some(if is_query(ws) { Form::Query } else { Form::Other })
}

/// Whether the query `sql` sorts its rows at the top (an `ORDER BY` outside its parentheses).
pub fn ordered(sql: &str) -> bool {
    let Ok(stmts) = statements(sql) else { return false };
    let [ws] = stmts.as_slice() else { return false };
    ws.windows(2).any(|p| p[0].depth == 0 && p[0].is("ORDER") && p[1].is("BY"))
}

/// The query that counts the rows of `sql`, when it may run again ([`repeatable`]) and may
/// stand in a `FROM`: not a `WITH`, which T-SQL does not take in parentheses, nor a query with
/// `OPTION` or `FOR` (`XML`, `JSON`, `BROWSE`) at its top. An `ORDER BY` at its top is left
/// out (T-SQL takes none in a `FROM` but with `TOP` or `OFFSET`, and the order counts nothing);
/// with `TOP` or `OFFSET` it is kept, as it chooses the rows.
pub fn count_query(sql: &str) -> Result<String, NotRepeatable> {
    repeatable(sql)?;
    let toks: Vec<Token> = lex(sql).into_iter().filter(|t| !t.is_trivia() && t.kind != Tok::Semi).collect();
    let mut depth = 0usize;
    let mut top = Vec::new();
    for t in &toks {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            _ if depth == 0 && t.is_word() => top.push(*t),
            _ => {}
        }
    }
    let is = |t: &Token, w: &str| t.text(sql).eq_ignore_ascii_case(w);
    if top.first().is_some_and(|t| is(t, "WITH")) || top.iter().any(|t| is(t, "OPTION") || is(t, "FOR")) {
        return Err(NotRepeatable::NotSelect);
    }
    let chooses = top.iter().any(|t| is(t, "TOP") || is(t, "OFFSET"));
    let order = top.windows(2).find(|p| is(&p[0], "ORDER") && is(&p[1], "BY")).map(|p| p[0].start);
    let end = match order {
        Some(at) if !chooses => toks.iter().rev().find(|t| t.end <= at).map_or(0, |t| t.end),
        _ => toks.last().map_or(0, |t| t.end),
    };
    let start = toks.first().map_or(0, |t| t.start);
    let text = format!("SELECT COUNT_BIG(*) FROM (\n{}\n) AS datarig_count", &sql[start..end]);
    repeatable(&text)?;
    Ok(text)
}

/// Whether `sql` may be a statement a SQL Server session starts with: one `SET` of one or more
/// of [`STARTUP_OPTIONS`], or of the transaction isolation level, to one value.
pub fn session_set(sql: &str) -> Result<SessionSet, SetProblem> {
    let stmts = statements(sql).map_err(|_| SetProblem::Unread)?;
    let [ws] = stmts.as_slice() else { return Err(SetProblem::NotOne) };
    let risk = statement(ws);
    judge(&risk)?;
    if matches!(risk.class, Class::Write | Class::Ddl | Class::Maintenance) {
        return Err(SetProblem::Writes);
    }
    let parts = ws.first().filter(|w| w.is("SET")).and_then(|_| set_parts(&ws[1..])).ok_or(SetProblem::NotSet)?;
    let allowed = |name: &str| name == "transaction_isolation_level" || STARTUP_OPTIONS.contains(&name);
    if !parts.iter().all(|(name, _, _)| allowed(name)) {
        return Err(SetProblem::NotSet);
    }
    let settings = parts.into_iter().map(|(name, value, _)| (name, value)).collect();
    Ok(SessionSet { risk, per_transaction: None, settings })
}

#[cfg(test)]
mod tests;
