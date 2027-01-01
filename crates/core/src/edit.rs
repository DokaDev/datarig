//! Editing a result's rows: which table the rows are, which of its columns a change may set, and
//! how a row is found again when the change is applied ([`EditTarget`]).
//!
//! Everything here is the same for every database. What differs (which ways of finding a row a
//! server offers, which values compare exactly, the SQL text) is a format's, behind [`EditSql`]:
//! one writer per [`EditFormat`](crate::driver::EditFormat), chosen by the driver's
//! `Capabilities::edit`.
//!
//! A result is resolved in two steps, so the cheap one can run when the result arrives and the
//! table's structure is read only when the user starts to edit:
//!
//! 1. [`source`]: from the statement and the result's column origins, the one table the rows
//!    are and the table column of each result column (none for a computed one). An allowlist:
//!    anything but a projection of one table's rows is read-only.
//! 2. [`EditSource::target`]: with the table's structure, what each column allows and how a row
//!    is found ([`Identity`]), in the order the format prefers.
//!
//! The user's changes collect in an [`EditBatch`] on top of the rows as read; [`plan`] turns
//! them into the statements of one Apply, each with the count it must give. Text pasted into the
//! cells is read as rows of values by [`paste::parse`].

mod batch;
pub(crate) mod input;
pub mod paste;
pub mod place;
mod plan;
mod shown;
mod sql;
mod target;
mod together;

pub use batch::{Counts, Draft, EditBatch, PasteOps, PasteRefused, PasteResult, RowEdit};
pub use input::{
    BitsForm, BytesForm, CheckedBy, Invalid, Scalar, as_number, check_input, check_new, checked_by, is_flag,
    listed_labels, same_value, unsure_numbers,
};
pub use place::{Hidden, Moved, Place, place_of};
pub use plan::{
    Choice, Deletes, Expect, Facts, Joins, Origin, Plan, PlanError, Same, Step, Unchecked, Where, WrittenIn,
    count_statements, no_default, not_shown, plan, plan_problems,
};
pub use shown::{DefaultShown, default_shown, needs_value};
pub use sql::{
    ColumnInfo, Decided, EditSql, Exactness, Inexact, Mark, Mssql, MySql, Offer, Postgres, Scope, Sqlite, Value,
    WhileOpen, format,
};
pub use target::{
    ColumnReason, Duplicates, EditSource, EditTarget, Identity, ReadOnly, SourceColumn, TableColumn, TableRef, Write,
    source,
};
pub use together::{as_one, in_one, together};

// Test-only: the file says so itself (`#![cfg(test)]`), so the engine seam scan skips it.
mod fake;
#[cfg(test)]
mod tests;
