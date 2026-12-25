- PostgreSQL with `paging = "hold"`: a statement that changes rows and returns more than a page of them
  (`INSERT … RETURNING`) is read to its end and committed before its result is shown. It stayed
  uncommitted while you read its pages, and nothing said so. The status bar says meanwhile that its
  changes are not committed yet, and `Ctrl+C` rolls them back.
- PostgreSQL with `paging = "hold"`: a `SELECT` that calls a function which may change rows says that
  nothing is committed until the result is read to its end or closed, and when the connection is lost
  meanwhile, datarig says that those changes were not committed.
- PostgreSQL with `paging = "hold"`: when the connection ends during the commit of a statement that
  changes rows and returns them, datarig says that whether it was committed is not known.
