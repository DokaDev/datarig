- On PostgreSQL, a `name` column of another collation than its own (`name COLLATE "POSIX"`) can be
  filtered by a value, edited and followed through its foreign keys, where the server failed or
  datarig refused before. One of a nondeterministic collation is refused, and the status line says
  why.
