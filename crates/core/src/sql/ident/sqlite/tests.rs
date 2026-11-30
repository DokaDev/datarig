use super::*;

#[test]
fn every_name_is_written_in_double_quotes() {
    assert_eq!(quote_ident("t"), "\"t\"");
    assert_eq!(quote_ident("Mixed Col"), "\"Mixed Col\"");
    assert_eq!(quote_ident("a\"b"), "\"a\"\"b\"");
    assert_eq!(quote_ident("select"), "\"select\"");
    assert_eq!(quote_ident(""), "\"\"");
    assert_eq!(quote_ident("[x]"), "\"[x]\"");
}

#[test]
fn strings_double_their_quote_and_nothing_else() {
    assert_eq!(quote_literal("it's"), "'it''s'");
    assert_eq!(quote_literal("a\\b"), "'a\\b'");
}

#[test]
fn every_form_of_a_name_is_read() {
    assert_eq!(unquote("t").as_deref(), Some("t"));
    assert_eq!(unquote("abc$def").as_deref(), Some("abc$def"));
    assert_eq!(unquote("\"a\"\"b\"").as_deref(), Some("a\"b"));
    assert_eq!(unquote("`a``b`").as_deref(), Some("a`b"));
    assert_eq!(unquote("[a\"b`c]").as_deref(), Some("a\"b`c"));
    assert_eq!(unquote("'a''b'").as_deref(), Some("a'b"));
}

#[test]
fn what_is_no_one_name_is_not_read() {
    for token in ["", "\"a", "\"a\"b\"", "`a", "[a", "[a]b]", "'a", "a b", "1a", "x'00'", "a.b", "$a", "?1"] {
        assert_eq!(unquote(token), None, "{token:?}");
    }
}

#[test]
fn a_written_name_reads_back_as_itself() {
    for name in ["t", "Mixed Col", "a\"b", "", "[x]", "\u{00e9}t\u{00e9}", "a;b", "select"] {
        assert_eq!(unquote(&quote_ident(name)).as_deref(), Some(name), "{name:?}");
        let lexed = crate::sql::lexer::sqlite::lex(&quote_ident(name));
        assert_eq!(lexed.len(), 1, "{name:?}");
    }
}
