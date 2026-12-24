use super::*;
use crate::driver::structure::{ColumnFill, RelationKind, Rule, StructureColumn, TriggerEvent};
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
        },
        beside: Beside { which: Some("1".into()), ..Beside::default() },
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
    c.sending(s);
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
    c.sending(whole);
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
    c.sending(statement_of(&p, &[7]));
    let failure = c.failed(ImportError::TransactionGone, Left::Nothing);
    assert_eq!((failure.at, failure.row), (Some((7, 7)), Some((7, 7))));
}
