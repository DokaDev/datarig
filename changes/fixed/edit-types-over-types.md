- A value typed or pasted into a column of a type made over another one, a SQL Server
  `CREATE TYPE … FROM decimal(6,2)` or a PostgreSQL domain over `varchar(20)`, is checked at the cell as
  one of the type it is over. The server refused such a value only at the Apply, or rounded it and
  said nothing.
