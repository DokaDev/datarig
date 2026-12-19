- SQL Server: while a transaction has more than one level (a `BEGIN TRANSACTION` inside an open
  one), the status bar shows how many (`@@TRANCOUNT`), since a `COMMIT` then ends only the
  innermost one.
