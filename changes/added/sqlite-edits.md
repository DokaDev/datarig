- SQLite: a result's rows can be edited, deleted and added, and the changes applied in one
  transaction that holds the file for writing from its start. A row is found by its table's
  primary key (an `INTEGER PRIMARY KEY` too), a unique key of `NOT NULL` columns, or its values,
  never by the rowid; a row another program changed since it was read, or a file another program
  holds, writes nothing. A value SQLite shows the same as a value of another kind (`0x…` of bytes
  and of text, `Inf` of a float and of text) never finds a row, and is not copied as SQL.
