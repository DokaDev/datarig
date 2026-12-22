- PostgreSQL: a cancel that reached the server after it had parsed a statement and before it ran
  it was lost, and the statement ran to its end. It now stops the run before the statement is
  sent, an export too, and what the run did in a manual commit transaction is undone as with any
  other cancel.
