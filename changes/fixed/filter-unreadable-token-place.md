- A table filter with a token the server cannot read (a backslash outside a string on
  PostgreSQL, SQLite and SQL Server, among others) is refused with that reason and the token
  marked, as MySQL and MariaDB already did for a trailing backslash.
- A table filter holding a parameter (PostgreSQL's `$1`; SQLite's `?`, `$a`, `@a` and the like,
  also one left open such as `$a(`) is refused at the parameter before anything is sent, instead
  of failing on the server or taking the parenthesis the app writes after the filter.
