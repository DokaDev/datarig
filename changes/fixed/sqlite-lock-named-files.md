- SQLite: a certificate, a key or a theme that is an open database file no longer drops its lock, and a
  save or an export does not replace the `-wal` or `-journal` file of an open database, which can hold
  rows that were saved already.
