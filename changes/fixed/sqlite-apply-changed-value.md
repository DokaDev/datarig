- **Worth checking.** On SQLite, applying an edit could overwrite, without a word, a value that another program had
  changed since it was read. This happened when the cell held bytes, text that is not UTF-8 or text that looks like
  `0xC9A1`, and for any value in a `BLOB` or `REAL` column or in a column without a type. Now nothing is applied then,
  and datarig says that the row was changed, as for other values. Deleting a row checks these values too.
- On SQLite, a cell with a long text (over about 130,000 characters) can be edited, and its row deleted, as can a row
  with hundreds of columns. Before, datarig said that it can't apply the change, or SQLite refused it.
