//! Values and column types as the protocol carries them, written as the server writes them
//! (`CONVERT` style 121, ISO 8601 with a space): every value exactly, never through a float it
//! was not.
//!
//! * Numbers in decimal: `decimal`, `numeric`, `money` and `smallmoney` with every digit of their
//!   scale; `float` and `real` as the shortest text that reads back as them.
//! * `bit` as `true` or `false`, as a cell typed into it is read.
//! * Dates and times from the wire's day and tick counts: `datetime` to the millisecond as the
//!   server rounds its 1/300 s ticks, `smalldatetime` to the minute, `time`, `datetime2` and
//!   `datetimeoffset` with the digits of their scale, the offset after the time.
//! * `uniqueidentifier` in upper case, as the server writes it.
//! * Bytes as `0x` and upper-case digits; CLR types (`geography`, `geometry`, `hierarchyid`)
//!   arrive as their bytes and are shown so.
//! * `sql_variant` as the value it holds; `char` or `varchar` text in it decoded with the
//!   value's own collation as a column of it is, and marked not decoded likewise
//!   ([`variant_text`]).
//! * `char`, `varchar` and `text` as decoded from their column's code page: 936, 950, 437 and
//!   850 with the tables read from the server, the others with the library's; read whole only
//!   while all ASCII when the code page is not known ([`ascii_whole_only`]). A value the table
//!   does not decode, or of a code page without one, is shown as its bytes marked not decoded,
//!   unless they are all ASCII ([`code_page_text`]).
//! * `nchar`, `nvarchar`, `ntext` and `xml` as their text; a value that is not valid UTF-16 (half of a
//!   surrogate pair, which the server stores as it comes, or sends where it cuts a long `FOR JSON`
//!   result into rows) is shown marked, with U+FFFD in place of what is not ([`not_utf16`]).
//! * A `(max)`, `text`, `ntext` or `image` column read while the session's `TEXTSIZE` limits
//!   (or may limit) how much of each such value the server sends is marked: its values may have
//!   come cut ([`cut_type`], [`ColumnMeta::may_be_cut`]).

use datarig_core::driver::{Cell, CellKind, CellRule, ColumnMeta, ValueKind, not_decoded, not_utf16};
use datarig_core::engine::{mssql_decode, mssql_text_read_whole};
use tiberius::numeric::Numeric;
use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
use tiberius::{Collation, Column, ColumnData, ColumnType};

/// The columns of a result: each one's type as the server names it and the kind it gives.
/// `limited`: the session's `TEXTSIZE` limits how much of a `(max)`, `text`, `ntext` or `image`
/// value the server sends, or may ([`cut_type`]). The wire does not say which table a column is
/// of.
pub(crate) fn columns(columns: &[Column], limited: bool) -> Vec<ColumnMeta> {
    columns
        .iter()
        .map(|c| {
            let (type_name, kind) = type_of(c.column_type());
            ColumnMeta {
                ascii_whole_only: ascii_whole_only(c.column_type(), c.collation()),
                undecodable: code_page_type(c.column_type())
                    || utf16_type(c.column_type())
                    || c.column_type() == ColumnType::SSVariant,
                may_be_cut: limited && cut_type(c),
                second_digits: c.time_scale(),
                cells: CellRule::Is(cell_kind(c.column_type())),
                ..ColumnMeta::new(c.name().to_string(), type_name.to_string(), kind, None)
            }
        })
        .collect()
}

/// Whether the values of column `c` are cut by the session's `TEXTSIZE`: `varchar(max)`,
/// `nvarchar(max)` and `varbinary(max)`, `text`, `ntext` and `image`. A sized type, `xml` and
/// a CLR type are always sent whole.
pub(crate) fn cut_type(c: &Column) -> bool {
    match c.column_type() {
        ColumnType::Text | ColumnType::NText | ColumnType::Image => true,
        ColumnType::BigVarChar | ColumnType::NVarchar | ColumnType::BigVarBin => c.max(),
        _ => false,
    }
}

/// Whether the text of a column of type `t` and collation `collation` is read whole only while
/// it is all ASCII: a `char`, `varchar` or `text` column of a code page with no table read from
/// the server (936, 950, 437, 850) and decoded with a table that does not agree with the server's,
/// or with none (a collation not known: no value of it is read at all). Unicode types (`nchar`,
/// `nvarchar`, `ntext`) and every other one are read whole.
pub(crate) fn ascii_whole_only(t: ColumnType, collation: Option<Collation>) -> bool {
    match t {
        ColumnType::BigVarChar | ColumnType::BigChar | ColumnType::Text => {
            !collation.is_some_and(|k| mssql_text_read_whole(k.encoding().ok(), code_page(k)))
        }
        _ => false,
    }
}

/// The number of collation `k`'s code page, when the library knows it: 65001 for one with the
/// UTF-8 flag; of the sort order for 437 (30 to 35) and 850 (40 to 45, 49, 55 to 61), else of the
/// table it decodes with (its
/// `GB18030` is 936 and its `BIG5` 950, the tables it pairs with exactly the collations of those
/// code pages).
fn code_page(k: Collation) -> Option<u32> {
    k.code_page().map(u32::from)
}

/// Whether a column of type `t` holds text in a code page (`char`, `varchar`, `text`): the
/// driver decodes it with the code page's table, which may have none (437, 850) or leave bytes
/// undefined (949's user-defined area, bytes 936 and 950 do not define), so a value of it may
/// not be decoded ([`code_page_text`]).
pub(crate) fn code_page_type(t: ColumnType) -> bool {
    matches!(t, ColumnType::BigVarChar | ColumnType::BigChar | ColumnType::Text)
}

/// Whether a column of type `t` holds UTF-16 text (`nchar`, `nvarchar`, `ntext`, `xml`): the server
/// stores any 16-bit units in it, so a value of it may not be text ([`not_utf16`]).
pub(crate) fn utf16_type(t: ColumnType) -> bool {
    matches!(t, ColumnType::NVarchar | ColumnType::NChar | ColumnType::NText | ColumnType::Xml)
}

/// The type's name and kind of a column of type `t`. The wire's variable-length forms
/// (`intn`, `floatn`, `datetimen`, `money` of 4 bytes) name the widest type of their family.
pub(crate) fn type_of(t: ColumnType) -> (&'static str, ValueKind) {
    use ColumnType as T;
    use ValueKind as K;
    match t {
        T::Null => ("", K::Other),
        T::Bit | T::Bitn => ("bit", K::Bool),
        T::Int1 => ("tinyint", K::Integer),
        T::Int2 => ("smallint", K::Integer),
        T::Int4 | T::Intn => ("int", K::Integer),
        T::Int8 => ("bigint", K::Integer),
        T::Float4 => ("real", K::Float),
        T::Float8 | T::Floatn => ("float", K::Float),
        T::Money => ("money", K::Decimal),
        T::Money4 => ("smallmoney", K::Decimal),
        T::Decimaln => ("decimal", K::Decimal),
        T::Numericn => ("numeric", K::Decimal),
        T::Datetime4 => ("smalldatetime", K::Timestamp),
        T::Datetime | T::Datetimen => ("datetime", K::Timestamp),
        T::Daten => ("date", K::Date),
        T::Timen => ("time", K::Time),
        T::Datetime2 => ("datetime2", K::Timestamp),
        T::DatetimeOffsetn => ("datetimeoffset", K::TimestampTz),
        T::Guid => ("uniqueidentifier", K::Other),
        T::BigVarBin => ("varbinary", K::Bytes),
        T::BigBinary => ("binary", K::Bytes),
        T::Image => ("image", K::Bytes),
        T::Udt => ("", K::Bytes),
        T::BigVarChar => ("varchar", K::Text),
        T::BigChar => ("char", K::Text),
        T::NVarchar => ("nvarchar", K::Text),
        T::NChar => ("nchar", K::Text),
        T::Text => ("text", K::Text),
        T::NText => ("ntext", K::Text),
        T::Xml => ("xml", K::Text),
        T::SSVariant => ("sql_variant", K::Other),
    }
}

/// The kind a value of a column of type `t` is shown as in the grid: what the type's kind says,
/// and a `uniqueidentifier` and `xml` structured. A `sql_variant` is plain: each of its values
/// is of a type of its own, which a cell does not say.
pub(crate) fn cell_kind(t: ColumnType) -> CellKind {
    match t {
        ColumnType::Guid | ColumnType::Xml => CellKind::Structured,
        _ => CellKind::of_kind(type_of(t).1),
    }
}

/// The cells of a row.
pub(crate) fn cells(row: tiberius::Row) -> Vec<Cell> {
    cells_by(row, cell)
}

/// The cells of a row that is only looked at (the monitor's lists): as [`cells`], but text that is
/// not valid UTF-16 without the mark, U+FFFD in each broken place. The server cuts a statement's
/// text where it is told to, inside a surrogate pair too, and another program may have sent half of one.
pub(crate) fn seen_cells(row: tiberius::Row) -> Vec<Cell> {
    cells_by(row, |v| match v {
        ColumnData::InvalidUtf16(b) => {
            let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Some(String::from_utf16_lossy(&units))
        }
        v => cell(v),
    })
}

fn cells_by(row: tiberius::Row, cell: impl Fn(&ColumnData<'_>) -> Cell) -> Vec<Cell> {
    // Per column: `None` for one not of text in a code page, else its code page when known.
    let code_page: Vec<Option<Option<u32>>> = row
        .columns()
        .iter()
        .map(|c| code_page_type(c.column_type()).then(|| c.collation().and_then(code_page)))
        .collect();
    row.into_iter()
        .enumerate()
        .map(|(i, v)| match code_page.get(i) {
            Some(Some(page)) => code_page_text(&v, *page),
            _ => cell(&v),
        })
        .collect()
}

/// A value of a column of text in code page `page` ([`code_page_type`]) as its text. The vendored
/// tiberius gives the bytes of one its code page's table does not decode (or that has no table),
/// and of every one of 936 and 950, instead of failing the result or giving other characters than
/// the server's: bytes all in ASCII are the same characters in every code page, so they are the
/// text; any other are decoded with the table read from the server for `page` (936, 950, 437,
/// 850, [`mssql_decode`]). Bytes it does not define, or of another code page, are shown marked
/// not decoded ([`not_decoded`]), which is not the value and is never used as it
/// ([`ColumnMeta::undecodable`]).
pub(crate) fn code_page_text(v: &ColumnData<'_>, page: Option<u32>) -> Cell {
    match v {
        ColumnData::Binary(b) => b.as_ref().map(|b| match std::str::from_utf8(b) {
            Ok(text) if b.is_ascii() => text.to_string(),
            _ => page.and_then(|page| mssql_decode(page, b)).unwrap_or_else(|| not_decoded(b)),
        }),
        v => cell(v),
    }
}

/// Text held in a `sql_variant` that is not all ASCII, `bytes` of collation `k` (the vendored
/// tiberius hands it over so, the value's own collation, as a value inside a `sql_variant` has no
/// column that would say it): decoded with the table read from the server for its code page
/// (936, 950, 437, 850, [`mssql_decode`]), else with the library's table when that one agrees
/// with the server's. Bytes neither decodes, or of a code page with no such table, are shown
/// marked not decoded ([`not_decoded`]), as for a column ([`code_page_text`]): never as other
/// characters than the server holds.
pub(crate) fn variant_text(k: Collation, bytes: &[u8]) -> String {
    let page = code_page(k);
    let table = k.encoding().ok();
    let text = if mssql_text_read_whole(None, page) {
        page.and_then(|page| mssql_decode(page, bytes))
    } else if mssql_text_read_whole(table, page) {
        table.and_then(|t| t.decode_without_bom_handling_and_without_replacement(bytes)).map(|t| t.into_owned())
    } else {
        None
    };
    text.unwrap_or_else(|| not_decoded(bytes))
}

/// One value as the server writes it; `None` for NULL.
pub(crate) fn cell(v: &ColumnData<'_>) -> Cell {
    match v {
        ColumnData::U8(n) => n.map(|n| n.to_string()),
        ColumnData::I16(n) => n.map(|n| n.to_string()),
        ColumnData::I32(n) => n.map(|n| n.to_string()),
        ColumnData::I64(n) => n.map(|n| n.to_string()),
        ColumnData::F32(f) => f.map(|f| float(f64::from(f), f.to_string())),
        ColumnData::F64(f) => f.map(|f| float(f, f.to_string())),
        ColumnData::Bit(b) => b.map(|b| b.to_string()),
        ColumnData::String(s) => s.as_ref().map(|s| s.to_string()),
        ColumnData::Guid(g) => g.map(|g| g.to_string().to_ascii_uppercase()),
        ColumnData::Binary(b) => b.as_ref().map(|b| crate::engine::spec().values.bytes_shown(b)),
        ColumnData::Numeric(n) => n.map(numeric),
        ColumnData::Xml(x) => x.as_ref().map(|x| x.to_string()),
        ColumnData::DateTime(d) => d.map(datetime),
        ColumnData::SmallDateTime(d) => d.map(smalldatetime),
        ColumnData::Time(t) => t.map(time),
        ColumnData::Date(d) => d.map(date),
        ColumnData::DateTime2(d) => d.map(datetime2),
        ColumnData::DateTimeOffset(d) => d.map(datetimeoffset),
        ColumnData::VariantText(k, b) => Some(variant_text(*k, b)),
        ColumnData::InvalidUtf16(b) => Some(not_utf16(b)),
    }
}

/// A float as `shown` (the shortest text that reads back as it), but with an exponent when
/// the plain form would run to many zeros (`1e300`, `1e-10`).
fn float(f: f64, shown: String) -> String {
    let a = f.abs();
    if f.is_finite() && a != 0.0 && !(1e-5..1e16).contains(&a) { format!("{f:e}") } else { shown }
}

/// A decimal with every digit of its scale, no point when it has none.
pub(crate) fn numeric(n: Numeric) -> String {
    let digits = n.value().unsigned_abs().to_string();
    let scale = usize::from(n.scale());
    let sign = if n.value() < 0 { "-" } else { "" };
    if scale == 0 {
        return format!("{sign}{digits}");
    }
    let digits = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = digits.split_at(digits.len() - scale);
    format!("{sign}{int}.{frac}")
}

/// The civil date `days` after 1970-01-01 (negative: before), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's `civil_from_days`.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, u32::try_from(month).unwrap_or(1), u32::try_from(day).unwrap_or(1))
}

/// Days from 0001-01-01 to 1970-01-01.
const FROM_YEAR_ONE: i64 = 719_162;

/// Days from 1900-01-01 to 1970-01-01.
const FROM_1900: i64 = 25_567;

fn ymd(days_since_1970: i64) -> String {
    let (y, m, d) = civil(days_since_1970);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn date(d: Date) -> String {
    ymd(i64::from(d.days()) - FROM_YEAR_ONE)
}

/// `hh:mm:ss`, then `.` and `scale` digits of the second when the scale has any.
pub(crate) fn time(t: Time) -> String {
    let scale = u32::from(t.scale());
    let per_second = 10u64.pow(scale);
    let secs = t.increments() / per_second;
    let frac = t.increments() % per_second;
    let hms = format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60);
    if scale == 0 { hms } else { format!("{hms}.{frac:0width$}", width = scale as usize) }
}

pub(crate) fn datetime2(d: DateTime2) -> String {
    format!("{} {}", date(d.date()), time(d.time()))
}

/// The offset after the time, `+hh:mm` (the date and time are the offset's local ones).
pub(crate) fn datetimeoffset(d: DateTimeOffset) -> String {
    // The wire carries the UTC date and time and the offset in minutes.
    let dt = d.datetime2();
    let offset = i64::from(d.offset());
    let scale = u32::from(dt.time().scale());
    let per_minute = 60 * 10i64.pow(scale);
    let utc = i64::from(dt.date().days()) * 1440 * per_minute + i64::try_from(dt.time().increments()).unwrap_or(0);
    let local = utc + offset * per_minute;
    let per_day = 1440 * per_minute;
    let days = local.div_euclid(per_day);
    let increments = u64::try_from(local.rem_euclid(per_day)).unwrap_or(0);
    let shown = format!("{} {}", ymd(days - FROM_YEAR_ONE), time(Time::new(increments, dt.time().scale())));
    let sign = if offset < 0 { '-' } else { '+' };
    format!("{shown}{sign}{:02}:{:02}", offset.abs() / 60, offset.abs() % 60)
}

/// To the millisecond, as the server rounds its ticks of 1/300 s (`.997`, `.000`).
pub(crate) fn datetime(d: DateTime) -> String {
    let ms = (u64::from(d.seconds_fragments()) * 10 + 1) / 3;
    let secs = ms / 1000;
    format!(
        "{} {:02}:{:02}:{:02}.{:03}",
        ymd(i64::from(d.days()) - FROM_1900),
        secs / 3600,
        secs / 60 % 60,
        secs % 60,
        ms % 1000
    )
}

/// To the minute (the seconds always `00`).
pub(crate) fn smalldatetime(d: SmallDateTime) -> String {
    let minutes = d.seconds_fragments();
    format!("{} {:02}:{:02}:00", ymd(i64::from(d.days()) - FROM_1900), minutes / 60, minutes % 60)
}

#[cfg(test)]
mod tests;
