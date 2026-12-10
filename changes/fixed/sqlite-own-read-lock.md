- SQLite: a write right after connecting (or while the explorer reads the file) no longer fails
  with "database is locked" because of datarig's own reads of the file. Without a lock wait
  limit, a statement now waits up to 250 ms for a lock; a limit you set still decides.
- SQLite: a connection whose explorer finds the file locked while it opens says it did not wait
  for the lock, instead of saying it waited too long.
