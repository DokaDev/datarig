- SQL Server: an edit of an `nchar(n)`, `nvarchar(n)`, `binary(n)` or `varbinary(n)` column, or
  of a type of your own over one of these or over `char(n)` or `varchar(n)`, had no length
  check, so the server refused a value too long only when it was applied. Such a value is now
  refused at the cell, as for `char` and `varchar`; `nchar` and `nvarchar` count UTF-16 code
  units, so an emoji takes two.
- SQL Server: with `SET ANSI_WARNINGS OFF` run in the tab, an Apply of a value too long for its
  column reported success while the server stored it cut. An Apply under that setting now sends
  nothing and says how to turn the setting back on.
