- SQLite: a column that declares its collation twice (`COLLATE NOCASE COLLATE BINARY`) is read
  by the last one, as SQLite compares it. The first was used, so a table view without a primary
  key could take a unique key that compares otherwise than the column as its rows' order.
