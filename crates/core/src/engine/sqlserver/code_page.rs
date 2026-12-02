//! The code page SQL Server keeps the text of a `char`, `varchar` or `text` column in: which
//! characters it gives back unchanged, and how many bytes a text takes in it.
//!
//! A value is written as Unicode (`N'…'`) and the server converts it to the column's code page
//! as it stores it: a character the code page lacks becomes `?` or a character like it (`ā`
//! becomes `a` in code page 1252), and the server says nothing. A character is taken only where
//! the code page holds it and gives it back as it was.
//!
//! The tables are the Encoding Standard's (`encoding_rs`, which also decodes what the driver
//! reads), used only for the code pages where they agree with SQL Server's own: for every
//! character of the Basic Multilingual Plane one of them holds, the server stores the same bytes
//! and reads back the same character. They are the Windows code pages 874 and 1250 to 1258, 932
//! (Japanese) and 949 (Korean). A `_UTF8` collation (65001) holds every character. Code pages
//! 936 and 950 (Chinese), whose tables differ from the server's, and 437 and 850, which have
//! none, hold ASCII alone here, as does a code page the server did not say.

use encoding_rs::{EncoderResult, Encoding};

/// A code page, as the server numbers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodePage {
    /// 65001, of a `_UTF8` collation: every character, in UTF-8.
    Utf8,
    /// One whose table agrees with the server's: its number and the table.
    Table(u32, &'static Encoding),
    /// One whose table the app does not take, or one not known: ASCII alone.
    Ascii,
}

impl CodePage {
    /// Code page `number`, as the structure of a table writes it (`1252`).
    pub(crate) fn numbered(number: &str) -> Self {
        let Ok(n) = number.parse::<u32>() else { return Self::Ascii };
        let table = match n {
            65001 => return Self::Utf8,
            874 => encoding_rs::WINDOWS_874,
            932 => encoding_rs::SHIFT_JIS,
            949 => encoding_rs::EUC_KR,
            1250 => encoding_rs::WINDOWS_1250,
            1251 => encoding_rs::WINDOWS_1251,
            1252 => encoding_rs::WINDOWS_1252,
            1253 => encoding_rs::WINDOWS_1253,
            1254 => encoding_rs::WINDOWS_1254,
            1255 => encoding_rs::WINDOWS_1255,
            1256 => encoding_rs::WINDOWS_1256,
            1257 => encoding_rs::WINDOWS_1257,
            1258 => encoding_rs::WINDOWS_1258,
            _ => return Self::Ascii,
        };
        Self::Table(n, table)
    }

    /// Its number, for one whose table the app takes.
    pub(crate) fn number(self) -> Option<u32> {
        match self {
            Self::Utf8 => Some(65001),
            Self::Table(n, _) => Some(n),
            Self::Ascii => None,
        }
    }

    /// The bytes `s` takes in the code page, or the first character of `s` it does not give back
    /// unchanged.
    pub(crate) fn bytes(self, s: &str) -> Result<usize, char> {
        match self {
            Self::Utf8 => Ok(s.len()),
            Self::Ascii => s.chars().find(|c| !c.is_ascii()).map_or(Ok(s.len()), Err),
            Self::Table(_, table) => {
                s.chars().map(|c| if c.is_ascii() { Ok(1) } else { kept(table, c).ok_or(c) }).sum()
            }
        }
    }
}

/// The bytes non-ASCII character `c` takes in `table`, when the table holds it and reads those
/// bytes back as `c` (a table that writes a character like it, as Shift_JIS writes `¥` as the
/// byte of `\`, does not keep it).
fn kept(table: &'static Encoding, c: char) -> Option<usize> {
    let mut text = [0u8; 4];
    let text = c.encode_utf8(&mut text);
    let mut out = [0u8; 8];
    let (result, _, written) = table.new_encoder().encode_from_utf8_without_replacement(text, &mut out, true);
    if result != EncoderResult::InputEmpty {
        return None;
    }
    let back = table.decode_without_bom_handling_and_without_replacement(&out[..written])?;
    (back == *text).then_some(written)
}

#[cfg(test)]
mod tests;
