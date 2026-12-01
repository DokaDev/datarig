- SQL Server 2017 and newer runs statements: a profile with `driver = "sqlserver"` (or an
  `mssql://` URL) logs in with a SQL login and runs the editor's text one `GO` batch at a time,
  so a `DECLARE`d variable reaches the statements after it in its batch; each statement in a
  batch is still checked before the batch runs, and a `GO` line with a count (`GO 2`) is refused
  with the reason instead of running its batch once.
  Results come page by page, a running statement can be cancelled, and the transaction the
  server reports, nested or rolled back by a failure, shows as open or closed. Azure SQL
  Database and Managed Instance connect too but are not tested yet.
