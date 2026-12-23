- SQLite: JSON, JSON Lines and Copy as JSON write each value as what the file holds. A number in a `NUMERIC`,
  `DECIMAL`, `BOOLEAN`, `BLOB`, `ANY` or untyped column is a JSON number (`5`), no longer the string `"5"`, and text
  that reads as a number (`'5'`) is always a string. A script that reads such values as strings needs a change.
