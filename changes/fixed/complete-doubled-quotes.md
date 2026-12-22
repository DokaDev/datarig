- Completion offers a column whose name holds the quote character once that is typed doubled
  (`"a""b`, `` `a``b `` or `[a]]b`), in the editor and in the `WHERE` and `ORDER BY` fields, and
  names typed after `[` on SQL Server and SQLite also when `]` is already there.
- In the `ORDER BY` field, completion after an opening quote offers columns in any case, as it does
  without one and as the `WHERE` field does. Those in the case you typed come first.
