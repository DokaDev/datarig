- SQLite: a value for `PRAGMA hard_heap_limit`, `soft_heap_limit` and `count_changes` is refused, with
  the reason. The limits hold for the whole program, so a hard one set in a console could make other
  SQLite connections fail with "out of memory". With `count_changes` on, datarig could not apply
  edits. All three can still be read.
