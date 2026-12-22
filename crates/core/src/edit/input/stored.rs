//! What a server keeps of a value it changes without a word: the value it would store, worked out
//! as it does. Each function answers `None` for a value kept as typed (another spelling of the
//! same number, `1.50` for `1.5`, is the same value), and for one it cannot tell of, which the
//! server is left to judge.

use super::{Invalid, days_in, digits_of, float_form, plain_decimal, plain_float};
use crate::sql::plan::json::{self, Value as Json};
use std::collections::BTreeSet;

/// Decimal number `s` rounded half away from zero to `scale` digits after the point, when it has
/// more.
pub(crate) fn rounded(s: &str, scale: usize) -> Option<String> {
    let (negative, int, frac) = plain_decimal(s)?;
    round_digits(negative, int, frac, scale).map(|(sign, int, frac)| match frac.is_empty() {
        true => format!("{sign}{int}"),
        false => format!("{sign}{int}.{frac}"),
    })
}

/// A decimal number of digits `int` and `frac` rounded half away from zero to a whole count of
/// `10^zeros`, when it is none.
pub(crate) fn rounded_to_tens(negative: bool, int: &str, frac: &str, zeros: usize) -> Option<String> {
    let int = format!("{int:0>zeros$}");
    let (kept, cut) = int.split_at(int.len() - zeros);
    let (sign, int, _) = round_digits(negative, kept, &format!("{cut}{frac}"), 0)?;
    Some(if int == "0" { int } else { format!("{sign}{int}{}", "0".repeat(zeros)) })
}

/// The sign, the digits before the point and the `scale` after it of a number of digits `int` and
/// `frac` rounded half away from zero; `None` when nothing but zeros is cut off.
fn round_digits(negative: bool, int: &str, frac: &str, scale: usize) -> Option<(&'static str, String, String)> {
    let cut = frac.get(scale..).filter(|cut| cut.bytes().any(|b| b != b'0'))?;
    let mut digits: Vec<u8> = int.bytes().chain(frac[..scale].bytes()).collect();
    if cut.as_bytes()[0] >= b'5' {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, b'1');
                break;
            }
            i -= 1;
            if digits[i] != b'9' {
                digits[i] += 1;
                break;
            }
            digits[i] = b'0';
        }
    }
    let text = String::from_utf8(digits).ok()?;
    let (int, frac) = text.split_at(text.len() - scale);
    let int = Some(int.trim_start_matches('0')).filter(|i| !i.is_empty()).unwrap_or("0");
    let zero = int == "0" && frac.bytes().all(|b| b == b'0');
    Some((if negative && !zero { "-" } else { "" }, int.to_string(), frac.to_string()))
}

/// SQL Server's `datetime` of `date` (`YYYY-MM-DD`) and `time` (`HH:MM:SS[.f]`, at most three
/// digits of a second that count): it keeps steps of 1/300 s, which it shows as thousandths ending
/// in 0, 3 or 7. `Err`: past the last day of the year 9999.
pub(crate) fn mssql_datetime(date: &str, time: &str) -> Option<Result<String, ()>> {
    let (seconds, ms) = clock(time)?;
    let kept = match ms % 10 {
        0 | 3 | 7 => return None,
        1 => ms - 1,
        2 | 4 => ms - ms % 10 + 3,
        5 | 6 | 8 => ms - ms % 10 + 7,
        _ => ms + 1,
    };
    Some(at(date, seconds + kept / 1000).map(|t| format!("{t}.{:03}", kept % 1000)).ok_or(()))
}

/// SQL Server's `smalldatetime` of `date` and `time` (as [`mssql_datetime`] has them): it keeps
/// minutes, 29.999 seconds and more being the next one.
pub(crate) fn mssql_smalldatetime(date: &str, time: &str) -> Option<Result<String, ()>> {
    let (seconds, ms) = clock(time)?;
    let past = seconds % 60 * 1000 + ms;
    if past == 0 {
        return None;
    }
    let minute = seconds - seconds % 60 + if past >= 29_999 { 60 } else { 0 };
    Some(at(date, minute).ok_or(()))
}

/// `HH:MM:SS[.f]` as the seconds of the day and the thousandths; `None` with more digits.
fn clock(time: &str) -> Option<(u32, u32)> {
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let frac = frac.trim_end_matches('0');
    let ms = if frac.is_empty() { 0 } else { (frac.len() <= 3).then(|| format!("{frac:0<3}").parse().ok())?? };
    let mut parts = hms.split(':').map(|p| p.parse::<u32>().ok());
    let (h, m, s) = (parts.next()??, parts.next()??, parts.next()??);
    Some((h * 3600 + m * 60 + s, ms))
}

/// `seconds` after the start of `date`, less than two days, as `YYYY-MM-DD HH:MM:SS`; `None` past
/// the year 9999.
fn at(date: &str, seconds: u32) -> Option<String> {
    let mut parts = date.split('-').map(|p| p.parse::<u32>().ok());
    let (mut y, mut m, mut d) = (parts.next()??, parts.next()??, parts.next()??);
    if seconds >= 86_400 {
        d += 1;
        if d > days_in(i64::from(y), m) {
            (m, d) = (m + 1, 1);
        }
        if m > 12 {
            (y, m) = (y + 1, 1);
        }
    }
    let s = seconds % 86_400;
    (y <= 9999).then(|| format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60))
}

/// SQLite's numeric affinity on text `s`: text that reads as a number is kept as a 64-bit whole
/// number, or as a double when it is not one. A double that is a whole number is kept as that one, whose
/// last digits may be others than those written (`6.811786198285142e16` is `68117861982851424`).
pub(crate) fn sqlite_number(s: &str) -> Option<String> {
    if plain_decimal(s).is_some() && s.parse::<i64>().is_ok() {
        return None;
    }
    double(s).or_else(|| sqlite_shown(s).filter(|shown| shown != "0" && digits_of(shown) != digits_of(s)))
}

/// What a result shows of text `s` once SQLite's numeric affinity made a number of it: a 64-bit whole
/// number, also of a double that is one (`1.0`, `1e5`), or a double as the driver writes it. `None`
/// when it stays text. Blanks around a number do not keep it from being one.
pub(crate) fn sqlite_shown(s: &str) -> Option<String> {
    let t = sqlite_trimmed(s);
    float_form(t).ok()?;
    if let Ok(n) = t.parse::<i64>() {
        return Some(n.to_string());
    }
    let f = t.parse::<f64>().ok()?;
    let whole = f as i64;
    let fits = whole as f64 == f && whole > i64::MIN && whole < i64::MAX;
    Some(if fits { whole.to_string() } else { format!("{f:?}") })
}

/// `s` without the blanks SQLite leaves out around a number.
pub(crate) fn sqlite_trimmed(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r'])
}

/// The double nearest to number `s`, as its shortest digits, when they are not those of `s`.
fn double(s: &str) -> Option<String> {
    let number = s.parse::<f64>().ok().filter(|n| n.is_finite())?;
    let shortest = format!("{number:e}");
    (digits_of(s)? != digits_of(&shortest)?).then(|| plain_float(&shortest))
}

/// What a binary JSON column (of type `type_name`) does not keep of `text`: one of two members of
/// one name in an object, and with `doubles` (MySQL, which keeps every number that is not a 64-bit
/// whole one so) the digits of a number a double does not hold. Text that is not JSON is the
/// server's to refuse.
///
/// MySQL's own reading of a number of 16 or 17 digits, or of one with a large exponent, may be off
/// the nearest double in the last digit, also of one it shows itself: that is not said, else a
/// document with such numbers could not be saved at all.
pub(crate) fn json(text: &str, type_name: &str, doubles: bool) -> Result<(), Invalid> {
    let Ok(doc) = json::parse_any(text) else { return Ok(()) };
    for v in &doc.values {
        match v {
            Json::Object(members) if members.len() > 1 => {
                let mut seen = BTreeSet::new();
                if let Some((key, _)) = members.iter().find(|(k, _)| !seen.insert(k)) {
                    return Err(Invalid::KeyTwice { type_name: type_name.to_string(), key: key.clone() });
                }
            }
            Json::Number(_, value) if doubles && value.is_infinite() => {
                return Err(Invalid::OutOfRange { type_name: type_name.to_string() });
            }
            Json::Number(n, _) if doubles => {
                let whole = !n.contains(['.', 'e', 'E']) && (n.parse::<i64>().is_ok() || n.parse::<u64>().is_ok());
                if !whole && double(n).is_some() {
                    // Fifteen digits are the same however the double is read.
                    let about = n.parse::<f64>().map(|v| format!("{v:.14e}")).unwrap_or_default();
                    let (mantissa, exp) = about.split_once('e').unwrap_or((&about, "0"));
                    let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
                    let stored = plain_float(&format!("{mantissa}e{exp}"));
                    return Err(Invalid::JsonNumber { number: n.clone(), stored });
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The numbers of JSON `text` that MySQL may store with another last digit though a double holds
/// them ([`json`] takes them). It reads exactly a 64-bit whole number, and one whose digits, the
/// point left out, are a whole number of no more than 2^53 with a power of ten of no more than 22
/// either way (both are doubles, and so one step rounds). Any other goes through a quick reading
/// that may be off the nearest double. Which are, is not worked out: every one that may be is here.
pub(crate) fn json_unsure(text: &str) -> Vec<String> {
    let Ok(doc) = json::parse_any(text) else { return Vec::new() };
    let exact = |n: &str| {
        if !n.contains(['.', 'e', 'E']) && (n.parse::<i64>().is_ok() || n.parse::<u64>().is_ok()) {
            return true;
        }
        let (mantissa, exp) = n.split_once(['e', 'E']).unwrap_or((n, "0"));
        let mantissa = mantissa.strip_prefix('-').unwrap_or(mantissa);
        let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let digits = format!("{int}{frac}").parse::<u64>().is_ok_and(|d| d <= 1 << f64::MANTISSA_DIGITS);
        let power = exp.parse::<i64>().ok().and_then(|e| e.checked_sub(frac.len() as i64));
        digits && power.is_some_and(|p| p.abs() <= 22)
    };
    let number = |v: &Json| match v {
        Json::Number(n, _) if !exact(n) => Some(n.clone()),
        _ => None,
    };
    doc.values.iter().filter_map(number).collect()
}

/// PostgreSQL's `money` of text `s`, on a server that writes the amount 1234 as `sample`
/// (`$1,234.00`), which says how many digits it keeps after the point and how it writes the point:
/// digits past them round half away from zero.
pub(crate) fn pg_money(sample: &str, s: &str) -> Option<String> {
    // The digits of the sample: 1234, then the zeros after the point.
    let zeros = sample.bytes().filter(u8::is_ascii_digit).count().checked_sub(4)?;
    let last = sample.rfind(|c: char| c.is_ascii_digit())? + 1;
    let digits: String = sample.chars().filter(char::is_ascii_digit).collect();
    if digits != format!("1234{}", "0".repeat(zeros)) {
        return None;
    }
    // The point: what stands right before the zeros. A server without any reads `.` as the point.
    let point = match zeros {
        0 => '.',
        n => sample.get(..last - n)?.chars().next_back().filter(|c| c.is_ascii_punctuation())?,
    };
    let (whole, rest) = s.split_once(point)?;
    let frac = &rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())];
    let int: String = whole.chars().filter(char::is_ascii_digit).collect();
    let negative = s.contains(['-', '(']);
    let (sign, int, frac) = round_digits(negative, &int, frac, zeros)?;
    Some(if frac.is_empty() { format!("{sign}{int}") } else { format!("{sign}{int}{point}{frac}") })
}

#[cfg(test)]
mod tests;
