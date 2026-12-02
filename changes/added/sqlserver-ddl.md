- SQL Server DDL: the DDL view shows a view's, a procedure's, a function's and a trigger's text
  as the server keeps it, and a table's statements written from the catalogue (columns with
  identity, computed, sparse and period columns, keys, checks, foreign keys, indexes, a temporal
  table's history table, triggers), each followed by `GO`. A module made `WITH ENCRYPTION` says
  that the server gives no text for it.
- On SQL Server, `:ddl` with a text that is not a name says how SQL Server writes one: `name`,
  `schema.name` or `database.schema.name`, each part bare, in brackets or in double quotes.
