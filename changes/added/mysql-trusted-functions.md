- A read-only MySQL or MariaDB environment can allow functions that are not built-ins with
  `read_only_functions`, as PostgreSQL environments already could: a bare name allows that
  function unqualified and in any database, a name with its database only calls written with
  that database, the function's name in any case, and names may be quoted with backticks
  (``"app.`my fn`"``). The server still refuses their writes, and a function that turns the
  session's read-only off ends the session. A refused call names `read_only_functions`, and
  `:session` lists what is allowed. `CALL` and `EXPLAIN ANALYZE` of such a function stay
  refused.
