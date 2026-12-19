- SQL Server: the explorer lists every database the login may open, and a tab moves to another
  with `:use` or "Database and schema…", its completion and result keys following it. Names
  without a schema still resolve in the user's default schema, then `dbo`: the tab says so
  when it names another schema.
