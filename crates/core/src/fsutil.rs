//! File helpers shared by everything datarig writes.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Replace the file at `path` with `bytes` so that a crash or a full disk never leaves a
/// half-written file:
///
/// 1. a symbolic link (dotfiles) is written through to its target;
/// 2. the bytes go to a new file of an unpredictable name in the same directory
///    ([`create_temp`]), which gets the original file's permissions (Unix mode), and are flushed
///    to disk;
/// 3. the temporary file is renamed over the target (`rename` replaces it on Windows too),
///    and on Unix the directory is synced so the rename itself survives a crash;
/// 4. on failure the temporary file is removed and the error returned; the target is untouched.
///
/// Missing parent directories are created.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically(path, bytes, false)
}

/// [`atomic_write`] for files that hold secrets: the file is always written with mode 0600
/// (Unix), whatever the permissions of the file it replaces. On Windows it is the same as
/// [`atomic_write`] (the file inherits the directory's ACL).
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically(path, bytes, true)
}

fn write_atomically(path: &Path, bytes: &[u8], private: bool) -> io::Result<()> {
    let mut names = random_names();
    write_atomically_named(path, bytes, private, false, &mut || Ok(true), &mut names).map(drop)
}

/// [`atomic_write`], unless the file no longer holds `expected` (`None`: it is not there) right
/// before it is replaced: then nothing is written and the answer is `false`. `locked`: the caller
/// holds the lock of the folder ([`LOCKED_NAME`]). `private`: as [`atomic_write_private`].
fn atomic_write_over(
    path: &Path,
    expected: Option<&[u8]>,
    bytes: &[u8],
    private: bool,
    locked: bool,
) -> io::Result<bool> {
    let mut still = || match fs::read(path) {
        Ok(now) => Ok(expected == Some(now.as_slice())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(expected.is_none()),
        Err(e) => Err(e),
    };
    write_atomically_named(path, bytes, private, locked, &mut still, &mut random_names())
}

/// How long [`change`] waits for another process that changes a file of the same folder.
pub const LOCK_WAIT: Duration = Duration::from_secs(2);
/// How often [`change`] starts again because the file changed under it.
const CHANGE_TRIES: usize = 5;
/// An editor may move the file away before it puts the new one there.
pub(crate) const GONE_WAIT: Duration = Duration::from_millis(100);

/// How long the tries to read a file that is refused for now, and then those to replace it, wait
/// together ([`Patience`]). Less than a second for both, as the interface waits meanwhile.
const REFUSED_WAIT: Duration = Duration::from_millis(450);

/// On Windows a file cannot be read or replaced for as long as another program (a virus scanner, an
/// indexer) has it open without sharing it, usually for some milliseconds. What is refused for that is
/// tried again, for as long as is `left`.
struct Patience {
    left: Duration,
    /// Whether an error may be of that kind.
    for_now: fn(&io::Error) -> bool,
}

impl Patience {
    fn new() -> Self {
        Self { left: REFUSED_WAIT, for_now: refused_for_now }
    }

    fn run<T>(&mut self, mut step: impl FnMut() -> io::Result<T>) -> io::Result<T> {
        let mut wait = Duration::from_millis(10);
        loop {
            match step() {
                Err(e) if !self.left.is_zero() && (self.for_now)(&e) => {
                    let now = wait.min(self.left);
                    std::thread::sleep(now);
                    self.left -= now;
                    wait *= 2;
                }
                done => return done,
            }
        }
    }
}

/// Access denied (also when the rights are missing for good), a sharing violation, a lock violation.
fn refused_for_now(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33))
}

/// A failed file operation with the step it was: the system's words alone do not tell it.
#[derive(Debug)]
struct AtStep {
    step: &'static str,
    error: io::Error,
}

impl std::fmt::Display for AtStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not {}: {}", self.step, self.error)
    }
}

impl std::error::Error for AtStep {}

/// The error of `step`, of the same kind.
fn at(step: &'static str) -> impl Fn(io::Error) -> io::Error {
    move |error| io::Error::new(error.kind(), AtStep { step, error })
}

/// Why [`change`] wrote nothing.
#[derive(Debug)]
pub enum ChangeError<E> {
    /// Another process held the lock for all of [`LOCK_WAIT`].
    Locked,
    /// The file changed each time between the read and the write.
    Changing,
    /// It could not be read (or is not UTF-8) or written.
    Io(io::Error),
    /// `edit` refused.
    Refused(E),
}

/// Change a file that other processes change too: `edit` gets the text it has now (`None`: there is
/// no file) and answers the new one (`None`: nothing to write), and something for the caller.
///
/// From the read to the write the file's folder is locked ([`lock_folder_of`]), so everybody who
/// changes it this way takes turns. For those who do not (an editor, an older datarig), and where
/// there are no locks, the file is looked at once more right before it is replaced: if it changed,
/// `edit` is called again with the new text. It may so be called several times.
///
/// The write is [`atomic_write`]'s: whole or not at all, through a symbolic link, the file's
/// permissions kept, missing folders made. `known`: there was a file before, so when there is none
/// it is looked for again a moment later.
pub fn change<T, E>(
    path: &Path,
    known: bool,
    edit: impl FnMut(Option<&str>) -> Result<(Option<String>, T), E>,
) -> Result<T, ChangeError<E>> {
    change_as(path, known, false, edit)
}

/// [`change`] for a file that holds secrets: written with mode 0600, as by [`atomic_write_private`].
pub fn change_private<T, E>(
    path: &Path,
    edit: impl FnMut(Option<&str>) -> Result<(Option<String>, T), E>,
) -> Result<T, ChangeError<E>> {
    change_as(path, false, true, edit)
}

fn change_as<T, E>(
    path: &Path,
    known: bool,
    private: bool,
    mut edit: impl FnMut(Option<&str>) -> Result<(Option<String>, T), E>,
) -> Result<T, ChangeError<E>> {
    let io = ChangeError::Io;
    let target = write_target(path).map_err(at("follow the link")).map_err(io)?;
    fs::create_dir_all(parent_of(&target)).map_err(at("make the folder")).map_err(io)?;
    let mut patience = Patience::new();
    let mut read = || patience.run(|| read_if_there(&target)).map_err(at("read the file"));
    let lock = lock_folder_of(&target, LOCK_WAIT).map_err(|_| ChangeError::Locked)?;
    for _ in 0..CHANGE_TRIES {
        let mut now = read().map_err(io)?;
        if now.is_none() && known {
            std::thread::sleep(GONE_WAIT);
            now = read().map_err(io)?;
        }
        let (text, answer) = edit(now.as_deref()).map_err(ChangeError::Refused)?;
        let Some(text) = text.filter(|t| now.as_ref() != Some(t)) else { return Ok(answer) };
        let expected = now.as_deref().map(str::as_bytes);
        if atomic_write_over(&target, expected, text.as_bytes(), private, lock.is_some()).map_err(io)? {
            return Ok(answer);
        }
    }
    Err(ChangeError::Changing)
}

/// The name of a new file that is written while its folder is locked, before and after its random
/// part. Only who holds the lock makes one, so who has the lock knows that nobody is writing it.
/// Never give this name to a file that is written without the lock.
const LOCKED_NAME: (&str, &str) = (".datarig-", ".tmp");

/// How old a file must be to be removed by [`remove_leftovers`]: in case it is on a network folder
/// whose locks do not reach the other machine.
const LEFT_FOR: Duration = Duration::from_secs(10 * 60);

/// Remove what a datarig that was killed while it changed `path` ([`change`]) left beside it: a copy
/// of the file. Only what is certainly that goes, and what nobody is writing:
///
/// 1. the folder's lock is free, and held here meanwhile; it is not waited for;
/// 2. the name is one that only a holder of that lock gives ([`LOCKED_NAME`]);
/// 3. it is a plain file of this user, and nothing was written to it for [`LEFT_FOR`].
///
/// Anything that cannot be told leaves the file. The names of older versions (`.tmp-…`) are not
/// removed: other programs use such names too, and those versions wrote some without the lock.
pub fn remove_leftovers(path: &Path) {
    remove_left_for(path, LEFT_FOR);
}

/// [`remove_leftovers`], of what nothing was written to for `age`.
fn remove_left_for(path: &Path, age: Duration) {
    // The folder that the file is really in, as for a write.
    let Ok(target) = write_target(path) else { return };
    let Ok(Some(_lock)) = lock_folder_of(&target, Duration::ZERO) else { return };
    let Ok(all) = fs::read_dir(parent_of(&target)) else { return };
    for e in all.flatten().filter(|e| e.file_name().to_str().is_some_and(is_locked_name)) {
        // Of the name itself, never of what a link there leads to.
        if fs::symlink_metadata(e.path()).is_ok_and(|m| is_left(&m, age)) {
            let _ = fs::remove_file(e.path());
        }
    }
}

fn is_locked_name(name: &str) -> bool {
    let random = name.strip_prefix(LOCKED_NAME.0).and_then(|n| n.strip_suffix(LOCKED_NAME.1));
    random.is_some_and(|n| n.len() == 32 && n.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

/// `m` is of a plain file of this user that nothing was written to for `age`. A time in the future, or
/// none, says nothing.
fn is_left(m: &fs::Metadata, age: Duration) -> bool {
    #[cfg(unix)]
    let mine = std::os::unix::fs::MetadataExt::uid(m) == rustix::process::geteuid().as_raw();
    #[cfg(not(unix))]
    let mine = true;
    let since = m.modified().ok().and_then(|t| std::time::SystemTime::now().duration_since(t).ok());
    is_plain_file(m) && mine && since.is_some_and(|since| since >= age)
}

/// The text of the file at `path`, links followed (`None`: there is none). Not of a pipe or a device,
/// which could keep the reader waiting for good, nor of a folder.
pub(crate) fn read_plain(path: &Path) -> io::Result<Option<String>> {
    Patience::new().run(|| match fs::metadata(path) {
        Ok(m) if !m.is_file() => Err(io::Error::new(io::ErrorKind::InvalidInput, "it is not a file")),
        Ok(_) => read_if_there(path),
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        Err(e) => Err(e),
    })
}

/// The text of the file at `path` (`None`: there is none).
pub(crate) fn read_if_there(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Waits until no other process holds the lock of the folder of `path` (links resolved), for `wait`
/// at most; held until the answer is dropped, or the process ends, however it does. `Err`: it is
/// still held. `Ok(None)`: there are no locks here (a network folder may have none).
///
/// The folder itself is locked, not a file: whatever leads to it (another spelling, a link,
/// another state folder) it is the same lock, and nothing is left behind.
#[cfg(unix)]
fn lock_folder_of(path: &Path, wait: Duration) -> io::Result<Option<fs::File>> {
    let Ok(f) = fs::File::open(parent_of(path)) else { return Ok(None) };
    Ok(wait_for_lock(wait, || f.try_lock())?.then_some(f))
}

/// A folder cannot be locked here: a file named after it in the user's temporary folder is.
#[cfg(not(unix))]
fn lock_folder_of(path: &Path, wait: Duration) -> io::Result<Option<fs::File>> {
    use std::hash::Hasher;
    let Ok(dir) = fs::canonicalize(parent_of(path)) else { return Ok(None) };
    let mut h = fnv::FnvHasher::default();
    h.write(dir.to_string_lossy().to_lowercase().as_bytes());
    let file = std::env::temp_dir().join(format!("datarig-{:016x}.lock", h.finish()));
    let Ok(f) = fs::OpenOptions::new().create(true).truncate(false).write(true).open(file) else { return Ok(None) };
    Ok(wait_for_lock(wait, || f.try_lock())?.then_some(f))
}

/// Whether there is a lock at all: `false` when the file system has none.
fn wait_for_lock(wait: Duration, mut lock: impl FnMut() -> Result<(), fs::TryLockError>) -> io::Result<bool> {
    let until = Instant::now() + wait;
    loop {
        match lock() {
            Ok(()) => return Ok(true),
            Err(fs::TryLockError::Error(_)) => return Ok(false),
            Err(fs::TryLockError::WouldBlock) if Instant::now() >= until => {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// [`write_atomically`], its temporary file named from `names`, and only if `still` says so right
/// before the rename: whether it was written. `locked`: see [`atomic_write_over`].
fn write_atomically_named(
    path: &Path,
    bytes: &[u8],
    private: bool,
    locked: bool,
    still: &mut dyn FnMut() -> io::Result<bool>,
    names: &mut dyn Iterator<Item = String>,
) -> io::Result<bool> {
    let target = write_target(path)?;
    // Replaced, an open database would go on without a name.
    crate::held::check_replace(&target).map_err(io::Error::other)?;
    let dir = parent_of(&target);
    fs::create_dir_all(&dir).map_err(at("make the folder"))?;
    let (access, mode) = temp_access(&target, private).map_err(at("look at the file"))?;
    let (tmp, f) = create_temp_named(&dir, access, locked, names).map_err(at("make a new file beside it"))?;
    let result = write_then_rename(f, &tmp, &target, bytes, mode, still);
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&tmp);
    }
    if result? {
        sync_dir(&dir);
        return Ok(true);
    }
    Ok(false)
}

/// How the temporary file for `target` is created, and the permissions it gets just before it
/// replaces `target`. A file that replaces another is owner-only until then, so it is never
/// more open than the file it replaces; a file that replaces nothing takes the usual
/// permissions (the umask's). A target that cannot be looked at is an error, never "not there".
#[cfg(unix)]
fn temp_access(target: &Path, private: bool) -> io::Result<(TempAccess, Option<fs::Permissions>)> {
    use std::os::unix::fs::PermissionsExt;
    if private {
        return Ok((TempAccess::OwnerOnly, Some(fs::Permissions::from_mode(0o600))));
    }
    match fs::metadata(target) {
        Ok(meta) => Ok((TempAccess::OwnerOnly, Some(meta.permissions()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((TempAccess::Usual, None)),
        Err(e) => Err(e),
    }
}

/// On Windows the file inherits the directory's ACL.
#[cfg(not(unix))]
fn temp_access(_target: &Path, _private: bool) -> io::Result<(TempAccess, Option<fs::Permissions>)> {
    Ok((TempAccess::Usual, None))
}

fn write_then_rename(
    mut f: fs::File,
    tmp: &Path,
    target: &Path,
    bytes: &[u8],
    mode: Option<fs::Permissions>,
    still: &mut dyn FnMut() -> io::Result<bool>,
) -> io::Result<bool> {
    if let Some(mode) = mode {
        f.set_permissions(mode)?;
    }
    f.write_all(bytes).and_then(|()| f.sync_all()).map_err(at("write the new file"))?;
    drop(f);
    // Looked at again before each try: somebody may have changed it while it was waited for.
    let mut patience = Patience::new();
    let replace = || Ok(still()? && fs::rename(tmp, target).map(|()| true)?);
    patience.run(replace).map_err(at("replace the file"))
}

/// Who may read a file made by [`create_temp`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempAccess {
    /// Only this user (mode 0600 on Unix), from the moment the file exists.
    OwnerOnly,
    /// The usual permissions of a new file (the umask's on Unix).
    Usual,
}

/// The names [`create_temp`] tries, before giving up.
const TEMP_NAME_TRIES: usize = 16;

/// Create a new file of an unpredictable name in `dir` (which must exist), and return its path
/// and the file open for writing. Nothing already at that name is ever opened, followed or
/// truncated: the file is created exclusively (`O_CREAT | O_EXCL`), which refuses a symbolic
/// link at the name even when it points nowhere. The name is short and does not include the
/// name of the file it is for, so that a long file name still fits.
pub fn create_temp(dir: &Path, access: TempAccess) -> io::Result<(PathBuf, fs::File)> {
    create_temp_named(dir, access, false, &mut random_names())
}

/// Random parts of temporary file names.
fn random_names() -> impl Iterator<Item = String> {
    std::iter::repeat_with(|| uuid::Uuid::new_v4().simple().to_string())
}

/// [`create_temp`], the file named `.tmp-<n>` with `n` from `names`, or by [`LOCKED_NAME`] when the
/// folder is `locked` by the caller.
fn create_temp_named(
    dir: &Path,
    access: TempAccess,
    locked: bool,
    names: &mut dyn Iterator<Item = String>,
) -> io::Result<(PathBuf, fs::File)> {
    for n in names.take(TEMP_NAME_TRIES) {
        let (before, after) = if locked { LOCKED_NAME } else { (".tmp-", "") };
        let tmp = dir.join(format!("{before}{n}{after}"));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if access == TempAccess::OwnerOnly {
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        }
        #[cfg(not(unix))]
        let _ = access;
        match opts.open(&tmp) {
            Ok(f) => return Ok((tmp, f)),
            // Someone else's: left alone.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

/// The directory of `path`: `.` for a bare file name.
pub(crate) fn parent_of(path: &Path) -> PathBuf {
    match path.parent().filter(|d| !d.as_os_str().is_empty()) {
        Some(d) => d.to_path_buf(),
        None => PathBuf::from("."),
    }
}

/// Replace the file at `path` with `bytes`, for a file only this user may read that is never
/// written anywhere else than at `path` itself:
///
/// 1. anything at `path` but a plain file (a symbolic link, one to nothing too, a folder, a
///    FIFO) is refused (`InvalidInput`) and left as it is;
/// 2. the bytes go to a new file of an unpredictable name in the same directory, created
///    exclusively and without following a link (a file or link already at that name is left
///    alone and another name tried), with mode 0600 from the moment it exists (Unix), and are
///    flushed to disk;
/// 3. that file is renamed over `path` (a link put there meanwhile is replaced, never followed)
///    and on Unix the directory is synced;
/// 4. on failure the new file is removed and the error returned; `path` is untouched.
///
/// Missing parent directories are created. Unlike [`atomic_write_private`], a link is never
/// written through.
pub fn replace_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_private_named(path, bytes, &mut random_names())
}

/// The names [`replace_private`] tries for its new file, before giving up.
const NEW_NAME_TRIES: usize = 16;

/// [`replace_private`], its new file named `.<name>.tmp-<n>` with `n` from `names`.
fn replace_private_named(path: &Path, bytes: &[u8], names: &mut dyn Iterator<Item = String>) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if !is_plain_file(&m) => {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a plain file"));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let dir = parent_of(path);
    fs::create_dir_all(&dir)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut created = None;
    for n in names.take(NEW_NAME_TRIES) {
        let tmp = dir.join(format!(".{name}.tmp-{n}"));
        match create_private(&tmp) {
            Ok(f) => {
                created = Some((tmp, f));
                break;
            }
            // Someone else's: left alone.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    let Some((tmp, mut f)) = created else { return Err(io::Error::from(io::ErrorKind::AlreadyExists)) };
    let result = f.write_all(bytes).and_then(|()| f.sync_all()).map_err(at("write the new file")).and_then(|()| {
        drop(f);
        Patience::new().run(|| fs::rename(&tmp, path)).map_err(at("replace the file"))
    });
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    sync_dir(&dir);
    Ok(())
}

/// Create `path` as a new file (never one already there, never through a link) that only this
/// user may read: mode 0600 on Unix from the moment it exists.
fn create_private(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(no_follow_flags());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(no_follow_flags());
    }
    let f = opts.open(path)?;
    // A umask may have taken more away: exactly 0600, on this very file.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(f)
}

/// Open `path` for reading without following a symbolic link at it and without waiting for a
/// writer (a FIFO). On Unix opening a link fails; on Windows the link (any reparse point) itself
/// is opened, never what it points to. Check what was opened with [`is_plain_file`] on
/// `File::metadata` before reading.
pub fn open_no_follow(path: &Path) -> io::Result<fs::File> {
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(no_follow_flags() | rustix::fs::OFlags::NONBLOCK.bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(no_follow_flags());
    }
    opts.open(path)
}

/// Whether `m` (from `symlink_metadata` or an open file) is a plain file: not a folder, a
/// symbolic link, a FIFO or a device, and on Windows not a reparse point of any kind (a link,
/// a junction, a placeholder).
pub fn is_plain_file(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        plain_file_attributes(m.file_type().is_file(), m.file_attributes())
    }
    #[cfg(not(windows))]
    m.file_type().is_file()
}

/// `O_NOFOLLOW` for `OpenOptionsExt::custom_flags`.
#[cfg(unix)]
fn no_follow_flags() -> i32 {
    rustix::fs::OFlags::NOFOLLOW.bits() as i32
}

/// `FILE_FLAG_OPEN_REPARSE_POINT` for `OpenOptionsExt::custom_flags`: a link (any reparse
/// point) is opened itself, never what it points to.
#[cfg(any(windows, test))]
fn no_follow_flags_windows() -> u32 {
    FILE_FLAG_OPEN_REPARSE_POINT
}

#[cfg(windows)]
fn no_follow_flags() -> u32 {
    no_follow_flags_windows()
}

/// The Windows `CreateFileW` flag of that name.
#[cfg(any(windows, test))]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// The Windows file attribute of that name.
#[cfg(any(windows, test))]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// A plain file on Windows: a file by its type and no reparse point by its `attributes`.
#[cfg(any(windows, test))]
fn plain_file_attributes(is_file: bool, attributes: u32) -> bool {
    is_file && attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

/// Write a new file at `path`, never replacing anything already there (an `AlreadyExists`
/// error then). The bytes go to a temporary file first, which is flushed and then hard-linked
/// into place, so the file appears complete or not at all and an existing one is never
/// touched. On a file system without hard links the file is created with `create_new`
/// (`O_EXCL`) and written in place (removed again when that fails). Missing parent
/// directories are created.
pub fn create_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    create_new_named(path, bytes, &mut random_names())
}

/// [`create_new`], its temporary file named from `names`.
fn create_new_named(path: &Path, bytes: &[u8], names: &mut dyn Iterator<Item = String>) -> io::Result<()> {
    let dir = parent_of(path);
    fs::create_dir_all(&dir)?;
    let (tmp, mut f) = create_temp_named(&dir, TempAccess::Usual, false, names)?;
    let result = (|| {
        f.write_all(bytes)?;
        f.sync_all()?;
        match fs::hard_link(&tmp, path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
            // No hard links here: create it exclusively and write it in place.
            Err(_) => {
                let mut f = fs::OpenOptions::new().write(true).create_new(true).open(path)?;
                let written = f.write_all(bytes).and_then(|()| f.sync_all());
                if written.is_err() {
                    let _ = fs::remove_file(path);
                }
                written
            }
        }
    })();
    drop(f);
    let _ = fs::remove_file(&tmp);
    if result.is_ok() {
        sync_dir(&dir);
    }
    result
}

/// Rename `from` to `to`, never replacing anything at `to` (an `AlreadyExists` error then;
/// `fs::rename` alone would silently replace a file). A file is hard-linked to its new name
/// and then unlinked from the old one; a folder, a symbolic link, or a file on a file system
/// without hard links is renamed after checking that `to` is free (an error while checking is
/// an error, never "free").
pub fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    if fs::symlink_metadata(from)?.is_file() {
        match fs::hard_link(from, to) {
            Ok(()) => {
                if let Err(e) = fs::remove_file(from) {
                    let _ = fs::remove_file(to);
                    return Err(e);
                }
                if let Some(d) = to.parent() {
                    sync_dir(d);
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(_) => {}
        }
    }
    match fs::symlink_metadata(to) {
        Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    fs::rename(from, to)
}

/// Make the folder `dir`, and the folders on the way, private to this user: created `0700`;
/// one that is there already (an older version, another tool, a lax umask) is restricted to
/// `0700` when this user owns it and refused when another user does or it cannot be
/// restricted ([`is_not_private`] tells that refusal). On Windows the folder inherits its
/// parent's ACL.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    #[cfg(unix)]
    make_private(dir, rustix::process::geteuid().as_raw())?;
    Ok(())
}

/// Make `dir`, which may have been there already, private to user `uid`: restricted to
/// `0700` when `uid` owns it, refused ([`NotPrivate`]) when another user does or it cannot be
/// restricted.
#[cfg(unix)]
pub(crate) fn make_private(dir: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = fs::metadata(dir)?;
    if meta.uid() != uid {
        return Err(NotPrivate::error(format!("owned by user {}, not {uid}", meta.uid())));
    }
    if meta.mode() & 0o077 != 0 {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| NotPrivate::error(format!("mode {:o} could not be restricted: {e}", meta.mode() & 0o777)))?;
    }
    Ok(())
}

/// A folder datarig keeps private data in is not private to this user (see [`make_private`]).
#[derive(Debug)]
struct NotPrivate(String);

impl NotPrivate {
    #[cfg(unix)]
    fn error(why: String) -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, NotPrivate(why))
    }
}

impl std::fmt::Display for NotPrivate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the folder is not private: {}", self.0)
    }
}

impl std::error::Error for NotPrivate {}

/// `e` is [`create_private_dir`]'s refusal of a folder that is not private to this user.
pub fn is_not_private(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<NotPrivate>())
}

/// The file a write of `path` goes to: `path` itself, or the file a symbolic link at `path`
/// points to (a dotfiles link is written through, never replaced by a plain file). A link that
/// cannot be resolved for another reason than a missing target is an error.
///
/// The file itself is not opened for it, as `canonicalize` does: when it is replaced at that moment,
/// Windows gives the path of the old, deleted file, and nothing can be written there.
pub(crate) fn write_target(path: &Path) -> io::Result<PathBuf> {
    let mut at = path.to_path_buf();
    for _ in 0..LINKS {
        match fs::symlink_metadata(&at) {
            Ok(m) if m.file_type().is_symlink() => {
                let to = fs::read_link(&at)?;
                at = if to.is_relative() { parent_of(&at).join(to) } else { to };
            }
            // Not there yet, or not a link: write the path itself.
            Ok(_) => return Ok(at),
            Err(e) if e.kind() == io::ErrorKind::NotFound || at == path => return Ok(at),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidInput, "too many links"))
}

/// The path of the file that `path` leads to, links followed, as the file system writes it.
///
/// Windows opens the file for that. When another program replaces it at that moment, the answer is the
/// path of the old one: in the folder of deleted files, or under the name it was moved to. So an answer
/// counts once the next one is the same. A file that is replaced all the time is an error
/// ([`io::ErrorKind::ResourceBusy`]).
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    match cfg!(windows) {
        true => settled(|| fs::canonicalize(path), refused_for_now),
        false => fs::canonicalize(path),
    }
}

/// How often [`settled`] asks.
const LOOKS: usize = 20;

/// What `look` says twice in a row. A failure that is `passing` is looked past.
fn settled(mut look: impl FnMut() -> io::Result<PathBuf>, passing: impl Fn(&io::Error) -> bool) -> io::Result<PathBuf> {
    let (mut last, mut failed) = (None, None);
    for _ in 0..LOOKS {
        match look() {
            Ok(now) if last.as_ref() == Some(&now) => return Ok(now),
            Ok(now) => (last, failed) = (Some(now), None),
            Err(e) if passing(&e) => {
                (last, failed) = (None, Some(e));
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    Err(failed.unwrap_or_else(|| io::ErrorKind::ResourceBusy.into()))
}

/// How many links [`write_target`] follows, as Linux does.
const LINKS: usize = 40;

/// Where to move a file aside as a backup: `path` when nothing is there, else the first free
/// `<path>.<n>` (n = 2, 3, …), so an older backup is never replaced. A name that cannot be
/// looked at counts as taken. Move with [`rename_new`], which refuses a taken name anyway.
pub fn free_backup(path: &Path) -> PathBuf {
    let taken = |p: &Path| !matches!(fs::symlink_metadata(p), Err(e) if e.kind() == io::ErrorKind::NotFound);
    if !taken(path) {
        return path.to_path_buf();
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{name}.{n}"))).find(|p| !taken(p)).unwrap_or_default()
}

/// Make a rename in `dir` durable (Unix). Best effort: some file systems refuse it, and the
/// data itself is already on disk.
pub fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests;
