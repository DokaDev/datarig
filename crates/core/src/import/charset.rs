//! The encodings a file can be read in. Only UTF-8 and UTF-16 with its byte order mark are told by the
//! file; any other is chosen by the user, never guessed: many bytes are text in several of them.

use super::Why;
use encoding_rs as e;

/// The encoding of a file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Charset {
    /// As its first bytes say: UTF-16 with its byte order mark, else UTF-8.
    #[default]
    ByMark,
    /// UTF-16 without a mark, the low byte first or the high one.
    Utf16Le,
    Utf16Be,
    /// An encoding from before Unicode ([`CHOICES`]).
    Old(&'static e::Encoding),
}

/// Where an old encoding is used, to find it in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Script {
    Korean,
    Japanese,
    SimplifiedChinese,
    TraditionalChinese,
    WesternEuropean,
    CentralEuropean,
    Cyrillic,
    Greek,
    Turkish,
    Hebrew,
    Arabic,
    Baltic,
    Vietnamese,
    Thai,
}

/// The old encodings to choose from, with the names they are known by.
pub const CHOICES: [(&e::Encoding, &str, Script); 19] = [
    (e::EUC_KR, "CP949 (EUC-KR)", Script::Korean),
    (e::SHIFT_JIS, "Shift_JIS (CP932)", Script::Japanese),
    (e::EUC_JP, "EUC-JP", Script::Japanese),
    (e::GB18030, "GB18030 (GBK)", Script::SimplifiedChinese),
    (e::BIG5, "Big5", Script::TraditionalChinese),
    (e::WINDOWS_1252, "Windows-1252 (Latin-1)", Script::WesternEuropean),
    (e::ISO_8859_15, "ISO 8859-15", Script::WesternEuropean),
    (e::WINDOWS_1250, "Windows-1250", Script::CentralEuropean),
    (e::ISO_8859_2, "ISO 8859-2", Script::CentralEuropean),
    (e::WINDOWS_1251, "Windows-1251", Script::Cyrillic),
    (e::KOI8_R, "KOI8-R", Script::Cyrillic),
    (e::WINDOWS_1253, "Windows-1253", Script::Greek),
    (e::WINDOWS_1254, "Windows-1254", Script::Turkish),
    (e::WINDOWS_1255, "Windows-1255", Script::Hebrew),
    (e::WINDOWS_1256, "Windows-1256", Script::Arabic),
    (e::WINDOWS_1257, "Windows-1257", Script::Baltic),
    (e::WINDOWS_1258, "Windows-1258", Script::Vietnamese),
    (e::WINDOWS_874, "Windows-874 (TIS-620)", Script::Thai),
    (e::MACINTOSH, "Mac Roman", Script::WesternEuropean),
];

impl Charset {
    /// Its name; `None` for [`Charset::ByMark`], which has none until the file is read.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::ByMark => None,
            Self::Utf16Le => Some("UTF-16 LE"),
            Self::Utf16Be => Some("UTF-16 BE"),
            Self::Old(old) => Some(CHOICES.iter().find(|c| c.0 == old).map_or(old.name(), |c| c.1)),
        }
    }
}

/// How the bytes of a file become text.
pub(super) enum Decode {
    Utf8,
    Utf16(fn([u8; 2]) -> u16),
    Old(Charset, Box<e::Decoder>),
}

/// The longest byte order mark.
pub(super) const LONGEST_MARK: usize = 4;

impl Decode {
    /// How a file that starts with `bytes` is read in `charset`, and how long its byte order mark is. A
    /// mark of another encoding than the one chosen is refused: read so, the file would be wrong from its
    /// first name on.
    pub(super) fn of(charset: Charset, bytes: &[u8]) -> Result<(Self, usize), Why> {
        const LE: fn([u8; 2]) -> u16 = u16::from_le_bytes;
        const BE: fn([u8; 2]) -> u16 = u16::from_be_bytes;
        // UTF-32's little-endian mark starts with UTF-16's.
        let marked = match bytes {
            [0xFF, 0xFE, 0, 0, ..] | [0, 0, 0xFE, 0xFF, ..] => return Err(Why::Utf32),
            [0xEF, 0xBB, 0xBF, ..] => Some((Self::Utf8, 3)),
            [0xFF, 0xFE, ..] => Some((Self::Utf16(LE), 2)),
            [0xFE, 0xFF, ..] => Some((Self::Utf16(BE), 2)),
            _ => None,
        };
        let chosen = match (charset, &marked) {
            (Charset::ByMark, _) => return Ok(marked.unwrap_or((Self::Utf8, 0))),
            (Charset::Utf16Le, Some((Self::Utf16(_), 2))) if bytes[0] == 0xFF => return Ok((Self::Utf16(LE), 2)),
            (Charset::Utf16Be, Some((Self::Utf16(_), 2))) if bytes[0] == 0xFE => return Ok((Self::Utf16(BE), 2)),
            (_, Some(_)) => return Err(Why::OtherMark(charset)),
            (Charset::Utf16Le, None) => Self::Utf16(LE),
            (Charset::Utf16Be, None) => Self::Utf16(BE),
            (Charset::Old(old), None) => Self::Old(charset, Box::new(old.new_decoder_without_bom_handling())),
        };
        Ok((chosen, 0))
    }
}

/// Decode `raw`, the next bytes of the file (`last`: its last), after `text`. `false`: the bytes after
/// the text given are none in this encoding.
pub(super) fn old(decoder: &mut e::Decoder, raw: &[u8], last: bool, text: &mut String) -> bool {
    let start = text.len();
    text.reserve(decoder.max_utf8_buffer_length_without_replacement(raw.len()).unwrap_or(4 * raw.len() + 16));
    let (result, _) = decoder.decode_to_string_without_replacement(raw, text, last);
    // The tables give some bytes that mean nothing a control character or a private one instead of
    // refusing them: such text would go into the table without a word.
    let nothing = |c: char| matches!(c, '\u{80}'..='\u{9f}' | '\u{e000}'..='\u{f8ff}');
    if let Some(at) = text[start..].find(nothing) {
        text.truncate(start + at);
        return false;
    }
    result == e::DecoderResult::InputEmpty
}

#[cfg(test)]
mod tests;
