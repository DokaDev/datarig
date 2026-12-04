- SQL Server: Copy as SQL and the SQL export wrote a `datetime` or `smalldatetime` as
  `N'2026-01-02 10:00:00.000'`, which the server reads by the session's language: run back under
  `SET LANGUAGE British` it stored 1 February, and failed for a day after the 12th. Every date and
  time is now written with a `T` (`N'2026-01-02T10:00:00.000'`), which every language reads the
  same, as edits already wrote it. A `sql_variant` value was written as text (`N'5'` of an `int`
  5), so running the copy back stored `nvarchar` values; such a value is now refused and its
  column named, and the SQL export keeps the rows before it. The CSV and JSON exports still write
  it as shown.
