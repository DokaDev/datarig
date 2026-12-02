- SQL Server: a result's rows can be edited, deleted and added, and the changes applied in one
  transaction. A row is found by its table's primary key, a unique key of `NOT NULL` columns,
  or its values, each compared exactly (text under a binary collation and by its length, so a
  case-insensitive column never matches `'A'` for `'a'`); each row is locked as it is checked,
  and a row another session holds or changed since it was read writes nothing, without waiting.
  An identity, a computed column, a `rowversion` and a temporal table's period columns are left
  to the server, a CLR type (`geography`, `hierarchyid`) or a `sql_variant` is not written, and
  a view or a table with a trigger is not edited. A typed value with a character outside ASCII
  is refused for a `char`, `varchar` or `text` column, whose code page could store it as `?`.
  Changes are not applied while a transaction is open in the tab.
