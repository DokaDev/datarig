- More values that only the server refused, at the Apply, are said at the cell. MySQL and MariaDB: bytes
  and text longer than their column holds (`varbinary(n)`, `TINYTEXT`, `TEXT`, …), text that is not a
  `uuid`, a `TIME` past 838 hours. SQL Server: a `money`, `smallmoney`, `datetime` or `smalldatetime`
  out of its range, and `24:00:00` in a `time`. PostgreSQL: text with a NUL character.
- A key that is twice in a PostgreSQL `jsonb` object is said also when the object holds a number too large
  for a double.
