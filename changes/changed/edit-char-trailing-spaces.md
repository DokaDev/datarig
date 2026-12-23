- PostgreSQL `character(n)` and SQL Server `nchar(n)`: text that ends in spaces is taken only when it fills the
  column, as `char(n)` of SQL Server has it already. The server fills a shorter one up with spaces, so `x` and `x` with
  a space after it became the same value, and nothing said so.
