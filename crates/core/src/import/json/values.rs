//! What a value of a JSON file becomes in a column ([`put`]): the text a delimited file would have for
//! it, which goes through the same checks, or one of the few things such a file cannot say.

use super::super::values::{Unfit, boolean, instant};
use super::{Kind, Member, Object, unescaped};
use crate::driver::{ArrayElement, ValueKind};
use crate::edit::{self, Invalid, Scalar, TableColumn};
use crate::export::stream::compact_json;
use crate::sql::dialect::Dialect;
use crate::sql::plan::json::{parse_any, skip_ws};
use std::borrow::Cow;

/// What a row has for a column.
pub(in crate::import) enum Put<'a> {
    /// Nothing: the object lacks the key.
    Default,
    Null,
    /// A text, for the checks to judge.
    Text(Cow<'a, str>),
    /// A number for a column that keeps it as one, whatever else is in it.
    Number(&'a str),
    /// An array as PostgreSQL writes it, for the server to judge.
    Items {
        text: String,
        of: ArrayElement,
    },
}

/// What `m` of `o` is for column `c`. `json`: the column holds JSON; `flag`: `true` and `false` are 1 and 0
/// in it; `enums`: it holds arrays of an enum.
pub(in crate::import) fn put<'a>(
    d: Dialect,
    c: &TableColumn,
    (json, flag, enums): (bool, bool, bool),
    o: &'a Object,
    m: &Member,
) -> Result<Put<'a>, Unfit> {
    let raw = o.raw(m);
    let text = |t: &'a str| Ok(Put::Text(t.into()));
    match (m.kind, c.kind) {
        (Kind::Null, _) => Ok(Put::Null),
        _ if json => text(raw),
        (Kind::Array, ValueKind::Array(of)) => items(raw, of, c.column.checked_type()),
        // Only labels, which are texts. A string in an array of another type of the database's own may be read as
        // something else there, such as the JSON it holds by a domain over `jsonb`.
        (Kind::Array, _) if enums => items(raw, ArrayElement::Text, LABELS),
        (Kind::Array | Kind::Object, _) => Err(Unfit::Nested),
        // As a number `101` is not the bits `101`.
        (Kind::Number, ValueKind::Bit) => Err(Unfit::BitsAsNumber),
        (Kind::Bool, _) if flag => text(if raw == "true" { "1" } else { "0" }),
        _ if edit::as_number(d, c, scalar(m.kind), &o.text(m)).map_err(Unfit::Invalid)? => Ok(Put::Number(raw)),
        (Kind::Number, ValueKind::Integer) => Ok(Put::Text(whole(raw))),
        (Kind::Number, ValueKind::Decimal) if raw.contains(['e', 'E']) => {
            Ok(Put::Text(plain(raw).map_or(raw.into(), Cow::Owned)))
        }
        _ => Ok(Put::Text(o.text(m))),
    }
}

/// The type of an array of an enum, for [`items`]: its name says nothing.
const LABELS: &str = "";

fn scalar(kind: Kind) -> Scalar {
    match kind {
        Kind::Number => Scalar::Number,
        Kind::Bool => Scalar::Bool,
        _ => Scalar::Text,
    }
}

/// Whether the JSON string `text` is an object or an array itself: a file that wraps its JSON twice.
pub(in crate::import) fn wrapped(text: &str) -> bool {
    text.trim_start().starts_with(['{', '[']) && parse_any(text).is_ok()
}

/// The array `raw` as PostgreSQL writes one of type `ty`, `{1,NULL,{…}}`. What is not one there, such as
/// parts of other lengths, is for the server to refuse.
fn items(raw: &str, of: ArrayElement, ty: &str) -> Result<Put<'static>, Unfit> {
    let b = raw.as_bytes();
    let integers = ["smallint", "integer", "bigint", "oid", "int"].iter().any(|t| ty.starts_with(t));
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    // The reader checked that it is JSON: each step finds what it looks for.
    while i < b.len() {
        i = skip_ws(b, i);
        let from = i;
        match b.get(i) {
            None => break,
            Some(b'[') => {
                // An array in one of JSON values is one of them, or a second dimension: no one can tell.
                if of == ArrayElement::Json && out.starts_with('{') {
                    return Err(Unfit::Element);
                }
                out.push('{');
                i += 1;
            }
            Some(b']') => {
                out.push('}');
                i += 1;
            }
            Some(b',') => {
                out.push(',');
                i += 1;
            }
            Some(b'{') if of != ArrayElement::Json => return Err(Unfit::Element),
            Some(_) => {
                i = element_end(b, i);
                let element = &raw[from..i];
                // A label is a text, and a number is no bits.
                if (ty == LABELS || ty.starts_with("bit")) && !matches!(b[from], b'"' | b'n') {
                    return Err(Unfit::Element);
                }
                let said: Cow<str> = match b[from] {
                    b'n' => {
                        out.push_str("NULL");
                        continue;
                    }
                    _ if of == ArrayElement::Json => element.into(),
                    b'"' => unescaped(&element[1..element.len() - 1]).map_err(|_| Unfit::NotJson)?,
                    b't' | b'f' => element.into(),
                    _ if of == ArrayElement::Number && integers => whole(element),
                    _ => element.into(),
                };
                let said = match of {
                    ArrayElement::Bool => boolean(&said).map_or(said, |b| b[..1].to_string().into()),
                    ArrayElement::Text if ty.starts_with("time") => instant(&said).map_or(said, Cow::Owned),
                    _ => said,
                };
                // The server would end the connection's message there.
                if said.contains('\0') {
                    return Err(Unfit::Invalid(Invalid::Nul));
                }
                quoted(&said, &mut out);
            }
        }
    }
    Ok(Put::Items { text: out, of })
}

/// The end of the element at `b[i]`: a string, a word, a number, or an object with all that is in it.
fn element_end(b: &[u8], i: usize) -> usize {
    let (mut depth, mut at) = (0, i);
    while at < b.len() {
        match b[at] {
            b'"' => {
                at += 1;
                while at < b.len() && b[at] != b'"' {
                    at += if b[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 0 => depth -= 1,
            b',' | b']' | b' ' | b'\n' | b'\r' | b'\t' if depth == 0 => return at,
            _ => {}
        }
        at += 1;
        if depth == 0 && matches!(b[at - 1], b'"' | b'}') {
            return at;
        }
    }
    b.len()
}

/// An element as the server writes it: in quotes when it is empty, reads as `NULL`, or has a character
/// that means something in an array.
fn quoted(element: &str, out: &mut String) {
    let special = |c: char| matches!(c, '{' | '}' | ',' | '"' | '\\' | ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}');
    if !element.is_empty() && !element.eq_ignore_ascii_case("null") && !element.contains(special) {
        return out.push_str(element);
    }
    out.push('"');
    for c in element.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

/// Whether two arrays of numbers, as PostgreSQL writes them, have the same numbers in the same places.
pub(in crate::import) fn same_numbers(a: &str, b: &str) -> bool {
    let mark = |c: char| matches!(c, '{' | '}' | ',');
    let marks = |s: &str| s.chars().filter(|c| mark(*c)).collect::<String>();
    let same = |(x, y): (&str, &str)| x == y || digits(x).is_some_and(|x| digits(y) == Some(x));
    a == b || marks(a) == marks(b) && a.split(mark).zip(b.split(mark)).all(same)
}

/// Whether two arrays of JSON values, as PostgreSQL writes them, are the same but for blanks: `jsonb` writes
/// its own, and an export as JSON Lines none.
pub(in crate::import) fn same_json(a: &str, b: &str) -> bool {
    // The parts between the marks of the array: a value in quotes without them, and marked as one.
    let bare = |s: &str| {
        let (mut all, mut part, mut inside) = (Vec::new(), String::new(), false);
        let mut chars = s.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' if inside => part.extend(chars.next()),
                '"' if inside => {
                    let mut value = String::from('"');
                    compact_json(&std::mem::take(&mut part), &mut value);
                    all.push(value);
                    inside = false;
                }
                '"' => inside = true,
                '{' | '}' | ',' if !inside => all.extend([std::mem::take(&mut part), c.to_string()]),
                _ => part.push(c),
            }
        }
        all
    };
    a == b || bare(a) == bare(b)
}

/// A number as its sign, its digits from the first to the last that is not zero, and the power of ten of
/// the last one. `None`: not a number JSON has. Zero has no digits, and its sign.
fn digits(n: &str) -> Option<(bool, String, i64)> {
    if crate::sql::plan::json::number(n.as_bytes(), 0) != Some(n.len()) {
        return None;
    }
    let (mantissa, exp) = n.split_once(['e', 'E']).unwrap_or((n, "0"));
    let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
    let (int, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let all = format!("{int}{frac}");
    let short = all.trim_end_matches('0');
    let power =
        exp.parse::<i64>().ok()?.checked_sub(frac.len() as i64)?.checked_add((all.len() - short.len()) as i64)?;
    let short = short.trim_start_matches('0');
    Some((mantissa.starts_with('-'), short.into(), if short.is_empty() { 0 } else { power }))
}

/// The most digits a number is written with that has fewer in the file: more than any type of numbers but
/// PostgreSQL's `numeric` without a precision has.
const MOST_DIGITS: usize = 1000;

/// The number `n` without an exponent, and without zeros at its end: the very same number.
fn plain(n: &str) -> Option<String> {
    let (negative, digits, power) = digits(n)?;
    let sign = if negative && !digits.is_empty() { "-" } else { "" };
    let zeros = usize::try_from(power.unsigned_abs()).ok().filter(|z| *z <= MOST_DIGITS)?;
    Some(match power {
        _ if digits.is_empty() => "0".into(),
        0.. => format!("{sign}{digits}{}", "0".repeat(zeros)),
        _ if zeros < digits.len() => {
            let (int, frac) = digits.split_at(digits.len() - zeros);
            format!("{sign}{int}.{frac}")
        }
        _ => format!("{sign}0.{}{digits}", "0".repeat(zeros - digits.len())),
    })
}

/// The number `n` as a whole one, when it is one: `1.0` and `1e3` are.
fn whole(n: &str) -> Cow<'_, str> {
    match plain(n) {
        Some(p) if !p.contains('.') => p.into(),
        _ => n.into(),
    }
}

#[cfg(test)]
mod tests;
