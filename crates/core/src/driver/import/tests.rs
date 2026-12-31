use super::*;
use crate::driver::structure::{ColumnFill, Index, RelationKind, Rule, StructureColumn, TriggerEvent};
use crate::driver::{DbCommand, DbEvent, ValueKind};
use crate::edit::TableRef;
use crate::import::{Checker, Mapping, Row, Statements};

pub(super) fn structure(fill: ColumnFill) -> TableStructure {
    let column = |name: &str, fill| StructureColumn {
        name: name.into(),
        type_name: "integer".into(),
        not_null: false,
        default: None,
        fill,
        enum_labels: Vec::new(),
        collation: None,
        invisible: false,
        base_type: None,
        money: None,
        unpadded: false,
        inherited_default: None,
        reads: Default::default(),
    };
    let mut s = TableStructure::new(RelationKind::Table);
    s.columns = vec![column("id", fill), column("v", ColumnFill::Default)];
    s
}

pub(super) fn plan(fill: ColumnFill) -> ImportPlan {
    let sql = format(EditFormat::Sqlite);
    let columns: Vec<_> =
        ["id", "v"].map(|n| ColumnMeta::new(n.into(), "integer".into(), ValueKind::Integer, None)).into();
    let table = TableRef { schema: "main".into(), name: "t".into() };
    let target = Target::new(table, &structure(fill), &columns, &*sql).unwrap();
    ImportPlan {
        target: Arc::new(target),
        filled: vec![0, 1],
        place: ImportPlace {
            format: EditFormat::Sqlite,
            dialect: Dialect::Sqlite,
            database: "shop".into(),
            most_bytes: Some(1_000),
            user: Some("app".into()),
            time_zone: Some("UTC".into()),
            zero_dates: Default::default(),
        },
        beside: Beside { which: Some("1".into()), ..Beside::default() },
        key: None,
    }
}

/// One statement of `n` rows.
pub(super) fn statement(p: &ImportPlan, n: u64) -> Statement {
    statement_of(p, &(1..=n).collect::<Vec<_>>())
}

/// One statement of the rows `numbers` of the file, each on the line of its number.
pub(super) fn statement_of(p: &ImportPlan, numbers: &[u64]) -> Statement {
    let sql = format(p.place.format);
    let mut checker = Checker::new(p.place.dialect, &*sql, &p.target, &Mapping::by_place(2, &p.target), None).unwrap();
    let mut all = Statements::new(&checker, &p.target);
    for &i in numbers {
        let row = Row { number: i, line: i, values: vec![Some(i.to_string()), None] };
        assert!(all.push(checker.line(&row).unwrap()).is_none());
    }
    all.end().unwrap()
}

#[test]
fn a_plan_holds_for_its_table_and_a_session_like_the_one_of_the_check_only() {
    let p = plan(ColumnFill::Default);
    let same = structure(ColumnFill::Default);
    assert_eq!(p.still(&same, &p.beside), Ok(()));
    assert_eq!(p.still(&structure(ColumnFill::AutoIncrement), &p.beside), Err(ImportError::TableChanged));
    let trigger = PartitionTrigger {
        partition: "p".into(),
        name: "g".into(),
        own: true,
        enabled: true,
        definition: String::new(),
    };
    for other in [
        Beside { replica_only: vec!["g".into()], ..p.beside.clone() },
        Beside { calls: vec![("f()".into(), "1".into())], ..p.beside.clone() },
        Beside::default(),
        Beside { which: Some("2".into()), ..Beside::default() },
        Beside { partitions: vec![trigger], ..p.beside.clone() },
    ] {
        assert_eq!(p.still(&same, &other), Err(ImportError::TableChanged), "{other:?}");
    }
    // A rule is no less one for having been there at the check.
    let rule = |event| Rule { name: "r".into(), event, instead: false, enabled: false };
    let ruled = |event| TableStructure { rules: Some(vec![rule(event)]), ..same.clone() };
    assert_eq!(p.still(&ruled(TriggerEvent::Insert), &p.beside), Err(ImportError::TableChanged));
    assert_eq!(p.still(&ruled(TriggerEvent::Update), &p.beside), Ok(()));
    assert_eq!(p.same_place(&p.place), Ok(()));
    let now = |change: fn(&mut ImportPlace)| {
        let mut now = p.place.clone();
        change(&mut now);
        p.same_place(&now)
    };
    assert_eq!(now(|n| n.database = "test".into()), Err(ImportError::Database { got: "test".into() }));
    let others: [fn(&mut ImportPlace); 6] = [
        |n| n.format = EditFormat::Mssql,
        |n| n.dialect = Dialect::Mssql,
        |n| n.user = Some("other".into()),
        |n| n.time_zone = Some("Asia/Seoul".into()),
        |n| n.most_bytes = Some(999),
        |n| n.most_bytes = None,
    ];
    for other in others {
        assert_eq!(now(other), Err(ImportError::SessionChanged));
    }
}

#[test]
fn a_plan_numbers_only_when_the_file_fills_the_numbered_column() {
    let mut p = plan(ColumnFill::AutoIncrement);
    assert!(p.numbers());
    p.filled = vec![1];
    assert!(!p.numbers());
}

/// The rows of a statement count once the server counted every one of them; a failure names the
/// rows of the statement it was at.
#[test]
fn rows_count_once_the_server_counted_them() {
    let s = statement(&plan(ColumnFill::Default), 3);
    let mut c = ImportCount::default();
    c.sending(s).unwrap();
    let short = ImportError::Rows { sent: 3, answered: 2 };
    assert_eq!(c.answered(2, &[]), Err(short.clone()));
    assert_eq!(c.rows(), 0);
    let failure = c.failed(short.clone(), Left::Nothing);
    assert_eq!(
        failure,
        ImportFailure {
            why: short,
            at: Some((1, 3)),
            row: None,
            taken_alone: false,
            key: false,
            left: Left::Nothing,
            lost: false
        }
    );
    c.answered(3, &[]).unwrap();
    assert_eq!((c.rows(), c.end(3), c.end(4)), (3, Ok(()), Err(ImportError::Source)));
    assert_eq!(c.failed(ImportError::Source, Left::Nothing).at, None);
}

/// The session gets what was sent in order, waits for more, and stops when told to or when the
/// sender is gone.
#[tokio::test]
async fn statements_reach_the_session_until_it_stops_or_the_sender_is_gone() {
    let (tx, rows) = import_channel(ImportGate::default());
    tx.send(ImportBatch::End { rows: 1 }).await.unwrap();
    assert!(matches!(rows.next(|| false).await, Some(ImportBatch::End { rows: 1 })));
    assert!(tokio::time::timeout(LOOK * 3, rows.next(|| false)).await.is_err(), "it waits for more");
    tx.send(ImportBatch::End { rows: 2 }).await.unwrap();
    assert!(rows.next(|| true).await.is_none(), "stopped");
    assert!(rows.next_blocking(|| true).is_none(), "stopped");
    assert!(matches!(rows.next_blocking(|| false), Some(ImportBatch::End { rows: 2 })));
    drop(tx);
    assert!(rows.next(|| false).await.is_none() && rows.next_blocking(|| false).is_none());
}

/// Cancelled before it starts, an import is answered, and says that nothing is left of it.
#[test]
fn an_import_that_never_ran_left_nothing() {
    let (_tx, rows) = import_channel(ImportGate::default());
    let cmd = DbCommand::Import { id: 4, plan: Box::new(plan(ColumnFill::Default)), rows };
    assert!(cmd.starts_run());
    let Some(DbEvent::Imported { id: 4, result: Err(f) }) = cmd.cancelled() else { panic!("no answer") };
    assert_eq!(*f, ImportFailure::before(DbError::Cancelled.into()));
}

#[test]
fn a_stop_and_the_commit_exclude_each_other() {
    let gate = ImportGate::default();
    let (_tx, rows) = import_channel(gate.clone());
    assert!(gate.stop() && gate.stopped() && !gate.committing());
    assert!(gate.stop(), "asked twice");
    assert_eq!(rows.commit(), Err(DbError::Cancelled.into()));
    let gate = ImportGate::default();
    let (_tx, rows) = import_channel(gate.clone());
    assert_eq!(rows.commit(), Ok(()));
    assert!(!gate.stop() && gate.committing() && !gate.stopped());
}

/// Rows between those of a statement may have been left out: what is said of a row is its number in the file.
#[test]
fn a_row_keeps_its_number_when_rows_before_it_are_left_out() {
    let p = plan(ColumnFill::Default);
    let whole = statement_of(&p, &[2, 5, 9]);
    assert_eq!((whole.first, whole.last, whole.rows, whole.starts), (2, 9, 3, true));
    let mut c = ImportCount::default();
    c.still(&p, &structure(ColumnFill::Default), &p.beside).unwrap();
    c.sending(whole).unwrap();
    // The first statement has no rows before it, whatever number its first row has.
    c.refused(Some("key".into()), Some(false));
    let failure = c.failed(ImportError::TransactionGone, Left::Nothing);
    assert_eq!((failure.at, failure.row), (Some((2, 9)), None));
    let mut search = c.search().expect("a search");
    // Rows 2 and 5 are taken, 9 is not.
    while let Some(sql) = search.next() {
        let refused = sql.contains("(9,");
        search.answer(if refused { Tried::Refused("key".into()) } else { Tried::Taken });
    }
    assert_eq!(search.found(), Some((9, 9)));
    c.sending(statement_of(&p, &[7])).unwrap();
    let failure = c.failed(ImportError::TransactionGone, Left::Nothing);
    assert_eq!((failure.at, failure.row), (Some((7, 7)), Some((7, 7))));
}

/// A plan that leaves out the rows whose `id` is there, and the table's structure with that key.
fn by_id() -> (ImportPlan, TableStructure) {
    let mut s = structure(ColumnFill::Default);
    s.indexes = vec![Index {
        name: "k".into(),
        columns: vec!["id".into()],
        options: vec![String::new()],
        include: Vec::new(),
        key_columns: vec![Some("id".into())],
        include_columns: Vec::new(),
        unique: true,
        method: String::new(),
        predicate: None,
        primary: false,
        constraint: false,
        valid: true,
        definition: String::new(),
    }];
    let mut p = plan(ColumnFill::Default);
    let keys = p.target.keys_to_ask(&s, &p.beside, &p.filled, &*format(EditFormat::Sqlite));
    assert_eq!(keys[0].columns, Ok(vec![0]));
    p.key = keys.into_iter().next();
    (p, s)
}

fn asked(p: &ImportPlan, numbers: &[u64]) -> KeyRows {
    let rows: Vec<_> = numbers.iter().map(|&n| KeyRow { row: n, line: n + 1, key: vec![n.to_string()] }).collect();
    p.ask(&rows).unwrap()
}

fn said(rows: &str) -> Vec<Vec<Option<String>>> {
    vec![vec![Some("0".into()), Some(rows.into())]]
}

#[test]
fn a_plan_holds_while_its_key_is_there_as_it_was() {
    let (p, s) = by_id();
    assert_eq!(p.still(&s, &p.beside), Ok(()));
    let with = |change: fn(&mut Index)| {
        let mut s = s.clone();
        change(&mut s.indexes[0]);
        p.still(&s, &p.beside)
    };
    let changes: [fn(&mut Index); 5] = [
        |i| i.unique = false,
        |i| i.valid = false,
        |i| i.predicate = Some("id > 1".into()),
        |i| i.name = "other".into(),
        |i| (i.columns, i.key_columns) = (vec!["v".into()], vec![Some("v".into())]),
    ];
    for change in changes {
        assert_eq!(with(change), Err(ImportError::KeyChanged));
    }
    assert_eq!(p.still(&structure(ColumnFill::Default), &p.beside), Err(ImportError::KeyChanged));
    // The key is named also where the server gives the table another time for it; without a change of the key, or with
    // another change of the table, it is the table.
    let later = Beside { which: Some("2".into()), ..p.beside.clone() };
    let none = structure(ColumnFill::Default);
    assert_eq!(p.still(&none, &later), Err(ImportError::KeyChanged));
    assert_eq!(p.still(&s, &later), Err(ImportError::TableChanged));
    assert_eq!(p.still(&structure(ColumnFill::AutoIncrement), &later), Err(ImportError::TableChanged));
    let without = ImportPlan { key: None, ..p.clone() };
    assert_eq!(without.still(&structure(ColumnFill::Default), &p.beside), Ok(()));
    assert_eq!(without.ask(&[]), None);
    for key in [vec![], vec!["NULL".to_string()], vec!["DEFAULT".to_string()]] {
        assert_eq!(p.ask(&[KeyRow { row: 1, line: 1, key }]), None);
    }
}

/// A row goes in only once it was asked for, and one that is due is never passed over.
#[test]
fn the_rows_that_are_not_there_go_in_and_no_others() {
    let (p, _) = by_id();
    let question = asked(&p, &[1, 2, 3, 4]).told(vec![true, false, true, false]).unwrap();
    let begun = || {
        let mut c = ImportCount::new(&p);
        c.asked(&question, &said("1010")).unwrap();
        c
    };
    let mut c = begun();
    assert_eq!(c.end(2), Err(ImportError::Source), "two are due");
    assert!(c.sending(statement_of(&p, &[2, 4])).is_ok());
    c.answered(2, &[]).unwrap();
    assert_eq!((c.rows(), c.end(4), c.end(5)), (2, Ok(()), Err(ImportError::Source)));
    assert_eq!(c.sending(statement_of(&p, &[5])).err(), Some(ImportError::Source), "not asked for");
    for wrong in [&[1, 2][..], &[4], &[4, 2], &[2, 3]] {
        assert_eq!(begun().sending(statement_of(&p, wrong)).err(), Some(ImportError::Source), "{wrong:?}");
    }
    // All of them there: nothing goes in.
    let all = asked(&p, &[1, 2]).told(vec![true, true]).unwrap();
    let mut c = ImportCount::new(&p);
    c.asked(&all, &said("11")).unwrap();
    assert_eq!((c.rows(), c.end(2)), (0, Ok(())));
    // The rows of the questions are those of the file, one after another: one that comes twice would leave out others.
    let there = |rows: &[u64]| asked(&p, rows).told(vec![true; rows.len()]).unwrap();
    for wrong in [&[1, 2][..], &[2, 3], &[4], &[3, 5], &[4, 3]] {
        let mut c = ImportCount::new(&p);
        c.asked(&there(&[1, 2]), &said("11")).unwrap();
        assert_eq!(c.asked(&there(wrong), &said(&"1".repeat(wrong.len()))), Err(ImportError::Source), "{wrong:?}");
    }
    let mut c = ImportCount::new(&p);
    assert_eq!(c.asked(&there(&[2]), &said("1")), Err(ImportError::Source), "the first is missing");
    c.asked(&there(&[1, 2]), &said("11")).unwrap();
    c.asked(&there(&[3]), &said("1")).unwrap();
    assert_eq!(c.end(3), Ok(()));
    // A plan without a key asks nothing.
    let mut c = ImportCount::new(&plan(ColumnFill::Default));
    assert_eq!(c.asked(&all, &said("11")), Err(ImportError::Source));
}

#[test]
fn another_answer_than_at_the_check_names_the_row() {
    let (p, _) = by_id();
    let question = asked(&p, &[1, 2, 3]).told(vec![true, false, true]).unwrap();
    let again = |answers: &[Vec<Option<String>>]| ImportCount::new(&p).asked(&question, answers);
    assert_eq!(again(&said("101")), Ok(()));
    assert_eq!(again(&said("001")), Err(ImportError::KeyElse { row: 1, line: 2, there: false }));
    assert_eq!(again(&said("111")), Err(ImportError::KeyElse { row: 2, line: 3, there: true }));
    for none in [said("10"), said("1011"), said("1x1"), Vec::new()] {
        assert_eq!(again(&none), Err(ImportError::NoAnswer), "{none:?}");
    }
    assert_eq!(asked(&p, &[7, 8]).told(vec![true]), None);
}

/// The reader has its answers in turn, and none once the session is gone.
#[tokio::test]
async fn a_check_asks_until_the_session_or_the_reader_is_gone() {
    let (p, _) = by_id();
    let (asker, questions) = key_channel();
    let (rows, reader) = (asked(&p, &[1, 2]), asker.clone());
    let reads = tokio::task::spawn_blocking(move || (reader.ask_blocking(rows.clone()), reader.ask_blocking(rows)));
    questions.next(|| false).await.unwrap().answered(&said("10")).unwrap();
    let bad = questions.next(|| false).await.unwrap();
    assert_eq!(bad.answered(&said("1")), Err(ImportError::NoAnswer));
    assert_eq!(reads.await.unwrap(), (Some(vec![true, false]), None));
    assert!(questions.next(|| true).await.is_none(), "stopped");
    drop(asker);
    assert!(questions.next(|| false).await.is_none() && questions.next_blocking(|| false).is_none());
    let (asker, questions) = key_channel();
    drop(questions);
    assert_eq!(asker.ask(asked(&p, &[1])).await, None);
}

/// A question is as long as a statement may be at most, and has a thousand rows at most.
#[test]
fn questions_are_cut_by_their_rows_and_by_their_bytes() {
    let (p, _) = by_id();
    let row = |n: u64, key: &str| KeyRow { row: n, line: n, key: vec![key.into()] };
    let cut = |p: &ImportPlan, rows: Vec<KeyRow>| {
        let mut b = KeyBatches::new(p).unwrap();
        let mut all: Vec<_> = rows.into_iter().filter_map(|r| b.push(r, 10)).collect();
        all.extend(b.end());
        assert_eq!(b.end(), None);
        all
    };
    let long = ImportPlan { place: ImportPlace { most_bytes: None, ..p.place.clone() }, ..p.clone() };
    let parts = cut(&long, (1..=2_500).map(|n| row(n, "1")).collect());
    assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [1_000, 1_000, 500]);
    let numbers: Vec<u64> = parts.iter().flatten().map(|r| r.row).collect();
    assert!(numbers.into_iter().eq(1..=2_500));
    // `most_bytes` of the plan is 1,000.
    let key = format!("'{}'", "x".repeat(100));
    let parts = cut(&p, (1..=50).map(|n| row(n, &key)).collect());
    assert!(parts.len() > 5, "{}", parts.len());
    for part in &parts {
        let bytes: usize = p.ask(part).unwrap().sql.iter().map(String::len).sum();
        assert!(bytes <= 1_000, "{bytes}");
    }
    assert_eq!(cut(&p, Vec::new()), Vec::<Vec<KeyRow>>::new());
    // Rows with long values beside a short key do not wait in their hundreds; one that is longer than all may be waits alone.
    let mut b = KeyBatches::new(&long).unwrap();
    let mut parts: Vec<_> = (1..=20).filter_map(|n| b.push(row(n, "1"), 1 << 20)).collect();
    parts.extend(b.push(row(21, "1"), 1 << 30));
    parts.extend(b.push(row(22, "1"), 1));
    parts.extend(b.end());
    assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [4, 4, 4, 4, 4, 1, 1]);
    assert!(KeyBatches::new(&ImportPlan { key: None, ..p }).is_none());
}

#[test]
fn the_rows_that_are_there_are_known_by_their_numbers() {
    let mut r = RowsThere::default();
    assert!(!r.has(1) && r.count() == 0);
    [1, 63, 64, 1_000, 64].into_iter().for_each(|n| r.add(n));
    assert_eq!(r.count(), 4);
    assert!([1, 63, 64, 1_000].into_iter().all(|n| r.has(n)));
    assert!([2, 62, 65, 999, 1_001, 1 << 40].into_iter().all(|n| !r.has(n)));
}
