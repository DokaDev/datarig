//! Where a session stands ([`Place`]): which server, database and table a name reaches there, as whom, and the
//! settings by which values are read and written. Changes made to rows that one session read may go out on another
//! one only when that one stands in the same place. Each row is compared with the table by the checks of the Apply
//! itself; these say what they can't: a copy of the table elsewhere may hold the very same rows, and a new row has
//! none to compare.
//!
//! A format gives the question ([`EditSql::place`]), the session answers it while it is there, and the other one
//! answers it in the Apply's transaction, before anything else ([`Expect::Place`]).

use super::{EditSql, EditTarget, Expect, Origin, Step};
use std::collections::BTreeMap;
use std::sync::Arc;

/// What a session answered to [`EditSql::place`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// The statement it answered, for the other session to answer the same one.
    pub asked: Arc<str>,
    /// Each fact by its name (a setting's own, else one of [`EditSql::place`]'s words), with its value.
    pub facts: BTreeMap<String, Option<String>>,
}

/// Why changes can't go out on another session than the one that read their rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Moved {
    /// The table as the name reached it, or reaches it now, is not known.
    NoTable,
    /// The table may use something of the session that it does not tell.
    Hidden(Hidden),
    /// This fact was another one (`None`: there was none).
    Other { name: String, was: Option<String>, now: Option<String> },
}

/// What may use settings of a session that can't be compared, such as a variable of the user's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    /// A trigger or a rule of the table, or of one that a change reaches by a cascade.
    Trigger,
    /// The table's row level security.
    RowSecurity,
    /// The default of a column.
    Default,
    /// The table itself: a temporary one, which is gone with its session.
    Temporary,
}

impl Hidden {
    const ALL: [Hidden; 4] = [Hidden::Temporary, Hidden::Trigger, Hidden::RowSecurity, Hidden::Default];

    /// The name of the fact that says so, whatever its value.
    pub(crate) const fn fact(self) -> &'static str {
        match self {
            Hidden::Trigger => "?trigger",
            Hidden::RowSecurity => "?row_security",
            Hidden::Default => "?default",
            Hidden::Temporary => "?temporary",
        }
    }
}

/// The fact that says that every variable of the session is among the facts (`@` and its name).
pub(crate) const VARIABLES: &str = "@";

/// The fact that names the table: it has no value where the name reaches none.
pub(crate) const TABLE: &str = "table";

impl Place {
    /// The place that the answer `rows` to `asked` says: a name and a value each.
    pub fn new(asked: Arc<str>, rows: impl IntoIterator<Item = (String, Option<String>)>) -> Place {
        Place { asked, facts: rows.into_iter().collect() }
    }

    /// Why a session that answers `now` stands elsewhere than this one did; `None`: in the same place.
    pub fn moved(&self, now: &BTreeMap<String, Option<String>>) -> Option<Moved> {
        let there = |facts: &BTreeMap<String, Option<String>>| matches!(facts.get(TABLE), Some(Some(_)));
        if !there(&self.facts) || !there(now) {
            return Some(Moved::NoTable);
        }
        let has = |name: &str| self.facts.contains_key(name) || now.contains_key(name);
        let compared = self.facts.contains_key(VARIABLES) && now.contains_key(VARIABLES);
        let hidden = |h: &Hidden| has(h.fact()) && !(*h == Hidden::Trigger && compared);
        if let Some(h) = Hidden::ALL.into_iter().find(hidden) {
            return Some(Moved::Hidden(h));
        }
        // What the table is says more than that its definition is another one, so it comes first.
        let names = [TABLE].into_iter().chain(self.facts.keys().chain(now.keys()).map(String::as_str));
        let get = |facts: &BTreeMap<String, Option<String>>, name: &str| facts.get(name).cloned().flatten();
        names
            .map(|name| (name, get(&self.facts, name), get(now, name)))
            .find(|(_, was, now)| was != now)
            .map(|(name, was, now)| Moved::Other { name: name.into(), was, now })
    }

    /// The step that compares a session's place with this one, before the others of an Apply, the first of which is
    /// for `origin`.
    pub fn step(self: &Arc<Self>, origin: Origin) -> Step {
        let expect = Expect::Place(self.clone());
        Step { sql: self.asked.clone(), expect, origin, one: false, alone: false, joins: None }
    }
}

/// The statements that ask a session for its place for changes to `t`, the one that says most first; a server that
/// refuses one is asked the next. None where the format can't ask.
pub fn place_of(t: &EditTarget, f: &dyn EditSql) -> Vec<Arc<str>> {
    f.place(&t.table, t.alone).into_iter().map(Arc::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(of: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        let here = [("server", Some("s1")), (TABLE, Some("7")), ("time_zone", Some("UTC"))];
        here.iter().chain(of).map(|(n, v)| (n.to_string(), v.map(str::to_string))).collect()
    }

    fn moved(was: &[(&str, Option<&str>)], now: &[(&str, Option<&str>)]) -> Option<Moved> {
        Place::new("q".into(), facts(was)).moved(&facts(now))
    }

    #[test]
    fn only_the_same_facts_are_the_same_place() {
        let other = |name: &str, was: Option<&str>, now: Option<&str>| {
            let (was, now) = (was.map(String::from), now.map(String::from));
            Some(Moved::Other { name: name.into(), was, now })
        };
        assert_eq!(moved(&[], &[]), None);
        assert_eq!(moved(&[], &[("time_zone", Some("+09:00"))]), other("time_zone", Some("UTC"), Some("+09:00")));
        // One that only one of them told.
        assert_eq!(moved(&[], &[("role", Some("r"))]), other("role", None, Some("r")));
        assert_eq!(moved(&[("role", Some("r"))], &[]), other("role", Some("r"), None));
        // The table before what else differs.
        let both = [(TABLE, Some("8")), ("server", Some("s2"))];
        assert_eq!(moved(&[], &both), other(TABLE, Some("7"), Some("8")));
    }

    #[test]
    fn a_table_that_is_not_known_is_no_place() {
        assert_eq!(moved(&[(TABLE, None)], &[(TABLE, None)]), Some(Moved::NoTable));
        assert_eq!(moved(&[], &[(TABLE, None)]), Some(Moved::NoTable));
        assert_eq!(Place::new("q".into(), []).moved(&BTreeMap::new()), Some(Moved::NoTable));
    }

    #[test]
    fn what_may_use_the_session_is_the_same_only_when_its_variables_are() {
        for h in Hidden::ALL {
            let it = [(h.fact(), Some("1"))];
            assert_eq!(moved(&it, &it), Some(Moved::Hidden(h)));
            assert_eq!(moved(&it, &[]), Some(Moved::Hidden(h)));
            assert_eq!(moved(&[], &it), Some(Moved::Hidden(h)));
        }
        let with = |actor| [(Hidden::Trigger.fact(), Some("1")), (VARIABLES, None), ("@actor", actor)];
        assert_eq!(moved(&with(Some("me")), &with(Some("me"))), None);
        let other = Moved::Other { name: "@actor".into(), was: Some("me".into()), now: None };
        assert_eq!(moved(&with(Some("me")), &with(None)), Some(other));
        // Known on one of them only.
        assert_eq!(moved(&with(None), &[(Hidden::Trigger.fact(), Some("1"))]), Some(Moved::Hidden(Hidden::Trigger)));
    }
}
