- PostgreSQL behind a connection pooler that refuses startup options (PgBouncer without
  `options` in `ignore_startup_parameters`): the Monitor tab, a read-only profile and a tab in
  a schema of its own now connect. The Monitor tab sends no startup options at all; the other
  sessions connect once more without them, say so once, and are read-only and in their schema
  in each transaction instead, as behind a pooler that ignores the options.
