//! File helpers shared by everything datarig writes.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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
    write_atomically_named(path, bytes, private, &mut names)
}

/// [`write_atomically`], its temporary file named from `names`.
fn write_atomically_named(
    path: &Path,
    bytes: &[u8],
    private: bool,
    names: &mut dyn Iterator<Item = String>,
) -> io::Result<()> {
    let target = write_target(path)?;
    // Replaced, an open database would go on without a name.
    crate::held::check_replace(&target).map_err(io::Error::other)?;
    let dir = parent_of(&target);
    fs::create_dir_all(&dir)?;
    let (access, mode) = temp_access(&target, private)?;
    let (tmp, f) = create_temp_named(&dir, access, names)?;
    let result = write_then_rename(f, &tmp, &target, bytes, mode);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    sync_dir(&dir);
    Ok(())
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
) -> io::Result<()> {
    if let Some(mode) = mode {
        f.set_permissions(mode)?;
    }
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, target)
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
    create_temp_named(dir, access, &mut random_names())
}

/// Random parts of temporary file names.
fn random_names() -> impl Iterator<Item = String> {
    std::iter::repeat_with(|| uuid::Uuid::new_v4().simple().to_string())
}

/// [`create_temp`], the file named `.tmp-<n>` with `n` from `names`.
fn create_temp_named(
    dir: &Path,
    access: TempAccess,
    names: &mut dyn Iterator<Item = String>,
) -> io::Result<(PathBuf, fs::File)> {
    for n in names.take(TEMP_NAME_TRIES) {
        let tmp = dir.join(format!(".tmp-{n}"));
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
    let result = f.write_all(bytes).and_then(|()| f.sync_all()).and_then(|()| {
        drop(f);
        fs::rename(&tmp, path)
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
    let (tmp, mut f) = create_temp_named(&dir, TempAccess::Usual, names)?;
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
pub(crate) fn write_target(path: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Ok(t) => Ok(t),
        Err(e) => match fs::symlink_metadata(path) {
            // A link to a file that does not exist yet: create that file.
            Ok(m) if m.file_type().is_symlink() && e.kind() == io::ErrorKind::NotFound => {
                let to = fs::read_link(path)?;
                Ok(match path.parent() {
                    Some(dir) if to.is_relative() => dir.join(to),
                    _ => to,
                })
            }
            Ok(m) if m.file_type().is_symlink() => Err(e),
            // Not there yet (or not a link): write the path itself.
            _ => Ok(path.to_path_buf()),
        },
    }
}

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
