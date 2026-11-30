use super::*;

#[test]
fn the_keyword_is_the_first_word_after_comments() {
    assert_eq!(keyword("  -- a\n/* b */ begin immediate"), "BEGIN");
    assert_eq!(keyword("savepoint s"), "SAVEPOINT");
    assert_eq!(keyword("with x as (select 1) delete from t"), "WITH");
    assert_eq!(keyword("(select 1)"), "");
    assert_eq!(keyword(""), "");
}
