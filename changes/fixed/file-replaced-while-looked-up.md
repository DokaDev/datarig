- Windows: a file that another program replaces at the moment datarig looks it up is no longer taken for
  another one. The check for SQLite files that an earlier connection left beside a database is not passed
  over then, and a tab goes on knowing which file it shows.
- SQLite: files that an earlier connection left beside a database are also found when the new file is named
  in upper or lower case where the old one was not, on a file system that takes both for the same name.
- SQLite: when datarig cannot look a database file up, it does not connect and says so. Before, it went on
  without the check for files that were left beside it.
