- `g d` on a cell of a foreign key column opens the row it references in a new table tab, and
  `g r` opens the rows that reference the cursor's row, each filtered to the key's columns and
  the row's values (a list asks which key when several qualify). It works on table tabs and on
  query results whose columns come from a table; when it cannot (a NULL key, a column missing
  from the result, a change not saved, a table you cannot see), the status line says why.
