//! A [`Query`] as one `SELECT` statement of the target's dialect.

use super::{ColName, Dir, KeyOrigin, OrderKey, Query, Source, Target};
use crate::sql::dialect::Dialect;
use std::ops::Range;

/// A query written as SQL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    pub sql: String,
    /// Where the filter's text is in `sql` (bytes): a server's error position inside it maps
    /// back to the text the user typed. `None` without a filter.
    pub filter_span: Option<Range<usize>>,
    /// The sort keys written, the tie-breaker keys appended ([`KeyOrigin::TieBreak`]).
    pub order: Vec<OrderKey>,
    /// The order is total: its columns hold the primary key or a unique key whose columns are
    /// all `NOT NULL`, so no two rows tie and pages read again follow one order. `false` when
    /// that is not known.
    pub total: bool,
}

/// `SELECT * FROM <schema>.<table>` in dialect `d`, naming `invisible` (columns `SELECT *` leaves
/// out, [`Query::with_invisible`]) after `*`: `SELECT *, <a>, <b> FROM …`. Without them, the
/// plain `SELECT *` every table read always was.
pub fn select_from(d: Dialect, schema: &str, table: &str, invisible: &[ColName]) -> String {
    let mut sql = String::from("SELECT *");
    for name in invisible {
        sql.push_str(", ");
        sql.push_str(&d.force_quote_ident(name));
    }
    sql.push_str(&format!(" FROM {}.{}", d.force_quote_ident(schema), d.force_quote_ident(table)));
    sql
}

/// `q` as the statement the grid runs: `SELECT * FROM <table> [WHERE (<filter>)] [ORDER BY …]`,
/// with the invisible columns it names after `*` ([`select_from`]).
/// Neither `limit` nor `offset` is written: the pager reads the rows a page at a time and stops
/// at the cap (on MySQL a `LIMIT` in the text would override the cap the driver sets per page).
pub fn compile(q: &Query, t: &Target) -> Compiled {
    build(q, t, false)
}

/// `q` as a statement that reads the whole set at once (an export, a count around it): as
/// [`compile`], with `LIMIT` and `OFFSET` written when `q` sets them.
pub fn compile_capped(q: &Query, t: &Target) -> Compiled {
    build(q, t, true)
}

fn build(q: &Query, t: &Target, capped: bool) -> Compiled {
    let d = t.dialect;
    let Source::Table(table) = &q.source;
    let mut sql = select_from(d, &table.schema, &table.name, &q.with_invisible);
    let mut filter_span = None;
    if let Some(f) = q.filter.as_ref().filter(|f| !f.text.trim().is_empty()) {
        sql.push_str(" WHERE (");
        let start = sql.len();
        sql.push_str(&f.text);
        filter_span = Some(start..sql.len());
        sql.push(')');
    }
    let order = keys(&q.order, t);
    if !order.is_empty() {
        let keys: Vec<String> = order.iter().map(|k| key_sql(d, k)).collect();
        sql.push_str(" ORDER BY ");
        sql.push_str(&keys.join(", "));
    }
    if capped {
        sql.push_str(&cap_clause(q, d));
    }
    let total = !order.is_empty() && total(&order, t);
    Compiled { sql, filter_span, order, total }
}

/// `sql`, a statement [`compile`] wrote for `q` (as it was sent, whatever the table's keys are
/// now), with `q`'s `LIMIT` and `OFFSET` written after it as [`compile_capped`] writes them:
/// the same rows in the same order, only capped.
pub fn capped(sql: &str, q: &Query, d: Dialect) -> String {
    format!("{sql}{}", cap_clause(q, d))
}

/// `q`'s `LIMIT` and `OFFSET` as SQL (with a leading space), empty when it sets neither.
fn cap_clause(q: &Query, d: Dialect) -> String {
    match (q.limit, q.offset) {
        (Some(n), Some(m)) => format!(" LIMIT {n} OFFSET {m}"),
        (Some(n), None) => format!(" LIMIT {n}"),
        (None, Some(m)) => d.engine().spec().sort.offset_alone(m),
        (None, None) => String::new(),
    }
}

/// The user's keys of `order`, then (with [`Target::tie_break`]) the columns of the primary key
/// that are not among them, ascending; a table without one takes the shortest unique key
/// whose columns are all `NOT NULL` (the first of that length). No keys at all stay none: an
/// unordered read.
fn keys(order: &[OrderKey], t: &Target) -> Vec<OrderKey> {
    let mut out: Vec<OrderKey> = order.iter().filter(|k| k.origin == KeyOrigin::User).cloned().collect();
    if out.is_empty() || !t.tie_break {
        return out;
    }
    let tie = match t.primary_key.is_empty() {
        true => t.unique_keys.iter().filter(|k| !k.is_empty()).min_by_key(|k| k.len()).map_or(&[][..], Vec::as_slice),
        false => &t.primary_key[..],
    };
    for col in tie {
        if !out.iter().any(|k| &k.col == col) {
            out.push(OrderKey { col: col.clone(), dir: Dir::Asc, nulls: None, origin: KeyOrigin::TieBreak });
        }
    }
    out
}

/// Whether the columns of `order` hold a key no two rows share.
fn total(order: &[OrderKey], t: &Target) -> bool {
    let has = |key: &[ColName]| !key.is_empty() && key.iter().all(|c| order.iter().any(|k| &k.col == c));
    has(&t.primary_key) || t.unique_keys.iter().any(|k| has(k))
}

/// One sort key as SQL, its NULLs placed as the engine writes that ([`SortRules::nulls_key`]).
///
/// [`SortRules::nulls_key`]: crate::engine::SortRules::nulls_key
fn key_sql(d: Dialect, k: &OrderKey) -> String {
    let col = d.force_quote_ident(&k.col);
    let dir = match k.dir {
        Dir::Asc => "ASC",
        Dir::Desc => "DESC",
    };
    match k.nulls {
        None => format!("{col} {dir}"),
        Some(n) => d.engine().spec().sort.nulls_key(&col, dir, n),
    }
}
