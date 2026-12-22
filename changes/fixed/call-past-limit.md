- On MySQL and MariaDB, a `CALL` whose result set is larger than `spill_limit` runs to its end. Under
  `paging = "hold"` and inside a transaction it was stopped at the limit, and what the procedure
  does after that result set was not done, with nothing said. If you ran such a procedure, it is
  worth checking that it did all of its work.
