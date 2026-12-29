- SQLite: the Excel export writes a number as a number cell whatever the type of its column, so that
  Excel adds it up. Numbers in `NUMERIC`, `DECIMAL`, `BOOLEAN` and `BLOB` columns, and in columns
  without a type, were text cells before. Text that spells a number stays text, and so does a number
  with more digits than Excel keeps.
