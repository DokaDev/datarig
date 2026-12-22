- **Worth checking.** PostgreSQL 15 and later: a value put into the grid in a column of `numeric` with a scale below
  zero, such as `numeric(5,-2)`, or above the precision, such as `numeric(3,5)`, or of a domain over one, was
  rounded and nothing said so: `1234.50` was stored as `1200`. The cell says now what would be stored.
