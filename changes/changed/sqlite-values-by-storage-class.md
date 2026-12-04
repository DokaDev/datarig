- SQLite: blobs copy and export as SQL again. SQLite now says what each value is as it is read,
  and Copy as SQL and the SQL export write it as that, whatever its column's type: a blob as
  `X'…'`, a float's infinity as `9e999`, a number bare and text as text, also where text spells a
  blob, a number or `Inf`. Since 0.47.3 such values were refused. A filter by a value, a cloned
  row and a row pasted from the grid's copy take them too, where the column stores the value as
  it is. Text that is not UTF-8 is still refused.
