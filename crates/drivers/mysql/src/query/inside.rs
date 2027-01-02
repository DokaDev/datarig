//! Whether a statement that runs code of the server's (a `CALL`, an `EXECUTE`) ended a transaction inside it. The
//! status flags of its answer only say that one is open, before it and after it: whether it is the same one, they do
//! not. What the session counted of its statements does ([`ASK`]), those in a procedure too: it is asked before and
//! after such a statement.

use datarig_core::driver::ServerEnd;
use datarig_core::sql::dialect::Dialect;
use datarig_core::sql::lexer::{Tok, lex_in};
use datarig_core::sql::risk::{Class, Risk};
use std::collections::BTreeMap;

/// How often the session ran each kind of statement, and how often the engine rolled something back. No right is
/// needed for it. The server answers it in the order of the names.
pub(super) const ASK: &str =
    "SHOW SESSION STATUS WHERE Variable_name LIKE 'Com%' OR Variable_name = 'Handler_rollback'";

/// What [`ASK`] answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Counts(BTreeMap<String, u64>);

impl Counts {
    /// `None` when it is not whole: the user's `sql_select_limit` cuts it, or the server counts otherwise.
    pub(super) fn of(rows: Vec<(String, String)>) -> Option<Self> {
        let counts: BTreeMap<String, u64> = rows
            .into_iter()
            .filter_map(|(name, n)| Some((name.to_ascii_lowercase(), n.parse().ok()?)))
            .filter(|(name, _)| name.starts_with("com_") || name == ROLLED_BACK)
            .collect();
        [BEGIN, COMMIT, ROLLBACK, ASKED, ROLLED_BACK]
            .iter()
            .all(|name| counts.contains_key(*name))
            .then_some(Self(counts))
    }
}

const BEGIN: &str = "com_begin";
const COMMIT: &str = "com_commit";
const ROLLBACK: &str = "com_rollback";
/// More than `ROLLBACK`: a statement undone, or the whole transaction by a deadlock that the code handled.
const ROLLED_BACK: &str = "handler_rollback";

/// What [`ASK`] itself counts as.
const ASKED: &str = "com_show_status";

/// What was counted before a statement that may end a transaction inside it ([`may_end_inside`]); `None`: not known.
#[derive(Clone, Debug)]
pub(super) struct Before(pub(super) Option<Counts>);

/// Whether the transaction open after a statement is another one than before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Inside {
    Same,
    /// The statement ended the one that was open, and began this one.
    Another(ServerEnd),
}

impl Before {
    /// A transaction is open after the statement, and the session counted `after`; `autocommit`: it is on then, so
    /// only a `BEGIN` or a `CHAIN` leaves one open after another ended.
    pub(super) fn tell(&self, after: Option<&Counts>, autocommit: bool) -> Inside {
        let (Some(Counts(before)), Some(Counts(after))) = (&self.0, after) else {
            return Inside::Another(ServerEnd::Unknown);
        };
        // A proxy may have asked two sessions: in one, the question was counted once since, and nothing less often.
        let asked = |c: &BTreeMap<String, u64>| c.get(ASKED).copied().unwrap_or(0);
        let fewer = |(name, n): (&String, &u64)| after.get(name).is_none_or(|now| now < n);
        if asked(after) != asked(before) + 1 || before.iter().any(fewer) {
            return Inside::Another(ServerEnd::Unknown);
        }
        let ran = |name: &str| {
            let n = |c: &BTreeMap<String, u64>| c.get(name).copied().unwrap_or(0);
            n(after) > n(before)
        };
        let other = after.keys().any(|name| ran(name) && ![BEGIN, COMMIT, ROLLBACK].contains(&&**name) && !keeps(name));
        match (ran(BEGIN) || ran(COMMIT), ran(ROLLBACK)) {
            // A `BEGIN` commits what is open. Which came first, a commit or a rollback, is not counted.
            (true, false) if !ran(ROLLED_BACK) => Inside::Another(ServerEnd::Committed),
            (true, _) => Inside::Another(ServerEnd::Unknown),
            // `ROLLBACK AND CHAIN`, or the next statement without autocommit.
            (false, true) if !other => Inside::Another(ServerEnd::RolledBack),
            (false, true) => Inside::Another(ServerEnd::Unknown),
            (false, false) if autocommit || !(other || ran(ROLLED_BACK)) => Inside::Same,
            // Without autocommit, DDL and `SET autocommit` commit too, and the next statement begins again.
            (false, false) => Inside::Another(ServerEnd::Unknown),
        }
    }
}

/// Whether a statement counted as `name` leaves the open transaction open for sure.
fn keeps(name: &str) -> bool {
    const KEEP: &[&str] = &[
        "call_procedure",
        "compound_sql",
        "create_temporary_table",
        "dealloc_sql",
        "delete",
        "delete_multi",
        "do",
        "drop_temporary_table",
        "empty_query",
        "execute_immediate",
        "execute_sql",
        "explain_other",
        "get_diagnostics",
        "insert",
        "insert_select",
        "prepare_sql",
        "release_savepoint",
        "replace",
        "replace_select",
        "resignal",
        "rollback_to_savepoint",
        "savepoint",
        "select",
        "signal",
        "update",
        "update_multi",
    ];
    name == ROLLED_BACK
        || name
            .strip_prefix("com_")
            .is_some_and(|n| n.starts_with("show_") || n.starts_with("stmt_") || KEEP.contains(&n))
}

/// Whether `sql` may end a transaction inside it, unseen in its text: a `CALL`, an `EXECUTE`, a block of statements,
/// an executable comment; any statement where the text is not read. Functions and triggers can't.
pub(super) fn may_end_inside(sql: &str, risk: &Risk, d: Dialect) -> bool {
    d.foreign_charset()
        || risk.class == Class::Procedural
        || super::first_word(sql, d).is_some_and(|w| w == "CALL" || w == "EXECUTE")
        || lex_in(sql, d).iter().any(|t| t.kind == Tok::ExecComment)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(ran: &[(&str, u64)]) -> Counts {
        let all = [(BEGIN, 1), (COMMIT, 2), (ROLLBACK, 3), (ROLLED_BACK, 4), (ASKED, 5)];
        let rows = all.iter().chain(ran).map(|(name, n)| (name.to_string(), n.to_string())).collect();
        Counts::of(rows).expect("whole")
    }

    #[test]
    fn what_was_counted_says_whether_it_is_the_same_transaction() {
        let before = Before(Some(counts(&[])));
        let another = |how| [Inside::Another(how); 2];
        let (same, unknown) = ([Inside::Same; 2], another(ServerEnd::Unknown));
        // With autocommit, and without.
        for (ran, want) in [
            (&[("com_insert", 2), ("com_call_procedure", 1)][..], same),
            (&[("com_rollback_to_savepoint", 1)], same),
            (&[(BEGIN, 2), (COMMIT, 3)], another(ServerEnd::Committed)),
            (&[(BEGIN, 2)], another(ServerEnd::Committed)),
            (&[(COMMIT, 3)], another(ServerEnd::Committed)),
            (&[(ROLLBACK, 4), (ROLLED_BACK, 5)], another(ServerEnd::RolledBack)),
            // `ROLLBACK`, `BEGIN`; or `BEGIN`, `ROLLBACK AND CHAIN`.
            (&[(BEGIN, 2), (ROLLBACK, 4), (ROLLED_BACK, 5)], unknown),
            // A deadlock that the code handled before it began again.
            (&[(BEGIN, 2), (ROLLED_BACK, 5)], unknown),
            (&[("com_create_table", 1)], [Inside::Same, Inside::Another(ServerEnd::Unknown)]),
            (&[("com_set_option", 1)], [Inside::Same, Inside::Another(ServerEnd::Unknown)]),
            (&[(ROLLED_BACK, 5)], [Inside::Same, Inside::Another(ServerEnd::Unknown)]),
        ] {
            let after = counts(&[ran, &[(ASKED, 6)]].concat());
            assert_eq!([true, false].map(|on| before.tell(Some(&after), on)), want, "{ran:?}");
        }
        // Another session's: it was not asked just before, or ran less.
        for other in [&[][..], &[(ASKED, 7)], &[(ASKED, 6), (COMMIT, 1)]] {
            assert_eq!(before.tell(Some(&counts(other)), true), Inside::Another(ServerEnd::Unknown), "{other:?}");
        }
        assert_eq!(before.tell(None, true), Inside::Another(ServerEnd::Unknown));
        assert_eq!(Before(None).tell(Some(&counts(&[])), true), Inside::Another(ServerEnd::Unknown));
        assert_eq!(Counts::of(vec![("Com_begin".into(), "1".into())]), None, "cut");
    }
}
