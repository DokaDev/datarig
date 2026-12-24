//! A table's constraints from its `SHOW CREATE TABLE`, for a MariaDB user whom `information_schema`
//! does not show them: `REFERENTIAL_CONSTRAINTS` (a foreign key's rules) needs more than `SELECT`,
//! `CHECK_CONSTRAINTS` a privilege on the schema or on every schema, whatever the user may do with
//! the table. Any privilege on the whole table is enough for this statement; one on single columns
//! is not.
//!
//! The statement runs with the default `sql_mode` and with `sql_quote_show_create`, so names are
//! always in backticks and strings in single quotes with backslash escapes. A check's condition is
//! then, letter for letter, the `CHECK_CLAUSE` of a user who sees it.

use super::order_keys::quoted;
use datarig_core::driver::DbError;
use mysql_async::{Conn, Row};

/// A `CHECK` constraint of the table.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ShownCheck {
    /// A column's own check has the column's name.
    pub(crate) name: String,
    /// A column's own, not the table's.
    pub(crate) of_column: bool,
    pub(crate) clause: String,
}

/// A foreign key's name and rules, as `REFERENTIAL_CONSTRAINTS` writes them.
#[derive(Debug, serde::Deserialize, PartialEq, Eq)]
pub(crate) struct ShownRules {
    pub(crate) name: String,
    pub(crate) on_delete: String,
    pub(crate) on_update: String,
}

/// What the statement says of the table's constraints.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    pub(crate) checks: Vec<ShownCheck>,
    pub(crate) rules: Vec<ShownRules>,
}

/// The constraints of `schema.table`; `None` when the server refuses the statement to this user or
/// answers with a text that does not read. A lock it gave up on and a lost connection are errors.
pub(crate) async fn read(conn: &mut Conn, schema: &str, table: &str) -> Result<Option<Shown>, DbError> {
    let sql = format!(
        "SET STATEMENT sql_mode = '', sql_quote_show_create = 1 FOR SHOW CREATE TABLE {}.{}",
        quoted(schema),
        quoted(table)
    );
    match super::rows_of::<Row>(conn, sql).await {
        // A view's answer has other columns.
        Ok(rows) => Ok(rows.first().and_then(|r| {
            let at = r.columns_ref().iter().position(|c| c.name_str() == "Create Table")?;
            parse(&r.get_opt::<String, _>(at)?.ok()?)
        })),
        Err(DbError::Server(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A part of the statement outside every bracket and quote.
#[derive(Debug, PartialEq, Eq)]
enum Token<'a> {
    /// A name in backticks, as it is.
    Name(String),
    Word(&'a str),
    /// What a pair of brackets holds.
    Group(&'a str),
    Comma,
}

/// The constraints in `text`, a `CREATE TABLE` statement as the server prints it. `None` when it does
/// not read as one.
fn parse(text: &str) -> Option<Shown> {
    let body = tokens(text)?.into_iter().find_map(|t| match t {
        Token::Group(g) => Some(g),
        _ => None,
    })?;
    let mut out = Shown::default();
    for item in tokens(body)?.split(|t| *t == Token::Comma) {
        match item {
            [Token::Name(column), rest @ ..] => {
                let clause = rest.windows(2).find_map(|w| match w {
                    [Token::Word("CHECK"), Token::Group(g)] => Some(*g),
                    _ => None,
                });
                let check = |c: &str| ShownCheck { name: column.clone(), of_column: true, clause: c.to_string() };
                out.checks.extend(clause.map(check));
            }
            [Token::Word("CONSTRAINT"), Token::Name(name), Token::Word("CHECK"), Token::Group(g), ..] => {
                out.checks.push(ShownCheck { name: name.clone(), of_column: false, clause: g.to_string() });
            }
            [Token::Word("CONSTRAINT"), Token::Name(name), Token::Word("FOREIGN"), rest @ ..] => {
                out.rules.push(ShownRules {
                    name: name.clone(),
                    on_delete: rule(rest, "DELETE"),
                    on_update: rule(rest, "UPDATE"),
                });
            }
            _ => {}
        }
    }
    Some(out)
}

/// The rule after `ON DELETE` (or `ON UPDATE`: `event`) of a foreign key: `RESTRICT` when it says
/// none, as the server leaves that one out.
fn rule(key: &[Token<'_>], event: &str) -> String {
    let at = key.windows(2).position(|w| w[0] == Token::Word("ON") && w[1] == Token::Word(event));
    let Some(at) = at else { return "RESTRICT".into() };
    let words = key[at + 2..].iter().map_while(|t| match t {
        Token::Word(w) if *w != "ON" => Some(*w),
        _ => None,
    });
    words.collect::<Vec<_>>().join(" ")
}

/// The parts of `text`; `None` when a quote or a bracket in it does not close. Strings, numbers'
/// points and operators are left out.
fn tokens(text: &str) -> Option<Vec<Token<'_>>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let start = i;
        i = match b {
            b'`' | b'\'' => after_quote(bytes, i)?,
            b'(' => after_group(bytes, i)?,
            _ if is_word(b) => i + bytes[i..].iter().take_while(|b| is_word(**b)).count(),
            _ => i + 1,
        };
        match b {
            b'`' => out.push(Token::Name(text[start + 1..i - 1].replace("``", "`"))),
            b'(' => out.push(Token::Group(&text[start + 1..i - 1])),
            b',' => out.push(Token::Comma),
            _ if is_word(b) => out.push(Token::Word(&text[start..i])),
            _ => {}
        }
    }
    Some(out)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii()
}

/// The place after the name or string that starts at `i`: its quote doubled is one of its own, and a
/// backslash in a string escapes what follows.
fn after_quote(bytes: &[u8], mut i: usize) -> Option<usize> {
    let quote = bytes[i];
    i += 1;
    loop {
        match *bytes.get(i)? {
            b'\\' if quote == b'\'' => i += 2,
            b if b == quote && bytes.get(i + 1) == Some(&quote) => i += 2,
            b if b == quote => return Some(i + 1),
            _ => i += 1,
        }
    }
}

/// The place after the bracket that closes the one at `i`.
fn after_group(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut depth = 0usize;
    loop {
        match *bytes.get(i)? {
            b'`' | b'\'' => {
                i = after_quote(bytes, i)?;
                continue;
            }
            b'(' => depth += 1,
            b')' if depth == 1 => return Some(i + 1),
            b')' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, of_column: bool, clause: &str) -> ShownCheck {
        ShownCheck { name: name.into(), of_column, clause: clause.into() }
    }

    fn rules(name: &str, on_delete: &str, on_update: &str) -> ShownRules {
        ShownRules { name: name.into(), on_delete: on_delete.into(), on_update: on_update.into() }
    }

    /// The text is MariaDB 10.11's and 11.4's own; the clauses and rules are what
    /// `CHECK_CONSTRAINTS` and `REFERENTIAL_CONSTRAINTS` list of the same table.
    #[test]
    fn the_constraints_read_as_the_catalogue_lists_them() {
        let text = r"CREATE TABLE `t (,` (
  `id` int(11) NOT NULL,
  `q``x` int(11) DEFAULT 1 COMMENT 'it''s, ) CHECK (1) \\ \n x' CHECK (`q``x` > 0),
  `doc` longtext CHARACTER SET utf8mb4 COLLATE utf8mb4_bin DEFAULT NULL CHECK (json_valid(`doc`)),
  `s` varchar(20) DEFAULT 'CHECK (' CHECK (`s` <> 'a\'b),\\' and `s` <> 'x\ny'),
  `g` int(11) GENERATED ALWAYS AS (`id` + 1) STORED,
  `한글` varchar(40) /*M!100301 COMPRESSED*/ DEFAULT concat('a',uuid()),
  PRIMARY KEY (`id`),
  KEY `f3` (`d`,`e`),
  CONSTRAINT `f0` FOREIGN KEY (`a`) REFERENCES `p` (`id`),
  CONSTRAINT `f1` FOREIGN KEY (`b`) REFERENCES `p` (`id`) ON UPDATE CASCADE,
  CONSTRAINT `f2` FOREIGN KEY (`c`) REFERENCES `other`.`p` (`id`) ON DELETE SET NULL ON UPDATE NO ACTION,
  CONSTRAINT `f3` FOREIGN KEY (`d`, `e`) REFERENCES `p` (`id`, `k2`) ON DELETE NO ACTION,
  CONSTRAINT `c1` CHECK (`id` > 0 or `g` in (1,2)),
  CONSTRAINT `CONSTRAINT_1` CHECK (`id` <> 5)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_general_ci COMMENT='('
 PARTITION BY HASH (`id`)";
        let shown = parse(text).unwrap();
        assert_eq!(
            shown.checks,
            [
                check("q`x", true, "`q``x` > 0"),
                check("doc", true, "json_valid(`doc`)"),
                check("s", true, r"`s` <> 'a\'b),\\' and `s` <> 'x\ny'"),
                check("c1", false, "`id` > 0 or `g` in (1,2)"),
                check("CONSTRAINT_1", false, "`id` <> 5"),
            ]
        );
        assert_eq!(
            shown.rules,
            [
                rules("f0", "RESTRICT", "RESTRICT"),
                rules("f1", "RESTRICT", "CASCADE"),
                rules("f2", "SET NULL", "NO ACTION"),
                rules("f3", "NO ACTION", "RESTRICT"),
            ]
        );
    }

    #[test]
    fn a_text_that_does_not_close_is_not_read() {
        for text in
            ["", "CREATE TABLE `t`", "CREATE TABLE `t` (`a` int", "CREATE TABLE `t` (`a` int COMMENT 'x)", "'\\"]
        {
            assert_eq!(parse(text), None, "{text}");
        }
        assert_eq!(parse("CREATE TABLE `t` (`a` int)"), Some(Shown::default()));
    }
}
