- MySQL and MariaDB: cancelling a count (or another read) that waits behind an open result is
  answered at once wherever it is in line, not only the first one. Before, a later one got no
  answer and the tab's connection closed after a minute, ending an open transaction.
- PostgreSQL: a cancel that reaches the server only after its statement ended no longer stops
  the next run: the next run waits until the server has taken that cancel in.
