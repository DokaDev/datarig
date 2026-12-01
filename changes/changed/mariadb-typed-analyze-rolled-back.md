- On MariaDB, an `ANALYZE <statement>` you type yourself (`ANALYZE UPDATE …`, with or without
  `FORMAT=JSON`) is now rolled back like a plan with `ANALYZE`: it measures the statement and
  keeps none of its changes. `ANALYZE TABLE` is not affected.
