- SQL Server 2017 and newer runs statements: a profile with `driver = "sqlserver"` (or an
  `mssql://` URL) logs in with a SQL login, runs each statement as one batch, so a `DECLARE`d
  variable reaches the statements after it in the same batch, and cuts batches at `GO` lines.
  Results come page by page, a running statement can be cancelled, and the transaction the
  server reports, nested or rolled back by a failure, shows as open or closed. Azure SQL
  Database and Managed Instance connect too but are not tested yet.
