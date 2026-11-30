use super::*;

#[test]
fn a_path_must_be_written_absolute_and_not_as_a_uri() {
    assert_eq!(path_problem(""), Some(PathProblem::Empty));
    for uri in ["file:/tmp/a.db", "FILE:/tmp/a.db", "file:a.db?mode=rwc"] {
        assert_eq!(path_problem(uri), Some(PathProblem::Uri), "{uri}");
    }
    for relative in ["a.db", "./a.db", "../a.db", "~/a.db", " /tmp/a.db"] {
        assert_eq!(path_problem(relative), Some(PathProblem::Relative), "{relative}");
    }
}

#[cfg(unix)]
#[test]
fn an_absolute_unix_path_up_to_sqlites_length_passes() {
    assert_eq!(path_problem("/tmp/a.db"), None);
    assert_eq!(path_problem("/home/me/data/shop.sqlite3"), None);
    // `C:\` is a relative name on Unix.
    assert_eq!(path_problem(r"C:\data\a.db"), Some(PathProblem::Relative));
    let at = |n: usize| format!("/{}", "d".repeat(n - 1));
    assert_eq!(path_problem(&at(MAX_PATH_BYTES)), None);
    assert_eq!(path_problem(&at(MAX_PATH_BYTES + 1)), Some(PathProblem::TooLong));
    // Bytes, not characters.
    let wide = format!("/{}", "é".repeat(MAX_PATH_BYTES / 2));
    assert_eq!(path_problem(&wide), Some(PathProblem::TooLong));
}

#[cfg(windows)]
#[test]
fn a_windows_path_needs_its_drive_and_root() {
    assert_eq!(path_problem(r"C:\data\a.db"), None);
    assert_eq!(path_problem(r"\\server\share\a.db"), None);
    assert_eq!(path_problem(r"C:a.db"), Some(PathProblem::Relative));
    assert_eq!(path_problem(r"\data\a.db"), Some(PathProblem::Relative));
    // Windows opens long paths.
    assert_eq!(path_problem(&format!(r"C:\{}", "d".repeat(MAX_PATH_BYTES))), None);
}
