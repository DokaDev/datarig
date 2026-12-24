//! Which unique keys of a table can be asked for ([`Target::keys_to_ask`]): whether a row of the file is there already
//! is only said by a key whose answer is the one its index would give. A key that says "there" of a row the index
//! takes would leave that row out, so what is not known to be right is refused, with the reason.
//!
//! [`Target::keys_to_ask`]: super::Target::keys_to_ask

/// A unique key of a table, and whether it can be asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyToAsk {
    /// The name of its index; `None` for the key a table is stored by, which has none.
    pub index: Option<String>,
    pub primary: bool,
    /// Its columns, by the table's, or why not.
    pub columns: Result<Vec<usize>, NotAsked>,
}

/// Why a key cannot be asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAsked {
    /// A trigger may give a row another key, or take the row elsewhere.
    Trigger,
    /// The server does not say which triggers the table has.
    TriggersHidden,
    /// It is not on whole columns alone: an expression, or the start of a text.
    Expression,
    /// It holds for some rows only.
    Partial,
    /// It does not hold after every statement: it is checked at the commit, or was never finished.
    NotHeld,
    /// It compares otherwise than the column does: another collation or operator class.
    OtherRules,
    /// The file does not fill this column of the table.
    NotFilled(usize),
    /// Of this column's type it is not known that a question and the index say the same.
    Type(usize),
}

/// What the answers to [`EditSql::ask`] say of each of `rows` rows: whether its key is there. `None` when they do not
/// say it of every row, once.
///
/// [`EditSql::ask`]: crate::edit::EditSql::ask
pub fn answered(answers: &[Vec<Option<String>>], rows: usize) -> Option<Vec<bool>> {
    let mut out = vec![None; rows];
    for answer in answers {
        let [Some(first), Some(there)] = &answer[..] else { return None };
        let first: usize = first.parse().ok()?;
        for (i, said) in there.chars().enumerate() {
            let said = match said {
                '1' | 't' => true,
                '0' | 'f' => false,
                _ => return None,
            };
            let row = out.get_mut(first.checked_add(i)?)?;
            if row.replace(said).is_some() {
                return None;
            }
        }
    }
    out.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::answered;

    #[test]
    fn an_answer_says_every_row_once_or_nothing() {
        let of = |rows: &[(&str, &str)], n| {
            let rows: Vec<_> = rows.iter().map(|(a, b)| vec![Some(a.to_string()), Some(b.to_string())]).collect();
            answered(&rows, n)
        };
        assert_eq!(of(&[("0", "tf"), ("2", "t")], 3), Some(vec![true, false, true]));
        assert_eq!(of(&[("1", "0"), ("0", "1")], 2), Some(vec![true, false]), "in any order");
        assert_eq!(of(&[], 0), Some(vec![]));
        for (rows, n) in [
            (&[("0", "1")][..], 2),
            (&[("0", "11")], 1),
            (&[("0", "1"), ("0", "1")], 1),
            (&[("0", "1"), ("0", "0")], 2),
            (&[("0", "")], 1),
            (&[("0", "x")], 1),
            (&[("a", "1")], 1),
            (&[("-1", "1")], 1),
        ] {
            assert_eq!(of(rows, n), None, "{rows:?}");
        }
        assert_eq!(answered(&[vec![Some("0".into()), None]], 1), None);
        assert_eq!(answered(&[vec![Some("0".into())]], 1), None);
    }
}
