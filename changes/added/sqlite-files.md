- SQLite files: a profile with `driver = "sqlite"` and the absolute `path` of an existing
  database file connects to it and runs statements, its results read page by page. datarig
  never creates the file, and a read-only profile opens it read-only. Based on work by @fsmw
  in #296.
