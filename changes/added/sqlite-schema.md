- SQLite schema tree: the explorer shows a file's `main` schema with its tables and views
  (SQLite's own `sqlite_` tables left out), each table's columns, primary and foreign keys,
  indexes, unique and check constraints and triggers, key marks on columns, and completion of
  its names. The DDL view shows an object's `CREATE` text as the file keeps it, a table's with
  its indexes and triggers. Based on work by @fsmw in #296.
