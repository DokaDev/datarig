- [Import](https://dokadev.github.io/datarig/guide/import.html#json-files) JSON files into a table: an array of
  objects, or an object on each line. The keys are matched with the columns, and every value is checked before
  anything is written, as for CSV files. A key that a row lacks gives it the column's default, and the review says how
  many rows that is. Numbers keep every digit, arrays and objects go into `json` columns, and arrays into PostgreSQL
  arrays.
