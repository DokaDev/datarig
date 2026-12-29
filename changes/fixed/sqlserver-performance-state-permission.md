- SQL Server 2022 and later: after a lost connection, datarig can ask whether the lost session is still on the
  server also when the login holds only `VIEW SERVER PERFORMANCE STATE`. It took such a login for one that sees
  its own session only.
