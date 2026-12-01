use super::*;

#[test]
fn every_name_is_written_in_brackets() {
    assert_eq!(quote_ident("t"), "[t]");
    assert_eq!(quote_ident("Mixed Col"), "[Mixed Col]");
    assert_eq!(quote_ident("a]b"), "[a]]b]");
    assert_eq!(quote_ident("a[b"), "[a[b]");
    assert_eq!(quote_ident("select"), "[select]");
    assert_eq!(quote_ident(""), "[]");
}

#[test]
fn strings_are_unicode_and_double_their_quote_only() {
    assert_eq!(quote_literal("it's"), "N'it''s'");
    assert_eq!(quote_literal("a\\b"), "N'a\\b'");
    assert_eq!(quote_literal("\u{00e9}"), "N'\u{00e9}'");
}

#[test]
fn every_form_of_a_name_is_read() {
    assert_eq!(unquote("t").as_deref(), Some("t"));
    assert_eq!(unquote("a$b@c#d").as_deref(), Some("a$b@c#d"));
    assert_eq!(unquote("#t").as_deref(), Some("#t"));
    assert_eq!(unquote("##g").as_deref(), Some("##g"));
    assert_eq!(unquote("[a]]b]").as_deref(), Some("a]b"));
    assert_eq!(unquote("[a\"b[c]").as_deref(), Some("a\"b[c"));
    assert_eq!(unquote("\"a\"\"b\"").as_deref(), Some("a\"b"));
}

#[test]
fn what_is_no_one_name_is_not_read() {
    for token in
        ["", "[a", "[a]b]", "\"a", "\"a\"b\"", "'a'", "N'a'", "a b", "1a", "a.b", "@x", "@@x", "#", "`a`", "$a"]
    {
        assert_eq!(unquote(token), None, "{token:?}");
    }
}

#[test]
fn a_written_name_reads_back_as_itself() {
    for name in ["t", "Mixed Col", "a]b", "]]", "", "[x]", "\u{00e9}t\u{00e9}", "a;b", "select", "GO"] {
        assert_eq!(unquote(&quote_ident(name)).as_deref(), Some(name), "{name:?}");
        let lexed = crate::sql::lexer::mssql::lex(&quote_ident(name));
        assert_eq!(lexed.len(), 1, "{name:?}");
    }
}
