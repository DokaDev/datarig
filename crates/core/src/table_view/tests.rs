use super::*;
use std::fs;

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("datarig-table-view-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn key(table: &str) -> TableKey {
    TableKey {
        profile: ProfileId::parse("3f0b8f5e-0b1c-4d2e-9f3a-1b2c3d4e5f60").unwrap(),
        database: "shop".into(),
        schema: "public".into(),
        table: table.into(),
    }
}

fn names(ns: &[&str]) -> Vec<String> {
    ns.iter().map(|n| n.to_string()).collect()
}

#[test]
fn a_missing_file_hides_nothing() {
    let d = dir("missing");
    assert_eq!(load(&d.join(FILE)), Ok(TableView::default()));
    let _ = fs::remove_dir_all(&d);
}

/// A file that is there but cannot be used is never an empty view: each of these is
/// `Unreadable`, and the bytes stay as they were.
#[test]
fn a_file_that_cannot_be_read_hides_nothing_and_is_kept() {
    let d = dir("unreadable");
    let path = d.join(FILE);
    let table = "[[tables]]\nprofile = \"3f0b8f5e-0b1c-4d2e-9f3a-1b2c3d4e5f60\"\ndatabase = \"d\"\nschema = \"s\"\ntable = \"t\"\n";
    let cases: Vec<(String, Unreadable)> = vec![
        ("version = 1\n[[tables]\n".into(), Unreadable::Malformed { line: Some(2) }),
        ("version = \"1\"\n".into(), Unreadable::Malformed { line: None }),
        ("tables = []\n".into(), Unreadable::Malformed { line: None }),
        ("version = 4\n".into(), Unreadable::Newer(4)),
        (format!("version = 3\n{table}hidden = []\norder = 1\nused = 1\n"), Unreadable::Malformed { line: None }),
        (
            format!("version = 3\n{table}hidden = []\norder = [\"a\", 1]\nused = 1\n"),
            Unreadable::Malformed { line: None },
        ),
        (format!("version = 2\n{table}hidden = []\ninvisible = 1\nused = 1\n"), Unreadable::Malformed { line: None }),
        ("version = 1\nwidths = []\n".into(), Unreadable::Malformed { line: None }),
        (format!("version = 1\n{table}hidden = \"a\"\nused = 1\n"), Unreadable::Malformed { line: None }),
        (format!("version = 1\n{table}hidden = [1]\nused = 1\n"), Unreadable::Malformed { line: None }),
        (format!("version = 1\n{table}hidden = [\"a\"]\n"), Unreadable::Malformed { line: None }),
        (format!("version = 1\n{table}hidden = [\"a\"]\nused = 1\nshown = []\n"), Unreadable::Malformed { line: None }),
        (
            format!("version = 1\n{table}hidden = [\"{}\"]\nused = 1\n", "x".repeat(NAME_MAX_BYTES + 1)),
            Unreadable::Malformed { line: None },
        ),
    ];
    for (text, want) in cases {
        fs::write(&path, &text).unwrap();
        assert_eq!(load(&path), Err(want), "{text}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "kept as it was");
    }
    fs::write(&path, vec![b'#'; READ_MAX as usize + 1]).unwrap();
    assert_eq!(load(&path), Err(Unreadable::TooLarge));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn hidden_names_round_trip_with_any_text() {
    let d = dir("round");
    let path = d.join(FILE);
    let mut v = TableView::default();
    let odd = names(&["memo", "a \"quoted\" name", "line\nbreak", "Ünïcode", "  "]);
    assert!(v.set(key("orders"), &odd, 10));
    assert!(v.set(key("users"), &names(&["id"]), 20));
    write(&path, &v.to_toml()).unwrap();
    let back = load(&path).unwrap();
    assert_eq!(back, v);
    assert_eq!(back.hidden(&key("orders")), odd.as_slice());
    assert_eq!(back.hidden(&key("users")), ["id"]);
    assert!(back.hidden(&key("nope")).is_empty());
    let _ = fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn the_file_is_always_written_0600() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("mode");
    let path = d.join(FILE);
    fs::write(&path, "version = 1\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    write(&path, &TableView::default().to_toml()).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn names_are_kept_once_within_their_bounds() {
    let mut v = TableView::default();
    let long = "x".repeat(NAME_MAX_BYTES + 1);
    assert!(v.set(key("t"), &names(&["a", "b", "a", &long]), 1));
    assert_eq!(v.hidden(&key("t")), ["a", "b"]);
    assert!(!v.set(key("t"), &names(&["a", "b"]), 2), "the same names: no change");
    let many: Vec<String> = (0..NAMES + 5).map(|i| format!("c{i}")).collect();
    v.set(key("t"), &many, 3);
    assert_eq!(v.hidden(&key("t")).len(), NAMES);
    // Nothing hidden: the table goes.
    assert!(v.set(key("t"), &[], 4));
    assert_eq!(v.table_count(), 0);
    // A table whose name is too long keeps nothing.
    let mut k = key("t");
    k.schema = long;
    assert!(!v.set(k, &names(&["a"]), 5));
    assert_eq!(v.table_count(), 0);
}

#[test]
fn the_table_changed_longest_ago_goes_first() {
    let mut v = TableView::default();
    for i in 0..TABLES + 3 {
        v.set(key(&format!("t{i}")), &names(&["a"]), i as i64);
    }
    assert_eq!(v.table_count(), TABLES);
    for i in 0..3 {
        assert!(v.hidden(&key(&format!("t{i}"))).is_empty(), "t{i} went first");
    }
    assert_eq!(v.hidden(&key(&format!("t{}", TABLES + 2))), ["a"]);
    // A change moves a table to the front: it stays when others come.
    v.set(key("t3"), &names(&["b"]), 1000);
    v.set(key("new"), &names(&["a"]), 1001);
    assert_eq!(v.hidden(&key("t3")), ["b"]);
    assert!(v.hidden(&key("t4")).is_empty());
}

#[test]
fn the_file_stays_within_its_budget_leaving_out_the_oldest_tables() {
    let mut v = TableView::default();
    let wide: Vec<String> = (0..NAMES).map(|i| format!("{}{i}", "n".repeat(200))).collect();
    for i in 0..10 {
        v.set(key(&format!("t{i}")), &wide, i);
    }
    let text = v.to_toml();
    assert!(text.len() <= FILE_BUDGET, "{}", text.len());
    let back = parse(&text).unwrap();
    assert_eq!(back.hidden(&key("t9")).len(), NAMES, "the newest kept");
    assert!(back.hidden(&key("t0")).is_empty(), "the oldest left out");
}

#[test]
fn pruning_keeps_only_the_columns_named() {
    let mut v = TableView::default();
    v.set(key("t"), &names(&["a", "gone", "b"]), 1);
    assert!(!v.prune(&key("other"), &["a"]));
    assert!(v.prune(&key("t"), &["a", "b", "c"]));
    assert_eq!(v.hidden(&key("t")), ["a", "b"]);
    assert!(!v.prune(&key("t"), &["a", "b"]));
    assert!(v.prune(&key("t"), &["c"]));
    assert_eq!(v.table_count(), 0, "nothing left hidden: the table goes");
}

#[cfg(unix)]
#[test]
fn a_link_at_the_path_is_never_read_nor_written_through() {
    let d = dir("link");
    let path = d.join(FILE);
    let target = d.join("elsewhere.toml");
    fs::write(&target, "version = 1\n").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert_eq!(load(&path), Err(Unreadable::NotAFile));
    let _ = fs::remove_file(&path);
    std::os::unix::fs::symlink(d.join("nothing"), &path).unwrap();
    assert_eq!(load(&path), Err(Unreadable::NotAFile));
    let _ = fs::remove_dir_all(&d);
}

/// The choice of a table's invisible columns: off by default, kept with or without hidden
/// columns, through a hidden column's change and a prune, and in the file (version 2 only while a
/// table holds it: a file without one is written as before).
#[test]
fn the_choice_of_invisible_columns_is_kept_per_table() {
    let mut v = TableView::default();
    assert!(!v.invisible(&key("t")));
    assert_eq!(v.to_toml(), "version = 1\n");
    v.set(key("h"), &names(&["a"]), 1);
    assert!(v.to_toml().starts_with("version = 1\n") && !v.to_toml().contains("invisible"), "as before");
    assert!(v.set_invisible(key("t"), true, 2));
    assert!(!v.set_invisible(key("t"), true, 3), "no change");
    assert!(v.invisible(&key("t")) && !v.invisible(&key("h")));
    v.set(key("t"), &names(&["b"]), 4);
    assert!(v.invisible(&key("t")), "kept when its hidden columns change");
    v.set(key("t"), &[], 5);
    assert!(v.prune(&key("h"), &[]));
    assert!(!v.prune(&key("t"), &[]));
    assert!(v.invisible(&key("t")), "kept with nothing hidden");
    let text = v.to_toml();
    assert!(text.starts_with("version = 2\n") && text.contains("hidden = []\ninvisible = true\n"), "{text}");
    assert_eq!(parse(&text).unwrap(), v, "read back");
    assert!(v.set_invisible(key("t"), false, 6));
    assert_eq!(v.table_count(), 0, "nothing left: the table goes");
    assert_eq!(v.to_toml(), "version = 1\n");
    let long = TableKey { table: "x".repeat(NAME_MAX_BYTES + 1), ..key("t") };
    assert!(!v.set_invisible(long.clone(), true, 7));
    assert!(!v.invisible(&long));
}

/// A version 1 file, as an older build wrote it, is read as it was.
#[test]
fn a_version_1_file_is_still_read() {
    let mut v = TableView::default();
    v.set(key("t"), &names(&["a"]), 1);
    let text = v.to_toml();
    assert!(text.starts_with("version = 1\n"));
    assert_eq!(parse(&text).unwrap(), v);
}

/// The version written says what the file holds: 3 while a table has an order, so that an earlier
/// build says the file is newer instead of losing it, and the one before once none has.
#[test]
fn an_order_is_kept_per_table_and_makes_the_file_version_3() {
    let mut v = TableView::default();
    assert!(v.set_order(key("t"), &names(&["b", "a", "\"c\n"]), 1));
    assert!(!v.set_order(key("t"), &names(&["b", "a", "\"c\n"]), 2), "no change");
    assert_eq!(v.order(&key("t")), ["b", "a", "\"c\n"]);
    assert!(v.order(&key("other")).is_empty());
    let text = v.to_toml();
    assert!(text.starts_with("version = 3\n") && text.contains("hidden = []\norder = [\"b\", \"a\""), "{text}");
    assert_eq!(parse(&text).unwrap(), v, "read back");
    // Kept when the rest of the table's view changes, and the rest when it goes.
    assert!(v.set(key("t"), &names(&["a"]), 3) && v.set_invisible(key("t"), true, 4));
    assert_eq!(v.order(&key("t")), ["b", "a", "\"c\n"]);
    assert!(v.set_order(key("t"), &[], 5));
    assert_eq!((v.hidden(&key("t")), v.invisible(&key("t"))), (names(&["a"]).as_slice(), true));
    assert!(v.to_toml().starts_with("version = 2\n") && !v.to_toml().contains("order"));
    assert!(v.set_invisible(key("t"), false, 6));
    assert!(v.to_toml().starts_with("version = 1\n"), "as before there were orders");
    // A table with an order alone is kept, and goes with it.
    assert!(v.set(key("t"), &[], 7) && v.set_order(key("t"), &names(&["b", "a"]), 8));
    assert_eq!(v.table_count(), 1);
    assert!(v.set(key("t"), &names(&["a"]), 9) && v.set(key("t"), &[], 10));
    assert_eq!(v.order(&key("t")), ["b", "a"], "kept with nothing hidden");
    assert!(v.set_order(key("t"), &[], 11));
    assert_eq!((v.table_count(), v.to_toml().as_str()), (0, "version = 1\n"));
}

/// The columns the table no longer has leave the order too.
#[test]
fn pruning_takes_the_names_out_of_the_order() {
    let mut v = TableView::default();
    v.set_order(key("t"), &names(&["c", "gone", "a"]), 1);
    assert!(!v.prune(&key("t"), &["a", "c", "gone"]));
    assert!(v.prune(&key("t"), &["a", "b", "c"]));
    assert_eq!(v.order(&key("t")), ["c", "a"]);
    assert!(v.prune(&key("t"), &["x"]));
    assert_eq!(v.table_count(), 0);
}

/// An order that cannot be kept whole is not kept at all: a part of it would show the other
/// columns elsewhere.
#[test]
fn an_order_of_too_many_columns_is_not_kept() {
    let many: Vec<String> = (0..=NAMES).rev().map(|i| format!("c{i}")).collect();
    assert!(!keeps_order(&many) && keeps_order(&many[1..]));
    assert!(!keeps_order(&["x".repeat(NAME_MAX_BYTES + 1)]));
    let mut v = TableView::default();
    assert!(v.set_order(key("t"), &many[1..], 1));
    assert_eq!(parse(&v.to_toml()).unwrap(), v);
    assert!(v.set_order(key("t"), &many, 2), "the one kept before goes");
    assert!(v.order(&key("t")).is_empty());
}

/// Where the columns of a result go: those the order names as it has them, any other right after
/// the one before it in the query.
#[test]
fn a_column_the_order_does_not_name_goes_after_the_one_before_it() {
    let at = |order: &[&str], columns: &[&str]| -> Vec<String> {
        placed(&names(order), columns).into_iter().map(|c| columns[c].to_string()).collect()
    };
    assert_eq!(at(&[], &["a", "b", "c"]), ["a", "b", "c"], "no order: the query's");
    assert_eq!(at(&["c", "a", "b"], &["a", "b", "c"]), ["c", "a", "b"]);
    // Added in the middle, at the end, two together, and in front.
    assert_eq!(at(&["c", "a", "b"], &["a", "new", "b", "c"]), ["c", "a", "new", "b"]);
    assert_eq!(at(&["c", "a", "b"], &["a", "b", "c", "x", "y"]), ["c", "x", "y", "a", "b"]);
    assert_eq!(at(&["c", "a", "b"], &["new", "a", "b", "c"]), ["new", "c", "a", "b"]);
    // Dropped, renamed (another column), named twice in the order.
    assert_eq!(at(&["c", "a", "b"], &["a", "b"]), ["a", "b"]);
    assert_eq!(at(&["c", "a", "b"], &["a", "bee", "c"]), ["c", "a", "bee"]);
    assert_eq!(at(&["c", "c", "a", "b"], &["a", "b", "c"]), ["c", "a", "b"]);
    // A name is told by its case; two columns of one name are both there.
    assert_eq!(at(&["B", "a"], &["a", "b", "B"]), ["B", "a", "b"]);
    assert_eq!(at(&["id"], &["id", "id", "x"]), ["id", "id", "x"]);
    // Any order of any columns: each column once.
    for seed in 0..500usize {
        let pick = |i: usize, n: usize| (seed * 7_919 + i * 104_729) / 13 % n;
        let columns: Vec<String> = (0..1 + pick(1, 7)).map(|i| format!("c{i}")).collect();
        let order: Vec<String> = (0..pick(2, 9)).map(|i| format!("c{}", pick(i + 3, 9))).collect();
        let columns: Vec<&str> = columns.iter().map(String::as_str).collect();
        let mut at = placed(&order, &columns);
        at.sort_unstable();
        assert_eq!(at, (0..columns.len()).collect::<Vec<_>>(), "{order:?} of {columns:?}");
    }
}

/// The order kept of the columns as shown: none once they are back in the query's order; a name
/// not read now keeps its place for when it is read again.
#[test]
fn the_order_kept_is_the_one_shown() {
    let columns = ["a", "b", "c"];
    assert!(order_of(&[0, 1, 2], &columns, &names(&["c", "a", "b"])).is_empty(), "moved back");
    assert_eq!(order_of(&[2, 0, 1], &columns, &[]), ["c", "a", "b"]);
    // `hid` is an invisible column, not read now: it stays right of `a`.
    let before = names(&["c", "a", "hid", "b"]);
    let kept = order_of(&[1, 2, 0], &columns, &before);
    assert_eq!(kept, ["b", "c", "a", "hid"]);
    assert_eq!(placed(&kept, &["a", "b", "c", "hid"]), [1, 2, 0, 3]);
    assert_eq!(order_of(&[1, 0], &["a", "b"], &names(&["first", "a", "b"])), ["first", "b", "a"]);
}
