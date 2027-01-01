//! Which steps of an Apply may be on their way to the server at once ([`together`]), so that its time does not
//! depend on one round trip for each row.

use super::plan::{Expect, Step};
use std::ops::Range;

/// The most steps sent together: a cancel is heard between two groups, and no more is undone than this.
pub const MOST_STEPS: usize = 100;

/// The most bytes of statements and of values read again that are sent together. A step with more goes by itself.
pub const MOST_BYTES: usize = 1024 * 1024;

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
        Expect::Affected(_) | Expect::Columns(_) | Expect::Zone(_) | Expect::Triggers => Kind::Alone,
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

#[cfg(test)]
mod tests {
    use super::super::plan::{Origin, Same};
    use super::*;

    fn step(sql: &str, expect: Expect, alone: bool) -> Step {
        Step { sql: sql.into(), expect, origin: Origin::Row(0), one: false, alone }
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
}
