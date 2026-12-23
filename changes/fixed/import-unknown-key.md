- When a connection is lost during the commit of an import, the query of the report could answer 0, "none is, and you can
  import again", although every row was in the table: with a unique key that is a `FLOAT`, `SET` or `TIMESTAMP` of MySQL
  and MariaDB, a `real` of SQL Server or a binary column, or with a trigger that changes the key. On SQL Server it could
  also answer 1 although no row was in: with a `varchar` key of some collations, when the table has `ss` and the file `ß`.
  The query now looks for the value as it was sent and as the key compares it, and does not go by a key that may still
  miss the row.
