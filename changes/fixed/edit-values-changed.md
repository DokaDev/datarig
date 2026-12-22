- A value typed or pasted into the grid that the server would store as another one, saying nothing,
  is now refused at the cell, with the value it would store. This had been so since the grid could
  be edited; the items below name what is checked now.
- SQL Server: a `money` with more than four digits after the point, a `datetime` between its steps
  of 1/300 s, and a `smalldatetime` with seconds. Text padded with spaces to exactly the length of
  a `char(n)` column, which is stored as typed, is no longer refused.
- MySQL and MariaDB: `0` in an `AUTO_INCREMENT` column of a new row, which became the next number.
  MySQL's `json`: a number with more digits than a double holds, and the same key twice in an object.
- PostgreSQL: the same key twice in an object of a `jsonb`, and a `money` with more digits after the
  point than the server keeps.
- SQLite: a number in a `NUMERIC` or `DECIMAL` column with more digits than SQLite keeps, and text
  such as `00123` in a column of a type it does not know (`STRING`), which became a number.
