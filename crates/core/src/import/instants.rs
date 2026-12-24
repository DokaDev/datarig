//! PostgreSQL's values that hold several timestamps with a time zone (`timestamptz[]`, `tstzrange`): the
//! server writes each at the offset its session's time zone has then, so one value has several texts.

use crate::chart::time::days_from_civil;

/// Whether a value of type `ty`, as the server names it, holds timestamps with a time zone and nothing else
/// but the marks around them.
pub(super) fn held_by(ty: &str) -> bool {
    let (one, array) = ty.strip_suffix("[]").map_or((ty, false), |t| (t, true));
    let bare = one.split('(').next().unwrap_or(one);
    let timestamps = bare == "timestamptz" || bare.starts_with("timestamp") && one.ends_with(" with time zone");
    matches!(one, "tstzrange" | "tstzmultirange") || array && timestamps
}

/// A part of such a value's text.
#[derive(PartialEq, Eq)]
enum Part {
    /// The seconds since 1970-01-01 00:00:00 UTC, and the millionths of the next one.
    Instant(i64, u32),
    Other(char),
}

/// Whether two texts of such a value have the same instants in the same places, and nothing else that
/// differs. What is not written as the server writes an instant is compared as it is.
pub(super) fn same(a: &str, b: &str) -> bool {
    a == b || parts(a) == parts(b)
}

fn parts(text: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut in_word = false;
    while let Some(c) = rest.chars().next() {
        let found = if in_word || !c.is_ascii_digit() { None } else { instant(rest) };
        let (part, length) = found.map_or((Part::Other(c), c.len_utf8()), |(s, m, n)| (Part::Instant(s, m), n));
        out.push(part);
        rest = &rest[length..];
        in_word = c.is_alphanumeric() || c == '-';
    }
    out
}

/// The instant `text` starts with (`2026-01-02 03:04:05.6+09`, `0044-03-15 08:27:52+08:27:52 BC`): its seconds,
/// its millionths, and how long its text is.
fn instant(text: &str) -> Option<(i64, u32, usize)> {
    let mut at = 0;
    let b = text.as_bytes();
    let mut number = |before: &[u8], digits: std::ops::RangeInclusive<usize>| {
        let mark = b.get(at).filter(|c| before.contains(c));
        if !before.is_empty() {
            mark?;
            at += 1;
        }
        let n = b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
        let value = text[at..at + n].parse::<i64>().ok().filter(|_| digits.contains(&n))?;
        at += n;
        Some((value, n, mark.copied(), at))
    };
    let year = number(b"", 4..=6)?.0;
    let month = number(b"-", 2..=2)?.0;
    let day = number(b"-", 2..=2)?.0;
    let hour = number(b" ", 2..=2)?.0;
    let minute = number(b":", 2..=2)?.0;
    let second = number(b":", 2..=2)?.0;
    let millionths = if b.get(19 + digits_past_four(b)) == Some(&b'.') {
        let (value, n, ..) = number(b".", 1..=6)?;
        value * 10_i64.pow(6 - n as u32)
    } else {
        0
    };
    let (hours, _, sign, mut end) = number(b"+-", 2..=2)?;
    let mut offset = hours * 3600;
    for unit in [60, 1] {
        if b.get(end) == Some(&b':') {
            let (value, .., after) = number(b":", 2..=2)?;
            offset += value * unit;
            end = after;
        }
    }
    let bc = text[end..].starts_with(" BC");
    if bc {
        end += " BC".len();
    }
    // The offset or the word goes on: it is something else.
    if b.get(end).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b':') || !(1..=12).contains(&month) {
        return None;
    }
    let days = days_from_civil(if bc { 1 - year } else { year }, u32::try_from(month).ok()?, u32::try_from(day).ok()?);
    let offset = if sign == Some(b'-') { -offset } else { offset };
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some((seconds, u32::try_from(millionths).ok()?, end))
}

/// How many digits more than four the year `b` starts with has.
fn digits_past_four(b: &[u8]) -> usize {
    b.iter().take_while(|c| c.is_ascii_digit()).count().saturating_sub(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_types_that_hold_instants_are_known_by_name() {
        for ty in [
            "timestamptz[]",
            "timestamptz(3)[]",
            "timestamp with time zone[]",
            "timestamp(3) with time zone[]",
            "tstzrange",
            "tstzrange[]",
            "tstzmultirange",
            "tstzmultirange[]",
        ] {
            assert!(held_by(ty), "{ty}");
        }
        // A `timetz` keeps the offset it was given, and the others have none.
        for ty in [
            "timestamptz",
            "timestamp[]",
            "timestamp(3) without time zone[]",
            "timetz[]",
            "tsrange",
            "text[]",
            "timestamptz_own[]",
        ] {
            assert!(!held_by(ty), "{ty}");
        }
    }

    /// The pairs are PostgreSQL's own texts of one value, in a session at UTC and in one of Asia/Seoul.
    #[test]
    fn one_value_at_two_offsets_is_the_same() {
        for (a, b) in [
            (r#"{"2026-01-02 03:04:05.6+00",infinity,NULL}"#, r#"{"2026-01-02 12:04:05.6+09",infinity,NULL}"#),
            (r#"{"0044-03-15 00:00:00+00 BC"}"#, r#"{"0044-03-15 08:27:52+08:27:52 BC"}"#),
            (r#"{"1900-01-01 00:00:00+00"}"#, r#"{"1900-01-01 08:27:52+08:27:52"}"#),
            (r#"{"20000-01-01 00:00:00.5+00"}"#, r#"{"20000-01-01 09:00:00.5+09"}"#),
            (r#"{"0001-12-31 20:00:00+00 BC"}"#, r#"{"0001-01-01 05:00:00+09"}"#),
            (r#"["2026-01-02 03:04:05+00",infinity)"#, r#"["2026-01-02 12:04:05+09",infinity)"#),
            (
                r#"{"[\"2026-01-02 03:04:05+00\",\"2026-01-03 03:04:05+00\")"}"#,
                r#"{"[\"2026-01-02 12:04:05+09\",\"2026-01-03 12:04:05+09\")"}"#,
            ),
            (r#"{"2026-01-01 23:34:05-03:30"}"#, r#"{"2026-01-02 03:04:05.000+00"}"#),
        ] {
            assert!(same(a, b) && same(b, a), "{a} {b}");
        }
    }

    #[test]
    fn another_instant_place_or_mark_is_another_value() {
        let one = r#"{"2026-01-02 03:04:05.6+00",NULL}"#;
        for other in [
            // The offset alone differs, the time does not go with it.
            r#"{"2026-01-02 03:04:05.6+09",NULL}"#,
            r#"{"2026-01-02 12:04:06+09",NULL}"#,
            r#"{"2026-01-02 12:04:05.600001+09",NULL}"#,
            r#"{NULL,"2026-01-02 12:04:05.6+09"}"#,
            r#"{"2026-01-02 12:04:05.6+09"}"#,
            r#"{"2026-01-02 12:04:05.6+09 BC",NULL}"#,
            // No offset says no instant.
            r#"{"2026-01-02 03:04:05.6",NULL}"#,
            "",
        ] {
            assert!(!same(one, other) && !same(other, one), "{other}");
        }
        let range = r#"["2026-01-02 03:04:05+00",infinity)"#;
        assert!(!same(range, r#"("2026-01-02 12:04:05+09",infinity)"#));
        assert!(!same(range, r#"["2026-01-02 12:04:05+09",)"#));
        // What does not read as an instant is compared as it is.
        for odd in ["2026-13-02 03:04:05+00", "2026-01-02 03:04:05.1234567+00", "2026-01-02 03:04:05+0", "12026"] {
            assert!(instant(odd).is_none(), "{odd}");
            assert!(same(odd, odd) && !same(odd, one), "{odd}");
        }
    }
}
