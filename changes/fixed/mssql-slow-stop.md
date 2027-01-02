- SQL Server: over a slow connection, the export of a table failed with "the server closed the connection", and a large
  result lost the session before its first page. datarig now waits while the rest of a stopped result still arrives, and
  says how much came. `Ctrl+C` a second time closes the connection, and asks first when a transaction is open. When
  datarig closes a session itself, it says so and why.
- SQL Server, MySQL and MariaDB: a procedure or another statement that runs in your transaction may have committed it.
  When the connection was lost meanwhile, or you closed the tab, disconnected or quit, datarig said that the
  transaction was rolled back. Now it says that this is not known, and to check the data.
