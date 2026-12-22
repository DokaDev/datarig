- A CSV or TSV file of a result with one column keeps its last row when that row is NULL. The row
  was counted in the message and missing from the file. An empty text in a TSV file, or in a CSV
  file with `quote=never`, was lost the same way.
- Copying cells of one column whose last is NULL or empty, and pasting them with the terminal's
  paste, gives as many values as were copied. Two cells came back as one value, which filled
  every selected cell.
