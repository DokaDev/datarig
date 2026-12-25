- SQLite: inside a transaction, `PRAGMA foreign_keys = …` and `PRAGMA journal_mode = …` change nothing,
  and SQLite does not say so. datarig refuses them there now and says to commit or roll back first,
  as it does for `VACUUM`, `PRAGMA synchronous = …` and `PRAGMA wal_checkpoint`, which fail there.
