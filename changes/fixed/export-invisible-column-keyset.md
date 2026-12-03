- MySQL and MariaDB: exporting every row of a table tab whose table has an `INVISIBLE` column
  reads the table in chunks by its key, as for any other table, instead of running its whole
  statement once.
