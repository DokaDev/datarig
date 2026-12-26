- SQLite: `PRAGMA temp_store_directory = …` and `PRAGMA data_store_directory = …` are refused, as `ATTACH` is.
  They ran after a yes, and named a folder for every SQLite session of the running datarig. So is
  `PRAGMA lock_proxy_file = …` on macOS, which made files of its own and took the place of the file's locks.
- SQLite: a statement about another file or folder (`ATTACH`, `DETACH`, `VACUUM INTO` and these pragmas) is
  refused before it is sent. datarig asked first, and SQLite then said `not authorized`.
