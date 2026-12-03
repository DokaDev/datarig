- PostgreSQL behind a connection pooler: the notes about a setting made in each transaction
  instead (a read-only profile's default, a schema tab's search path, a statement that cannot
  run in a transaction, a session-level `SET search_path`) say that the setting was not applied
  at connect, rather than that the server ignored it, which was wrong when the pooler refused
  the startup options.
