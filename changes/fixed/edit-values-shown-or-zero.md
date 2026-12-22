- A number is taken as the grid shows it, also with an exponent: SQLite's `1e300` in a `STRING` or
  `DATETIME` column and SQL Server's `1.0000000116860974e-7` in a `real` one were refused, so such a row
  could not be cloned.
- SQL Server: a `float` nearer to zero than about 2.2e-308, which was stored as 0 with nothing said, is
  refused at the cell. A `datetimeoffset` may be typed with an offset of hours alone (`+09`), which the
  server refused.
- MySQL and MariaDB: `-0` and `+0` in a `YEAR` column, which were stored as 2000, are refused at the cell.
