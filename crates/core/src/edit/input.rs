//! Whether a value typed into a cell is a value of its column's type, in the form the result
//! shows that type's values in ([`check_input`]).
//!
//! What would be stored as something else than the text the user sees (rounded, cut, read as
//! another date) is refused; what this code cannot judge is left to the server. The checks that
//! differ by engine are the engine's input rules ([`crate::engine::InputRules`]); the parts they
//! share are here.

use super::target::TableColumn;
use crate::driver::ValueKind;
use crate::sql::dialect::Dialect;
use crate::sql::lexer::{Tok, lex_in};
use std::ops::RangeInclusive;

/// Why a typed value is not a value of its column's type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// Text with a NUL character, which the server does not store.
    Nul,
    /// Not one of the column's enum labels (exactly, case included).
    NotLabel,
    /// A label of a MySQL `SET` in another spelling than the type's, which the server would store:
    /// `label`.
    LabelWritten { label: String },
    /// Not a whole number (an optional sign and digits).
    NotWholeNumber,
    /// A number outside the range of the column's type (as the server names it).
    OutOfRange { type_name: String },
    /// Not a number in the form the column's type takes.
    NotNumber,
    /// More digits than `numeric(precision, scale)` holds: before the point, or after it
    /// (which the server would round away).
    TooManyDigits { precision: u32, scale: u32 },
    /// Not `true` or `false`.
    NotBool,
    /// Not a date (`YYYY-MM-DD`), or a day the calendar does not have.
    NotDate,
    /// Not a time of day (`HH:MM:SS`, with an offset for a type with a time zone).
    NotTime,
    /// Not a date and time (`YYYY-MM-DD HH:MM:SS`, with an offset for a type with a time zone).
    NotTimestamp,
    /// More digits of a second than the column keeps (the server would round them away).
    TooPrecise { digits: u32 },
    /// Not a UUID (`8-4-4-4-12` hexadecimal digits).
    NotUuid,
    /// Not bytes as the result shows them, in the form `form`.
    NotBytes { form: BytesForm },
    /// Not bits as the result shows them, in the form `form`.
    NotBits { form: BitsForm },
    /// Not as many bits as the column takes: exactly `count`, or at most `count`.
    BitCount { count: u32, exact: bool },
    /// Longer than the column's `max` characters.
    TooLong { max: u32 },
    /// A number the column's floating-point type does not hold as typed: it would be stored
    /// as `stored`.
    Rounded { type_name: String, stored: String },
    /// What a result shows for a value the driver could not read as text
    /// ([`crate::driver::undecoded`]): stored, it would be a text of its own.
    Unread,
    /// Text ending in spaces for a MySQL `CHAR` column, which drops them.
    TrailingSpaces,
    /// Text with a character outside ASCII for a SQL Server column of a code page (`char`,
    /// `varchar`, `text`) whose code page is not known, or not one the app has the table of: the
    /// server stores a character its code page lacks as `?`, and says nothing.
    CodePage,
    /// A character the SQL Server column's code page `code_page` does not give back unchanged:
    /// the server would store it as `?` or as a character like it, and say nothing.
    NotInCodePage { character: char, code_page: u32 },
    /// A character MySQL's and MariaDB's character set `charset` stores as another one, `stored`, and
    /// says nothing.
    OtherCharacter { character: char, stored: char, charset: String },
    /// More than the `max` bytes a SQL Server `char(n)` or `varchar(n)` holds of its code page
    /// (a character may take more than one).
    TooManyBytes { max: u32 },
    /// More than the `max` UTF-16 code units a SQL Server `nchar(n)` or `nvarchar(n)` holds (a
    /// character outside the Basic Multilingual Plane, such as an emoji, takes two).
    TooManyUnits { max: u32 },
    /// More than the `max` bytes a SQL Server `binary(n)` or `varbinary(n)` holds, or a PostgreSQL
    /// `name`, which cuts the rest off.
    BytesTooLong { max: u32 },
    /// Fewer bytes than a `binary(n)` has, which the server fills up with zeros: it would store
    /// `stored`.
    Filled { stored: String },
    /// A value a SQL Server column made under `ANSI_PADDING OFF` would store as `stored`, without the
    /// spaces or zero bytes at its end ([`StructureColumn::unpadded`](crate::driver::structure::StructureColumn::unpadded)).
    Unpadded { stored: String },
    /// JSON with two members of one name (`key`) in an object: a binary JSON column of type
    /// `type_name` (PostgreSQL's `jsonb`, MySQL's `json`) keeps only one of them.
    KeyTwice { type_name: String, key: String },
    /// JSON with a number MySQL keeps as a double that does not hold it: `stored`, to fifteen digits.
    JsonNumber { number: String, stored: String },
    /// Text SQLite keeps as the number `stored`, in a column whose type `type_name` does not say it
    /// holds numbers (`00123` or `1.50` in a `STRING` one).
    AsNumber { type_name: String, stored: String },
    /// A number that starts with 0, which a PostgreSQL column of type `type_name` (`oid`, `xid`) reads as
    /// octal: it would store 56 for `070`, and refuses `08`.
    Octal { type_name: String },
    /// Zero in an `AUTO_INCREMENT` column of a new row, for which MySQL and MariaDB store the next
    /// number ([`check_new`]).
    NextNumber,
}

/// Who can tell whether a column stores a value as it is written: an import asks, as nobody looks
/// at its values one by one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedBy {
    /// The checks here: what [`check_new`] takes is stored as written, or refused by the server.
    App,
    /// The server alone. The value it stored must be read back, as its own text in ISO dates, and be
    /// the text sent.
    Server,
    /// Nobody here: the server may store another value without a word.
    Nobody,
}

/// The form a result shows bytes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BytesForm {
    /// `\x` and hexadecimal digits in pairs, either case.
    BackslashX,
    /// `0x` and upper-case hexadecimal digits in pairs.
    ZeroX,
}

/// The form a result shows bits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitsForm {
    /// Binary digits.
    Digits,
    /// Binary digits in `b'…'`.
    BQuoted,
}

/// Whether `text`, typed for table column `c` on a server of dialect `d`, is a value of the
/// column's type in the form the result shows that type's values in: as the engine's input
/// rules ([`crate::engine::InputRules`]) judge it.
pub fn check_input(d: Dialect, c: &TableColumn, text: &str) -> Result<(), Invalid> {
    let rules = d.engine().spec().values.input();
    let col = &c.column;
    if !rules.keeps_nul() && text.contains('\0') {
        return Err(Invalid::Nul);
    }
    if !col.enum_labels.is_empty() && !matches!(c.kind, ValueKind::Array(_)) {
        return col.enum_labels.iter().any(|l| l == text).then_some(()).ok_or(Invalid::NotLabel);
    }
    match c.kind {
        ValueKind::Integer => rules.integer(c, text),
        ValueKind::Decimal => rules.decimal(c, text),
        ValueKind::Float => rules.float(c, text),
        ValueKind::Bool => matches!(text, "true" | "false").then_some(()).ok_or(Invalid::NotBool),
        ValueKind::Date => rules.date(text),
        ValueKind::Time => time_of_day(&TypeName::read(col.checked_type()), text, rules.day_ends_at_24()),
        ValueKind::Timestamp => rules.timestamp(c, false, text),
        ValueKind::TimestampTz => rules.timestamp(c, true, text),
        ValueKind::Bytes => rules.bytes(c, text),
        ValueKind::Bit => rules.bits(c, text),
        ValueKind::Text => rules.text(c, text),
        ValueKind::Other => rules.other(c, text),
        ValueKind::Interval => rules.interval(c, text),
        ValueKind::Json => rules.json(d, c, text),
        ValueKind::Array(_) => Ok(()),
    }
}

/// [`check_input`] for a value of a new row (an `INSERT`), which a server may take otherwise than the
/// same value of a row it has: MySQL's and MariaDB's `0` in an `AUTO_INCREMENT` column.
pub fn check_new(d: Dialect, c: &TableColumn, text: &str) -> Result<(), Invalid> {
    check_input(d, c, text)?;
    d.engine().spec().values.input().new_row(d, c, text)
}

/// Who can tell whether column `c` of a table on a server of dialect `d` stores a value as written.
pub fn checked_by(d: Dialect, c: &TableColumn) -> CheckedBy {
    // One of an enum's labels, exactly.
    if !c.column.enum_labels.is_empty() && !matches!(c.kind, ValueKind::Array(_)) {
        return CheckedBy::App;
    }
    d.engine().spec().values.input().checked_by(c)
}

/// The numbers in `text`, a value [`check_new`] takes, that a server of dialect `d` may store with
/// another last digit: MySQL's `json`.
pub fn unsure_numbers(d: Dialect, c: &TableColumn, text: &str) -> Vec<String> {
    d.engine().spec().values.input().unsure_numbers(d, c, text)
}

/// What a value of a file is that tells its kinds apart, as JSON does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Number,
    Text,
    Bool,
}

/// Whether `text`, a value of kind `of`, is to be written into column `c` as the number it is: on SQLite,
/// where a column may keep the kind of a value, and `5` is not `'5'`. `false`: as a value of the column's
/// type, which [`check_new`] judges. Refused where it would become another value, or one of another kind.
pub fn as_number(d: Dialect, c: &TableColumn, of: Scalar, text: &str) -> Result<bool, Invalid> {
    d.engine().spec().values.input().as_number(c, of, text)
}

/// Whether column `c` keeps `true` and `false` as 1 and 0, though it is one of numbers: MySQL's
/// `tinyint(1)`, SQLite's `BOOLEAN`.
pub fn is_flag(d: Dialect, c: &TableColumn) -> bool {
    d.engine().spec().values.input().flag(c)
}

/// Whether `typed`, a value of table column `c`'s type ([`check_input`] takes it), is stored on
/// a server of dialect `d` as the same value as `read`, the column's value as the result shows
/// it: `+5` and `007` over a whole number's `5`, `1.50` over a float's `1.5`, `1.5` over a
/// `decimal(5,2)`'s `1.50`, as the engine's input rules judge it
/// ([`crate::engine::InputRules::same_value`]). Otherwise only the same text is.
pub fn same_value(d: Dialect, c: &TableColumn, typed: &str, read: &str) -> bool {
    typed == read || (c.column.enum_labels.is_empty() && d.engine().spec().values.input().same_value(c, typed, read))
}

/// Whole numbers `typed` and `read` (an optional sign and digits) of the same value.
pub(crate) fn same_whole(typed: &str, read: &str) -> bool {
    let whole = |s: &str| whole_digits(s).ok().and_then(|_| s.strip_prefix('+').unwrap_or(s).parse::<i128>().ok());
    whole(typed).is_some_and(|t| whole(read) == Some(t))
}

/// Numbers `typed` and `read` read as the same double and the same single precision value
/// (`-0` is not `0`).
pub(crate) fn same_float(typed: &str, read: &str) -> bool {
    let bits = |s: &str| {
        float_form(s).ok()?;
        Some((s.parse::<f64>().ok()?.to_bits(), s.parse::<f32>().ok()?.to_bits()))
    };
    bits(typed).is_some_and(|t| bits(read) == Some(t))
}

/// Decimal numbers `typed` and `read` of the same value: the same sign, digits before the point
/// but leading zeros, and digits after it (but trailing zeros when the column's scale is
/// `fixed`, as a type with a scale stores every value with it).
pub(crate) fn same_decimal(typed: &str, read: &str, fixed: bool) -> bool {
    let parts = |s: &str| {
        let (negative, int, frac) = plain_decimal(s)?;
        let frac = if fixed { frac.trim_end_matches('0') } else { frac };
        Some((negative, int.trim_start_matches('0').to_string(), frac.to_string()))
    };
    parts(typed).is_some_and(|t| parts(read) == Some(t))
}

/// MySQL's `TIME` in the forms the server reads exactly: `[-]H:M:S[.f]` (the hours one to three
/// digits, minutes and seconds one or two: `838:59:59`, `8:3:2`), `[-]H:M` (seconds zero), and
/// either with days first (`D HH:MM:SS[.f]`, `D HH:MM`). At most as many digits of a second as
/// the column keeps: the server rounds the others away without a warning. Out of the type's
/// range the server warns, which fails the Apply.
pub(crate) fn mysql_time(ty: &TypeName, s: &str) -> Result<(), Invalid> {
    let digits = |p: &str, most: usize| !p.is_empty() && p.len() <= most && p.bytes().all(|b| b.is_ascii_digit());
    let sixty = |p: &str| digits(p, 2) && p.parse::<u32>().is_ok_and(|n| n < 60);
    let s = s.strip_prefix('-').unwrap_or(s);
    let (days, s, most_hours) = match s.split_once(' ') {
        Some((days, rest)) if digits(days, 2) => (days, rest, 2),
        Some(_) => return Err(Invalid::NotTime),
        None => ("0", s, 3),
    };
    let (clock, frac) = match s.split_once('.') {
        Some((c, f)) if digits(f, usize::MAX) => (c, f),
        Some(_) => return Err(Invalid::NotTime),
        None => (s, ""),
    };
    let fields: Vec<&str> = clock.split(':').collect();
    let ok = match fields[..] {
        [h, m] => frac.is_empty() && digits(h, most_hours) && sixty(m),
        [h, m, sec] => digits(h, most_hours) && sixty(m) && sixty(sec),
        _ => false,
    };
    if !ok {
        return Err(Invalid::NotTime);
    }
    // `days` and the hours: the type ends at 838:59:59.
    let hours = days.parse::<u32>().unwrap_or(0) * 24 + fields[0].parse::<u32>().unwrap_or(0);
    if hours > 838 {
        return Err(out_of_range("time"));
    }
    let keep = fraction_digits(ty, 0);
    if frac.trim_end_matches('0').len() > keep as usize { Err(Invalid::TooPrecise { digits: keep }) } else { Ok(()) }
}

/// A type name as the server formats it, read for its checks: `int(11) unsigned` is `int`
/// with arguments `[11]`, unsigned; `timestamp(3) with time zone` is `timestamp with time
/// zone` with `[3]`.
pub(crate) struct TypeName {
    /// Lower case, without the arguments, `unsigned` and `zerofill`.
    pub(crate) name: String,
    /// The numbers in parentheses, none of them negative; empty when there are none, also for `(max)`.
    pub(crate) args: Vec<u32>,
    /// The precision and the scale of a `decimal` or `numeric` that has them. PostgreSQL (from 15 on)
    /// takes a scale below zero, which keeps tens or hundreds, and one above the precision.
    pub(crate) decimal: Option<(u32, i32)>,
    /// There is something in parentheses that is not read here, so what the type holds is not known:
    /// not the same as a type without a limit. The checks then judge a value by its form alone and leave
    /// the rest to the server; [`TypeName::judged`] says so to an import, which asks the server what it
    /// stored, or does not fill the column.
    pub(crate) unread: bool,
    pub(crate) unsigned: bool,
}

impl TypeName {
    /// Without the comment MariaDB's catalogue writes after a type, which says how its values are
    /// stored and not which it takes (`varchar(3) /*M!100301 COMPRESSED*/`, `time /* mariadb-5.3 */`).
    pub(crate) fn read(type_name: &str) -> TypeName {
        let comment = type_name.strip_suffix("*/").and_then(|t| t.rfind("/*"));
        let lower = type_name[..comment.unwrap_or(type_name.len())].to_ascii_lowercase();
        let (rest, args) = match (lower.find('('), lower.rfind(')')) {
            (Some(open), Some(close)) if open < close => {
                (format!("{} {}", &lower[..open], &lower[close + 1..]), Some(lower[open + 1..close].trim()))
            }
            _ => (lower.clone(), None),
        };
        let words: Vec<&str> = rest.split_whitespace().collect();
        let name =
            words.iter().filter(|w| !matches!(**w, "unsigned" | "zerofill")).copied().collect::<Vec<_>>().join(" ");
        let mut ty =
            TypeName { name, args: Vec::new(), decimal: None, unread: false, unsigned: words.contains(&"unsigned") };
        // `varchar(max)` has no limit of its own.
        if let Some(text) = args.filter(|a| *a != "max") {
            ty.unread = ty.take(text).is_none();
        }
        ty
    }

    /// Reads the arguments `text`; `None`: they are not what a type of this name has.
    fn take(&mut self, text: &str) -> Option<()> {
        let numbers: Vec<i32> = text.split(',').map(|a| a.trim().parse().ok()).collect::<Option<_>>()?;
        let decimal = matches!(self.name.as_str(), "numeric" | "decimal" | "dec" | "fixed");
        if decimal {
            let (precision, scale) = match numbers[..] {
                [p] => (p, 0),
                [p, s] => (p, s),
                _ => return None,
            };
            self.decimal = Some((u32::try_from(precision).ok()?, scale));
            return Some(());
        }
        let most = if matches!(self.name.as_str(), "float" | "double" | "double precision" | "real") { 2 } else { 1 };
        let args = numbers.iter().map(|n| u32::try_from(*n).ok()).collect::<Option<Vec<_>>>()?;
        self.args = Some(args).filter(|a| a.len() <= most)?;
        Some(())
    }

    /// Whether the checks here judge every value of the type, which is one of `types`; else `other`
    /// does.
    pub(crate) fn judged(&self, types: &[&str], other: CheckedBy) -> CheckedBy {
        if types.contains(&self.name.as_str()) && !self.unread { CheckedBy::App } else { other }
    }
}

/// The digits of a whole number `s` (an optional sign and digits), without its sign.
pub(crate) fn whole_digits(s: &str) -> Result<&str, Invalid> {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Invalid::NotWholeNumber);
    }
    Ok(digits)
}

/// Whether whole number `s` (its `digits` without the sign) is in `range`, the range of column
/// type `type_name`; any number when the range is not known.
pub(crate) fn whole_in(s: &str, digits: &str, range: Option<(i128, i128)>, type_name: &str) -> Result<(), Invalid> {
    let Some((min, max)) = range else { return Ok(()) };
    let value = (digits.trim_start_matches('0').len() <= 30).then(|| s.parse::<i128>().ok()).flatten();
    value.filter(|v| (min..=max).contains(v)).map(|_| ()).ok_or_else(|| out_of_range(type_name))
}

/// Whether whole number `s` is another one, or none, when a leading zero makes it octal (`070`, `08`; not
/// `0` or `007`).
pub(crate) fn octal_differs(s: &str) -> bool {
    whole_digits(s.trim()).is_ok_and(|d| {
        let rest = d.trim_start_matches('0');
        rest.len() < d.len() && (rest.len() > 1 || matches!(rest, "8" | "9"))
    })
}

pub(crate) fn out_of_range(type_name: &str) -> Invalid {
    Invalid::OutOfRange { type_name: type_name.to_string() }
}

/// Whether decimal number `s` fits the type's precision and scale; any when the type has none (or
/// they are [unread](TypeName::unread)). `type_name`: the type as the server writes it.
pub(crate) fn decimal_digits(ty: &TypeName, type_name: &str, s: &str) -> Result<(), Invalid> {
    let (negative, int, frac) = plain_decimal(s).ok_or(Invalid::NotNumber)?;
    let Some((precision, scale)) = ty.decimal else { return Ok(()) };
    if let Some(scale) = u32::try_from(scale).ok().filter(|s| *s <= precision) {
        let int_digits = int.trim_start_matches('0').len();
        let frac_digits = frac.trim_end_matches('0').len();
        if int_digits > (precision - scale) as usize || frac_digits > scale as usize {
            return Err(Invalid::TooManyDigits { precision, scale });
        }
        return Ok(());
    }
    // PostgreSQL rounds to the scale first, and refuses what is then `10^(precision - scale)` or more.
    let stored = match usize::try_from(scale) {
        Ok(scale) => stored::rounded(s, scale),
        Err(_) => stored::rounded_to_tens(negative, int, frac, scale.unsigned_abs() as usize),
    };
    let Some((_, int, frac)) = plain_decimal(stored.as_deref().unwrap_or(s)) else { return Err(Invalid::NotNumber) };
    // Where its first digit that counts is: 1 the ones, 2 the tens, 0 the tenths, -1 the hundredths.
    let int = int.trim_start_matches('0');
    let first =
        if int.is_empty() { -(frac.bytes().take_while(|b| *b == b'0').count() as i64) } else { int.len() as i64 };
    let zero = int.is_empty() && frac.bytes().all(|b| b == b'0');
    if !zero && first > i64::from(precision) - i64::from(scale) {
        return Err(out_of_range(type_name));
    }
    stored.map_or(Ok(()), |stored| Err(Invalid::Rounded { type_name: type_name.to_string(), stored }))
}

/// `-12.50` as its sign, its digits before the point and after it; digits on at least one side.
pub(crate) fn plain_decimal(s: &str) -> Option<(bool, &str, &str)> {
    let (negative, unsigned) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (int, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    (digits(int) && digits(frac) && !(int.is_empty() && frac.is_empty())).then_some((negative, int, frac))
}

/// Whether `s` is a decimal number with an optional exponent.
pub(crate) fn float_form(s: &str) -> Result<(), Invalid> {
    let (mantissa, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, Some(e.strip_prefix(['-', '+']).unwrap_or(e))),
        None => (s, None),
    };
    let exp_ok = exp.is_none_or(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_digit()));
    if plain_decimal(mantissa).is_none() || !exp_ok {
        return Err(Invalid::NotNumber);
    }
    Ok(())
}

/// The number `s` is read as in single or double precision, and its shortest digits (`{:e}`);
/// out of the range of column type `type_name` when it is not finite.
pub(crate) fn float_read(s: &str, single: bool, type_name: &str) -> Result<(f64, String), Invalid> {
    let (value, stored) = if single {
        let v: f32 = s.parse().map_err(|_| Invalid::NotNumber)?;
        (f64::from(v), v.is_finite().then(|| format!("{v:e}")))
    } else {
        let v: f64 = s.parse().map_err(|_| Invalid::NotNumber)?;
        (v, v.is_finite().then(|| format!("{v:e}")))
    };
    let Some(stored) = stored else { return Err(out_of_range(type_name)) };
    Ok((value, stored))
}

/// A number written `-1.25e3` as its sign, its significant digits and the power of ten of the
/// first one: `(true, "125", 3)`; zero has no digits. `None` when the exponent is too large to
/// read.
pub(crate) fn digits_of(s: &str) -> Option<(bool, String, i64)> {
    let (negative, s) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (mantissa, exp) = match s.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i64>().ok()?),
        None => (s, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let all = format!("{int}{frac}");
    let lead = all.len() - all.trim_start_matches('0').len();
    let digits = all[lead..].trim_end_matches('0').to_string();
    if digits.is_empty() {
        return Some((negative, digits, 0));
    }
    Some((negative, digits, exp.checked_add(int.len() as i64 - 1 - lead as i64)?))
}

/// Rust's `{:e}` text of a float as a person writes it: plain unless it is very large or small.
pub(crate) fn plain_float(sci: &str) -> String {
    match sci.split_once('e').map(|(_, e)| e.parse::<i32>()) {
        Some(Ok(exp)) if (-4..17).contains(&exp) => sci.parse::<f64>().map_or(sci.to_string(), |v| v.to_string()),
        _ => sci.to_string(),
    }
}

/// Whether date `s`, or one and a time, is the one that is all zeros.
pub(crate) fn zero_date(s: &str) -> bool {
    !s.bytes().any(|b| matches!(b, b'1'..=b'9'))
}

/// Whether `s` is `YYYY-MM-DD`, a day of the calendar, the year with as many digits as
/// `year_digits` allows, `bc` when it is a year before Christ. With `zeros`, a zero month or
/// day is a date too (each within its range) and so is year 0; without, year 0 is none.
pub(crate) fn ymd(s: &str, bc: bool, year_digits: RangeInclusive<usize>, zeros: bool) -> bool {
    let mut parts = s.split('-');
    let (Some(y), Some(m), Some(d), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let digits = |p: &str, len: bool| len && p.bytes().all(|b| b.is_ascii_digit());
    let year_len = year_digits.contains(&y.len());
    if !(digits(y, year_len) && digits(m, m.len() == 2) && digits(d, d.len() == 2)) {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse::<i64>(), m.parse::<u32>(), d.parse::<u32>()) else { return false };
    if zeros && (m == 0 || d == 0) {
        return m <= 12 && d <= 31;
    }
    if !zeros && y == 0 {
        return false;
    }
    // 1 BC is year 0 of the proleptic Gregorian calendar, a leap year.
    let year = if bc { 1 - y } else { y };
    (1..=12).contains(&m) && d >= 1 && d <= days_in(year, m)
}

fn days_in(year: i64, month: u32) -> u32 {
    let leap = year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0);
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// How many digits of a second the type keeps: its argument, else the server's `default`
/// (PostgreSQL 6, MySQL 0). Any count when it is [unread](TypeName::unread).
pub(crate) fn fraction_digits(ty: &TypeName, default: u32) -> u32 {
    if ty.unread { u32::MAX } else { ty.args.first().copied().unwrap_or(default) }
}

/// A time of day (`time`, `time with time zone`, PostgreSQL's: MySQL's `TIME` is an interval).
fn time_of_day(ty: &TypeName, s: &str, midnight: bool) -> Result<(), Invalid> {
    let zoned = ty.name == "timetz" || ty.name.ends_with("with time zone");
    let (time, offset) = split_offset(s);
    if offset.is_some() != zoned || !offset.is_none_or(utc_offset) {
        return Err(Invalid::NotTime);
    }
    hms(time, fraction_digits(ty, 6), midnight).ok_or(Invalid::NotTime)?
}

/// `12:00:00+09` as the time and the offset.
pub(crate) fn split_offset(s: &str) -> (&str, Option<&str>) {
    match s.find(['+', '-']) {
        Some(i) => (&s[..i], Some(&s[i..])),
        None => (s, None),
    }
}

/// `HH:MM:SS` and at most `keep` significant digits of a second (`24:00:00` too when `midnight`).
/// `None` when it is no time; else whether the fraction fits.
pub(crate) fn hms(s: &str, keep: u32, midnight: bool) -> Option<Result<(), Invalid>> {
    let (clock, frac) = match s.split_once('.') {
        Some((c, f)) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => (c, f),
        Some(_) => return None,
        None => (s, ""),
    };
    let [h, m, sec] = two_digit_fields(clock)?;
    let zero_frac = frac.bytes().all(|b| b == b'0');
    let ok = m <= 59 && sec <= 59 && (h <= 23 || (midnight && h == 24 && m == 0 && sec == 0 && zero_frac));
    if !ok {
        return None;
    }
    let digits = frac.trim_end_matches('0').len();
    Some(if digits > keep as usize { Err(Invalid::TooPrecise { digits: keep }) } else { Ok(()) })
}

/// `HH:MM:SS` as its three numbers.
fn two_digit_fields<const N: usize>(s: &str) -> Option<[u32; N]> {
    let mut out = [0; N];
    let mut parts = s.split(':');
    for slot in &mut out {
        let p = parts.next().filter(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_digit()))?;
        *slot = p.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

/// A UTC offset as PostgreSQL shows it: `+09`, `-03:30`, `+08:27:52`.
pub(crate) fn utc_offset(s: &str) -> bool {
    let Some(rest) = s.strip_prefix(['+', '-']) else { return false };
    let fields = match rest.matches(':').count() {
        0 => two_digit_fields::<1>(rest).map(|[h]| [h, 0, 0]),
        1 => two_digit_fields::<2>(rest).map(|[h, m]| [h, m, 0]),
        2 => two_digit_fields::<3>(rest),
        _ => None,
    };
    fields.is_some_and(|[h, m, s]| h <= 15 && m <= 59 && s <= 59)
}

/// Whether `s` is binary digits only.
pub(crate) fn binary(s: &str) -> bool {
    s.bytes().all(|b| b == b'0' || b == b'1')
}

/// Whether the type is a text of a fixed length (`char(n)`).
pub(crate) fn fixed_text(ty: &TypeName) -> bool {
    matches!(ty.name.as_str(), "character" | "char" | "bpchar")
}

/// Text no longer than a `varchar(n)` or `char(n)` holds, in characters.
pub(crate) fn text_length(ty: &TypeName, s: &str) -> Result<(), Invalid> {
    let limited = fixed_text(ty) || matches!(ty.name.as_str(), "character varying" | "varchar");
    match ty.args[..] {
        [max] if limited && s.chars().count() > max as usize => Err(Invalid::TooLong { max }),
        _ => Ok(()),
    }
}

/// The labels of MySQL's `ENUM` or `SET` (`word`) from its `COLUMN_TYPE` (`enum('a','it''s','b\\c')`:
/// each a string literal as the server of a session in dialect `d` writes it, in its default mode),
/// in their order; `None` for another type, or one that does not read so.
pub fn listed_labels(column_type: &str, word: &str, d: Dialect) -> Option<Vec<String>> {
    let named = column_type.get(..word.len()).is_some_and(|w| w.eq_ignore_ascii_case(word));
    let list = named.then(|| &column_type[word.len()..])?;
    let body = list.strip_prefix('(')?.strip_suffix(')')?;
    let d = d.printed();
    let mut labels = Vec::new();
    let mut comma = true;
    for t in lex_in(body, d).iter().filter(|t| !t.is_trivia()) {
        match (comma, t.kind) {
            (true, Tok::Str) => labels.push(d.unquote_literal(t.text(body))?),
            (false, Tok::Comma) => {}
            _ => return None,
        }
        comma = !comma;
    }
    (!labels.is_empty() && !comma).then_some(labels)
}

/// Labels of a MySQL `SET` with the labels `all`, separated by commas, each spelled as the type has
/// it: the server takes `B` for `b`, and stores `b`. In any order, and one of them twice: it keeps
/// each once in its own order, which is the same value.
pub(crate) fn set_labels(all: &[String], s: &str) -> Result<(), Invalid> {
    let one = |typed: &str| {
        if all.iter().any(|l| l == typed) {
            return Ok(());
        }
        let folded = typed.to_lowercase();
        match all.iter().find(|l| l.to_lowercase() == folded) {
            Some(label) => Err(Invalid::LabelWritten { label: label.clone() }),
            None => Err(Invalid::NotLabel),
        }
    };
    if s.is_empty() { Ok(()) } else { s.split(',').try_for_each(one) }
}

/// Bytes, as the digits `hex`, no more than a `binary(n)` or `varbinary(n)` holds, and as many as a
/// `binary(n)` has.
pub(crate) fn byte_length(ty: &TypeName, hex: &str) -> Result<(), Invalid> {
    let [n] = ty.args[..] else { return Ok(()) };
    let digits = 2 * n as usize;
    match ty.name.as_str() {
        "binary" | "varbinary" if hex.len() > digits => Err(Invalid::BytesTooLong { max: n }),
        "binary" if hex.len() < digits => Err(Invalid::Filled { stored: format!("0x{hex:0<digits$}") }),
        _ => Ok(()),
    }
}

/// `8-4-4-4-12` hexadecimal digits, either case.
pub(crate) fn uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(crate) mod stored;

#[cfg(test)]
mod tests;
