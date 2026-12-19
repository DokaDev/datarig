- A commit after a `SAVEPOINT` or `RELEASE` run in a table tab that applied changes now marks
  the other tabs of the table as changed. Only `ROLLBACK TO` a savepoint still leaves them
  unmarked, since it may have undone the changes.
