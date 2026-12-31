- **Worth checking.** On MySQL and MariaDB, applying an edit could change or delete another row than the one in the
  grid. This could happen when a `TIMESTAMP` finds the row, as (part of) the primary key or in a table without a key, and
  the session's time zone was changed after the query ran, for example with `SET time_zone`, or if the query itself had
  a hint such as `SET_VAR(time_zone='+09:00')` on MySQL. The same text then stands for another moment. Now nothing is
  applied in that case, and datarig says why.
