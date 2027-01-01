//! A table's (or a view's) structure and the keys that order its rows, from the catalogue
//! views alone: its columns (`sys.columns`, with their defaults, identity, computed and period
//! columns), its indexes and the constraints they keep (`sys.indexes`), its foreign keys,
//! checks and triggers, and the server's estimates of its rows and size.
//!
//! The server lists a foreign key to a table the user may not see, without that table's name
//! or columns: such a key is not shown as one it is not ([`ForeignKeys::unseen`]).
//!
//! Expressions (a default, a computed column, a check, an index's filter) are the server's own
//! text: it keeps them in its own form (`([total]>=(0))`), not as they were written.
//!
//! **Another session's schema change.** A change not committed yet (an `ALTER`, a `CREATE`, a
//! `DROP` in an open transaction) holds the catalogue's rows of what it changes, and the session
//! reads none of them (it reads committed rows, and gives up rather than wait for a lock:
//! [`DbError::Locked`]). Each part of a table is read by the table's own number (its columns,
//! indexes, foreign keys, checks and triggers by `object_id`, `parent_object_id` or
//! `parent_id`), so the server passes that table's rows alone: a change of the table makes the
//! read give up, and most changes of another table are not in the way. The plan of a read by the
//! table's number does not hang on the first table it is run for ([`BY_PARENT`]), which could
//! make it read every object. Nothing is read past a held row, so a part being changed is never
//! left out of what is shown. Some reads pass other tables' rows all the same, and give up
//! beside their changes: a trigger's events
//! (`sys.trigger_events`, beside a trigger made on another table), and the name and columns of
//! a table a foreign key references, while that table is being changed. The estimates of rows
//! and size (`sys.partitions`) are not read by the table alone either: beside a table made or
//! dropped, or a column or an index added, not committed yet, they are unknown, and the rest is
//! shown. The table's own row is read again after its parts ([`unchanged`]): changed meanwhile
//! (a change committed between two of the reads), the read gives up too, rather than show parts
//! of before and after it.

use super::{TYPE_COLUMNS, base_at, big, flag, int, name, rows, text, type_at};
use crate::connect::Conn;
use datarig_core::driver::DbError;
use datarig_core::driver::keys::{CatalogColumn, OrderKeys};
use datarig_core::driver::structure::{
    CheckConstraint, Collation, ColumnFill, FkAction, ForeignKey, Index, KeyConstraint, Reads, RelationKind,
    StructureColumn, StructureGroup, TableStructure, Trigger, TriggerEvent, TriggerTiming,
};
use datarig_core::sql::ident::mssql::quote_ident;
use datarig_core::sql::lexer::mssql::lex;
use tiberius::Row;

/// A table or view of the tree: its number, whether it is a view, and when it was last changed
/// (`modify_date`, as text).
#[derive(Clone, Debug)]
pub(crate) struct Object {
    pub(crate) id: i32,
    pub(crate) view: bool,
    pub(crate) modified: String,
}

/// Table or view `o` (`schema.table`) found again after its parts were read: the same object,
/// not changed since. Changed meanwhile (a schema change of it committed between two of the
/// reads: they may be of before and after it), or another object of that name now (dropped
/// and made again), [`DbError::Locked`], as for a change not committed yet; held by such a
/// change, [`DbError::Locked`] too; none, [`DbError::NotFound`].
pub(crate) async fn unchanged(conn: &mut Conn, schema: &str, table: &str, o: &Object) -> Result<(), DbError> {
    match object(conn, schema, table).await? {
        again if again.id == o.id && again.modified == o.modified => Ok(()),
        _ => Err(DbError::Locked),
    }
}

/// Table or view `schema.name`, as the tree lists it ([`DbError::NotFound`] when there is none,
/// or the user may not see it). Names compare as the database's collation compares them.
pub(crate) async fn object(conn: &mut Conn, schema: &str, table: &str) -> Result<Object, DbError> {
    let sql = format!(
        "SELECT o.object_id, CAST(CASE o.type WHEN 'V' THEN 1 ELSE 0 END AS int), \
             CONVERT(nvarchar(30), o.modify_date, 126) \
         FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND o.name = @P2 AND {} AND {}",
        super::OWN_SCHEMAS,
        super::LISTED
    );
    let found = rows(conn, &sql, &[&schema, &table]).await?;
    let row = found.first().ok_or(DbError::NotFound)?;
    Ok(Object { id: int(row, 0), view: flag(row, 1), modified: name(row, 2) })
}

/// A column as the catalogue has it, with what the DDL of its table needs beyond the
/// structure.
#[derive(Clone, Debug, Default)]
pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) type_name: String,
    pub(crate) nullable: bool,
    /// Its default (the server's text) and the default constraint's name.
    pub(crate) default: Option<(String, String)>,
    /// The default object bound to it ([`StructureColumn::inherited_default`]), as the statement that made it, or
    /// its name where that may not be read.
    pub(crate) bound_default: Option<String>,
    /// `IDENTITY(seed, increment)`, as the server writes the two numbers.
    pub(crate) identity: Option<(String, String)>,
    /// A computed column's expression, and whether it is `PERSISTED`.
    pub(crate) computed: Option<(String, bool)>,
    /// Its collation when it is not the database's.
    pub(crate) collation: Option<String>,
    /// The collation its text is kept and compared by (the database's when the column names
    /// none); `None` for a type without one.
    pub(crate) text_collation: Option<String>,
    /// For a type of a code page (`char`, `varchar`, `text`, or a type of the user's over one),
    /// that of its collation (`1252`, `65001` for a `_UTF8` one; `0` when the server did not
    /// say); `None` for any other type.
    pub(crate) code_page: Option<i32>,
    /// For a type of the user's, the system type it is over as SQL Server writes it, with its
    /// length (`nvarchar(20)`); `None` for any other type.
    pub(crate) base_type: Option<String>,
    pub(crate) sparse: bool,
    pub(crate) rowguidcol: bool,
    /// A temporal table's period column: `Some(true)` its start, `Some(false)` its end.
    pub(crate) period: Option<bool>,
    /// Left out of `SELECT *` (a period column declared `HIDDEN`).
    pub(crate) hidden: bool,
    /// [`StructureColumn::unpadded`].
    pub(crate) unpadded: bool,
    /// [`StructureColumn::reads`].
    pub(crate) reads: Reads,
}

/// The columns of object `id`, in order.
pub(crate) async fn columns(conn: &mut Conn, id: i32) -> Result<Vec<Column>, DbError> {
    let sql = format!(
        "SELECT CAST(c.column_id AS int), c.name, CAST(c.is_nullable AS int), dc.definition, dc.name, \
             CAST(c.is_identity AS int), CAST(ic.seed_value AS nvarchar(40)), \
             CAST(ic.increment_value AS nvarchar(40)), cc.definition, CAST(cc.is_persisted AS int), \
             c.collation_name, CAST(DATABASEPROPERTYEX(DB_NAME(), 'Collation') AS nvarchar(128)), \
             CAST(c.is_sparse AS int), CAST(c.is_rowguidcol AS int), CAST(c.generated_always_type AS int), \
             CAST(c.is_hidden AS int), {TYPE_COLUMNS}, \
             CAST(COLLATIONPROPERTY(c.collation_name, 'CodePage') AS int), \
             CASE WHEN c.is_ansi_padded = 0 AND c.max_length > 0 AND (TYPE_NAME(c.system_type_id) IN ('varchar', 'varbinary') \
                 OR TYPE_NAME(c.system_type_id) IN ('char', 'binary') AND c.is_nullable = 1) THEN 1 ELSE 0 END, \
             CASE WHEN dc.object_id IS NULL AND c.default_object_id <> 0 \
                 THEN COALESCE(OBJECT_DEFINITION(c.default_object_id), OBJECT_NAME(c.default_object_id), '?') END, \
             CASE WHEN cc.object_id IS NOT NULL AND ISNULL(COLUMNPROPERTY(c.object_id, c.name, 'IsDeterministic'), 0) = 0 \
                 THEN 1 ELSE 0 END, \
             CASE WHEN (c.is_masked = 1 OR cc.object_id IS NOT NULL AND EXISTS (SELECT 1 FROM sys.columns m \
                 WHERE m.object_id = c.object_id AND m.is_masked = 1)) AND ISNULL(HAS_PERMS_BY_NAME(QUOTENAME(OBJECT_SCHEMA_NAME(c.object_id)) + '.' \
                 + QUOTENAME(OBJECT_NAME(c.object_id)), 'OBJECT', 'UNMASK', c.name, 'COLUMN'), \
                 HAS_PERMS_BY_NAME(DB_NAME(), 'DATABASE', 'UNMASK')) = 0 THEN 1 ELSE 0 END \
         FROM sys.columns c JOIN sys.types t ON t.user_type_id = c.user_type_id \
             LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
             LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
             LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
         WHERE c.object_id = @P1 ORDER BY c.column_id"
    );
    Ok(rows(conn, &sql, &[&id]).await?.iter().map(column_of).collect())
}

fn column_of(r: &Row) -> Column {
    // Where [`TYPE_COLUMNS`] start (the system type's name second), and the code page after them.
    let ty = 16;
    let collation = text(r, 10).filter(|c| text(r, 11).as_deref() != Some(c.as_str()));
    let code_page = matches!(name(r, ty + 1).as_str(), "char" | "varchar" | "text").then(|| int(r, ty + 7));
    Column {
        name: name(r, 1),
        type_name: type_at(r, ty),
        nullable: flag(r, 2),
        default: text(r, 3).map(|d| (d, name(r, 4))),
        identity: flag(r, 5).then(|| (name(r, 6), name(r, 7))),
        computed: text(r, 8).map(|d| (d, flag(r, 9))),
        collation,
        text_collation: text(r, 10),
        code_page,
        base_type: base_at(r, ty),
        sparse: flag(r, 12),
        rowguidcol: flag(r, 13),
        period: match int(r, 14) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        },
        hidden: flag(r, 15),
        unpadded: flag(r, ty + 8),
        reads: match (flag(r, ty + 11), flag(r, ty + 10)) {
            (true, _) => Reads::Masked,
            (_, true) => Reads::Anew,
            _ => Reads::Stored,
        },
        bound_default: text(r, ty + 9).map(|d| bound(&d)),
    }
}

/// The expression of `CREATE DEFAULT name AS expression`; another text as it is.
fn bound(made: &str) -> String {
    let tokens = lex(made);
    let after = tokens.iter().find(|t| t.is_word() && t.text(made).eq_ignore_ascii_case("AS")).map(|t| t.end);
    made[after.unwrap_or(0)..].trim().trim_end_matches(';').to_string()
}

/// An index as the catalogue has it.
#[derive(Clone, Debug, Default)]
pub(crate) struct IndexRow {
    pub(crate) id: i32,
    pub(crate) name: String,
    /// `CLUSTERED`, `NONCLUSTERED`, `CLUSTERED COLUMNSTORE`, `NONCLUSTERED HASH`, `XML`, …
    pub(crate) kind: String,
    pub(crate) unique: bool,
    pub(crate) primary: bool,
    pub(crate) unique_constraint: bool,
    pub(crate) disabled: bool,
    pub(crate) filter: Option<String>,
    /// Its keys, each with `DESC`.
    pub(crate) keys: Vec<(String, bool)>,
    /// The columns it only carries (`INCLUDE`), or a columnstore's.
    pub(crate) include: Vec<String>,
}

impl IndexRow {
    /// A columnstore index: no keys; a nonclustered one names the columns it stores.
    fn columnstore(&self) -> bool {
        self.kind.ends_with("COLUMNSTORE")
    }

    /// Its keys as SQL writes them (`[a], [b] DESC`).
    pub(crate) fn key_list(&self) -> String {
        self.keys.iter().map(|(c, desc)| key_text(c, *desc)).collect::<Vec<_>>().join(", ")
    }

    /// The constraint it keeps as a table's definition writes it (`PRIMARY KEY CLUSTERED
    /// ([id])`); `None` for an index of its own.
    pub(crate) fn constraint(&self) -> Option<String> {
        let word = match (self.primary, self.unique_constraint) {
            (true, _) => "PRIMARY KEY",
            (false, true) => "UNIQUE",
            (false, false) => return None,
        };
        Some(format!("{word} {} ({})", self.kind, self.key_list()))
    }

    /// Its own `CREATE INDEX` (for one that keeps a constraint, the constraint as a table's
    /// definition writes it).
    pub(crate) fn statement(&self, schema: &str, table: &str) -> String {
        if let Some(c) = self.constraint() {
            return format!("CONSTRAINT {} {c}", quote_ident(&self.name));
        }
        let on = format!("{}.{}", quote_ident(schema), quote_ident(table));
        let unique = if self.unique { "UNIQUE " } else { "" };
        let mut out = format!("CREATE {unique}{} INDEX {} ON {on}", self.kind, quote_ident(&self.name));
        if self.columnstore() {
            if !self.include.is_empty() {
                out.push_str(&format!(" ({})", names(&self.include)));
            }
        } else {
            out.push_str(&format!(" ({})", self.key_list()));
            if !self.include.is_empty() {
                out.push_str(&format!(" INCLUDE ({})", names(&self.include)));
            }
        }
        if let Some(f) = &self.filter {
            out.push_str(&format!(" WHERE {f}"));
        }
        out
    }
}

fn key_text(column: &str, desc: bool) -> String {
    if desc { format!("{} DESC", quote_ident(column)) } else { quote_ident(column) }
}

/// Names as SQL Server writes them in a definition: each in brackets.
pub(crate) fn names(list: &[String]) -> String {
    list.iter().map(|n| quote_ident(n)).collect::<Vec<_>>().join(", ")
}

/// The indexes of object `id` (not a heap's row store), by name. Sorted by the name as an
/// expression (`i.name + N''`): sorted by the column itself, the server reads the indexes of
/// every object in name order, and gives up beside a table made, dropped or indexed in another
/// session; this way it reads the object's alone, then sorts them.
pub(crate) async fn indexes(conn: &mut Conn, id: i32) -> Result<Vec<IndexRow>, DbError> {
    let sql = "SELECT i.index_id, i.name, i.type_desc, CAST(i.is_unique AS int), CAST(i.is_primary_key AS int), \
             CAST(i.is_unique_constraint AS int), CAST(i.is_disabled AS int), i.filter_definition \
         FROM sys.indexes i WHERE i.object_id = @P1 AND i.index_id > 0 AND i.is_hypothetical = 0 \
         ORDER BY i.name + N''";
    let mut out: Vec<IndexRow> = rows(conn, sql, &[&id])
        .await?
        .iter()
        .map(|r| IndexRow {
            id: int(r, 0),
            name: name(r, 1),
            kind: name(r, 2),
            unique: flag(r, 3),
            primary: flag(r, 4),
            unique_constraint: flag(r, 5),
            disabled: flag(r, 6),
            filter: text(r, 7),
            keys: Vec::new(),
            include: Vec::new(),
        })
        .collect();
    let sql = "SELECT ic.index_id, c.name, CAST(ic.key_ordinal AS int), CAST(ic.is_descending_key AS int), \
             CAST(ic.is_included_column AS int) \
         FROM sys.index_columns ic JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE ic.object_id = @P1 ORDER BY ic.index_id, ic.key_ordinal, ic.index_column_id";
    for r in rows(conn, sql, &[&id]).await? {
        let Some(ix) = out.iter_mut().find(|i| i.id == int(&r, 0)) else { continue };
        if int(&r, 2) > 0 {
            ix.keys.push((name(&r, 1), flag(&r, 3)));
        } else if flag(&r, 4) || ix.kind == "NONCLUSTERED COLUMNSTORE" {
            ix.include.push(name(&r, 1));
        }
    }
    Ok(out)
}

/// The foreign keys of a table, as far as the user sees them.
#[derive(Clone, Debug, Default)]
pub(crate) struct ForeignKeys {
    /// The keys read whole, by name, each with its columns in order.
    pub(crate) keys: Vec<ForeignKey>,
    /// The table's own columns of each key the server lists without the table it references
    /// (no name, no columns: the user may not see that table). Such a key is not known whole.
    pub(crate) unseen: Vec<Vec<String>>,
    /// The names of the disabled keys (`NOCHECK CONSTRAINT`), by name.
    pub(crate) disabled: Vec<String>,
}

/// The foreign keys of table `id` ([`ForeignKeys`]). Their columns are read by the table's
/// number too (`fkc.parent_object_id`): found by each key alone, the server may pass the columns
/// of every key, and give up beside another table's change. The server starts from those
/// columns whatever its guess of the table's keys, so the disabled keys are read here too, not
/// found by their table's number alone ([`BY_PARENT`]).
pub(crate) async fn foreign_keys(conn: &mut Conn, id: i32) -> Result<ForeignKeys, DbError> {
    let sql = "SELECT fk.object_id, fk.name, OBJECT_SCHEMA_NAME(fk.referenced_object_id), \
             OBJECT_NAME(fk.referenced_object_id), CAST(fk.delete_referential_action AS int), \
             CAST(fk.update_referential_action AS int), pc.name, rc.name, CAST(fk.is_disabled AS int) \
         FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
             JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
             LEFT JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id \
                 AND rc.column_id = fkc.referenced_column_id \
         WHERE fk.parent_object_id = @P1 AND fkc.parent_object_id = @P1 \
         ORDER BY fk.name, fk.object_id, fkc.constraint_column_id";
    // Each key, and whether all it references was seen.
    let mut read: Vec<(i32, ForeignKey, bool)> = Vec::new();
    let mut disabled = Vec::new();
    for r in rows(conn, sql, &[&id]).await? {
        if read.last().is_none_or(|(k, ..)| *k != int(&r, 0)) {
            let fk = ForeignKey {
                name: name(&r, 1),
                columns: Vec::new(),
                ref_schema: name(&r, 2),
                ref_table: name(&r, 3),
                ref_columns: Vec::new(),
                on_delete: fk_action(int(&r, 4)),
                on_update: fk_action(int(&r, 5)),
                definition: String::new(),
            };
            let seen = text(&r, 2).is_some() && text(&r, 3).is_some();
            if flag(&r, 8) {
                disabled.push(fk.name.clone());
            }
            read.push((int(&r, 0), fk, seen));
        }
        if let Some((_, fk, seen)) = read.last_mut() {
            fk.columns.push(name(&r, 6));
            let referenced = text(&r, 7);
            *seen &= referenced.is_some();
            fk.ref_columns.push(referenced.unwrap_or_default());
        }
    }
    let mut out = ForeignKeys { disabled, ..ForeignKeys::default() };
    for (_, mut fk, seen) in read {
        if seen {
            fk.definition = fk_definition(&fk);
            out.keys.push(fk);
        } else {
            out.unseen.push(fk.columns);
        }
    }
    Ok(out)
}

/// `sys.foreign_keys`' `delete_referential_action` (or `update_…`).
fn fk_action(n: i32) -> FkAction {
    match n {
        1 => FkAction::Cascade,
        2 => FkAction::SetNull,
        3 => FkAction::SetDefault,
        _ => FkAction::NoAction,
    }
}

fn fk_definition(fk: &ForeignKey) -> String {
    let mut out = format!(
        "FOREIGN KEY ({}) REFERENCES {}.{} ({})",
        names(&fk.columns),
        quote_ident(&fk.ref_schema),
        quote_ident(&fk.ref_table),
        names(&fk.ref_columns)
    );
    for (word, action) in [("ON DELETE", fk.on_delete), ("ON UPDATE", fk.on_update)] {
        if action != FkAction::NoAction {
            out.push_str(&format!(" {word} {}", action.sql()));
        }
    }
    out
}

/// Ends a read of a table's parts found by their table's number alone (`parent_object_id`,
/// `parent_id`): its plan is made for an object of no parts (number 1) rather than for the table
/// it is first run for. Made for a table numbered beyond the catalogue's statistics (one made
/// since they were taken), the server guesses that it has as many parts as the average object,
/// the many objects of no table counted in, and reads every object rather than the table's parts:
/// beside another table's change, not committed yet, it gives up. Seen on a new database.
const BY_PARENT: &str = "OPTION (OPTIMIZE FOR (@P1 = 1))";

/// The checks of table `id`, by name; `columns` are the table's, for the ones each reads (its
/// own column's, or those its text names: the server writes every column `[name]`). A disabled
/// one's definition says so.
pub(crate) async fn checks(conn: &mut Conn, id: i32, columns: &[Column]) -> Result<Vec<CheckConstraint>, DbError> {
    let sql = format!(
        "SELECT cc.name, cc.definition, COL_NAME(cc.parent_object_id, cc.parent_column_id), \
             CAST(cc.is_disabled AS int) \
         FROM sys.check_constraints cc WHERE cc.parent_object_id = @P1 ORDER BY cc.name {BY_PARENT}"
    );
    Ok(rows(conn, &sql, &[&id])
        .await?
        .iter()
        .map(|r| {
            let expression = name(r, 1);
            let own = text(r, 2);
            let read = columns
                .iter()
                .filter(|c| own.as_deref() == Some(c.name.as_str()) || expression.contains(&quote_ident(&c.name)))
                .map(|c| c.name.clone())
                .collect();
            let mut definition = format!("CHECK {expression}");
            // Kept, and not checked: said so ([`CheckConstraint::MSSQL_DISABLED`]).
            if flag(r, 3) {
                definition.push(' ');
                definition.push_str(CheckConstraint::MSSQL_DISABLED);
            }
            CheckConstraint { name: name(r, 0), expression, columns: read, of_column: false, definition }
        })
        .collect())
}

/// The triggers of object `id`, by name: timing, events and text (`OBJECT_DEFINITION`, `None`
/// when the server gives none: made `WITH ENCRYPTION`, or not shown to the user). SQL Server's
/// triggers run once per statement.
pub(crate) async fn triggers(conn: &mut Conn, id: i32) -> Result<Vec<(Trigger, Option<String>)>, DbError> {
    let sql = format!(
        "SELECT tr.object_id, tr.name, CAST(tr.is_instead_of_trigger AS int), CAST(tr.is_disabled AS int), \
             OBJECT_DEFINITION(tr.object_id) \
         FROM sys.triggers tr WHERE tr.parent_id = @P1 ORDER BY tr.name {BY_PARENT}"
    );
    let mut out: Vec<(i32, Trigger, Option<String>)> = rows(conn, &sql, &[&id])
        .await?
        .iter()
        .map(|r| {
            let text = text(r, 4);
            let trigger = Trigger {
                name: name(r, 1),
                timing: if flag(r, 2) { TriggerTiming::InsteadOf } else { TriggerTiming::After },
                events: Vec::new(),
                for_each_row: false,
                function: String::new(),
                enabled: !flag(r, 3),
                update_columns: Vec::new(),
                condition: None,
                definition: text.clone().unwrap_or_default(),
            };
            (int(r, 0), trigger, text)
        })
        .collect();
    let sql = "SELECT te.object_id, CAST(te.type AS int) FROM sys.trigger_events te \
         JOIN sys.triggers tr ON tr.object_id = te.object_id WHERE tr.parent_id = @P1 ORDER BY te.object_id, te.type";
    for r in rows(conn, sql, &[&id]).await? {
        let event = match int(&r, 1) {
            1 => TriggerEvent::Insert,
            2 => TriggerEvent::Update,
            3 => TriggerEvent::Delete,
            _ => continue,
        };
        if let Some((_, t, _)) = out.iter_mut().find(|(o, ..)| *o == int(&r, 0)) {
            t.events.push(event);
        }
    }
    Ok(out.into_iter().map(|(_, t, text)| (t, text)).collect())
}

/// The server's estimates of table `id`'s rows (of its heap or clustered index) and size
/// ([`super::size_of`]); `None` when another session's schema change holds rows they pass
/// (`sys.partitions` is not read by the table alone: a table made or dropped and not committed
/// yet is in the way of any other's), as they are not known then.
async fn estimates(conn: &mut Conn, id: i32) -> Result<Option<(Option<u64>, Option<u64>)>, DbError> {
    let sql = format!(
        "SELECT (SELECT CAST(SUM(p.rows) AS bigint) FROM sys.partitions p \
                 WHERE p.object_id = @P1 AND p.index_id IN (0, 1)), {}",
        super::size_of("@P1")
    );
    let found = match rows(conn, &sql, &[&id]).await {
        Ok(found) => found,
        Err(DbError::Locked) => return Ok(None),
        Err(e) => return Err(e),
    };
    let count = |i: usize| found.first().and_then(|r| big(r, i)).and_then(|n| u64::try_from(n).ok());
    Ok(Some((count(0), count(1))))
}

/// What a structure shows of column `c`.
fn structure_column(c: &Column) -> StructureColumn {
    StructureColumn {
        name: c.name.clone(),
        type_name: c.type_name.clone(),
        not_null: !c.nullable,
        default: c.default.as_ref().map(|(d, _)| d.clone()),
        fill: match (&c.computed, &c.identity) {
            (Some((e, true)), _) => ColumnFill::Stored(e.clone()),
            (Some((e, false)), _) => ColumnFill::Virtual(e.clone()),
            // An identity takes a value only under `SET IDENTITY_INSERT … ON`.
            (None, Some(_)) => ColumnFill::IdentityAlways,
            // A `rowversion` (its type is `timestamp`) or a period column: the server sets it.
            (None, None) if c.period.is_some() || c.type_name == "timestamp" => ColumnFill::ServerSet,
            (None, None) => ColumnFill::Default,
        },
        enum_labels: Vec::new(),
        // The code page of a type of one is the character set of its values.
        collation: c.text_collation.clone().map(|name| Collation {
            name,
            charset: c.code_page.map(|p| p.to_string()),
            deterministic: true,
        }),
        invisible: c.hidden,
        base_type: c.base_type.clone(),
        money: None,
        unpadded: c.unpadded,
        inherited_default: c.bound_default.clone(),
        reads: c.reads,
    }
}

/// The structure of table (or view) `schema.table`, from the catalogue alone. A foreign key not
/// known whole is left out, and the Foreign Keys group marked not known whole (`hidden`).
pub(crate) async fn structure(conn: &mut Conn, schema: &str, table: &str) -> Result<TableStructure, DbError> {
    let o = object(conn, schema, table).await?;
    let cols = columns(conn, o.id).await?;
    let mut s = TableStructure::new(if o.view { RelationKind::View } else { RelationKind::Table });
    s.columns = cols.iter().map(structure_column).collect();
    let ixs = indexes(conn, o.id).await?;
    if !o.view {
        match estimates(conn, o.id).await? {
            Some(e) => (s.estimated_rows, s.total_bytes) = e,
            // Not known: the explorer keeps those of the schema's list.
            None => s.estimates = false,
        }
        let fks = foreign_keys(conn, o.id).await?;
        if !fks.unseen.is_empty() {
            s.hidden.push(StructureGroup::ForeignKeys);
        }
        s.foreign_keys = fks.keys;
        s.checks = checks(conn, o.id, &cols).await?;
    }
    for ix in &ixs {
        let key = |ix: &IndexRow| KeyConstraint {
            name: ix.name.clone(),
            columns: ix.keys.iter().map(|(c, _)| c.clone()).collect(),
            definition: ix.constraint().unwrap_or_default(),
        };
        if ix.primary {
            s.primary_key = Some(key(ix));
        } else if ix.unique_constraint {
            s.unique_constraints.push(key(ix));
        }
    }
    // An indexed view's indexes too.
    s.indexes = ixs.iter().map(|ix| index_of(ix, schema, table)).collect();
    s.triggers = triggers(conn, o.id).await?.into_iter().map(|(t, _)| t).collect();
    unchanged(conn, schema, table, &o).await?;
    Ok(s)
}

/// An index of the structure.
fn index_of(ix: &IndexRow, schema: &str, table: &str) -> Index {
    Index {
        name: ix.name.clone(),
        columns: ix.keys.iter().map(|(c, _)| quote_ident(c)).collect(),
        options: ix.keys.iter().map(|(_, desc)| if *desc { "DESC".to_string() } else { String::new() }).collect(),
        include: ix.include.iter().map(|c| quote_ident(c)).collect(),
        key_columns: ix.keys.iter().map(|(c, _)| Some(c.clone())).collect(),
        include_columns: ix.include.clone(),
        unique: ix.unique,
        method: ix.kind.to_ascii_lowercase(),
        predicate: ix.filter.clone(),
        primary: ix.primary,
        constraint: ix.primary || ix.unique_constraint,
        valid: !ix.disabled,
        definition: ix.statement(schema, table),
    }
}

/// The keys of table `schema.table` that make an order of its rows total, with its columns: its
/// primary key, and its unique indexes without a filter whose keys are all `NOT NULL` (a unique
/// index compares its keys by their columns' collations, as a sort by the columns does).
pub(crate) async fn order_keys(conn: &mut Conn, schema: &str, table: &str) -> Result<OrderKeys, DbError> {
    let o = object(conn, schema, table).await?;
    let cols = columns(conn, o.id).await?;
    let mut out = OrderKeys::default();
    let mut fk_columns: Vec<String> = Vec::new();
    if !o.view {
        let not_null = |name: &str| cols.iter().any(|c| c.name == name && !c.nullable);
        for ix in indexes(conn, o.id).await? {
            let keys: Vec<String> = ix.keys.iter().map(|(c, _)| c.clone()).collect();
            if ix.primary {
                out.primary_key = keys;
            } else if ix.unique
                && ix.filter.is_none()
                && !ix.disabled
                && !keys.is_empty()
                && keys.iter().all(|k| not_null(k))
            {
                out.unique_not_null.push(keys);
            }
        }
        // A key not known whole is a foreign key of its columns all the same.
        let fks = foreign_keys(conn, o.id).await?;
        fk_columns = fks.keys.into_iter().map(|fk| fk.columns).chain(fks.unseen).flatten().collect();
    }
    out.columns = Some(
        cols.iter()
            .map(|c| CatalogColumn {
                name: c.name.clone(),
                type_name: c.type_name.clone(),
                not_null: !c.nullable,
                primary_key: out.primary_key.contains(&c.name),
                foreign_key: fk_columns.contains(&c.name),
                invisible: c.hidden,
                json: false,
            })
            .collect(),
    );
    unchanged(conn, schema, table, &o).await?;
    Ok(out)
}
