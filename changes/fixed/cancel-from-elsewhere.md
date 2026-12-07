- A query stopped by a cancel you did not ask for (another session's `pg_cancel_backend`, or
  the server's own timeout) now says so, instead of "Query cancelled" as if you had cancelled
  it.
