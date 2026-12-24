use super::super::tests::{plan, statement, statement_of, structure};
use super::super::{Beside, ImportCount, ImportError, Left, PartitionTrigger, TableStructure};
use super::*;
use crate::driver::structure::{
    ColumnFill, FkAction, ForeignKey, Index, StructureGroup, Trigger, TriggerEvent, TriggerTiming,
};
use crate::driver::{ColumnMeta, DbError, EditFormat, ImportPlan, ValueKind};
use crate::edit::format;
use crate::import::Target;
use std::sync::Arc;

/// The search for a statement of `rows` rows refused with "key 7", in a table that `s` and `beside` say.
fn search_in(p: &ImportPlan, s: &TableStructure, beside: &Beside, rows: u64) -> Option<RowSearch> {
    let mut c = ImportCount::default();
    c.still(p, s, beside).unwrap();
    c.sending(statement(p, rows)).unwrap();
    c.refused(Some("key 7".into()), None);
    assert!(!c.unread());
    c.search()
}

fn search(p: &ImportPlan, rows: u64) -> Option<RowSearch> {
    search_in(p, &structure(ColumnFill::Default), &p.beside, rows)
}

/// How many rows a statement of [`statement`] has.
fn rows_of(sql: &str) -> usize {
    sql.matches("NULL)").count()
}

fn refused(words: &str) -> Tried {
    Tried::Refused(words.into())
}

/// A unique index of `columns`.
fn index(columns: &[&str]) -> Index {
    Index {
        name: "i".into(),
        columns: columns.iter().map(|c| c.to_string()).collect(),
        options: vec![String::new(); columns.len()],
        include: Vec::new(),
        key_columns: columns.iter().map(|c| Some(c.to_string())).collect(),
        include_columns: Vec::new(),
        unique: true,
        method: "btree".into(),
        predicate: None,
        primary: false,
        constraint: false,
        valid: true,
        definition: String::new(),
    }
}

/// Whichever row it is, it is found, in few tries, and each is a whole statement.
#[test]
fn the_row_is_found_wherever_it_is() {
    let p = plan(ColumnFill::Default);
    for (rows, most) in [(2, 2), (3, 3), (100, 8), (1_000, 11)] {
        let whole = statement(&p, rows).sql;
        for bad in [1, 2, rows / 2, rows - 1, rows].map(|n| n.max(1) as usize) {
            let (mut s, mut tries) = (search(&p, rows).unwrap(), 0);
            while let Some(sql) = s.next() {
                assert!(whole.starts_with(&sql), "{sql}");
                assert_eq!(s.found(), None, "not before its end");
                tries += 1;
                s.answer(if rows_of(&sql) >= bad { refused("key 7") } else { Tried::Taken });
            }
            // The statements of the tests have a row on each line.
            assert_eq!(s.found(), Some((bad as u64, bad as u64)), "{rows} rows");
            assert!(tries <= most, "{tries} tries for {rows} rows");
        }
    }
}

/// The search for a statement of `rows` rows that comes after another one.
fn later(rows: u64) -> RowSearch {
    let p = plan(ColumnFill::Default);
    let mut c = ImportCount::default();
    c.still(&p, &structure(ColumnFill::Default), &p.beside).unwrap();
    let mut s = statement_of(&p, &(101..=100 + rows).collect::<Vec<_>>());
    s.starts = false;
    c.sending(s).unwrap();
    c.refused(Some("key 7".into()), None);
    c.search().unwrap()
}

/// In a later statement the row that was found is sent alone: it is named only when it is refused then too, with
/// the same words. Else its key is that of a row before it, which may be the one the server meant.
#[test]
fn a_row_of_a_later_statement_is_named_when_it_is_refused_alone() {
    for (bad, alone, row) in [
        (1, refused("key 7"), Some((101, 101))),
        (60, refused("key 7"), Some((160, 160))),
        (60, Tried::Taken, None),
        (60, refused("key 8"), None),
        (60, Tried::Failed, None),
    ] {
        let (mut s, mut last) = (later(100), String::new());
        while let Some(sql) = s.next() {
            s.answer(match rows_of(&sql) {
                1 if last == "found" => alone.clone(),
                n if n >= bad => refused("key 7"),
                _ => Tried::Taken,
            });
            last = if s.ends() { "found".into() } else { sql };
        }
        assert_eq!((s.found(), s.taken_alone()), (row, alone == Tried::Taken), "{bad} {alone:?}");
    }
}

/// None is named when the rows are taken now, as one before the statement was in the way, when they are
/// refused for something else, or when a try says nothing.
#[test]
fn no_row_is_named_when_a_try_does_not_say_which() {
    let p = plan(ColumnFill::Default);
    let mut s = search(&p, 100).unwrap();
    while s.next().is_some() {
        assert!(!s.taken_alone());
        s.answer(Tried::Taken);
    }
    assert_eq!((s.found(), s.taken_alone()), (None, true));
    for other in [refused("key 8"), Tried::Failed] {
        let mut s = search(&p, 100).unwrap();
        s.answer(Tried::Taken);
        s.answer(refused("key 7"));
        s.answer(other);
        assert_eq!((s.next(), s.found(), s.taken_alone()), (None, None, false));
    }
}

#[test]
fn the_search_ends_when_its_time_is_over() {
    let p = plan(ColumnFill::Default);
    let mut s = search(&p, 100).unwrap();
    assert!(s.next().is_some() && s.left() <= SEARCH_WAIT);
    s.until = Instant::now();
    assert_eq!((s.next(), s.found(), s.left()), (None, None, Duration::ZERO));
}

/// Without the server's words for a row there is nothing to look for, and a statement of one row says
/// which it is.
#[test]
fn a_search_needs_a_refused_row_among_others() {
    let p = plan(ColumnFill::Default);
    let mut c = ImportCount::default();
    c.still(&p, &structure(ColumnFill::Default), &p.beside).unwrap();
    c.sending(statement(&p, 5)).unwrap();
    assert!(!c.unread() && c.search().is_none());
    // Nor is there one before the table was read.
    let mut c = ImportCount::default();
    c.sending(statement(&p, 5)).unwrap();
    c.refused(Some("key 7".into()), None);
    assert!(c.unread());
    assert_eq!(c.failed(ImportError::Db(DbError::Closed), Left::Nothing).row, None);
    assert!(c.search().is_none());
    assert!(search(&p, 1).is_none());
    // Words that may not say the key say which row it is in the first statement alone.
    let several = [index(&["id", "v"])];
    for (first, said, indexes, searched) in [
        (1, false, &[][..], true),
        (101, false, &[], false),
        (101, true, &[], true),
        (101, true, &[index(&["v"])], true),
        (101, true, &several, false),
        (1, true, &several, true),
    ] {
        let mut c = ImportCount::default();
        let s = TableStructure { indexes: indexes.to_vec(), ..structure(ColumnFill::Default) };
        c.still(&p, &s, &p.beside).unwrap();
        let mut s = statement(&p, 5);
        (s.first, s.starts) = (first, first == 1);
        c.sending(s).unwrap();
        c.refused(Some("the key is taken".into()), Some(said));
        assert_eq!(c.search().is_some(), searched, "{first} {said} {indexes:?}");
        assert!(c.failed(ImportError::Db(DbError::Closed), Left::Nothing).key);
    }
    let mut c = ImportCount::default();
    c.sending(statement(&p, 1)).unwrap();
    assert_eq!(c.failed(ImportError::Db(DbError::Closed), Left::Nothing).row, Some((1, 1)));
}

/// A trigger would run again, and what a row may refer to went with the rows before the statement.
#[test]
fn a_table_with_a_trigger_or_a_key_to_itself_is_not_searched() {
    let of = |change: &dyn Fn(&mut TableStructure)| {
        let mut p = plan(ColumnFill::Default);
        let mut s = structure(ColumnFill::Default);
        change(&mut s);
        let columns: Vec<_> =
            ["id", "v"].map(|n| ColumnMeta::new(n.into(), "integer".into(), ValueKind::Integer, None)).into();
        p.target = Arc::new(Target::new(p.target.table.clone(), &s, &columns, &*format(EditFormat::Sqlite)).unwrap());
        search_in(&p, &s, &p.beside, 5).is_some()
    };
    let key = |to: &str| ForeignKey {
        name: "k".into(),
        columns: vec!["v".into()],
        ref_schema: "main".into(),
        ref_table: to.into(),
        ref_columns: vec!["id".into()],
        on_delete: FkAction::NoAction,
        on_update: FkAction::NoAction,
        definition: String::new(),
    };
    let trigger = Trigger {
        name: "g".into(),
        timing: TriggerTiming::After,
        events: vec![TriggerEvent::Insert],
        for_each_row: true,
        function: String::new(),
        enabled: false,
        update_columns: Vec::new(),
        condition: None,
        definition: String::new(),
    };
    assert!(of(&|_| {}) && of(&|s| s.foreign_keys = vec![key("other")]));
    assert!(!of(&|s| s.foreign_keys = vec![key("other"), key("T")]));
    assert!(!of(&|s| s.triggers = vec![trigger.clone()]));
    assert!(!of(&|s| s.hidden = vec![StructureGroup::Triggers]), "it may have one");
    assert!(!of(&|s| s.hidden = vec![StructureGroup::ForeignKeys]), "it may have one");
    let of_partition = PartitionTrigger {
        partition: "p".into(),
        name: "g".into(),
        own: true,
        enabled: true,
        definition: String::new(),
    };
    let p = plan(ColumnFill::Default);
    let p = ImportPlan { beside: Beside { partitions: vec![of_partition], ..p.beside.clone() }, ..p };
    assert!(search(&p, 5).is_none());
    // Nor a check with a function that may read other rows.
    let p = ImportPlan { beside: Beside { partitions: Vec::new(), checks_call: true, ..p.beside.clone() }, ..p };
    assert!(search(&p, 5).is_none());
    // A key that came after the check counts, too: it changes no value, so the import goes on.
    let p = plan(ColumnFill::Default);
    let mut now = structure(ColumnFill::Default);
    now.foreign_keys = vec![key("t")];
    assert!(search_in(&p, &now, &p.beside, 5).is_none());
}
