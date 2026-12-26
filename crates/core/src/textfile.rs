//! Text files: SQL files from anywhere on disk, and saved queries. A file is read whole and
//! decoded, never lossily, and written back as it was found.
//!
//! * **Encodings.** UTF-8, with or without a byte order mark, and UTF-16 (little or big
//!   endian) behind its byte order mark, decoded strictly. Anything else is refused: a UTF-32
//!   byte order mark, UTF-16 with an unpaired surrogate, bytes that are not UTF-8. The byte
//!   order mark is taken off for editing, so it never reaches a server, and written back.
//! * **Line endings.** All LF, or no line break at all: kept as is. All CRLF: edited as LF
//!   and written back as CRLF. LF and CRLF mixed, or a CR on its own: kept byte for byte (a
//!   CR stays in its line).
//! * **Versions.** A version of a file is its [`Stamp`] (modification time and length) and a
//!   [`hash`] of its bytes ([`Seen`]), so a change of the same length within the same second
//!   is seen too. The hash is kept in `workspace.toml`: it is FNV-1a (64 bits), the same on
//!   every build and platform.
//! * **Reads** ([`read`]) follow a link and take a regular file only. A file from disk
//!   ([`Rules::DISK`]) needs a UTF-8 path, as it is kept in `workspace.toml`, and at most
//!   [`MAX_LEN`] bytes; a saved query has no cap.
//! * **Writes** ([`write`]) first check that the file is the version the caller last saw
//!   ([`Expect`]), then refuse a file without write permission and a folder that is not there
//!   or cannot be written (permissions are never changed), then go through [`atomic_write`]:
//!   a temporary file renamed into place, written through a link to its target and keeping
//!   the Unix mode. Accepted: a hard link is split, and ACLs and extended attributes are not
//!   carried over. A new file that must not replace anything goes through [`create_new`], so
//!   a file made there meanwhile is never replaced either.
//! * **Errors** ([`FileError`]) name the path and what went wrong, never the file's text.

pub mod path;

use crate::fsutil::{atomic_write, create_new, parent_of, write_target};
use crate::held;
use std::borrow::Cow;
use std::fmt;
use std::fs;
use std::hash::Hasher;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most bytes a file from disk may have: a larger one is refused, naming its size and
/// this limit. Saved queries have no cap.
pub const MAX_LEN: u64 = 20 * 1024 * 1024;

const BOM_UTF8: &[u8] = b"\xEF\xBB\xBF";
const BOM_UTF16_LE: &[u8] = b"\xFF\xFE";
const BOM_UTF16_BE: &[u8] = b"\xFE\xFF";
const BOM_UTF32_LE: &[u8] = b"\xFF\xFE\x00\x00";
const BOM_UTF32_BE: &[u8] = b"\x00\x00\xFE\xFF";

/// How a file's text is stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    /// UTF-8 without a byte order mark.
    #[default]
    Utf8,
    /// UTF-8 behind a byte order mark.
    Utf8Bom,
    /// UTF-16, little endian, behind its byte order mark.
    Utf16Le,
    /// UTF-16, big endian, behind its byte order mark.
    Utf16Be,
}

/// How a file's lines end.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LineEnding {
    /// LF, or no line break at all: the text is edited as the file holds it.
    #[default]
    Lf,
    /// CRLF at every line break: edited as LF, written back as CRLF.
    Crlf,
    /// LF and CRLF mixed, or a CR on its own: kept byte for byte (a CR stays in its line).
    Mixed,
}

/// How a file is written back: as it was found. A new file is UTF-8 with LF line breaks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Format {
    pub encoding: Encoding,
    pub line_ending: LineEnding,
}

/// What tells versions of a file apart at a glance: its modification time and length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    pub mtime: Option<SystemTime>,
    pub len: u64,
}

impl Stamp {
    /// The stamp of the file at `path` now, a link followed (`None`: nothing there, a link to
    /// nothing, or not a regular file).
    pub fn of(path: &Path) -> Option<Stamp> {
        fs::metadata(path).ok().filter(fs::Metadata::is_file).map(|m| Stamp::from_meta(&m))
    }

    fn from_meta(m: &fs::Metadata) -> Stamp {
        Stamp { mtime: m.modified().ok(), len: m.len() }
    }

    /// The modification time in nanoseconds from the Unix epoch, as `workspace.toml` keeps it
    /// (`None`: there is none, or it is out of range).
    pub fn mtime_nanos(&self) -> Option<i64> {
        let t = self.mtime?;
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_nanos()).ok(),
            Err(e) => i64::try_from(e.duration().as_nanos()).ok().map(|n| -n),
        }
    }

    /// A stamp as `workspace.toml` keeps it: [`Stamp::mtime_nanos`] and the length.
    pub fn from_nanos(mtime: Option<i64>, len: u64) -> Stamp {
        let mtime = mtime.and_then(|n| match u64::try_from(n) {
            Ok(n) => UNIX_EPOCH.checked_add(Duration::from_nanos(n)),
            Err(_) => UNIX_EPOCH.checked_sub(Duration::from_nanos(n.unsigned_abs())),
        });
        Stamp { mtime, len }
    }
}

/// A version of a file: its stamp and the [`hash`] of its bytes, which tells a change of the
/// same length within the same second (the stamp alone would not).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub stamp: Stamp,
    pub hash: u64,
}

/// The hash of a file's bytes: FNV-1a, 64 bits. It is kept in `workspace.toml`, so it must be
/// the same on every build and platform, which [`std::hash::DefaultHasher`] is not.
pub fn hash(bytes: &[u8]) -> u64 {
    let mut h = fnv::FnvHasher::default();
    h.write(bytes);
    h.finish()
}

/// A text file as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    /// The text to edit: no byte order mark, and LF line breaks when every one was CRLF.
    pub text: String,
    /// How it is written back.
    pub format: Format,
    /// The version read.
    pub seen: Seen,
}

/// What a read accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// The most bytes the file may have (`None`: any number).
    pub max_len: Option<u64>,
    /// The path must be UTF-8, as it is kept in `workspace.toml`.
    pub utf8_path: bool,
}

impl Rules {
    /// A file from anywhere on disk: a UTF-8 path, at most [`MAX_LEN`] bytes.
    pub const DISK: Rules = Rules { max_len: Some(MAX_LEN), utf8_path: true };
    /// A saved query: any size, as before, at the store's own path.
    pub const SAVED_QUERY: Rules = Rules { max_len: None, utf8_path: false };
}

/// Why a file was not read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The path is not UTF-8.
    PathNotUtf8,
    /// Not a regular file: a folder, a device, a pipe.
    NotAFile,
    /// More bytes than the limit: the file's length and the limit.
    TooBig { len: u64, limit: u64 },
    /// Not UTF-8 text, and no UTF-16 byte order mark.
    NotUtf8,
    /// A UTF-16 byte order mark, then something that is not UTF-16: an unpaired surrogate, or
    /// an odd number of bytes.
    BadUtf16,
    /// A UTF-32 byte order mark: not an encoding datarig edits.
    Utf32,
    /// The file changed on disk since the version the caller last saw.
    Conflict,
    /// The file is gone since the caller last saw it (or a link there points to nothing).
    Missing,
    /// A file is there already (save as).
    Exists,
    /// The file may not be written: it has no write permission.
    ReadOnly,
    /// The folder may not be written: no file can be made in it.
    FolderReadOnly,
    /// The folder is not there.
    NoFolder,
    /// A SQLite database a session has open ([`crate::held`]), or its `-shm` file.
    OpenDatabase,
    /// The file system failed, with this kind of error.
    Io(io::ErrorKind),
}

impl Problem {
    /// The kind of io error closest to it, for callers that word io errors.
    pub fn io_kind(self) -> io::ErrorKind {
        match self {
            Problem::NotUtf8 | Problem::BadUtf16 | Problem::Utf32 => io::ErrorKind::InvalidData,
            Problem::TooBig { .. } => io::ErrorKind::FileTooLarge,
            Problem::PathNotUtf8 | Problem::NotAFile => io::ErrorKind::InvalidInput,
            Problem::Missing | Problem::NoFolder => io::ErrorKind::NotFound,
            Problem::Exists => io::ErrorKind::AlreadyExists,
            Problem::ReadOnly | Problem::FolderReadOnly => io::ErrorKind::PermissionDenied,
            Problem::Conflict | Problem::OpenDatabase => io::ErrorKind::Other,
            Problem::Io(kind) => kind,
        }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Problem::PathNotUtf8 => f.write_str("the path is not UTF-8"),
            Problem::NotAFile => f.write_str("not a regular file"),
            Problem::OpenDatabase => f.write_str("a SQLite database that is open in datarig"),
            Problem::TooBig { len, limit } => write!(f, "{len} bytes, more than the limit of {limit}"),
            Problem::NotUtf8 => f.write_str("not UTF-8 text"),
            Problem::BadUtf16 => f.write_str("not valid UTF-16 text"),
            Problem::Utf32 => f.write_str("UTF-32 text, which is not supported"),
            Problem::Conflict => f.write_str("changed on disk since it was read"),
            Problem::Missing => f.write_str("gone since it was read"),
            Problem::Exists => f.write_str("a file is there already"),
            Problem::ReadOnly => f.write_str("no write permission"),
            Problem::FolderReadOnly => f.write_str("the folder cannot be written"),
            Problem::NoFolder => f.write_str("the folder does not exist"),
            Problem::Io(kind) => write!(f, "{kind}"),
        }
    }
}

/// A file that was not read or written: its path and why. It never holds the file's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub path: PathBuf,
    pub problem: Problem,
}

impl FileError {
    fn at(path: &Path, problem: Problem) -> FileError {
        FileError { path: path.to_path_buf(), problem }
    }

    fn io(path: &Path, e: &io::Error) -> FileError {
        FileError::at(path, if held::is_held(e) { Problem::OpenDatabase } else { Problem::Io(e.kind()) })
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.problem)
    }
}

impl std::error::Error for FileError {}

/// For callers that take io errors: the problem's kind and words, without the path (the
/// caller names it, as it does for any io error).
impl From<FileError> for io::Error {
    fn from(e: FileError) -> io::Error {
        io::Error::new(e.problem.io_kind(), e.problem.to_string())
    }
}

/// Read the text file at `path` by `rules`: its text to edit, how to write it back and the
/// version read. It is looked at before it is opened (opening a pipe would wait for a
/// writer), and its stamp is the one of the file opened.
pub fn read(path: &Path, rules: Rules) -> Result<TextFile, FileError> {
    if rules.utf8_path && path.to_str().is_none() {
        return Err(FileError::at(path, Problem::PathNotUtf8));
    }
    let meta = fs::metadata(path).map_err(|e| FileError::io(path, &e))?;
    if !meta.is_file() {
        return Err(FileError::at(path, Problem::NotAFile));
    }
    let f = held::open(path).map_err(|e| FileError::io(path, &e))?;
    let meta = f.metadata().map_err(|e| FileError::io(path, &e))?;
    if !meta.is_file() {
        return Err(FileError::at(path, Problem::NotAFile));
    }
    let limit = rules.max_len.unwrap_or(u64::MAX);
    if meta.len() > limit {
        return Err(FileError::at(path, Problem::TooBig { len: meta.len(), limit }));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0));
    // A file that grows while it is read is read one byte past the limit at most.
    (&*f).take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| FileError::io(path, &e))?;
    if bytes.len() as u64 > limit {
        let len = f.metadata().map_or(bytes.len() as u64, |m| m.len());
        return Err(FileError::at(path, Problem::TooBig { len, limit }));
    }
    let seen = Seen { stamp: Stamp::from_meta(&meta), hash: hash(&bytes) };
    let (text, format) = decode(bytes).map_err(|p| FileError::at(path, p))?;
    Ok(TextFile { text, format, seen })
}

/// A file's bytes as text to edit, and how to write it back ([`encode`] gives the same bytes
/// back for the same text).
pub fn decode(mut bytes: Vec<u8>) -> Result<(String, Format), Problem> {
    let encoding = if bytes.starts_with(BOM_UTF32_LE) || bytes.starts_with(BOM_UTF32_BE) {
        return Err(Problem::Utf32);
    } else if bytes.starts_with(BOM_UTF8) {
        Encoding::Utf8Bom
    } else if bytes.starts_with(BOM_UTF16_LE) {
        Encoding::Utf16Le
    } else if bytes.starts_with(BOM_UTF16_BE) {
        Encoding::Utf16Be
    } else {
        Encoding::Utf8
    };
    let text = match encoding {
        Encoding::Utf8 | Encoding::Utf8Bom => {
            if encoding == Encoding::Utf8Bom {
                bytes.drain(..BOM_UTF8.len());
            }
            String::from_utf8(bytes).map_err(|_| Problem::NotUtf8)?
        }
        Encoding::Utf16Le => utf16(&bytes[BOM_UTF16_LE.len()..], u16::from_le_bytes)?,
        Encoding::Utf16Be => utf16(&bytes[BOM_UTF16_BE.len()..], u16::from_be_bytes)?,
    };
    let line_ending = line_ending(&text);
    let text = match line_ending {
        LineEnding::Crlf => text.replace("\r\n", "\n"),
        LineEnding::Lf | LineEnding::Mixed => text,
    };
    Ok((text, Format { encoding, line_ending }))
}

/// Strict UTF-16: an odd number of bytes or an unpaired surrogate is refused.
fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> Result<String, Problem> {
    if !bytes.len().is_multiple_of(2) {
        return Err(Problem::BadUtf16);
    }
    let units = bytes.chunks_exact(2).map(|c| unit([c[0], c[1]]));
    char::decode_utf16(units).collect::<Result<String, _>>().map_err(|_| Problem::BadUtf16)
}

/// How the lines of `text` end.
fn line_ending(text: &str) -> LineEnding {
    let b = text.as_bytes();
    if !b.contains(&b'\r') {
        return LineEnding::Lf;
    }
    let (mut crlf, mut other) = (0usize, 0usize);
    let mut i = 0;
    while i < b.len() {
        match (b[i], b.get(i + 1)) {
            (b'\r', Some(b'\n')) => {
                crlf += 1;
                i += 1;
            }
            (b'\r' | b'\n', _) => other += 1,
            _ => {}
        }
        i += 1;
    }
    if crlf > 0 && other == 0 { LineEnding::Crlf } else { LineEnding::Mixed }
}

/// The bytes of `text` written in `format`: the file's line endings, byte order mark and
/// encoding.
pub fn encode(text: &str, format: Format) -> Vec<u8> {
    let text = match format.line_ending {
        LineEnding::Crlf => Cow::Owned(crlf(text)),
        LineEnding::Lf | LineEnding::Mixed => Cow::Borrowed(text),
    };
    match format.encoding {
        Encoding::Utf8 => text.into_owned().into_bytes(),
        Encoding::Utf8Bom => [BOM_UTF8, text.as_bytes()].concat(),
        Encoding::Utf16Le => {
            BOM_UTF16_LE.iter().copied().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect()
        }
        Encoding::Utf16Be => {
            BOM_UTF16_BE.iter().copied().chain(text.encode_utf16().flat_map(u16::to_be_bytes)).collect()
        }
    }
}

/// `text` with a CR before every LF that has none.
fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.matches('\n').count());
    let mut rest = text;
    while let Some(i) = rest.find('\n') {
        out.push_str(&rest[..i]);
        if !rest[..i].ends_with('\r') {
            out.push('\r');
        }
        out.push('\n');
        rest = &rest[i + 1..];
    }
    out.push_str(rest);
    out
}

/// What is on disk at a path, next to a version last seen there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disk {
    /// That version.
    Same,
    /// Another version: its stamp or its bytes differ.
    Changed,
    /// No file: nothing there, a link to nothing, or something that is not a regular file.
    Gone,
}

/// Compare the file at `path` with the version `seen`: the stamp first, then, when the stamps
/// match, the hash of its bytes (a change of the same length within the same second).
pub fn check(path: &Path, seen: &Seen) -> Result<Disk, FileError> {
    let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if gone(&e) => return Ok(Disk::Gone),
        Err(e) => return Err(FileError::io(path, &e)),
    };
    if !meta.is_file() {
        return Ok(Disk::Gone);
    }
    if Stamp::from_meta(&meta) != seen.stamp {
        return Ok(Disk::Changed);
    }
    match held::read(path) {
        Ok(bytes) if hash(&bytes) == seen.hash => Ok(Disk::Same),
        Ok(_) => Ok(Disk::Changed),
        Err(e) if gone(&e) => Ok(Disk::Gone),
        Err(e) => Err(FileError::io(path, &e)),
    }
}

/// What a write expects to find at its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    /// The version last read or written there: a change since is [`Problem::Conflict`], a
    /// file gone [`Problem::Missing`].
    Seen(Seen),
    /// Whatever is there, or nothing: the user chose to overwrite a changed file, or to write
    /// a file that is gone again.
    Any,
    /// A path chosen to save as: a file there is [`Problem::Exists`], unless `replace` (the
    /// user said to replace it).
    New { replace: bool },
}

/// Write `text` in `format` to the file from disk at `path` (a UTF-8 path), once `path` is
/// what `expect` says, and return the version written. A file without write permission and a
/// folder that is not there or cannot be written are refused; nothing changes on disk then.
pub fn write(path: &Path, text: &str, format: Format, expect: Expect) -> Result<Seen, FileError> {
    if path.to_str().is_none() {
        return Err(FileError::at(path, Problem::PathNotUtf8));
    }
    match expect {
        Expect::Seen(seen) => match check(path, &seen)? {
            Disk::Same => {}
            Disk::Changed => return Err(FileError::at(path, Problem::Conflict)),
            Disk::Gone => return Err(FileError::at(path, Problem::Missing)),
        },
        Expect::Any => {}
        Expect::New { replace } => match fs::symlink_metadata(path) {
            // Before anybody is asked whether to replace it.
            Ok(_) if held::check_replace(path).is_err() => return Err(FileError::at(path, Problem::OpenDatabase)),
            Ok(_) if !replace => return Err(FileError::at(path, Problem::Exists)),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(FileError::io(path, &e)),
        },
    }
    writable(path)?;
    let bytes = encode(text, format);
    match expect {
        // A file made at the path meanwhile is never replaced: the new one is put in place
        // only where nothing is.
        Expect::New { replace: false } => create_new(path, &bytes).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => FileError::at(path, Problem::Exists),
            _ => FileError::io(path, &e),
        })?,
        _ => atomic_write(path, &bytes).map_err(|e| FileError::io(path, &e))?,
    }
    let stamp = Stamp::of(path).ok_or_else(|| FileError::at(path, Problem::Io(io::ErrorKind::NotFound)))?;
    Ok(Seen { stamp, hash: hash(&bytes) })
}

/// The file at `path` is there and has no write permission (a link is looked at through, as
/// [`atomic_write`] writes through it). Saved queries are not written over then, as files
/// from disk are not ([`Problem::ReadOnly`]).
pub fn read_only(path: &Path) -> bool {
    let Ok(target) = write_target(path) else { return false };
    fs::metadata(&target).is_ok_and(|m| m.is_file() && (m.permissions().readonly() || denied(&target)))
}

/// Refuse what a write must not do: replace something that is not a regular file or a file
/// without write permission, or make a file in a folder that is not there or cannot be
/// written. A link is looked at through, as [`atomic_write`] writes through it.
fn writable(path: &Path) -> Result<(), FileError> {
    let target = write_target(path).map_err(|e| FileError::io(path, &e))?;
    match fs::metadata(&target) {
        Ok(m) if !m.is_file() => return Err(FileError::at(path, Problem::NotAFile)),
        Ok(m) if m.permissions().readonly() || denied(&target) => {
            return Err(FileError::at(path, Problem::ReadOnly));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(FileError::io(path, &e)),
    }
    let folder = parent_of(&target);
    match fs::metadata(&folder) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(FileError::at(path, Problem::NoFolder)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(FileError::at(path, Problem::NoFolder)),
        Err(e) => return Err(FileError::io(path, &e)),
    }
    if denied(&folder) {
        return Err(FileError::at(path, Problem::FolderReadOnly));
    }
    Ok(())
}

/// This user may not write `path` (Unix: `access(W_OK)` says so). On Windows a file's
/// read-only attribute is its permissions' `readonly`, and anything else fails the write
/// itself.
#[cfg(unix)]
fn denied(path: &Path) -> bool {
    use rustix::io::Errno;
    matches!(rustix::fs::access(path, rustix::fs::Access::WRITE_OK), Err(Errno::ACCESS | Errno::PERM | Errno::ROFS))
}

#[cfg(not(unix))]
fn denied(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests;
