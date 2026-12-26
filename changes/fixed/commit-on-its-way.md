- Closing a tab, disconnecting or quitting while a commit was on its way said that the transaction would
  be rolled back, and the commit could still be carried out. datarig now offers to wait for it or, on a
  SQLite file, to stop it and roll back.
- SQLite: `Ctrl+C` stops a statement or a commit that waits for a lock at once, and not at the end of
  the lock wait.
- An Apply that ended the whole transaction (a trigger's `RAISE(ROLLBACK)`, a deadlock) says in the
  status line how many earlier changes went with it, not in Messages alone.
- SQLite: an Apply that waited for a file another tab holds names that tab.
- SQLite: a commit that failed or was stopped because the file is being read says that no program can
  read the file until you commit again or roll back, and names the tab when one of yours reads it.
- A session that closes while its commit is on its way to the server no longer says that the server
  rolls back: whether the commit was kept is not known.
- PostgreSQL: after `COMMIT AND CHAIN` the status bar counts the changes of the new transaction only.
