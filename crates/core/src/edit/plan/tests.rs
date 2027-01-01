use super::super::fake::{ALL, Broken, Fake};
use super::super::{ColumnReason, Duplicates, EditTarget, Exactness, Identity, Inexact, TableColumn, TableRef};
use super::*;
use crate::driver::structure::{ColumnFill, Rule, StructureColumn};
use crate::driver::{Cell, ValueKind};
use crate::sql::dialect::{Dialect, Language};
use crate::sql::risk::Classifier;

fn tcol(name: &str, kind: ValueKind) -> Option<TableColumn> {
    let exact = match kind {
        ValueKind::Float => Exactness::Inexact(Inexact::Approximate),
        _ => Exactness::Exact,
    };
    let column = StructureColumn {
        name: name.into(),
        type_name: "t".into(),
        not_null: false,
        default: None,
        fill: ColumnFill::Default,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    };
    Some(TableColumn { column, kind, exact, repeated: false })
}

/// `app.t` shown as (id, name, score float, upper(name) computed), found by `identity`.
fn target(identity: Identity) -> EditTarget {
    EditTarget {
        table: TableRef { schema: "app".into(), name: "t".into() },
        columns: vec![
            tcol("id", ValueKind::Integer),
            tcol("name", ValueKind::Text),
            tcol("score", ValueKind::Float),
            None,
        ],
        identity,
        all_columns_shown: true,
        unshown_required: Vec::new(),
        rules: Vec::new(),
        alone: false,
        withheld: None,
        choice_format: None,
    }
}

fn keyed() -> EditTarget {
    target(Identity::Key { primary: true, columns: vec![0] })
}

/// Found by its values; a choice among identical rows checked as `EditTarget::choice_on` does.
fn by_values(duplicates: Duplicates) -> EditTarget {
    EditTarget {
        choice_format: Some(crate::driver::EditFormat::Postgres),
        ..target(Identity::Values { columns: vec![0, 1], duplicates })
    }
}

/// Row `r` as read: (r, "n<r>", 1.5, "N<r>").
fn orig(r: usize) -> Vec<Cell> {
    vec![Some(r.to_string()), Some(format!("n{r}")), Some("1.5".into()), Some(format!("N{r}"))]
}

/// [`orig`] with nothing in `score`, whose value is not compared: such a row is changed also when it is found by
/// its values.
fn known(r: usize) -> Vec<Cell> {
    let mut o = orig(r);
    o[2] = None;
    o
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

fn all_whole(_: usize, _: usize) -> bool {
    true
}

fn plan_with(
    t: &EditTarget,
    b: &EditBatch,
    f: &Fake,
    matches: &[(usize, u64)],
    choices: &[(usize, Choice)],
) -> Result<Plan, PlanError> {
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
    plan(
        t,
        b,
        f,
        &Facts {
            class: &|_, _, _| None,
            whole: &all_whole,
            matches: &matches,
            choices: &choices,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        },
    )
}

fn steps(p: &Plan) -> Vec<(&str, Expect)> {
    p.steps.iter().map(|s| (&*s.sql, s.expect.clone())).collect()
}

#[test]
fn a_keyed_update_checks_the_row_then_sets_it_where_its_key_and_changed_values_are_as_read() {
    let mut b = EditBatch::new();
    b.set(&[(4, 1)], &text("it's"), orig);
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    let w = r#"id IS NOT DISTINCT FROM '4' AND name IS NOT DISTINCT FROM 'n4'"#;
    assert_eq!(
        steps(&p),
        [
            (format!(r#"SELECT 1 FROM app.t WHERE {w} FOR UPDATE NOWAIT"#).as_str(), Expect::Rows(1)),
            (format!(r#"UPDATE app.t SET name = 'it''s' WHERE {w}"#).as_str(), Expect::Affected(1)),
        ]
    );
    assert_eq!(p.steps[1].origin, Origin::Row(4));
    assert_eq!(p.counts.updates, 1);
}

#[test]
fn an_inexact_or_cut_value_is_left_out_of_the_lost_update_check_but_not_out_of_the_key() {
    let mut b = EditBatch::new();
    b.set(&[(4, 2)], &text("2.5"), orig);
    b.set(&[(5, 1)], &text("x"), orig);
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    assert!(p.steps[2].sql.ends_with(r#"WHERE id IS NOT DISTINCT FROM '4'"#), "{}", p.steps[2].sql);
    let whole = |row: usize, col: usize| !(row == 5 && col == 1);
    let none = BTreeMap::new();
    let p = plan(
        &keyed(),
        &b,
        &ALL,
        &Facts {
            class: &|_, _, _| None,
            whole: &whole,
            matches: &none,
            choices: &BTreeMap::new(),
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        },
    )
    .unwrap();
    assert!(p.steps[3].sql.ends_with(r#"WHERE id IS NOT DISTINCT FROM '5'"#), "{}", p.steps[3].sql);
    let whole = |row: usize, col: usize| !(row == 5 && col == 0);
    let err = plan(
        &keyed(),
        &b,
        &ALL,
        &Facts {
            class: &|_, _, _| None,
            whole: &whole,
            matches: &none,
            choices: &BTreeMap::new(),
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        },
    );
    assert_eq!(err, Err(PlanError::NotWhole { row: 5, column: 0 }));
}

#[test]
fn a_delete_finds_its_row_by_the_key_and_every_exact_value_and_null_by_is_null() {
    let mut b = EditBatch::new();
    b.delete(&[7], |r| {
        let mut o = orig(r);
        o[1] = None;
        o
    });
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    assert_eq!(
        *p.steps[1].sql, *r#"DELETE FROM app.t WHERE id IS NOT DISTINCT FROM '7' AND name IS NULL"#,
        "score is inexact, upper(name) is not the table's"
    );
    assert_eq!(p.counts.deletes, 1);
}

#[test]
fn new_rows_give_only_the_cells_set_and_every_default_otherwise() {
    let mut b = EditBatch::new();
    b.add(1, None, vec![Value::Default, text("a"), Value::Null, Value::Default]);
    b.add(1, None, vec![Value::Default; 4]);
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    assert_eq!(
        steps(&p),
        [
            (r#"INSERT INTO app.t (name, score) VALUES ('a', NULL)"#, Expect::Affected(1)),
            (r#"INSERT INTO app.t DEFAULT VALUES"#, Expect::Affected(1)),
        ]
    );
    let mut b = EditBatch::new();
    let id = b.add(1, None, vec![Value::Default, Value::Default, Value::Default, text("X")]);
    assert_eq!(
        plan_with(&keyed(), &b, &ALL, &[], &[]),
        Err(PlanError::Column { origin: Origin::New(id), column: 3, why: ColumnReason::Computed })
    );
}

#[test]
fn checks_come_first_then_deletes_updates_and_inserts() {
    let mut b = EditBatch::new();
    b.add(0, None, vec![Value::Default; 4]);
    b.set(&[(1, 1)], &text("x"), orig);
    b.delete(&[2], orig);
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    let kinds: Vec<&str> = p.steps.iter().map(|s| s.sql.split(' ').next().unwrap()).collect();
    assert_eq!(kinds, ["SELECT", "SELECT", "DELETE", "UPDATE", "INSERT"]);
    assert_eq!(p.counts, Counts { updates: 1, inserts: 1, deletes: 1 });
}

#[test]
fn a_column_that_may_not_be_set_refuses_the_plan() {
    let mut t = keyed();
    t.columns[0].as_mut().unwrap().column.fill = ColumnFill::IdentityAlways;
    let mut b = EditBatch::new();
    b.set(&[(1, 0)], &text("9"), orig);
    assert_eq!(
        plan_with(&t, &b, &ALL, &[], &[]),
        Err(PlanError::Column { origin: Origin::Row(1), column: 0, why: ColumnReason::IdentityAlways })
    );
    let mut b = EditBatch::new();
    b.set(&[(1, 3)], &text("X"), orig);
    assert_eq!(
        plan_with(&t, &b, &ALL, &[], &[]),
        Err(PlanError::Column { origin: Origin::Row(1), column: 3, why: ColumnReason::Computed })
    );
}

#[test]
fn rows_found_by_their_values_are_counted_first_and_must_match_one() {
    let t = by_values(Duplicates::Refuse);
    let mut b = EditBatch::new();
    b.set(&[(3, 2)], &text("2"), known);
    let counts = count_statements(&t, &b, &ALL, &all_whole, &|_, _, _| None).unwrap();
    let w = r#"id IS NOT DISTINCT FROM '3' AND name IS NOT DISTINCT FROM 'n3'"#;
    assert_eq!(counts, [(3, format!(r#"SELECT count(*) FROM app.t WHERE {w}"#))]);
    assert_eq!(
        count_statements(&keyed(), &b, &ALL, &all_whole, &|_, _, _| None),
        Ok(Vec::new()),
        "a key needs no count"
    );
    assert_eq!(plan_with(&t, &b, &ALL, &[], &[]), Err(PlanError::NotCounted { row: 3 }));
    assert_eq!(plan_with(&t, &b, &ALL, &[(3, 0)], &[]), Err(PlanError::Gone { row: 3 }));
    assert_eq!(
        plan_with(&t, &b, &ALL, &[(3, 3)], &[(3, Choice::All)]),
        Err(PlanError::Ambiguous { row: 3, matches: 3 })
    );
    let p = plan_with(&t, &b, &ALL, &[(3, 1)], &[]).unwrap();
    assert_eq!(p.steps.iter().map(|s| s.expect.clone()).collect::<Vec<_>>(), [Expect::Rows(1), Expect::Affected(1)]);
}

#[test]
fn identical_rows_change_one_or_all_as_chosen() {
    let t = by_values(Duplicates::Choose);
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("x"), known);
    assert_eq!(plan_with(&t, &b, &ALL, &[(3, 3)], &[]), Err(PlanError::Choose { row: 3, matches: 3 }));
    let all = plan_with(&t, &b, &ALL, &[(3, 3)], &[(3, Choice::All)]).unwrap();
    // The table's columns are read on the session that applies it, after the check.
    let columns = Expect::Columns(vec!["id".into(), "name".into(), "score".into()]);
    let expects = |p: &Plan| p.steps.iter().map(|s| s.expect.clone()).collect::<Vec<_>>();
    assert_eq!(expects(&all), [Expect::Rows(3), columns.clone(), Expect::Affected(3)]);
    let one = plan_with(&t, &b, &ALL, &[(3, 3)], &[(3, Choice::One)]).unwrap();
    assert_eq!(expects(&one), [Expect::Rows(3), columns, Expect::Affected(1)]);
    assert!(one.steps[2].sql.contains("LIMIT 1"), "{}", one.steps[2].sql);
    // Only the write of one of them is marked, for drivers that check how it is replicated.
    assert_eq!(one.steps.iter().map(|s| s.one).collect::<Vec<_>>(), [false, false, true]);
    assert!(all.steps.iter().all(|s| !s.one));
    let no_one = Fake { one: false, ..ALL };
    assert_eq!(plan_with(&t, &b, &no_one, &[(3, 3)], &[(3, Choice::One)]), Err(PlanError::NoOneOfK { row: 3 }));
    assert!(plan_with(&t, &b, &no_one, &[(3, 3)], &[(3, Choice::All)]).is_ok());
    // Rows that may differ in columns not listed: neither one nor all of them.
    let t = by_values(Duplicates::Unseen);
    for choice in [None, Some(Choice::One), Some(Choice::All)] {
        let choices: Vec<(usize, Choice)> = choice.map(|c| (3, c)).into_iter().collect();
        assert_eq!(plan_with(&t, &b, &ALL, &[(3, 3)], &choices), Err(PlanError::Unseen { row: 3, matches: 3 }));
    }
    assert!(plan_with(&t, &b, &ALL, &[(3, 1)], &[]).is_ok(), "one match is the row");
}

/// A choice among identical rows that was never checked against the sessions that read and
/// apply it (a target straight from `EditSource::target`) plans no write, whatever was chosen.
#[test]
fn an_unchecked_choice_among_identical_rows_is_refused() {
    use crate::engine::Why;
    let t = EditTarget { choice_format: None, ..by_values(Duplicates::Choose) };
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("x"), known);
    for choice in [None, Some(Choice::One), Some(Choice::All)] {
        let choices: Vec<(usize, Choice)> = choice.map(|c| (3, c)).into_iter().collect();
        let got = plan_with(&t, &b, &ALL, &[(3, 3)], &choices);
        assert_eq!(got, Err(PlanError::Withheld { row: 3, matches: 3, why: Why::NotChecked }), "{choice:?}");
    }
    assert!(plan_with(&t, &b, &ALL, &[(3, 1)], &[]).is_ok(), "one match is the row");
}

/// A choice among identical rows checked for one format is not one in another: planned with a
/// writer of another format, it is refused, whatever was chosen.
#[test]
fn a_choice_checked_for_another_format_is_refused() {
    use crate::driver::{EditFormat, MySqlEdit};
    use crate::engine::Why;
    let t = EditTarget {
        choice_format: Some(EditFormat::MySql(MySqlEdit { nowait: true })),
        ..by_values(Duplicates::Choose)
    };
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("x"), orig);
    for choice in [None, Some(Choice::One), Some(Choice::All)] {
        let choices: Vec<(usize, Choice)> = choice.map(|c| (3, c)).into_iter().collect();
        let got = plan_with(&t, &b, &ALL, &[(3, 3)], &choices);
        assert_eq!(got, Err(PlanError::Withheld { row: 3, matches: 3, why: Why::EditFormatDiffers }), "{choice:?}");
    }
}

/// Identical rows whose choice was withheld: an update or a delete of a row that matches several
/// is refused with the count and the cause, whatever was chosen; a row that matches one is
/// planned as before.
#[test]
fn withheld_duplicates_are_refused_with_their_count_and_cause() {
    use crate::engine::{Version, Why};
    let mut t = by_values(Duplicates::Withheld);
    t.withheld = Some(Why::VersionTooOld { needed: Version::new(8, 0, 17) });
    let mut u = EditBatch::new();
    u.set(&[(3, 1)], &text("x"), known);
    let mut d = EditBatch::new();
    d.delete(&[3], known);
    let why = Why::VersionTooOld { needed: Version::new(8, 0, 17) };
    for b in [&u, &d] {
        for choice in [None, Some(Choice::One), Some(Choice::All)] {
            let choices: Vec<(usize, Choice)> = choice.map(|c| (3, c)).into_iter().collect();
            let got = plan_with(&t, b, &ALL, &[(3, 2)], &choices);
            assert_eq!(got, Err(PlanError::Withheld { row: 3, matches: 2, why: why.clone() }));
        }
        assert!(plan_with(&t, b, &ALL, &[(3, 1)], &[]).is_ok(), "one match is the row");
    }
    // A withheld choice without its cause is said as not checked.
    t.withheld = None;
    let got = plan_with(&t, &u, &ALL, &[(3, 2)], &[]);
    assert_eq!(got, Err(PlanError::Withheld { row: 3, matches: 2, why: Why::NotChecked }));
}

#[test]
fn a_statement_that_is_not_what_it_must_be_is_an_internal_error_and_nothing_is_planned() {
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), known);
    let mut d = EditBatch::new();
    d.delete(&[1], known);
    let writes =
        [Broken::NoWhere, Broken::AlwaysTrue, Broken::Two, Broken::Widened, Broken::Commented, Broken::Subquery];
    let others = [Broken::WritingCheck, Broken::CommittingCheck, Broken::Swapped, Broken::OtherTable, Broken::Joined];
    for broken in writes.into_iter().chain(others) {
        // A swapped or joined builder breaks only updates.
        let only_updates = matches!(broken, Broken::Swapped | Broken::Joined);
        let batches: &[&EditBatch] = if only_updates { &[&b] } else { &[&b, &d] };
        for batch in batches {
            let got = plan_with(&keyed(), batch, &Fake::broken(broken), &[], &[]);
            assert!(matches!(got, Err(PlanError::Internal(_))), "{broken:?}: {got:?}");
        }
    }
    assert!(plan_with(&keyed(), &b, &Fake::broken(Broken::No), &[], &[]).is_ok());
    let mut n = EditBatch::new();
    n.add(0, None, vec![Value::Default; 4]);
    let got = plan_with(&keyed(), &n, &Fake::broken(Broken::InsertDeletes), &[], &[]);
    assert!(matches!(got, Err(PlanError::Internal(_))), "{got:?}");
    let got = count_statements(
        &by_values(Duplicates::Refuse),
        &b,
        &Fake::broken(Broken::DroppingCount),
        &all_whole,
        &|_, _, _| None,
    );
    assert!(matches!(got, Err(PlanError::Internal(_))), "{got:?}");
    // One of several rows: the format's subquery form passes, the same shape widened does not.
    let t = by_values(Duplicates::Choose);
    assert!(plan_with(&t, &b, &ALL, &[(1, 2)], &[(1, Choice::One)]).is_ok());
    let got = plan_with(&t, &b, &Fake::broken(Broken::Widened), &[(1, 2)], &[(1, Choice::One)]);
    assert!(matches!(got, Err(PlanError::Internal(_))), "{got:?}");
    // A read of the table's columns that is not one: only asked for one or all of several rows.
    let broken = Fake::broken(Broken::DeletingColumns);
    for (matches, choice) in [(2, Choice::One), (2, Choice::All)] {
        let got = plan_with(&t, &b, &broken, &[(1, matches)], &[(1, choice)]);
        assert!(matches!(got, Err(PlanError::Internal(_))), "{choice:?}: {got:?}");
    }
    assert!(plan_with(&t, &b, &broken, &[(1, 1)], &[]).is_ok());
    assert!(plan_with(&keyed(), &b, &broken, &[], &[]).is_ok());
}

#[test]
fn the_tables_columns_are_read_once_after_the_checks_only_for_one_or_all_of_several_rows() {
    let t = by_values(Duplicates::Choose);
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), known);
    b.set(&[(2, 1)], &text("y"), known);
    b.set(&[(3, 1)], &text("z"), known);
    b.delete(&[4], known);
    let matches = [(1, 1), (2, 2), (3, 3), (4, 2)];
    let p = plan_with(&t, &b, &ALL, &matches, &[(2, Choice::All), (3, Choice::One), (4, Choice::All)]).unwrap();
    let kinds: Vec<(&str, Origin)> = p.steps.iter().map(|s| (s.sql.split(' ').next().unwrap(), s.origin)).collect();
    let row = Origin::Row;
    assert_eq!(
        kinds,
        [
            ("SELECT", row(1)),
            ("SELECT", row(2)),
            ("SELECT", row(3)),
            ("SELECT", row(4)),
            // Once, for the first row that matched several, before any write.
            ("SELECT", row(2)),
            ("DELETE", row(4)),
            ("UPDATE", row(1)),
            ("UPDATE", row(2)),
            ("UPDATE", row(3)),
        ]
    );
    assert_eq!(&*p.steps[4].sql, "SELECT * FROM app.t WHERE false");
    assert_eq!(p.steps[4].expect, Expect::Columns(vec!["id".into(), "name".into(), "score".into()]));
    assert!(!p.steps[4].one);
    // Rows that each match one, or found by a key: no read of the columns, nothing more sent.
    let p = plan_with(&t, &b, &ALL, &[(1, 1), (2, 1), (3, 1), (4, 1)], &[]).unwrap();
    assert!(p.steps.iter().all(|s| !matches!(s.expect, Expect::Columns(_))), "{:?}", p.steps);
    let p = plan_with(&keyed(), &b, &ALL, &[], &[]).unwrap();
    assert!(p.steps.iter().all(|s| !matches!(s.expect, Expect::Columns(_))), "{:?}", p.steps);
    // Each table column once, but one `SELECT *` leaves out.
    let mut t = by_values(Duplicates::Choose);
    t.columns.push(tcol("name", ValueKind::Text));
    t.columns[2].as_mut().unwrap().column.invisible = true;
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), |r| {
        let mut o = known(r);
        o.push(o[1].clone());
        o
    });
    let p = plan_with(&t, &b, &ALL, &[(1, 2)], &[(1, Choice::All)]).unwrap();
    assert_eq!(p.steps[1].expect, Expect::Columns(vec!["id".into(), "name".into()]));
}

#[test]
fn the_columns_listed_are_those_expected_by_name_and_number_in_any_order() {
    let want = Expect::Columns(vec!["id".into(), "name".into(), "Name".into()]);
    let are = |got: &[&str]| want.columns_are(&got.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    assert!(are(&["id", "name", "Name"]));
    assert!(are(&["Name", "id", "name"]));
    // Another column, one missing, one in other case, one twice.
    assert!(!are(&["id", "name", "Name", "c"]));
    assert!(!are(&["id", "name"]));
    assert!(!are(&["id", "name", "NAME"]));
    assert!(!are(&["id", "name", "name"]));
    assert!(!are(&[]));
    // None read where none is wanted, and never for a count.
    assert!(Expect::Columns(Vec::new()).columns_are(&[]));
    assert!(!Expect::Rows(0).columns_are(&[]));
    assert_eq!((Expect::Rows(2).count(), Expect::Affected(3).count(), want.count()), (2, 3, 0));
}

#[test]
fn names_that_are_key_words_and_values_that_look_like_the_condition_are_planned() {
    let mut t = keyed();
    t.columns[1].as_mut().unwrap().column.name = "update".into();
    t.columns[2].as_mut().unwrap().column.name = "delete".into();
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("id IS NOT DISTINCT FROM '1'"), orig);
    b.add(1, None, vec![Value::Default, text("from"), Value::Null, Value::Default]);
    let p = plan_with(&t, &b, &ALL, &[], &[]).unwrap();
    assert_eq!(
        &*p.steps[1].sql,
        "UPDATE app.t SET update = 'id IS NOT DISTINCT FROM ''1''' WHERE id IS NOT DISTINCT FROM '1' AND update IS NOT DISTINCT FROM 'n1'"
    );
    assert_eq!(&*p.steps[2].sql, "INSERT INTO app.t (update, delete) VALUES ('from', NULL)");
}

#[test]
fn a_table_name_is_read_back_as_the_server_reads_it() {
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), orig);
    for (schema, name, ok) in [("app", "t", true), ("App", "T", true), ("a.b", "it's \"q\"", true)] {
        let mut t = keyed();
        t.table = TableRef { schema: schema.into(), name: name.into() };
        assert_eq!(plan_with(&t, &b, &ALL, &[], &[]).is_ok(), ok, "{schema}.{name}");
    }
}

#[test]
fn a_row_without_all_its_values_as_read_is_never_found_by_null() {
    for t in [keyed(), by_values(Duplicates::Refuse)] {
        let mut b = EditBatch::new();
        b.set(&[(1, 1)], &text("x"), |_| vec![Some("1".into())]);
        let got = plan_with(&t, &b, &ALL, &[(1, 1)], &[]);
        assert!(matches!(got, Err(PlanError::Internal(_))), "{got:?}");
        let got = count_statements(&t, &b, &ALL, &all_whole, &|_, _, _| None);
        assert!(matches!(got, Ok(ref v) if v.is_empty()) || matches!(got, Err(PlanError::Internal(_))), "{got:?}");
    }
}

/// A small deterministic generator (xorshift), so the sweep needs no dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn every_write_of_any_batch_is_one_statement_with_a_condition_on_the_rows_identity() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let lang = Language::Sql(Dialect::Postgres);
    let values = [text("a"), text("it's"), text(""), Value::Null, Value::Default, text("\\ ; --")];
    let targets = [keyed(), by_values(Duplicates::Refuse), by_values(Duplicates::Choose)];
    let mut writes = 0;
    for round in 0..400 {
        let t = &targets[round % targets.len()];
        let mut b = EditBatch::new();
        for _ in 0..rng.below(6) {
            let row = rng.below(5) as usize;
            match rng.below(4) {
                0 => {
                    b.delete(&[row], known);
                }
                1 => {
                    let cells = (0..4).map(|_| values[rng.below(values.len() as u64) as usize].clone()).collect();
                    b.add(row, None, cells);
                }
                _ => {
                    let col = rng.below(3) as usize;
                    b.set(&[(row, col)], &values[rng.below(values.len() as u64) as usize], |r| {
                        let mut o = known(r);
                        o[1] = (r % 2 == 0).then(|| "it's".to_string());
                        o
                    });
                }
            }
        }
        let matches: Vec<(usize, u64)> = (0..5).map(|r| (r, 1 + rng.below(3))).collect();
        let choices: Vec<(usize, Choice)> =
            (0..5).map(|r| (r, if rng.below(2) == 0 { Choice::One } else { Choice::All })).collect();
        let Ok(p) = plan_with(t, &b, &ALL, &matches, &choices) else { continue };
        // The table's columns are read once when a row matched several, and only then.
        let several = p.steps.iter().any(|s| matches!(s.expect, Expect::Rows(n) if n > 1));
        let reads = p.steps.iter().filter(|s| matches!(s.expect, Expect::Columns(_))).count();
        assert_eq!(reads, usize::from(several), "{:?}", p.steps);
        for s in &p.steps {
            let r = Classifier::classify_once(lang, &s.sql);
            if s.sql.starts_with("UPDATE") || s.sql.starts_with("DELETE") {
                writes += 1;
                assert!(r.writes && r.no_where.is_none(), "{}", s.sql);
                // The condition names the identity: the key, or each value it is found by.
                let id = if matches!(t.identity, Identity::Key { .. }) { "id IS" } else { "name IS" };
                assert!(s.sql.contains(" WHERE ") && s.sql.contains(id), "{}", s.sql);
            }
        }
    }
    assert!(writes > 200, "the sweep wrote enough statements: {writes}");
}

#[test]
fn only_the_planner_asks_a_format_for_an_update_or_a_delete_and_it_names_no_format() {
    use std::path::{Path, PathBuf};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join("edit");
    let mut files = vec![dir.with_extension("rs")];
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("tests.rs") {
                files.push(p);
            }
        }
    }
    let callers: Vec<&PathBuf> = files
        .iter()
        .filter(|p| {
            let s = std::fs::read_to_string(p).unwrap();
            // A call of `update` or `delete` on anything but the format itself (`self`).
            [".update(", ".delete("].iter().any(|call| {
                s.match_indices(call).any(|(i, _)| {
                    let before = &s[..i];
                    let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |j| j + 1);
                    !before[start..].is_empty() && &before[start..] != "self"
                })
            })
        })
        .collect();
    assert_eq!(callers, [&dir.join("plan.rs")]);
    let planner = std::fs::read_to_string(dir.join("plan.rs")).unwrap();
    assert!(!planner.contains("EditFormat"), "the planner is the same for every format");
}

#[test]
fn a_new_row_leaves_no_not_null_column_without_a_default_to_its_default() {
    // `name` NOT NULL without a default; `id` NOT NULL numbered by the table, `score` NOT NULL
    // with a default.
    let mut t = keyed();
    fn col(t: &mut EditTarget, i: usize) -> &mut StructureColumn {
        &mut t.columns[i].as_mut().unwrap().column
    }
    col(&mut t, 1).not_null = true;
    col(&mut t, 0).not_null = true;
    col(&mut t, 0).fill = ColumnFill::IdentityByDefault;
    col(&mut t, 2).not_null = true;
    col(&mut t, 2).default = Some("0".into());
    let mut b = EditBatch::new();
    let given = b.add(0, None, vec![Value::Default, text("a"), Value::Default, Value::Default]);
    let left = b.add(0, None, vec![Value::Default; 4]);
    assert_eq!(no_default(&t, &b), [(left, 1)]);
    assert_eq!(plan_with(&t, &b, &ALL, &[], &[]), Err(PlanError::NoDefault { origin: Origin::New(left), column: 1 }));
    b.set_new(&[(left, 1)], &text("b"));
    assert_eq!(no_default(&t, &b), []);
    let p = plan_with(&t, &b, &ALL, &[], &[]).unwrap();
    assert_eq!(p.steps.iter().map(|s| s.origin).collect::<Vec<_>>(), [Origin::New(given), Origin::New(left)]);
    // Generated, auto-increment and identity columns fill themselves.
    for fill in [ColumnFill::Stored("1".into()), ColumnFill::AutoIncrement, ColumnFill::IdentityAlways] {
        let mut t = t.clone();
        col(&mut t, 1).fill = fill;
        let mut b = EditBatch::new();
        b.add(0, None, vec![Value::Default; 4]);
        assert_eq!(no_default(&t, &b), []);
    }
}

#[test]
fn a_new_row_is_refused_while_the_table_has_a_column_it_must_be_given_that_the_result_does_not_show() {
    let mut t = keyed();
    t.unshown_required = vec!["email".into()];
    let mut b = EditBatch::new();
    b.set(&[(0, 1)], &text("x"), orig);
    // Changes of rows read leave the table's other columns as they are.
    assert_eq!(not_shown(&t, &b), []);
    assert!(plan_with(&t, &b, &ALL, &[], &[]).is_ok());
    let id = b.add(0, None, vec![Value::Default, text("a"), text("1"), Value::Default]);
    assert_eq!(not_shown(&t, &b), [(id, "email".to_string())]);
    let refused = Err(PlanError::NotShown { origin: Origin::New(id), column: "email".into() });
    assert_eq!(plan_with(&t, &b, &ALL, &[], &[]), refused);
}

fn problems_with(
    t: &EditTarget,
    b: &EditBatch,
    f: &Fake,
    matches: &[(usize, u64)],
    choices: &[(usize, Choice)],
) -> Vec<PlanError> {
    let matches: BTreeMap<usize, u64> = matches.iter().copied().collect();
    let choices: BTreeMap<usize, Choice> = choices.iter().copied().collect();
    plan_problems(
        t,
        b,
        f,
        &Facts {
            class: &|_, _, _| None,
            whole: &all_whole,
            matches: &matches,
            choices: &choices,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        },
    )
}

#[test]
fn every_row_s_problem_is_listed_in_the_order_the_plan_meets_them() {
    let mut t = by_values(Duplicates::Choose);
    t.columns[1].as_mut().unwrap().column.not_null = true;
    t.unshown_required = vec!["email".into()];
    let mut b = EditBatch::new();
    b.set(&[(1, 3)], &text("X"), known);
    b.set(&[(2, 1)], &text("x"), known);
    b.set(&[(3, 1)], &text("x"), known);
    b.delete(&[4], known);
    b.set(&[(5, 1)], &text("x"), known);
    b.set(&[(6, 1)], &text("x"), known);
    let id = b.add(0, None, vec![Value::Default, Value::Default, Value::Default, text("X")]);
    let no_one = Fake { one: false, ..ALL };
    let matches = [(2, 0), (3, 3), (4, 1), (5, 2), (6, 2)];
    let got = problems_with(&t, &b, &no_one, &matches, &[(5, Choice::One), (6, Choice::All)]);
    let new = Origin::New(id);
    assert_eq!(
        got,
        [
            PlanError::NoDefault { origin: new, column: 1 },
            PlanError::NotShown { origin: new, column: "email".into() },
            PlanError::Column { origin: Origin::Row(1), column: 3, why: ColumnReason::Computed },
            PlanError::Gone { row: 2 },
            PlanError::Choose { row: 3, matches: 3 },
            PlanError::NoOneOfK { row: 5 },
            PlanError::Column { origin: new, column: 3, why: ColumnReason::Computed },
        ],
        "rows 4 and 6 are fine"
    );
    let err = plan_with(&t, &b, &no_one, &matches, &[(5, Choice::One), (6, Choice::All)]);
    assert_eq!(err, Err(got[0].clone()), "the plan stops at the first");
    // Uncounted rows found by their values.
    assert_eq!(
        problems_with(&by_values(Duplicates::Refuse), &b, &ALL, &[(3, 2)], &[]),
        [
            PlanError::Column { origin: Origin::Row(1), column: 3, why: ColumnReason::Computed },
            PlanError::NotCounted { row: 2 },
            PlanError::Ambiguous { row: 3, matches: 2 },
            PlanError::NotCounted { row: 4 },
            PlanError::NotCounted { row: 5 },
            PlanError::NotCounted { row: 6 },
            PlanError::Column { origin: new, column: 3, why: ColumnReason::Computed },
        ]
    );
}

/// A target, a batch, a format, the rows counted and the choices.
type Case = (EditTarget, EditBatch, Fake, Vec<(usize, u64)>, Vec<(usize, Choice)>);

#[test]
fn a_batch_the_plan_takes_has_no_problem_and_one_it_refuses_has_its_error_first() {
    let mut clean = EditBatch::new();
    clean.set(&[(1, 1)], &text("x"), known);
    clean.delete(&[2], known);
    clean.add(0, None, vec![Value::Default, text("a"), Value::Null, Value::Default]);
    for t in [keyed(), by_values(Duplicates::Refuse), by_values(Duplicates::Choose)] {
        assert!(plan_with(&t, &clean, &ALL, &[(1, 1), (2, 1)], &[]).is_ok());
        assert_eq!(problems_with(&t, &clean, &ALL, &[(1, 1), (2, 1)], &[]), []);
    }
    assert_eq!(problems_with(&keyed(), &EditBatch::new(), &ALL, &[], &[]), []);
    // Each refusal alone: the plan errs exactly when there are problems, with the first.
    let mut cases: Vec<Case> = Vec::new();
    let mut b = EditBatch::new();
    b.set(&[(3, 1)], &text("x"), known);
    for (m, c) in
        [(vec![], vec![]), (vec![(3, 0)], vec![]), (vec![(3, 2)], vec![]), (vec![(3, 2)], vec![(3, Choice::One)])]
    {
        cases.push((by_values(Duplicates::Choose), b.clone(), Fake { one: false, ..ALL }, m.clone(), c.clone()));
        cases.push((by_values(Duplicates::Refuse), b.clone(), ALL, m, c));
    }
    let mut computed = EditBatch::new();
    computed.set(&[(1, 3)], &text("X"), known);
    cases.push((keyed(), computed, ALL, vec![], vec![]));
    for (t, b, f, m, c) in &cases {
        let plan = plan_with(t, b, f, m, c);
        let problems = problems_with(t, b, f, m, c);
        assert_eq!(plan.is_err(), !problems.is_empty(), "{plan:?} {problems:?}");
        if let Err(e) = plan {
            assert_eq!(problems.first(), Some(&e));
        }
    }
    // A key value not shown whole: that row's problem, the other row is fine.
    let mut cut = EditBatch::new();
    cut.set(&[(5, 1)], &text("x"), known);
    cut.set(&[(6, 1)], &text("x"), known);
    let whole = |row: usize, col: usize| !(row == 5 && col == 0);
    let none = BTreeMap::new();
    let facts = Facts {
        class: &|_, _, _| None,
        whole: &whole,
        matches: &none,
        choices: &BTreeMap::new(),
        invalid: &BTreeSet::new(),
        text_in: None,
        invalid_for: cut.revision(),
        zone: None,
    };
    let not_whole = PlanError::NotWhole { row: 5, column: 0 };
    assert_eq!(plan(&keyed(), &cut, &ALL, &facts).err(), Some(not_whole.clone()));
    assert_eq!(plan_problems(&keyed(), &cut, &ALL, &facts), [not_whole]);
}

#[test]
fn a_cell_known_invalid_stops_the_plan_before_any_statement() {
    let mut b = EditBatch::new();
    b.set(&[(4, 1)], &text("ok"), orig);
    b.set(&[(5, 0)], &text("abc"), orig);
    let n = b.add(usize::MAX, None, vec![Value::Default, text("x"), text("not a number"), Value::Default]);
    let none = BTreeMap::new();
    let with = |invalid: &BTreeSet<(Origin, usize)>| {
        let facts = Facts {
            class: &|_, _, _| None,
            whole: &all_whole,
            matches: &none,
            choices: &none_chosen(),
            invalid,
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        (plan(&keyed(), &b, &ALL, &facts), plan_problems(&keyed(), &b, &ALL, &facts))
    };
    let (p, problems) = with(&BTreeSet::new());
    assert!(p.is_ok() && problems.is_empty());
    let invalid = BTreeSet::from([(Origin::New(n), 2), (Origin::Row(5), 0)]);
    let (p, problems) = with(&invalid);
    let row = PlanError::Invalid { origin: Origin::Row(5), column: 0 };
    let new = PlanError::Invalid { origin: Origin::New(n), column: 2 };
    assert_eq!(p, Err(row.clone()), "no steps");
    assert_eq!(problems, [row, new], "every invalid cell");
    // A cell no longer set (or of a row to be deleted, of a new row gone, or of a new row left
    // to its default) is not the plan's.
    let stale =
        BTreeSet::from([(Origin::Row(9), 1), (Origin::Row(4), 0), (Origin::New(n + 1), 0), (Origin::New(n), 0)]);
    assert!(with(&stale).0.is_ok());
}

#[test]
fn invalid_cells_found_for_another_revision_stop_the_plan() {
    let mut b = EditBatch::new();
    b.set(&[(4, 1)], &text("ok"), orig);
    let found_for = b.revision();
    // A cell set since: whether it is invalid is not known.
    b.set(&[(5, 1)], &text("not checked"), orig);
    let none = BTreeMap::new();
    let invalid = BTreeSet::new();
    let facts = Facts {
        class: &|_, _, _| None,
        whole: &all_whole,
        matches: &none,
        choices: &none_chosen(),
        invalid: &invalid,
        text_in: None,
        invalid_for: found_for,
        zone: None,
    };
    let p = plan(&keyed(), &b, &ALL, &facts);
    assert!(matches!(p, Err(PlanError::Internal(_))), "{p:?}");
    let problems = plan_problems(&keyed(), &b, &ALL, &facts);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(Some(&p.unwrap_err()), problems.first());
    let facts = Facts { text_in: None, invalid_for: b.revision(), ..facts };
    assert!(plan(&keyed(), &b, &ALL, &facts).is_ok());
}

fn none_chosen() -> BTreeMap<usize, Choice> {
    BTreeMap::new()
}

/// Whatever the batch and the invalid cells, a plan made while any cell it sets is invalid has no
/// statement: it is refused.
#[test]
fn no_plan_sends_an_invalid_value() {
    let none = BTreeMap::new();
    let mut seed = 11u64;
    let mut pick = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    for _ in 0..300 {
        let mut b = EditBatch::new();
        // Each value names its cell, so a statement that sends it shows.
        for _ in 0..pick(4) {
            let (r, c) = (pick(6) as usize, 1 + pick(2) as usize);
            b.set(&[(r, c)], &text(&format!("r{r}c{c}z")), orig);
        }
        // New rows are numbered from 0.
        for id in 0..pick(3) {
            let score = if pick(2) == 0 { Value::Default } else { text(&format!("d{id}c2z")) };
            let n = b.add(usize::MAX, None, vec![Value::Default, text(&format!("d{id}c1z")), score, Value::Default]);
            assert_eq!(n, id);
        }
        if pick(3) == 0 {
            b.delete(&[pick(6) as usize], orig);
        }
        let invalid: BTreeSet<(Origin, usize)> = (0..pick(4))
            .map(|_| {
                let o = if pick(2) == 0 { Origin::Row(pick(6) as usize) } else { Origin::New(pick(3)) };
                (o, pick(4) as usize)
            })
            .collect();
        let touched = invalid.iter().any(|&(o, c)| match o {
            Origin::Row(r) => b.value(r, c).is_some(),
            Origin::New(id) => {
                b.drafts().iter().any(|d| d.id == id && d.cells.get(c).is_some_and(|v| *v != Value::Default))
            }
        });
        let facts = Facts {
            class: &|_, _, _| None,
            whole: &all_whole,
            matches: &none,
            choices: &none_chosen(),
            invalid: &invalid,
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        let p = plan(&keyed(), &b, &ALL, &facts);
        if touched {
            assert!(matches!(p, Err(PlanError::Invalid { .. })), "{p:?}");
        } else {
            assert!(!matches!(p, Err(PlanError::Invalid { .. })), "{p:?}");
        }
        // On what is made, not how it is decided: no statement sends an invalid cell's value.
        if let Ok(p) = &p {
            for &(o, c) in &invalid {
                let value = match o {
                    Origin::Row(r) => format!("r{r}c{c}z"),
                    Origin::New(id) => format!("d{id}c{c}z"),
                };
                assert!(p.steps.iter().all(|s| !s.sql.contains(&value)), "{value} sent: {p:?}");
            }
        }
    }
}

/// A change a rule may make elsewhere is no step of any plan, however it came into the batch.
#[test]
fn a_change_that_a_rule_may_make_elsewhere_is_not_planned() {
    use TriggerEvent::{Delete, Insert, Update};
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("new"), orig);
    b.delete(&[2], orig);
    let id = b.add(usize::MAX, None, vec![Value::Default, text("x"), Value::Default, Value::Default]);
    let origin = |e| match e {
        Update => Origin::Row(1),
        Delete => Origin::Row(2),
        Insert | TriggerEvent::Truncate => Origin::New(id),
    };
    for event in [Insert, Update, Delete] {
        for instead in [true, false] {
            let mut t = keyed();
            t.rules = vec![Rule { name: "r".into(), event, instead, enabled: true }];
            let refused = PlanError::Rule { origin: origin(event), name: "r".into() };
            let got = plan_with(&t, &b, &ALL, &[], &[]);
            if instead || event == Insert {
                assert_eq!(got, Err(refused), "{event:?} {instead}");
            } else {
                assert!(got.is_ok(), "{event:?}: {got:?}");
            }
        }
    }
}

/// What replaced a search for a condition says what the search said.
#[test]
fn what_follows_a_head_is_what_a_search_finds() {
    let parts = [" FROM t WHERE ", " FROM t", " WHERE ", "a = 1", " ", "'x FROM t WHERE a = 1'", "é", ""];
    let mut n = 7usize;
    let mut pick = || {
        n = n.wrapping_mul(1103515245).wrapping_add(12345) & 0x7fff_ffff;
        parts[n >> 8 & 7]
    };
    for _ in 0..20_000 {
        let sql: String = (0..6).map(|_| pick()).collect();
        let rest: String = (0..2).map(|_| pick()).collect();
        let head = " FROM t WHERE ";
        assert_eq!(follows(&sql, head, &rest), sql.contains(&format!("{head}{rest}")), "{sql:?} {rest:?}");
    }
}

/// The session's time zone is read first where a value shown in it finds a row, is compared, set or added; not for
/// anything else, nor where the format has no such values.
#[test]
fn the_time_zone_is_read_first_where_a_moment_takes_part() {
    let mut keyed_by = keyed();
    keyed_by.columns[0].as_mut().unwrap().kind = ValueKind::TimestampTz;
    let mut other = keyed();
    other.columns[1].as_mut().unwrap().kind = ValueKind::TimestampTz;
    // Computed at each read, perhaps from a moment that the result does not show; not one that is stored.
    let [mut computed, mut stored] = [keyed(), keyed()];
    computed.columns[1].as_mut().unwrap().column.fill = ColumnFill::Virtual("ts".into());
    stored.columns[1].as_mut().unwrap().column.fill = ColumnFill::Stored("ts".into());
    let edit = |c: usize| {
        let mut b = EditBatch::new();
        b.set(&[(4, c)], &text("2"), orig);
        b
    };
    let delete = || {
        let mut b = EditBatch::new();
        b.delete(&[4], orig);
        b
    };
    let add = |name: Value| {
        let mut b = EditBatch::new();
        b.add(0, None, vec![Value::Default, name, Value::Null, Value::Default]);
        b
    };
    let cases = [
        (&keyed_by, edit(1), true),
        (&keyed_by, delete(), true),
        (&other, edit(1), true),
        (&other, edit(2), false),
        (&other, delete(), true),
        (&computed, delete(), true),
        (&computed, edit(2), false),
        (&stored, delete(), false),
        (&other, add(text("a")), true),
        (&other, add(Value::Null), false),
    ];
    for (i, (t, b, asked)) in cases.iter().enumerate() {
        for (f, has) in [(&crate::edit::sql::MariaDb as &dyn EditSql, true), (&ALL, false)] {
            let facts = Facts {
                class: &|_, _, _| None,
                whole: &all_whole,
                matches: &BTreeMap::new(),
                choices: &BTreeMap::new(),
                invalid: &BTreeSet::new(),
                text_in: None,
                invalid_for: b.revision(),
                zone: Some("+09:00"),
            };
            let p = plan(t, b, f, &facts).unwrap();
            let first = p.steps[0].expect == Expect::Zone("+09:00".into());
            assert_eq!(first, *asked && has, "{i}: {:?}", p.steps);
            assert_eq!(p.steps.iter().filter(|s| matches!(s.expect, Expect::Zone(_))).count(), usize::from(first));
        }
    }
}

/// Every value a change overwrites or deletes is in a condition of its check, or named with the reason: no
/// type, one that nobody thought of among them, is left out without a word.
#[test]
fn each_value_is_compared_or_named() {
    use Inexact::*;
    let kinds = [Approximate, Document, Geometry, InPart, Unknown, Opaque, Anew, Masked].map(Exactness::Inexact);
    for exact in kinds.into_iter().chain([Exactness::Exact]) {
        for (value, whole) in [(Some("1.5"), true), (Some("1.5"), false), (None, true)] {
            for delete in [false, true] {
                let mut t = keyed();
                t.columns[2].as_mut().unwrap().exact = exact;
                let read = |r| {
                    let mut o = orig(r);
                    o[2] = value.map(Into::into);
                    o
                };
                let mut b = EditBatch::new();
                if delete {
                    b.delete(&[4], read)
                } else {
                    b.set(&[(4, 2)], &text("2"), read)
                };
                let none = BTreeMap::new();
                let facts = Facts {
                    class: &|_, _, _| None,
                    whole: &|_, _| whole,
                    matches: &none,
                    choices: &BTreeMap::new(),
                    invalid: &BTreeSet::new(),
                    text_in: None,
                    invalid_for: b.revision(),
                    zone: None,
                };
                // `Opaque` is never set.
                let Ok(p) = plan(&t, &b, &ALL, &facts) else {
                    assert!(exact == Exactness::Inexact(Opaque) && !delete || !whole, "{exact:?} {value:?}");
                    continue;
                };
                let compared = p.steps[0].sql.contains("score IS ");
                let named: Vec<Unchecked> = p.unchecked.iter().filter(|(c, _)| *c == 2).map(|(_, why)| *why).collect();
                let want = match exact {
                    Exactness::Inexact(Anew) => vec![Unchecked::Anew],
                    Exactness::Inexact(Masked) => vec![Unchecked::Masked],
                    _ if value.is_none() => vec![],
                    _ if !whole => vec![Unchecked::NotWhole],
                    Exactness::Exact => vec![],
                    Exactness::Inexact(_) => vec![Unchecked::Kind],
                };
                assert_eq!((named, compared), (want.clone(), want.is_empty()), "{exact:?} {value:?} {whole} {delete}");
            }
        }
    }
}

/// Row 4 of `t` changed in column `set` (`None`: deleted), its columns read as `read` and judged whole by
/// `whole`; one row of the table matches it.
fn plan_of_one(
    t: &EditTarget,
    set: Option<usize>,
    read: &dyn Fn(usize) -> Vec<Cell>,
    whole: &dyn Fn(usize, usize) -> bool,
) -> Result<Plan, PlanError> {
    let mut b = EditBatch::new();
    match set {
        Some(c) => b.set(&[(4, c)], &text("2"), read),
        None => b.delete(&[4], read),
    };
    let facts = Facts {
        class: &|_, _, _| None,
        whole,
        matches: &BTreeMap::from([(4, 1)]),
        choices: &BTreeMap::new(),
        invalid: &BTreeSet::new(),
        text_in: None,
        invalid_for: b.revision(),
        zone: None,
    };
    plan(t, &b, &ALL, &facts)
}

/// Without a key that finds it, a row is only what its values say. An edit checks every one of them as a delete
/// does, not those alone that it changes, and one that cannot be compared leaves a doubt which row it is: then
/// nothing is applied.
#[test]
fn a_row_found_by_its_values_is_changed_only_when_every_value_is_compared() {
    use Inexact::*;
    for exact in [Approximate, Document, Geometry, InPart, Unknown, Opaque, Anew, Masked].map(Exactness::Inexact) {
        for (value, whole) in [(Some("1.5"), true), (Some("1.5"), false), (None, true)] {
            // An edit of another column, and a delete.
            for set in [Some(1), None] {
                let mut t = by_values(Duplicates::Refuse);
                t.columns[2].as_mut().unwrap().exact = exact;
                let read = |r| {
                    let mut o = orig(r);
                    o[2] = value.map(Into::into);
                    o
                };
                let got = plan_of_one(&t, set, &read, &|_, c| whole || c != 2);
                let what = format!("{exact:?} {value:?} {whole} {set:?}");
                let doubt = |why| Err(PlanError::Doubt { row: 4, column: 2, why });
                match exact {
                    // Its value follows from the row's others: no doubt, but it is said.
                    Exactness::Inexact(Anew) => {
                        assert_eq!(got.unwrap().unchecked, BTreeSet::from([(2, Unchecked::Anew)]), "{what}");
                    }
                    Exactness::Inexact(Masked) => assert_eq!(got, doubt(Unchecked::Masked), "{what}"),
                    _ if value.is_none() => {
                        let p = got.unwrap();
                        assert!(p.steps[0].sql.contains("score IS NULL"), "{what}: {}", p.steps[0].sql);
                        assert!(p.unchecked.is_empty(), "{what}");
                    }
                    _ if !whole => assert_eq!(got, doubt(Unchecked::NotWhole), "{what}"),
                    _ => assert_eq!(got, doubt(Unchecked::Kind), "{what}"),
                }
            }
        }
    }
}

/// A primary key may hold NULL (SQLite's), in any number of rows: it does not find a row that has one, which is
/// then only what its values say.
#[test]
fn a_row_whose_key_is_null_is_found_by_its_values() {
    let no_key = |r| {
        let mut o = orig(r);
        o[0] = None;
        o
    };
    let none_inexact = |r| {
        let mut o = no_key(r);
        o[2] = None;
        o
    };
    for set in [Some(1), Some(2), None] {
        let got = plan_of_one(&keyed(), set, &no_key, &all_whole);
        assert_eq!(got, Err(PlanError::Doubt { row: 4, column: 2, why: Unchecked::Kind }), "{set:?}");
        let p = plan_of_one(&keyed(), set, &none_inexact, &all_whole).unwrap();
        let w = "id IS NULL AND name IS NOT DISTINCT FROM 'n4'";
        assert_eq!(p.steps[0].expect, Expect::Rows(1), "{set:?}");
        assert!(p.steps[0].sql.contains(&format!("{w} AND score IS NULL")), "{set:?}: {}", p.steps[0].sql);
        assert!(p.steps[1].sql.ends_with(&format!("WHERE {w}")), "{set:?}: {}", p.steps[1].sql);
        // With a key only what is changed is checked.
        let p = plan_of_one(&keyed(), Some(1), &orig, &all_whole).unwrap();
        assert!(p.unchecked.is_empty() && !p.steps[0].sql.contains("score"), "{}", p.steps[0].sql);
    }
}

/// A format that reads values again compares what is shown of one that was not read whole, and says that it is less
/// than the value. Without a key that is a doubt which row it is; not for a number that the server rounds, as a row
/// that differs in the digits left out is shown the same.
#[test]
fn a_value_read_again_in_part_is_named() {
    let again = crate::edit::sql::MariaDb;
    let kinds = [
        (Exactness::Inexact(Inexact::Approximate), Unchecked::Rounded),
        (Exactness::Inexact(Inexact::Unknown), Unchecked::AsShown),
        (Exactness::Inexact(Inexact::InPart), Unchecked::AsShown),
    ];
    for (exact, why) in kinds {
        for whole in [true, false] {
            for (mut t, key) in [(keyed(), true), (by_values(Duplicates::Refuse), false)] {
                t.columns[2].as_mut().unwrap().exact = exact;
                let mut b = EditBatch::new();
                b.delete(&[4], orig);
                let facts = Facts {
                    class: &|_, _, _| None,
                    whole: &|_, c| whole || c != 2,
                    matches: &BTreeMap::from([(4, 1)]),
                    choices: &BTreeMap::new(),
                    invalid: &BTreeSet::new(),
                    text_in: None,
                    invalid_for: b.revision(),
                    zone: None,
                };
                let got = plan(&t, &b, &again, &facts);
                // Of a type that is never shown whole that holds for each value.
                let whole = whole && exact != Exactness::Inexact(Inexact::InPart);
                if !whole && !key && why == Unchecked::AsShown {
                    assert_eq!(got, Err(PlanError::Doubt { row: 4, column: 2, why }));
                    continue;
                }
                let p = got.unwrap();
                let Expect::Same(same) = &p.steps[0].expect else { panic!("{:?}", p.steps) };
                assert_eq!(same.columns, ["score"]);
                let want = if whole { BTreeSet::new() } else { BTreeSet::from([(2, why)]) };
                assert_eq!(p.unchecked, want, "{exact:?} {whole} {key}");
            }
        }
    }
}

/// Rows that no key finds and that look the same are changed only as many as there are: else two changes would go to
/// one row. Rows that a key finds, and those that differ in anything, have one each.
#[test]
fn no_more_rows_are_changed_than_look_the_same() {
    let twin = |_: usize| vec![Some("1".into()), Some("n".into()), None, None];
    let mut b = EditBatch::new();
    b.set(&[(1, 1)], &text("x"), twin);
    b.set(&[(2, 2)], &text("2"), twin);
    b.delete(&[3], twin);
    let t = by_values(Duplicates::Choose);
    let one = |n: u64| (1..=3).map(|r| (r, n)).collect::<Vec<(usize, u64)>>();
    let choices = [(1, Choice::One), (2, Choice::One), (3, Choice::One)];
    assert_eq!(plan_with(&t, &b, &ALL, &one(1), &[]), Err(PlanError::Gone { row: 2 }));
    assert_eq!(plan_with(&t, &b, &ALL, &one(2), &choices), Err(PlanError::Gone { row: 3 }));
    assert!(plan_with(&t, &b, &ALL, &one(3), &choices).is_ok());
    assert_eq!(problems_with(&t, &b, &ALL, &one(1), &[]), [PlanError::Gone { row: 2 }, PlanError::Gone { row: 3 }]);
    // A key that is NULL finds no row, and one of each only is expected.
    let null = |_: usize| vec![None, Some("n".into()), None, None];
    let mut n = EditBatch::new();
    n.set(&[(1, 1), (2, 1)], &text("x"), null);
    assert_eq!(plan_with(&keyed(), &n, &ALL, &[], &[]), Err(PlanError::Ambiguous { row: 2, matches: 2 }));
    // The same rows with a value that differs.
    let mut d = EditBatch::new();
    d.set(&[(1, 1), (2, 1)], &text("x"), |r| vec![Some("1".into()), Some(format!("n{r}")), None, None]);
    assert!(plan_with(&t, &d, &ALL, &[(1, 1), (2, 1)], &[]).is_ok());
}

/// One or all of the rows the same in every column is a choice only while the writes themselves have every value. Of
/// two rows with a text too long for them, each changed as one of both, the second write could take the row that the
/// first one changed; and the count does not tell rows apart that differ in that text alone.
#[test]
fn rows_with_a_value_that_no_write_has_are_no_choice() {
    let f = &crate::edit::sql::Postgres;
    let t = by_values(Duplicates::Choose);
    for (length, offered) in [(10, true), (150_000, true), (300_000, false), (5_000_000, false)] {
        let twin = |_: usize| vec![Some("1".into()), Some("m".repeat(length)), None, None];
        let mut b = EditBatch::new();
        b.set(&[(1, 1)], &text("x"), twin);
        b.set(&[(2, 0)], &text("7"), twin);
        let matches = |n| BTreeMap::from([(1, n), (2, n)]);
        let with = |n: u64, choices: &[(usize, Choice)]| {
            let (matches, choices) = (matches(n), choices.iter().copied().collect());
            let facts = Facts {
                class: &|_, _, _| None,
                whole: &all_whole,
                matches: &matches,
                choices: &choices,
                invalid: &BTreeSet::new(),
                text_in: None,
                invalid_for: b.revision(),
                zone: None,
            };
            let problems = plan_problems(&t, &b, f, &facts);
            let got = plan(&t, &b, f, &facts);
            assert_eq!(got.as_ref().err(), problems.first(), "{length}");
            got
        };
        let several = |ask| Err(if offered { ask } else { PlanError::Ambiguous { row: 1, matches: 2 } });
        assert_eq!(with(2, &[]), several(PlanError::Choose { row: 1, matches: 2 }), "{length}");
        for choice in [Choice::One, Choice::All] {
            let got = with(2, &[(1, choice), (2, choice)]);
            match offered {
                true => assert!(got.is_ok(), "{length} {choice:?}: {got:?}"),
                false => assert_eq!(got, Err(PlanError::Ambiguous { row: 1, matches: 2 }), "{length} {choice:?}"),
            }
        }
        // One row alone is found, and only one of its changes goes to it.
        assert_eq!(with(1, &[]), Err(PlanError::Gone { row: 2 }), "{length}");
    }
}

/// A row that only its values find is counted also when one of them is too long to be compared whole.
#[test]
fn a_row_with_a_long_value_and_no_key_is_counted() {
    let t = by_values(Duplicates::Refuse);
    for length in [50_000, 300_000] {
        let mut o = known(1);
        o[1] = Some("it's ".repeat(length / 5));
        let mut b = EditBatch::new();
        b.set(&[(1, 0)], &text("9"), |_| o.clone());
        let class = |_: usize, c: usize, _: &str| Some(if c == 0 { StorageClass::Integer } else { StorageClass::Text });
        let counts = count_statements(&t, &b, &super::super::Sqlite, &all_whole, &class).unwrap();
        assert_eq!(counts.len(), 1);
        // What is compared in pieces is left to the checks of the Apply.
        assert_eq!(counts[0].1.len() > length, length == 50_000, "{length}");
    }
}

/// A new value may be long, in a column of any kind and on every engine: its statement is checked as any other. Only
/// one over the cap is refused, for that reason.
#[test]
fn a_long_new_value_is_written_on_every_engine() {
    use crate::driver::{EditFormat as F, MySqlEdit};
    let formats = [F::Postgres, F::MySql(MySqlEdit { nowait: true }), F::MariaDb, F::Sqlite, F::Mssql];
    let long = "it's \\ long\n é; -- SELECT /* ".repeat(40_000);
    assert!(long.len() > crate::sql::risk::MAX_BYTES);
    for format in formats {
        let f = super::super::format(format);
        let mut b = EditBatch::new();
        b.set(&[(1, 1)], &text(&long), |r| vec![Some(r.to_string()), Some("a".into()), None, None]);
        let id = b.add(0, None, vec![text("9"), text(&long), Value::Default, Value::Default]);
        let (none, no) = (BTreeMap::new(), BTreeMap::new());
        let facts = Facts {
            class: &|_, c, _| Some(if c == 0 { StorageClass::Integer } else { StorageClass::Text }),
            whole: &all_whole,
            matches: &none,
            choices: &no,
            invalid: &BTreeSet::new(),
            text_in: None,
            invalid_for: b.revision(),
            zone: None,
        };
        let p = plan(&keyed(), &b, &*f, &facts).unwrap_or_else(|e| panic!("{format:?}: {}", &format!("{e:?}")[..200]));
        let writes =
            |verb: &str| p.steps.iter().filter(|s| s.sql.starts_with(verb) && s.sql.len() > long.len()).count();
        assert_eq!((writes("UPDATE "), writes("INSERT ")), (1, 1), "{format:?}");
        let refused = plan_within(&keyed(), &b, &*f, &facts, long.len());
        assert!(matches!(refused, Err(PlanError::TooLong { origin: Origin::Row(1), bytes }) if bytes > long.len()));
        b.undo();
        b.undo();
        b.add(0, None, vec![text("9"), text(&long), Value::Default, Value::Default]);
        let facts = Facts { invalid_for: b.revision(), ..facts };
        let refused = plan_within(&keyed(), &b, &*f, &facts, long.len());
        assert!(matches!(refused, Err(PlanError::TooLong { origin: Origin::New(_), .. })), "{format:?}, {id}");
    }
}
