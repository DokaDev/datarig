- SQLite: `Ctrl+C` on a write asks first when it would take earlier changes of your open transaction
  with it, as SQLite can only stop a write by rolling back the whole transaction. The messages about a
  transaction that ended, a locked file and a file that changed meanwhile no longer speak of a server.
