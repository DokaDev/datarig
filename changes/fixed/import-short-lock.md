- PostgreSQL: an import waits up to 2 seconds for a table that is locked, before it says so. It gave up at
  once, also when only the server's own autovacuum held the table for a moment, as it does soon after an
  import that failed or was cancelled.
