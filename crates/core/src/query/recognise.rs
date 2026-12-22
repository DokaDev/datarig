//! Filter text read back into a [`Cond`], for the grammar the app models and nothing more.
//!
//! The text is split at its top-level `OR`s, then at its `AND`s (not the one of a `BETWEEN`),
//! then a leading `NOT` and parentheses around a whole part are read; each part left is one
//! comparison of a known column with a literal ([`Cond::Cmp`], `IS [NOT] NULL`, `IS [NOT]
//! DISTINCT FROM` and MySQL's `<=>`, `[NOT] IN`, `[NOT] LIKE … [ESCAPE …]`, PostgreSQL's
//! `ILIKE`, `LOWER(col) LIKE LOWER(…)`, `[NOT] BETWEEN`), or else it is kept as written
//! ([`Cond::Raw`]). A part that is empty, or text the filter bar refuses (an unclosed
//! parenthesis or string, a comment, a `;`), reads as nothing at all: `None`.
//!
//! A comparison whose meaning the model's condition would not keep stays as written too: a bare
//! number against a column that is not known to be a number (MySQL compares it as a number, the
//! model's value would be written back as a string), a NULL in an `IN` list or as a `BETWEEN`
//! bound (SQL's three-valued logic).
//!
//! A bare name the engine may read as a call rather than a column
//! ([`SortRules::bare_call`](crate::engine::SortRules::bare_call)) names no column, so a part
//! comparing it stays as written; quoted, it is the column of that name.
//!
//! A list with its own test of NULL, as [`render`](super::render) writes it in parentheses
//! (`(c IN (…) OR c IS NULL)`, `(c NOT IN (…) AND c IS NOT NULL)`), reads as the one
//! [`Cond::In`] it is, NULL among its values.
//!
//! What [`render`](super::render) writes reads back as the same condition, with these
//! exceptions: a number written as a string (for a column that is not a number) reads as text;
//! on MySQL a case-insensitive pattern of a `_ci` column reads as the server's case, and `NOT`
//! of a NULL-safe equality as a NULL-safe inequality.
//!
//! A MySQL `TIMESTAMP`'s instant as [`render`](super::render) writes it,
//! `CONVERT_TZ('<UTC date and time>', '+00:00', @@session.time_zone)`, reads as that value with
//! the offset `+00:00` (the instant of a value with another offset), and only when it is compared
//! with a column known to be a `TIMESTAMP`, in exactly that form; any other `CONVERT_TZ` stays as
//! written.

use std::cell::Cell;

use super::check::lexical;
use super::{CaseMode, CmpOp, ColName, Cond, Target, Value, filter_sql};
use crate::engine::{FilterSyntax, NameMatch, NullSafe, SortRules};
use crate::export::{negative_zero, sql_number};
use crate::sql::dialect::Dialect;
use crate::sql::lexer::{Tok, Token, lex_in};

/// What `text` (filter text on the table `target` describes) says, as far as the app models it;
/// `None` when it cannot be read (see the module docs), and on an engine without filter rules.
pub fn recognise(text: &str, target: &Target) -> Option<Cond> {
    let d = target.dialect;
    let syntax = filter_sql(d).ok()?.syntax();
    lexical(text, d).ok()?;
    let toks: Vec<Token> = lex_in(text, d).into_iter().filter(|t| !t.is_trivia()).collect();
    let cols = target.names();
    let sort = d.engine().spec().sort;
    Reader { src: text, d, syntax, sort, cols: &cols, target, depth: Cell::new(0) }.or(&toks)
}

/// How many `OR` levels and `NOT`s deep a text is read at most.
const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    src: &'a str,
    d: Dialect,
    /// What the engine's filter text means.
    syntax: &'static FilterSyntax,
    /// Which bare names the engine may read as a call.
    sort: &'static dyn SortRules,
    cols: &'a [ColName],
    target: &'a Target,
    depth: Cell<usize>,
}

impl Reader<'_> {
    fn text(&self, t: &Token) -> &str {
        t.text(self.src)
    }

    fn word(&self, t: Option<&Token>, w: &str) -> bool {
        is_word(self.src, t, w)
    }

    fn or(&self, toks: &[Token]) -> Option<Cond> {
        self.nested(|| self.or_level(toks))
    }

    fn not(&self, toks: &[Token]) -> Option<Cond> {
        self.nested(|| self.not_level(toks))
    }

    /// `read` one level deeper; `None` beyond [`MAX_DEPTH`] levels, so a deeply nested text
    /// is not read rather than overflowing the stack.
    fn nested(&self, read: impl FnOnce() -> Option<Cond>) -> Option<Cond> {
        let depth = self.depth.get();
        if depth >= MAX_DEPTH {
            return None;
        }
        self.depth.set(depth + 1);
        let cond = read();
        self.depth.set(depth);
        cond
    }

    fn or_level(&self, toks: &[Token]) -> Option<Cond> {
        let parts = self.split(toks, "OR");
        if parts.len() == 1 {
            return self.and(toks);
        }
        Some(Cond::Any(parts.into_iter().map(|p| self.and(p)).collect::<Option<_>>()?))
    }

    fn and(&self, toks: &[Token]) -> Option<Cond> {
        if self.holds_unmodelled(toks) {
            let (first, last) = (toks.first()?, toks.last()?);
            return Some(Cond::Raw(self.src[first.start..last.end].to_string()));
        }
        let parts = self.split(toks, "AND");
        if parts.len() == 1 {
            return self.not(toks);
        }
        Some(Cond::All(parts.into_iter().map(|p| self.not(p)).collect::<Option<_>>()?))
    }

    /// The tokens of `toks` that stand at its own level ([`level`]).
    fn level<'t>(&self, toks: &'t [Token]) -> impl Iterator<Item = (usize, &'t Token)> {
        level(self.src, toks)
    }

    /// `toks` cut at each `word` of its own level ([`split`]).
    fn split<'t>(&self, toks: &'t [Token], word: &str) -> Vec<&'t [Token]> {
        split(self.src, toks, word)
    }

    /// Whether an operator this reader does not model stands at the level of `toks`, where the
    /// engine has them ([`FilterSyntax::loose_ops`]): `XOR`, `&` (`&&` is `AND`, `&` bitwise)
    /// or `|` (`||` is `OR` unless the session concatenates with it, which is not known here;
    /// `|` bitwise). Their precedence differs from that of `AND` and `NOT`, so such a level is
    /// kept whole.
    fn holds_unmodelled(&self, toks: &[Token]) -> bool {
        self.syntax.loose_ops
            && self
                .level(toks)
                .any(|(_, t)| self.word(Some(t), "XOR") || (t.kind == Tok::Op && matches!(self.text(t), "&" | "|")))
    }

    fn not_level(&self, toks: &[Token]) -> Option<Cond> {
        if !self.word(toks.first(), "NOT") {
            return self.primary(toks);
        }
        let rest = &toks[1..];
        // MySQL's NULL-safe inequality: `NOT (col <=> value)`.
        if let Some(inner) = self.group(rest)
            && let Some(Cond::NotDistinct { col, value, negated: false }) = self.predicate(inner)
            && self.spaceship()
        {
            return Some(Cond::NotDistinct { col, value, negated: true });
        }
        // MySQL under HIGH_NOT_PRECEDENCE reads `NOT a BETWEEN …` as `(NOT a) BETWEEN …`; the
        // session's mode is not known here, so only a `NOT` over one parenthesised group is read.
        if self.syntax.not_caution && self.group(rest).is_none() {
            let (first, last) = (toks.first()?, toks.last()?);
            return Some(Cond::Raw(self.src[first.start..last.end].to_string()));
        }
        Some(Cond::Not(Box::new(self.not(rest)?)))
    }

    fn primary(&self, toks: &[Token]) -> Option<Cond> {
        let (first, last) = (toks.first()?, toks.last()?);
        if let Some(inner) = self.group(toks) {
            return self.or(inner).map(null_aware).map(|c| self.or_null(c));
        }
        Some(self.predicate(toks).unwrap_or_else(|| Cond::Raw(self.src[first.start..last.end].to_string())))
    }

    /// What is inside the parentheses, when one pair encloses the whole of `toks` ([`group`]).
    fn group<'t>(&self, toks: &'t [Token]) -> Option<&'t [Token]> {
        group(toks)
    }

    /// Whether the engine writes a NULL-safe equality `a <=> v` ([`NullSafe::Spaceship`]).
    fn spaceship(&self) -> bool {
        match self.syntax.null_safe {
            NullSafe::Spaceship => true,
            NullSafe::DistinctFrom | NullSafe::OrNull => false,
        }
    }

    /// SQL Server's NULL-safe inequality, `(col <> value OR col IS NULL)` ([`NullSafe::OrNull`]),
    /// as the condition it writes so; any other condition as it is.
    fn or_null(&self, c: Cond) -> Cond {
        if self.syntax.null_safe != NullSafe::OrNull {
            return c;
        }
        let Cond::Any(parts) = &c else { return c };
        match parts.as_slice() {
            [Cond::Cmp { col, op: CmpOp::Ne, value }, Cond::IsNull { col: other, negated: false }]
                if col == other && *value != Value::Null =>
            {
                Cond::NotDistinct { col: col.clone(), value: value.clone(), negated: true }
            }
            _ => c,
        }
    }

    /// The column `t` names, as the catalog has it: a quoted name exactly, a bare one as the
    /// server folds it (MySQL: column names compare without case, the first that matches), and
    /// none for a bare name the server may read as a call ([`SortRules::bare_call`]).
    fn column(&self, t: &Token) -> Option<ColName> {
        let text = self.text(t);
        let name = match t.kind {
            Tok::QuotedIdent => self.d.unquote(text)?,
            // A bare TRUE, FALSE, NULL or UNKNOWN is a constant, whatever the table's columns.
            Tok::Ident | Tok::Keyword
                if ["true", "false", "null", "unknown"].iter().any(|k| text.eq_ignore_ascii_case(k)) =>
            {
                return None;
            }
            Tok::Ident | Tok::Keyword if self.sort.bare_call(text) => return None,
            Tok::Ident | Tok::Keyword => self.d.fold(text),
            _ => return None,
        };
        match self.target.names {
            NameMatch::Exact => self.cols.iter().find(|c| **c == name).cloned(),
            NameMatch::AnyCase => self.cols.iter().find(|c| c.eq_ignore_ascii_case(&name)).cloned(),
        }
    }

    /// The operator made of the adjacent operator characters from `at`, and the index after it.
    fn operator(&self, toks: &[Token], at: usize) -> (String, usize) {
        let mut op = String::new();
        let mut i = at;
        while let Some(t) = toks.get(i).filter(|t| t.kind == Tok::Op && (i == at || toks[i - 1].end == t.start)) {
            op.push_str(self.text(t));
            i += 1;
        }
        (op, i)
    }

    /// A literal compared with column `col` starting at `at`, and the index after it: as
    /// [`value`](Self::value), and on a column known to be a MySQL `TIMESTAMP`
    /// ([`ColumnFacts::zoned`](super::ColumnFacts::zoned)) also an instant exactly as `render`
    /// writes it, `CONVERT_TZ('<UTC date and time>', '+00:00', @@session.time_zone)`, read as
    /// the value with the offset `+00:00`. Anywhere else such a call stays as written: `render`
    /// would write that value back as a string, not as the call.
    fn value_for(&self, col: &str, toks: &[Token], at: usize) -> Option<(Value, usize)> {
        let zoned = self.syntax.zoned_instants && self.target.column(col).is_some_and(|f| f.zoned);
        if !self.word(toks.get(at), "CONVERT_TZ") {
            let (v, end) = self.value(toks, at)?;
            // `'…'::text`, as `render` writes a value for such a column (and only there: on
            // another it is an expression, which stays as typed).
            let facts = self.target.column(col).filter(|f| f.name_collated && f.deterministic == Some(true));
            let text = facts.is_some() && matches!(v, Value::Text(_));
            return Some((v, if text { self.cast_to(toks, end, "text").unwrap_or(end) } else { end }));
        }
        zoned.then_some(())?;
        toks.get(at + 1).filter(|t| t.kind == Tok::LParen)?;
        let (Value::Text(when), comma) = self.value(toks, at + 2)? else { return None };
        toks.get(comma).filter(|t| t.kind == Tok::Comma)?;
        toks.get(comma + 1).filter(|t| t.kind == Tok::Str && self.text(t) == "'+00:00'")?;
        toks.get(comma + 2).filter(|t| t.kind == Tok::Comma)?;
        toks.get(comma + 3).filter(|t| t.kind == Tok::Variable && self.text(t) == "@@session.time_zone")?;
        toks.get(comma + 4).filter(|t| t.kind == Tok::RParen)?;
        // Only a date and time that is itself an instant the column holds, in UTC.
        let v = format!("{when}+00:00");
        (super::render::instant(&v) == Some(Some(when))).then_some(())?;
        Some((Value::Text(v), comma + 5))
    }

    /// A literal starting at `at`, and the index after it.
    fn value(&self, toks: &[Token], at: usize) -> Option<(Value, usize)> {
        let t = toks.get(at)?;
        let text = self.text(t);
        if t.is_word() {
            let v = match text.to_ascii_uppercase().as_str() {
                "NULL" => Value::Null,
                "TRUE" => Value::Bool(true),
                "FALSE" => Value::Bool(false),
                // MySQL text written as its UTF-8 bytes: `_utf8mb4 X'…'`.
                "_UTF8MB4" if self.syntax.hex_strings => {
                    let bytes = self.hex_string(toks.get(at + 1)?)?;
                    return Some((Value::Text(String::from_utf8(bytes).ok()?), at + 2));
                }
                _ => return None,
            };
            return Some((v, at + 1));
        }
        match t.kind {
            Tok::Number => Some((Value::Number(text.to_string()), at + 1)),
            Tok::Op if text == "-" || text == "+" => {
                let n = toks.get(at + 1).filter(|n| n.kind == Tok::Number && n.start == t.end)?;
                let sign = if text == "-" { "-" } else { "" };
                Some((Value::Number(format!("{sign}{}", self.text(n))), at + 2))
            }
            Tok::Str if self.syntax.hex_strings && self.hex_string(t).is_some() => {
                Some((Value::Bytes(self.hex_string(t)?), at + 1))
            }
            // A plain or national PostgreSQL string with a backslash reads as written or as an
            // escape depending on the session's standard_conforming_strings, which is not known
            // here: only `E'…'` reads it the same either way.
            Tok::Str if self.syntax.pg_strings && !text.starts_with(['E', 'e']) && text.contains('\\') => None,
            // A string is read only when its escapes are `\\` and `\'`: other escapes (octal,
            // hexadecimal and Unicode bytes, control characters, MySQL `\0` `\Z`) are not
            // decoded here exactly as the server decodes them.
            Tok::Str if !self.escapes_read_exactly(text) => None,
            Tok::Str => {
                let s = self.d.unquote_literal(text)?;
                // PostgreSQL bytes: `'\x…'::bytea`, the type with its schema or without.
                if self.syntax.pg_strings
                    && let Some(end) = self.cast_to(toks, at + 1, "bytea")
                {
                    let bytes = s.strip_prefix("\\x").and_then(unhex)?;
                    return Some((Value::Bytes(bytes), end));
                }
                Some((Value::Text(s), at + 1))
            }
            _ => None,
        }
    }

    /// The index after `::ty` or `::pg_catalog.ty` at `at`, when that is what is there.
    fn cast_to(&self, toks: &[Token], at: usize, ty: &str) -> Option<usize> {
        let (cast, next) = self.operator(toks, at);
        let qualified =
            self.word(toks.get(next), "pg_catalog") && toks.get(next + 1).is_some_and(|t| self.text(t) == ".");
        let name = if qualified { next + 2 } else { next };
        (cast == "::" && self.word(toks.get(name), ty)).then_some(name + 1)
    }

    /// Whether the backslash escapes of string token `text` are only `\\` and `\'` (MySQL
    /// under NO_BACKSLASH_ESCAPES has none: [`Dialect::raw_strings`]).
    fn escapes_read_exactly(&self, text: &str) -> bool {
        self.d.raw_strings() || plain_escapes(text)
    }

    /// The bytes of a MySQL hexadecimal string, `X'…'`.
    fn hex_string(&self, t: &Token) -> Option<Vec<u8>> {
        let text = self.text(t);
        let body = text.strip_prefix(['x', 'X'])?.strip_prefix('\'')?.strip_suffix('\'')?;
        (t.kind == Tok::Str).then_some(())?;
        unhex(body)
    }

    /// One comparison, when the model's condition keeps its meaning (see the module docs).
    fn predicate(&self, toks: &[Token]) -> Option<Cond> {
        let c = self.comparison(toks)?;
        // A number spelling the renderer would not write back as a bare number (MySQL `0x1F`,
        // `-0`) would come back as a string: such a comparison stays as typed.
        if values(&c).any(|v| matches!(v, Value::Number(n) if !sql_number(n) || negative_zero(n))) {
            return None;
        }
        let number = |v: &Value| matches!(v, Value::Number(_));
        let doubles = self.syntax.numbers_as_doubles;
        let numeric = |col: &str| self.target.column(col).is_some_and(|f| super::render::bare_numbers(doubles, f.kind));
        let keeps = match &c {
            Cond::Cmp { col, value, .. } | Cond::NotDistinct { col, value, .. } => !number(value) || numeric(col),
            Cond::In { col, values, .. } => !values.iter().any(number) || numeric(col),
            Cond::Between { col, lo, hi, .. } => {
                !matches!(lo, Value::Null)
                    && !matches!(hi, Value::Null)
                    && (!(number(lo) || number(hi)) || numeric(col))
            }
            _ => true,
        };
        keeps.then_some(c)
    }

    fn comparison(&self, toks: &[Token]) -> Option<Cond> {
        // `LOWER(col) [NOT] LIKE LOWER('…') [ESCAPE '…']`: a case-insensitive pattern.
        if self.word(toks.first(), "LOWER")
            && toks.get(1).is_some_and(|t| t.kind == Tok::LParen)
            && toks.get(3).is_some_and(|t| t.kind == Tok::RParen)
        {
            let col = self.column(toks.get(2)?)?;
            let mut i = 4;
            let negated = self.word(toks.get(i), "NOT");
            i += usize::from(negated);
            if !self.word(toks.get(i), "LIKE")
                || !self.word(toks.get(i + 1), "LOWER")
                || toks.get(i + 2).is_none_or(|t| t.kind != Tok::LParen)
            {
                return None;
            }
            let (raw, close) = self.like_string(toks, i + 3)?;
            toks.get(close).filter(|t| t.kind == Tok::RParen)?;
            let pattern = self.pattern(toks, raw, close + 1)?;
            return Some(Cond::Like { col, pattern, negated, case: CaseMode::Insensitive });
        }
        let col = self.column(toks.first()?)?;
        let mut i = 1;
        let done = |i: usize| i == toks.len();
        if self.word(toks.get(i), "IS") {
            i += 1;
            let negated = self.word(toks.get(i), "NOT");
            i += usize::from(negated);
            if self.word(toks.get(i), "NULL") && done(i + 1) {
                return Some(Cond::IsNull { col, negated });
            }
            if self.word(toks.get(i), "DISTINCT") && self.word(toks.get(i + 1), "FROM") {
                let (value, end) = self.value_for(&col, toks, i + 2)?;
                // `IS NOT DISTINCT FROM` is the NULL-safe equality.
                return done(end).then_some(Cond::NotDistinct { col, value, negated: !negated });
            }
            return None;
        }
        let negated = self.word(toks.get(i), "NOT");
        i += usize::from(negated);
        if self.word(toks.get(i), "IN") {
            let list = self.group(&toks[i + 1..])?;
            let mut values = Vec::new();
            let mut j = 0;
            while j < list.len() {
                let (v, end) = self.value_for(&col, list, j)?;
                values.push(v);
                match list.get(end) {
                    None => j = end,
                    Some(c) if c.kind == Tok::Comma && end + 1 < list.len() => j = end + 1,
                    Some(_) => return None,
                }
            }
            // A NULL in a typed list makes `NOT IN` never true and `IN` never match NULL rows;
            // the model's list treats NULL as `IS NULL`, so such a text stays as typed.
            let has_null = values.contains(&Value::Null);
            return (!values.is_empty() && !has_null).then_some(Cond::In { col, values, negated });
        }
        let like = self.word(toks.get(i), "LIKE");
        let ilike = self.syntax.ilike && self.word(toks.get(i), "ILIKE");
        if like || ilike {
            let (raw, next) = self.like_string(toks, i + 1)?;
            let pattern = self.pattern(toks, raw, next)?;
            let case = if ilike { CaseMode::Insensitive } else { CaseMode::Server };
            return Some(Cond::Like { col, pattern, negated, case });
        }
        if self.word(toks.get(i), "BETWEEN") {
            let (lo, end) = self.value_for(&col, toks, i + 1)?;
            if !self.word(toks.get(end), "AND") {
                return None;
            }
            let (hi, end) = self.value_for(&col, toks, end + 1)?;
            return done(end).then_some(Cond::Between { col, lo, hi, negated });
        }
        if negated {
            return None;
        }
        let (op, at) = self.operator(toks, i);
        // A sign glued to the operator belongs to the number (`a=-1`).
        let (op, at) = match op.strip_suffix(['-', '+']) {
            Some(rest) if CmpOp::from_sql(rest).is_some() || rest == "<=>" => (rest.to_string(), at - 1),
            _ => (op, at),
        };
        let (value, end) = self.value_for(&col, toks, at)?;
        if !done(end) {
            return None;
        }
        if op == "<=>" && self.spaceship() {
            return Some(Cond::NotDistinct { col, value, negated: false });
        }
        let op = CmpOp::from_sql(&op)?;
        (value != Value::Null).then_some(Cond::Cmp { col, op, value })
    }

    /// The string of a `LIKE` at `at` (any literal that holds text), and the index after it.
    fn like_string(&self, toks: &[Token], at: usize) -> Option<(String, usize)> {
        match self.value(toks, at)? {
            (Value::Text(s), next) => Some((s, next)),
            _ => None,
        }
    }

    /// Pattern `raw` of a `LIKE` whose `ESCAPE` clause, if any, starts at `escape` and ends the
    /// text, as a pattern escaped with `!`.
    fn pattern(&self, toks: &[Token], raw: String, escape: usize) -> Option<String> {
        if escape == toks.len() {
            // Without an ESCAPE clause the backslash escapes, except on MySQL under
            // NO_BACKSLASH_ESCAPES, where nothing does: no model form for that.
            if self.d.raw_strings() {
                return None;
            }
            return Some(rebang(&raw));
        }
        let e = toks.get(escape + 1).filter(|t| t.kind == Tok::Str)?;
        let bang = self.word(toks.get(escape), "ESCAPE") && escape + 2 == toks.len();
        if !bang || self.d.unquote_literal(self.text(e))? != "!" {
            return None;
        }
        match self.syntax.bracket_sets {
            // A set of characters is kept as written; an escaped `[` is the app's plain one.
            true if holds_set(&raw) => None,
            true => Some(raw.replace("![", "[")),
            false => Some(raw),
        }
    }
}

/// Whether pattern `p` (escaped with `!`) holds a `[` that is not escaped: a set of characters
/// where [`FilterSyntax::bracket_sets`] says so (where the app's patterns escape every `[`).
fn holds_set(p: &str) -> bool {
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        match c {
            '!' => {
                chars.next();
            }
            '[' => return true,
            _ => {}
        }
    }
    false
}

/// Whether `t` (of text `src`) is the word `w`, in any case.
pub(super) fn is_word(src: &str, t: Option<&Token>, w: &str) -> bool {
    t.is_some_and(|t| t.is_word() && t.text(src).eq_ignore_ascii_case(w))
}

/// The tokens of `toks` (of text `src`, without trivia) that stand at its own level: outside
/// parentheses, square brackets and `CASE … END`, with their index.
pub(super) fn level<'t>(src: &str, toks: &'t [Token]) -> impl Iterator<Item = (usize, &'t Token)> {
    let (mut depth, mut cases) = (0usize, 0usize);
    toks.iter().enumerate().filter(move |(_, t)| {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => depth = depth.saturating_sub(1),
            Tok::Op if t.text(src) == "[" => depth += 1,
            Tok::Op if t.text(src) == "]" => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            _ if is_word(src, Some(t), "CASE") => cases += 1,
            _ if is_word(src, Some(t), "END") => cases = cases.saturating_sub(1),
            _ => return cases == 0,
        }
        false
    })
}

/// `toks` (of text `src`) cut at each `word` of its own level ([`level`]); for `AND`, not the
/// one of a `BETWEEN`.
pub(super) fn split<'t>(src: &str, toks: &'t [Token], word: &str) -> Vec<&'t [Token]> {
    let mut parts = Vec::new();
    let (mut start, mut between) = (0, false);
    for (i, t) in level(src, toks) {
        if is_word(src, Some(t), "BETWEEN") {
            between = true;
        } else if is_word(src, Some(t), word) {
            if word == "AND" && between {
                between = false;
            } else {
                parts.push(&toks[start..i]);
                start = i + 1;
            }
        }
    }
    parts.push(&toks[start..]);
    parts
}

/// What is inside the parentheses, when one pair encloses the whole of `toks`.
pub(super) fn group(toks: &[Token]) -> Option<&[Token]> {
    let (first, last) = (toks.first()?, toks.last()?);
    if toks.len() < 2 || first.kind != Tok::LParen || last.kind != Tok::RParen {
        return None;
    }
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate() {
        match t.kind {
            Tok::LParen => depth += 1,
            Tok::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 && i + 1 < toks.len() {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(&toks[1..toks.len() - 1])
}

/// The lists [`render`](super::render) writes with their test of NULL, read inside their
/// parentheses, as the one condition they are: `(c IN (…) OR c IS NULL)` is [`Cond::In`] with
/// NULL among its values, `(c NOT IN (…) AND c IS NOT NULL)` the same negated. The list that
/// keeps the rows whose value is NULL, `(c NOT IN (…) OR c IS NULL)`, stays the [`Cond::Any`] it
/// is written as (see [`Cond::column_condition`]). Anything else is `c` as it is.
fn null_aware(c: Cond) -> Cond {
    let (Cond::Any(parts) | Cond::All(parts)) = &c else { return c };
    let any = matches!(c, Cond::Any(_));
    match parts.as_slice() {
        [Cond::In { col, values, negated }, Cond::IsNull { col: other, negated: not_null }]
            if col == other && *negated != any && *not_null != any =>
        {
            let mut values = values.clone();
            values.push(Value::Null);
            Cond::In { col: col.clone(), values, negated: *negated }
        }
        _ => c,
    }
}

/// The literal values of a single comparison.
fn values(c: &Cond) -> Box<dyn Iterator<Item = &Value> + '_> {
    match c {
        Cond::Cmp { value, .. } | Cond::NotDistinct { value, .. } => Box::new(std::iter::once(value)),
        Cond::In { values, .. } => Box::new(values.iter()),
        Cond::Between { lo, hi, .. } => Box::new([lo, hi].into_iter()),
        _ => Box::new(std::iter::empty()),
    }
}

/// Whether every backslash escape of a PostgreSQL string token is `\\` or `\'`.
fn plain_escapes(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && !matches!(chars.next(), Some('\\' | '\'')) {
            return false;
        }
    }
    true
}

/// A pattern escaped with a backslash (the default escape) written with `!` instead.
fn rebang(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    let mut chars = p.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                out.push('!');
                out.extend(chars.next());
            }
            '!' => out.push_str("!!"),
            c => out.push(c),
        }
    }
    out
}

/// Hexadecimal digits as bytes; `None` unless they are pairs of hexadecimal digits.
fn unhex(h: &str) -> Option<Vec<u8>> {
    if !h.len().is_multiple_of(2) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..h.len()).step_by(2).map(|i| u8::from_str_radix(&h[i..i + 2], 16).ok()).collect()
}
