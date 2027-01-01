//! Which steps of an Apply may be on their way to the server at once ([`together`]), so that its time does not
//! depend on one round trip for each row.

use super::plan::{Expect, Step};
use std::ops::Range;

/// The most steps sent together: a cancel is heard between two groups, and no more is undone than this.
pub const MOST_STEPS: usize = 100;

/// The most bytes of statements and of values read again that are sent together. A step with more goes by itself.
pub const MOST_BYTES: usize = 1024 * 1024;

/// The most bytes of one statement that several steps are made ([`as_one`]): less than any server's limit for it.
const ONE: usize = 256 * 1024;

/// What a step is, for what may go with it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// It locks and compares, and changes nothing.
    Check,
    Write,
    /// Nothing goes with it.
    Alone,
}

fn kind(s: &Step) -> Kind {
    match &s.expect {
        Expect::Rows(_) | Expect::Same(_) => Kind::Check,
        Expect::Affected(_) if !s.alone => Kind::Write,
        Expect::Affected(_) | Expect::Columns(_) | Expect::Zone(_) | Expect::Place(_) | Expect::Triggers => Kind::Alone,
    }
}

/// The bytes of a step's statement, and of the values its answer should have.
fn bytes(s: &Step) -> usize {
    let values = match &s.expect {
        Expect::Same(same) => same.cells.iter().flatten().map(|v| v.len()).sum(),
        _ => 0,
    };
    s.sql.len() + values
}

/// `steps` in groups, in their order, each step in one: those of a group may be sent without waiting for the answers
/// of the ones before. A check never goes with a write, so every check was answered before anything is written. The
/// driver looks at the answers of a group before it sends the next one.
pub fn together(steps: &[Step]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    let (mut last, mut sum) = (Kind::Alone, 0);
    for (i, s) in steps.iter().enumerate() {
        let (kind, size) = (kind(s), bytes(s));
        match out.last_mut() {
            Some(g) if kind != Kind::Alone && kind == last && g.len() < MOST_STEPS && sum + size <= MOST_BYTES => {
                g.end = i + 1;
                sum += size;
            }
            _ => {
                out.push(i..i + 1);
                sum = size;
            }
        }
        last = kind;
    }
    out
}

/// What steps must have alike to become one statement: of checks the columns that are read again, of deletes their
/// table. `None`: it goes by itself.
fn shape(s: &Step) -> Option<(Kind, &[String])> {
    match (&s.expect, &s.joins) {
        (Expect::Rows(_), _) => Some((Kind::Check, &[])),
        (Expect::Same(same), _) => Some((Kind::Check, &same.columns)),
        (Expect::Affected(1), Some(_)) if !s.alone => Some((Kind::Write, &[])),
        _ => None,
    }
}

/// [`together`], for a server that takes one statement at a time: the steps of a group have one statement that does
/// what they do ([`as_one`]), where it has more than one.
pub fn in_one(steps: &[Step]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for group in together(steps) {
        let mut sum = 0;
        for i in group.clone() {
            let (size, shape) = (steps[i].sql.len(), shape(&steps[i]));
            let with = i > group.start && shape.is_some() && shape == self::shape(&steps[i - 1]);
            match out.last_mut() {
                Some(g) if with && sum + size <= ONE => {
                    g.end = i + 1;
                    sum += size;
                }
                _ => {
                    out.push(i..i + 1);
                    sum = size;
                }
            }
        }
    }
    out
}

/// One statement that does what `steps` do, which [`in_one`] put in one group; `None` for one step. Checks become one
/// read (`UNION ALL`) whose rows have in front which check they are of (from 0), each with the condition and the lock
/// that it has alone. Deletes become one of the rows that their conditions find.
pub fn as_one(steps: &[Step]) -> Option<String> {
    if steps.len() < 2 {
        return None;
    }
    if steps.iter().all(|s| kind(s) == Kind::Check) {
        let one = |(i, s): (usize, &Step)| Some(format!("(SELECT {i}, {})", s.sql.strip_prefix("SELECT ")?));
        return Some(steps.iter().enumerate().map(one).collect::<Option<Vec<_>>>()?.join(" UNION ALL "));
    }
    let form = &steps[0].joins.as_ref()?.form;
    let one = |s: &Step| {
        let j = s.joins.as_ref().filter(|j| j.form == *form && s.expect == Expect::Affected(1))?;
        Some(format!("{}{}", form.each, s.sql.get(j.at..).filter(|c| !c.is_empty())?))
    };
    let each = steps.iter().map(one).collect::<Option<Vec<_>>>()?;
    Some(format!("{}{}{}", form.before, each.join(" UNION ALL "), form.after))
}

#[cfg(test)]
mod tests {
    use super::super::plan::{Deletes, Joins, Origin, Same};
    use super::*;

    fn step(sql: &str, expect: Expect, alone: bool) -> Step {
        Step { sql: sql.into(), expect, origin: Origin::Row(0), one: false, alone, joins: None }
    }
    fn check() -> Step {
        step("c", Expect::Rows(1), false)
    }
    fn write() -> Step {
        step("w", Expect::Affected(1), false)
    }

    #[test]
    fn checks_and_writes_never_go_together() {
        let steps = [check(), check(), write(), write(), write()];
        assert_eq!(together(&steps), [0..2, 2..5]);
        assert!(together(&[]).is_empty());
    }

    #[test]
    fn what_goes_alone_ends_a_group() {
        let columns = step("r", Expect::Columns(vec![]), false);
        let triggers = step("t", Expect::Triggers, false);
        let zone = step("z", Expect::Zone(String::new()), false);
        let steps = [zone, check(), check(), columns, triggers, write(), write()];
        assert_eq!(together(&steps), [0..1, 1..3, 3..4, 4..5, 5..7]);
        let one = || step("w", Expect::Affected(1), true);
        assert_eq!(together(&[check(), check(), one(), one()]), [0..2, 2..3, 3..4]);
    }

    #[test]
    fn a_group_has_an_end() {
        let steps = vec![write(); 2 * MOST_STEPS + 1];
        let full = MOST_STEPS;
        assert_eq!(together(&steps), [0..full, full..2 * full, 2 * full..2 * full + 1]);
        let long = "x".repeat(MOST_BYTES / 2);
        let long = || step(&long, Expect::Rows(1), false);
        assert_eq!(together(&[long(), long(), long()]), [0..2, 2..3]);
        let more = "x".repeat(MOST_BYTES + 1);
        assert_eq!(together(&[check(), step(&more, Expect::Rows(1), false), check()]), [0..1, 1..2, 2..3]);
    }

    #[test]
    fn values_read_again_count_too() {
        let value = Some("x".repeat(MOST_BYTES / 2));
        let same = || {
            let (columns, as_shown) = (vec!["j".into()], Default::default());
            let same = Same { rows: 1, columns, cells: vec![value.clone()], as_shown, text_in: None };
            step("c", Expect::Same(Box::new(same)), false)
        };
        assert_eq!(together(&[same(), check(), same()]), [0..2, 2..3]);
    }

    fn delete(v: &str) -> Step {
        let sql = format!("DELETE FROM t WHERE id = {v}");
        let form = Deletes {
            before: "DELETE t FROM (".into(),
            each: "SELECT id FROM t WHERE ".into(),
            after: ") k JOIN t ON t.id = k.id".into(),
        };
        let joins = Joins { form: form.into(), at: "DELETE FROM t WHERE ".len() };
        Step { joins: Some(joins), ..step(&sql, Expect::Affected(1), false) }
    }

    #[test]
    fn several_become_one_statement() {
        let check = |v: &str| step(&format!("SELECT 1 FROM t WHERE id = {v} FOR UPDATE"), Expect::Rows(1), false);
        let two = "(SELECT 0, 1 FROM t WHERE id = 7 FOR UPDATE) UNION ALL (SELECT 1, 1 FROM t WHERE id = 8 FOR UPDATE)";
        assert_eq!(as_one(&[check("7"), check("8")]).as_deref(), Some(two));
        let two = "DELETE t FROM (SELECT id FROM t WHERE id = 7 UNION ALL SELECT id FROM t WHERE id = 8) k \
                   JOIN t ON t.id = k.id";
        assert_eq!(as_one(&[delete("7"), delete("8")]).as_deref(), Some(two));
        // Not one alone, not with a write that has no such form, nor when one has no condition.
        assert_eq!(as_one(&[delete("7")]), None);
        assert_eq!(as_one(&[delete("7"), write()]), None);
        assert_eq!(as_one(&[write(), write()]), None);
        let none = Step { sql: "DELETE FROM t WHERE ".into(), ..delete("8") };
        assert_eq!(as_one(&[delete("7"), none]), None);
    }

    #[test]
    fn only_steps_alike_become_one() {
        let same = |c: &str| {
            let same = Same {
                rows: 1,
                columns: vec![c.into()],
                cells: vec![None],
                as_shown: Default::default(),
                text_in: None,
            };
            step("SELECT j FROM t WHERE id = 1", Expect::Same(Box::new(same)), false)
        };
        let steps = [check(), check(), same("j"), same("j"), same("f"), delete("1"), delete("2"), write(), write()];
        assert_eq!(in_one(&steps), [0..2, 2..4, 4..5, 5..7, 7..8, 8..9]);
        let alone = || Step { alone: true, ..delete("1") };
        assert_eq!(in_one(&[alone(), alone()]), [0..1, 1..2]);
        let long = || delete(&"8".repeat(ONE / 2 - 100));
        assert_eq!(in_one(&[long(), long(), long()]), [0..2, 2..3]);
        assert_eq!(in_one(&vec![delete("1"); MOST_STEPS + 2]), [0..MOST_STEPS, MOST_STEPS..MOST_STEPS + 2]);
    }
}
