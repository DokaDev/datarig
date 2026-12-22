- More values that the server would store as others, saying nothing, are refused at the cell: bytes
  short of a `binary(n)` column's length (MySQL, MariaDB and SQL Server fill them up with zeros; the
  reason shows what they would store), text after a `uniqueidentifier` (SQL Server drops it) and a
  PostgreSQL `name` of more than 63 bytes in a UTF-8 database (the rest is cut off).
