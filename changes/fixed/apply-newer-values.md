- **Worth checking.** On PostgreSQL, applying an edit could overwrite, without a word, a value that another program
  had changed since it was read, and a delete could remove a row that had changed. This happened for many types:
  floating-point numbers, `numeric` without a scale, `json`, `jsonb`, `xml`, arrays, `interval`, network addresses,
  `money`, ranges, composite types, domains and more. Now every column is checked, whatever its type. If a value was
  changed, nothing is applied and datarig says so.
- **Worth checking.** In a table without a key, or when the result does not show the key, a change could go to
  another row: if the row you read was deleted meanwhile and another one had the same values in the columns that
  datarig compared, that one was changed or deleted instead. This could happen on every database, on SQLite only when
  a cell was edited. Now every column of such a row is checked. If one cannot be compared, nothing is applied and
  datarig says why.
- SQLite: a row whose primary key is NULL is checked in the same way, as several rows may have such a key. If a very
  long value is compared in parts only, the Changes tab now says so.
- MySQL, MariaDB and SQL Server do not check some types yet, such as floating-point numbers and JSON. datarig now says
  before the changes are applied how many columns are not checked, and the Changes tab names them. A value that became
  NULL, or was NULL when it was read, is noticed on every database.
- SQL Server and MariaDB: a row with a computed column such as `GETDATE()` or `NOW()` can be deleted. Before, datarig
  always said that the row had been changed.
- SQL Server: a masked column no longer keeps you from changing or deleting a row.
- PostgreSQL: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't apply
  the change.
