use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("datarig-textfile-{}-{tag}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn format(encoding: Encoding, line_ending: LineEnding) -> Format {
    Format { encoding, line_ending }
}

/// `text` as UTF-16 behind its byte order mark, little or big endian.
fn utf16(text: &str, big: bool) -> Vec<u8> {
    let mut out = if big { vec![0xFE, 0xFF] } else { vec![0xFF, 0xFE] };
    for u in text.encode_utf16() {
        out.extend(if big { u.to_be_bytes() } else { u.to_le_bytes() });
    }
    out
}

/// Files as they are on disk: a name, the bytes, the text to edit and how it is written back.
fn samples() -> Vec<(&'static str, Vec<u8>, &'static str, Format)> {
    use Encoding::*;
    use LineEnding::*;
    vec![
        ("lf", b"select 1;\nselect 2;\n".to_vec(), "select 1;\nselect 2;\n", format(Utf8, Lf)),
        ("crlf", b"select 1;\r\nselect 2;\r\n".to_vec(), "select 1;\nselect 2;\n", format(Utf8, Crlf)),
        (
            "mixed",
            b"select 1;\r\nselect 2;\nselect 3;\r\n".to_vec(),
            "select 1;\r\nselect 2;\nselect 3;\r\n",
            format(Utf8, Mixed),
        ),
        ("lone cr", b"select 1;\rselect 2;\n".to_vec(), "select 1;\rselect 2;\n", format(Utf8, Mixed)),
        ("utf-8 bom", b"\xEF\xBB\xBFselect 'caf\xC3\xA9';\n".to_vec(), "select 'caf\u{e9}';\n", format(Utf8Bom, Lf)),
        ("utf-8 bom crlf", b"\xEF\xBB\xBFselect 1;\r\n".to_vec(), "select 1;\n", format(Utf8Bom, Crlf)),
        // A character beyond the first plane: a surrogate pair in UTF-16.
        (
            "utf-16 le",
            utf16("select '\u{20ac}\u{1f600}';\r\n", false),
            "select '\u{20ac}\u{1f600}';\n",
            format(Utf16Le, Crlf),
        ),
        ("utf-16 be", utf16("select 1;\nselect 2;", true), "select 1;\nselect 2;", format(Utf16Be, Lf)),
        ("utf-16 bom only", utf16("", false), "", format(Utf16Le, Lf)),
        ("empty", Vec::new(), "", format(Utf8, Lf)),
        ("no final newline", b"select 1;\r\nselect 2;".to_vec(), "select 1;\nselect 2;", format(Utf8, Crlf)),
    ]
}

/// Each file reads as its text and how to write it, and written back unchanged it is the
/// same bytes, on disk too.
#[test]
fn round_trips_are_byte_exact() {
    let dir = temp_dir("round");
    for (name, bytes, text, fmt) in samples() {
        assert_eq!(decode(bytes.clone()), Ok((text.to_string(), fmt)), "{name}");
        assert_eq!(encode(text, fmt), bytes, "{name}");
        let path = dir.join(format!("{}.sql", name.replace(' ', "-")));
        fs::write(&path, &bytes).unwrap();
        let f = read(&path, Rules::DISK).unwrap();
        assert_eq!((f.text.as_str(), f.format), (text, fmt), "{name}");
        assert_eq!((Some(f.seen.stamp), f.seen.hash), (Stamp::of(&path), hash(&bytes)), "{name}");
        let seen = write(&path, &f.text, f.format, Expect::Seen(f.seen)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
        assert_eq!((Some(seen.stamp), seen.hash), (Stamp::of(&path), f.seen.hash), "{name}");
    }
    let _ = fs::remove_dir_all(&dir);
}

/// What is typed is written as the file holds the rest: new lines of a CRLF file get CRLF, a
/// UTF-16 file stays UTF-16 behind its byte order mark.
#[test]
fn an_edit_is_written_in_the_files_own_form() {
    let dir = temp_dir("edit");
    let path = dir.join("q.sql");
    for (bytes, typed, want) in [
        (b"select 1;\r\n".to_vec(), "select 2;\n", b"select 1;\r\nselect 2;\r\n".to_vec()),
        (b"\xEF\xBB\xBFselect 1;\n".to_vec(), "select 2;", b"\xEF\xBB\xBFselect 1;\nselect 2;".to_vec()),
        (utf16("select 1;\r\n", true), "select 2;\n", utf16("select 1;\r\nselect 2;\r\n", true)),
        (b"select 1;\r\nselect 2;\n".to_vec(), "select 3;\n", b"select 1;\r\nselect 2;\nselect 3;\n".to_vec()),
    ] {
        fs::write(&path, &bytes).unwrap();
        let f = read(&path, Rules::DISK).unwrap();
        write(&path, &format!("{}{typed}", f.text), f.format, Expect::Seen(f.seen)).unwrap();
        assert_eq!(fs::read(&path).unwrap(), want, "{:?}", f.format);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The hash is kept in workspace.toml: FNV-1a, 64 bits, the same on every build (its
/// published test values).
#[test]
fn the_hash_is_fnv_1a_64_bits() {
    assert_eq!(hash(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(hash(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(hash(b"foobar"), 0x8594_4171_f739_67e8);
}

/// A stamp comes back from what workspace.toml keeps of it.
#[test]
fn a_stamp_is_kept_as_nanoseconds_and_a_length() {
    let dir = temp_dir("stamp");
    let path = dir.join("q.sql");
    fs::write(&path, "select 1;\n").unwrap();
    let s = Stamp::of(&path).unwrap();
    assert_eq!(Stamp::from_nanos(s.mtime_nanos(), s.len), s);
    let before = Stamp { mtime: UNIX_EPOCH.checked_sub(Duration::from_nanos(1_500)), len: 3 };
    assert_eq!(before.mtime_nanos(), Some(-1_500));
    assert_eq!(Stamp::from_nanos(Some(-1_500), 3), before);
    assert_eq!(Stamp::from_nanos(None, 3), Stamp { mtime: None, len: 3 });
    assert_eq!(Stamp::of(&dir), None, "a folder has no stamp");
    let _ = fs::remove_dir_all(&dir);
}

/// Never a lossy read: text that is not UTF-8, UTF-16 that is not valid and UTF-32 are refused.
#[test]
fn text_that_cannot_be_read_exactly_is_refused() {
    let dir = temp_dir("refused");
    let path = dir.join("q.sql");
    for (name, bytes, problem) in [
        ("windows-1252", b"select 'caf\xE9';\n".to_vec(), Problem::NotUtf8),
        ("a utf-8 bom, then latin-1", b"\xEF\xBB\xBFcaf\xE9".to_vec(), Problem::NotUtf8),
        ("an unpaired high surrogate", vec![0xFF, 0xFE, 0x00, 0xD8, 0x41, 0x00], Problem::BadUtf16),
        ("an unpaired low surrogate", vec![0xFE, 0xFF, 0xDC, 0x00], Problem::BadUtf16),
        ("an odd number of bytes", vec![0xFF, 0xFE, 0x41], Problem::BadUtf16),
        ("utf-32 le", vec![0xFF, 0xFE, 0x00, 0x00, 0x41, 0x00, 0x00, 0x00], Problem::Utf32),
        ("utf-32 be", vec![0x00, 0x00, 0xFE, 0xFF, 0x00, 0x00, 0x00, 0x41], Problem::Utf32),
    ] {
        fs::write(&path, &bytes).unwrap();
        assert_eq!(read(&path, Rules::DISK), Err(FileError { path: path.clone(), problem }), "{name}");
        assert_eq!(io::Error::from(read(&path, Rules::SAVED_QUERY).unwrap_err()).kind(), io::ErrorKind::InvalidData);
    }
    assert_eq!(read(&dir, Rules::DISK).unwrap_err().problem, Problem::NotAFile);
    assert_eq!(read(&dir.join("none.sql"), Rules::DISK).unwrap_err().problem, Problem::Io(io::ErrorKind::NotFound));
    let _ = fs::remove_dir_all(&dir);
}

/// A file from disk opens at exactly [`MAX_LEN`] bytes and is refused one byte over it,
/// naming both sizes; a saved query has no cap.
#[test]
fn files_from_disk_are_capped_and_saved_queries_are_not() {
    let dir = temp_dir("cap");
    let path = dir.join("big.sql");
    let mut bytes = vec![b'-'; usize::try_from(MAX_LEN).unwrap()];
    fs::write(&path, &bytes).unwrap();
    assert_eq!(read(&path, Rules::DISK).unwrap().text.len() as u64, MAX_LEN);
    bytes.push(b'\n');
    fs::write(&path, &bytes).unwrap();
    let e = read(&path, Rules::DISK).unwrap_err();
    assert_eq!(e.problem, Problem::TooBig { len: MAX_LEN + 1, limit: MAX_LEN });
    assert!(e.to_string().contains("20971521 bytes, more than the limit of 20971520"), "{e}");
    assert_eq!(read(&path, Rules::SAVED_QUERY).unwrap().text.len() as u64, MAX_LEN + 1);
    let _ = fs::remove_dir_all(&dir);
}

/// A path that is not UTF-8 cannot be kept in workspace.toml: refused before anything is
/// looked at.
#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let path = temp_dir("path").join(std::ffi::OsStr::from_bytes(b"caf\xE9.sql"));
    assert_eq!(read(&path, Rules::DISK).unwrap_err().problem, Problem::PathNotUtf8);
    let e = write(&path, "select 1;\n", Format::default(), Expect::New { replace: false }).unwrap_err();
    assert_eq!(e.problem, Problem::PathNotUtf8);
    let _ = fs::remove_dir_all(path.parent().unwrap());
}

/// A change since the version seen is a conflict, even one of the same length within the
/// same second (the hash tells it); a file gone is missing, and is written again only when
/// asked.
#[test]
fn a_change_on_disk_is_a_conflict_and_a_file_gone_is_missing() {
    let dir = temp_dir("conflict");
    let path = dir.join("q.sql");
    fs::write(&path, "select 1;\n").unwrap();
    let f = read(&path, Rules::DISK).unwrap();
    assert_eq!(check(&path, &f.seen), Ok(Disk::Same));
    // The same length, the modification time set back: only the hash tells.
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "select 2;\n").unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();
    assert_eq!(Stamp::of(&path), Some(f.seen.stamp), "the stamp alone does not tell");
    assert_eq!(check(&path, &f.seen), Ok(Disk::Changed));
    let e = write(&path, "select 3;\n", f.format, Expect::Seen(f.seen)).unwrap_err();
    assert_eq!(e.problem, Problem::Conflict);
    assert_eq!(fs::read_to_string(&path).unwrap(), "select 2;\n", "left as it is");
    // Overwritten when the user says so; then another length is a conflict too.
    let seen = write(&path, "select 3;\n", f.format, Expect::Any).unwrap();
    fs::write(&path, "select 30;\n").unwrap();
    assert_eq!(write(&path, "x", f.format, Expect::Seen(seen)).unwrap_err().problem, Problem::Conflict);
    let seen = read(&path, Rules::DISK).unwrap().seen;
    fs::remove_file(&path).unwrap();
    assert_eq!(check(&path, &seen), Ok(Disk::Gone));
    assert_eq!(write(&path, "x", f.format, Expect::Seen(seen)).unwrap_err().problem, Problem::Missing);
    assert!(!path.exists(), "a file gone is not made again unless asked");
    write(&path, "select 4;\n", f.format, Expect::Any).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "select 4;\n");
    let _ = fs::remove_dir_all(&dir);
}

/// Save as onto another file that is there answers that it is there, unless the caller says
/// to replace it.
#[test]
fn save_as_onto_another_file_answers_exists_unless_told_to_replace() {
    let dir = temp_dir("exists");
    let other = dir.join("other.sql");
    fs::write(&other, "keep me\n").unwrap();
    let e = write(&other, "x", Format::default(), Expect::New { replace: false }).unwrap_err();
    assert_eq!(e.problem, Problem::Exists);
    assert_eq!(fs::read_to_string(&other).unwrap(), "keep me\n");
    write(&other, "replaced\n", Format::default(), Expect::New { replace: true }).unwrap();
    assert_eq!(fs::read_to_string(&other).unwrap(), "replaced\n");
    let new = dir.join("new.sql");
    let seen = write(&new, "select 1;\n", Format::default(), Expect::New { replace: false }).unwrap();
    assert_eq!(read(&new, Rules::DISK).unwrap().seen, seen);
    assert_eq!(
        write(&dir, "x", Format::default(), Expect::New { replace: true }).unwrap_err().problem,
        Problem::NotAFile
    );
    let e = write(&dir.join("none").join("q.sql"), "x", Format::default(), Expect::New { replace: false });
    assert_eq!(e.unwrap_err().problem, Problem::NoFolder, "a folder is never made");
    assert!(!dir.join("none").exists());
    let _ = fs::remove_dir_all(&dir);
}

/// A write goes through a link to its target, and the link stays a link. A link to nothing
/// is a file gone.
#[cfg(unix)]
#[test]
fn a_write_goes_through_a_link_which_stays_a_link() {
    let dir = temp_dir("link");
    let (target, link) = (dir.join("real.sql"), dir.join("link.sql"));
    fs::write(&target, "select 1;\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let f = read(&link, Rules::DISK).unwrap();
    assert_eq!(f.text, "select 1;\n");
    let seen = write(&link, "select 2;\n", f.format, Expect::Seen(f.seen)).unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "still a link");
    assert_eq!(fs::read_to_string(&target).unwrap(), "select 2;\n");
    assert_eq!(check(&link, &seen), Ok(Disk::Same));
    fs::remove_file(&target).unwrap();
    assert_eq!(check(&link, &seen), Ok(Disk::Gone));
    assert_eq!(write(&link, "x", f.format, Expect::Seen(seen)).unwrap_err().problem, Problem::Missing);
    assert!(!target.exists());
    let e = write(&link, "x", f.format, Expect::New { replace: false }).unwrap_err();
    assert_eq!(e.problem, Problem::Exists, "a link to nothing is something there");
    let _ = fs::remove_dir_all(&dir);
}

/// A file without write permission opens and is never written, nor its permissions changed;
/// a folder that cannot be written gets no file, new or replaced. A file that may be written
/// keeps its mode.
#[cfg(unix)]
#[test]
fn a_read_only_file_and_a_folder_that_cannot_be_written_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let dir = temp_dir("perm");
    let file = dir.join("ro.sql");
    fs::write(&file, "select 1;\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    let f = read(&file, Rules::DISK).expect("a read-only file opens");
    for expect in [Expect::Seen(f.seen), Expect::Any, Expect::New { replace: true }] {
        assert_eq!(write(&file, "select 2;\n", f.format, expect).unwrap_err().problem, Problem::ReadOnly);
    }
    assert_eq!((fs::read_to_string(&file).unwrap().as_str(), mode(&file)), ("select 1;\n", 0o444));
    let kept = dir.join("kept.sql");
    fs::write(&kept, "select 1;\n").unwrap();
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o640)).unwrap();
    write(&kept, "select 2;\n", Format::default(), Expect::Any).unwrap();
    assert_eq!(mode(&kept), 0o640);
    let folder = dir.join("ro-folder");
    fs::create_dir(&folder).unwrap();
    let inside = folder.join("q.sql");
    fs::write(&inside, "select 1;\n").unwrap();
    let f = read(&inside, Rules::DISK).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let new = write(&folder.join("new.sql"), "x", Format::default(), Expect::New { replace: false });
    let replaced = write(&inside, "select 2;\n", f.format, Expect::Seen(f.seen));
    let names: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(new.unwrap_err().problem, Problem::FolderReadOnly);
    assert_eq!(replaced.unwrap_err().problem, Problem::FolderReadOnly);
    assert_eq!(names, ["q.sql"], "nothing made in it");
    assert_eq!(fs::read_to_string(&inside).unwrap(), "select 1;\n");
    let _ = fs::remove_dir_all(&dir);
}

/// What a failure says names the path and the problem, never the file's text.
#[test]
fn errors_never_hold_the_text() {
    let dir = temp_dir("marker");
    let path = dir.join("q.sql");
    let marker = "MARKER-7f3c select secret";
    fs::write(&path, format!("{marker}\n")).unwrap();
    let f = read(&path, Rules::DISK).unwrap();
    fs::write(&path, format!("{marker} changed\n")).unwrap();
    let mut errors = vec![write(&path, marker, f.format, Expect::Seen(f.seen)).unwrap_err()];
    fs::write(&path, [marker.as_bytes(), b"\xE9"].concat()).unwrap();
    errors.push(read(&path, Rules::DISK).unwrap_err());
    errors.push(write(&path, marker, f.format, Expect::New { replace: false }).unwrap_err());
    for e in errors {
        for said in [e.to_string(), format!("{e:?}"), io::Error::from(e.clone()).to_string()] {
            assert!(!said.contains("MARKER"), "{said}");
        }
        assert!(e.to_string().starts_with(&path.display().to_string()), "{e}");
    }
    let _ = fs::remove_dir_all(&dir);
}
