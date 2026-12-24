use super::*;

/// A row, the key it has, and the earlier row that has it.
type Found = (u64, Vec<usize>, u64);

/// The rows `rows` of text columns read twice: the rows with a key of an earlier one, how many are said to be, and
/// whether there were too many keys.
fn clashes(keys: &[&[usize]], rows: &[&[Option<&str>]], most: usize) -> (Vec<Found>, u64, bool) {
    let mut keys = Keys::up_to(keys.iter().map(|k| k.to_vec()).collect(), most);
    let read = |keys: &mut Keys| {
        let mut out = Vec::new();
        for (n, row) in (1..).zip(rows) {
            keys.begin();
            for (c, v) in row.iter().enumerate() {
                match v {
                    Some("DEFAULT") => {}
                    Some(t) => keys.value(c, Compared::Written, t, t),
                    None => keys.null(c),
                }
            }
            out.extend(keys.end(n, |_| n + 1).into_iter().map(|c| {
                assert_eq!(c.line, c.row + 1);
                (n, c.columns, c.row)
            }));
        }
        out
    };
    assert_eq!(read(&mut keys), [], "nothing is said of a hash");
    let too_many = keys.too_many;
    let Some(mut again) = keys.again() else { return (Vec::new(), 0, too_many) };
    let out = read(&mut again);
    (out, again.proven, too_many)
}

const A: Option<&str> = Some("a");
const B: Option<&str> = Some("b");

#[test]
fn a_key_that_is_there_twice_is_said_with_the_first_row_that_has_it() {
    let rows: &[&[Option<&str>]] = &[&[A], &[B], &[A], &[Some("A")], &[A], &[Some("a ")]];
    assert_eq!(clashes(&[&[0]], rows, 100), (vec![(3, vec![0], 1), (5, vec![0], 1)], 2, false));
    // Of two columns: `a`, `bc` is not `ab`, `c`.
    let rows: &[&[Option<&str>]] = &[&[A, Some("bc")], &[Some("ab"), Some("c")], &[A, B], &[B, A], &[A, B]];
    assert_eq!(clashes(&[&[0, 1]], rows, 100), (vec![(5, vec![0, 1], 3)], 1, false));
    // Two keys, each on its own.
    let found = vec![(3, vec![0], 1), (4, vec![1], 1), (5, vec![0], 1), (5, vec![1], 3)];
    assert_eq!(clashes(&[&[0], &[1]], &[&[A, A], &[B, Some("c")], &[A, B], &[Some("d"), A], &[A, B]], 100).0, found);
}

#[test]
fn a_null_is_no_value_and_a_default_leaves_the_key_out() {
    assert_eq!(clashes(&[&[0, 1]], &[&[A, None], &[A, None], &[None, None], &[None, None]], 100).0, []);
    // The third row leaves the first column to the table: that key is compared for no row.
    let rows: &[&[Option<&str>]] = &[&[A, A], &[A, B], &[Some("DEFAULT"), A]];
    assert_eq!(clashes(&[&[0], &[1]], rows, 100).0, [(3, vec![1], 1)]);
}

#[test]
fn more_keys_than_are_kept_are_not_compared_at_all() {
    let rows: &[&[Option<&str>]] = &[&[A, B], &[A, B], &[B, B]];
    let (found, _, too_many) = clashes(&[&[0], &[1]], rows, 6);
    assert_eq!((found.len(), too_many), (3, false));
    assert_eq!(clashes(&[&[0], &[1]], rows, 5), (Vec::new(), 0, true));
}

/// Over several pieces, with values that are there twice in one piece and in two.
#[test]
fn hashes_that_are_there_twice_are_found_over_the_pieces() {
    let mut h = Hashes::default();
    let n = 2 * PIECE as u64 + 10;
    // No order, no value twice.
    (0..n).for_each(|i| h.push(i.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    [3, 3, 7, n - 1].iter().for_each(|i| h.push(i.wrapping_mul(0x9E37_79B9_7F4A_7C15)));
    assert_eq!(h.sorted.len(), 2);
    let (twice, count) = h.twice();
    let mut want = [3, 7, n - 1].map(|i: u64| i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    want.sort_unstable();
    assert_eq!((twice, count), (want.to_vec(), 4));
    assert_eq!(Hashes::default().twice(), (Vec::new(), 0));
}

/// Two values of the same hash are not the same key.
#[test]
fn a_hash_alone_is_no_clash() {
    let mut keys = Keys::new(vec![vec![0]]);
    let give = |keys: &mut Keys, n: u64, t: &str| {
        keys.begin();
        keys.value(0, Compared::Written, t, t);
        keys.end(n, |_| n)
    };
    (1..=2).for_each(|n| drop(give(&mut keys, n, "a")));
    let mut again = keys.again().unwrap();
    assert!(again.more());
    assert!(give(&mut again, 1, "a").is_empty());
    // As if another value had the hash of the first.
    let Seen::Again(twice) = &mut again.keys[0].seen else { panic!() };
    twice.values_mut().flatten().for_each(|h| h.text = "1:b".into());
    assert!(give(&mut again, 2, "a").is_empty());
    assert_eq!((again.proven, again.more()), (0, false));
}

#[test]
fn a_number_is_the_same_in_every_way_to_write_it() {
    let of = |t: &str| {
        let mut out = String::new();
        number(t, &mut out).then_some(out)
    };
    for (one, others) in [
        ("0", &["-0", "+0", "000", "0.0", "-0.00", ".0", "0."][..]),
        ("7", &["+7", "007", "7.0", "7.", "07.000"]),
        ("-1.5", &["-1.50", "-01.5"]),
        ("0.5", &[".5", "0.500"]),
        ("100", &["100.0"]),
    ] {
        others.iter().for_each(|o| assert_eq!((of(o), of(o).is_some()), (of(one), true), "{one} {o}"));
    }
    let all = ["0", "7", "-7", "70", "0.7", "0.07", "-1.5", "15", "1.05", "12345678901234567890123", "1"];
    let written: std::collections::HashSet<_> = all.iter().map(|t| of(t).unwrap()).collect();
    assert_eq!(written.len(), all.len());
    for no in ["", "-", ".", "1e3", "1,5", " 1", "1 ", "--1", "+-1", "1.2.3", "NaN", "\u{ff11}"] {
        assert_eq!(of(no), None, "{no:?}");
    }
}

#[test]
fn a_uuid_is_the_same_in_every_way_to_write_it() {
    let of = |t: &str| {
        let mut out = String::new();
        uuid(t, &mut out).then_some(out)
    };
    let one = of("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11");
    assert!(one.is_some());
    for same in [
        "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11",
        "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}",
        "a0eebc999c0b4ef8bb6d6bb9bd380a11",
    ] {
        assert_eq!(of(same), one, "{same}");
    }
    assert_ne!(of("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a12"), one);
    for no in ["", "a0eebc99", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1g", "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11-0"] {
        assert_eq!(of(no), None, "{no:?}");
    }
}
