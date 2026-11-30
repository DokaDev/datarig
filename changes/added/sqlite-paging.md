- SQLite: a result with more rows than a page lets the file go once its first page is read,
  so other programs may write to the file while you look at it; the next page runs the
  statement again. A result held open, or read inside your own transaction, keeps the file
  until it is read to its end.
