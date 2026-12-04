- SQLite: Copy as SQL and the SQL export no longer write a value as another kind of value. In a
  table that is not `STRICT`, the text `'0xABCD'` of a `BLOB` column was written as the blob
  `X'ABCD'`, the integer `1` of a column without a type (or of `BLOB` or `ANY`, or of an
  expression) as the text `'1'`, and the text `'true'` of a `boolean` column as `true` (the
  integer 1), so running the copy back changed the data. A value SQLite shows the same as a value
  of another kind is now refused and its column named, as a float's infinity already was; for
  now this refuses every blob too, which the CSV and JSON exports still write as shown. Text no
  other kind is shown as is written as text, in a `BLOB` column too, where it was refused. A
  filter by a `0x…` value of a `BLOB` column, which matched the blob only, is refused as well.
