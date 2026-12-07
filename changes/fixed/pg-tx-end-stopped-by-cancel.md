- PostgreSQL: a ROLLBACK or COMMIT of your transaction that a cancel stopped (a second signal of
  one asked earlier) now says so, that the transaction is still open and aborted, and which key
  rolls it back again; before, the server's `canceling statement` error was all it said. An
  Apply whose own COMMIT a cancel stopped is rolled back and said to be cancelled, where it left
  an aborted transaction that refused every statement after it.
