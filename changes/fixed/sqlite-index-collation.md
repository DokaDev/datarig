- The structure of a SQLite table names an index's collation wherever it is not the column's own. An
  index with `COLLATE BINARY` on a `NOCASE` column takes both `a` and `A`, and nothing said so before.
