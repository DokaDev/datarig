- SQLite: quitting datarig, or ending it with a signal, waits up to 3 seconds until SQLite has undone
  a transaction that is still open. Before, a large one could be left unfinished in the file, which a
  read-only profile then could not open.
