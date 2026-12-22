- **Worth checking.** SQL Server: a column made under `SET ANSI_PADDING OFF`, as old scripts did, drops the spaces
  at the end of a `varchar(n)` value and the zero bytes at the end of a `varbinary(n)` one, and the same in a
  `char(n)` or `binary(n)` that takes NULL. The grid took such a value and went on showing it as typed. The cell
  says now what would be stored. To find these columns, look in `sys.columns` for the ones of these types whose
  `is_ansi_padded` is 0. Such a `binary(n)` also takes fewer bytes than its length now, as it is not filled up.
