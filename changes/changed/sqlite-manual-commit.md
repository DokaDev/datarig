- SQLite: `commit = "manual"` in an environment now holds for SQLite files too, as on the other
  databases. **Writes to them wait for your commit** (`Space x c`); until 0.64 each one committed by
  itself whatever the environment said. While such a transaction is open no other program can write to
  the file. The first one says so once. To keep the old way, use an environment with
  `commit = "auto"` for those profiles.
