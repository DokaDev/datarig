use super::*;
use StorageClass::*;

/// Each form a SQLite value is shown in says one class: bytes a blob, a number with a point or
/// an exponent and an infinity a real, other numbers an integer, the rest text.
#[test]
fn a_shown_form_says_its_class() {
    for (shown, class) in [
        ("0xABCD", Blob),
        ("0x", Blob),
        ("Inf", Real),
        ("-Inf", Real),
        ("1.5", Real),
        ("1e300", Real),
        ("-2.5e-7", Real),
        ("-0.0", Real),
        ("1", Integer),
        ("-9223372036854775808", Integer),
        ("abc", Text),
        ("0xab", Text),
        ("0x1", Text),
        ("NaN", Text),
        ("inf", Text),
        ("", Text),
    ] {
        assert_eq!(StorageClass::of_shown(shown), class, "{shown:?}");
    }
}

/// The values a page names keep their class wherever their page put them in the result; every
/// other value is of its form's class.
#[test]
fn a_value_named_by_its_page_keeps_its_class() {
    let mut classes = Classes::new(&StorageClasses(vec![(1, 0, Text), (2, 3, TextNotUtf8)]));
    classes.add(3, &StorageClasses(vec![(0, 0, Text), (70, 1, Text)]));
    assert_eq!(classes.of(0, 0, "0xAB"), Blob);
    assert_eq!(classes.of(1, 0, "0xAB"), Text);
    assert_eq!(classes.of(2, 3, "0x61FF"), TextNotUtf8);
    assert_eq!(classes.of(3, 0, "1"), Text);
    assert_eq!(classes.of(4, 0, "1"), Integer);
    assert_eq!(classes.of(73, 1, "Inf"), Text);
    assert_eq!(classes.of(73, 2, "Inf"), Real, "another column");
    assert_eq!(classes.of(1000, 9, "x"), Text, "a column no page named");
    assert_eq!(Classes::new(&StorageClasses::default()).of(0, 0, "2.5"), Real);
}
