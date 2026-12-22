- On SQL Server, a column typed in another case than the table's (`offset` for `Offset`) is found in
  the filter's `ORDER BY` and in the conditions the filter dialog reads, where the database ignores
  the case of names, as most do. In a database that tells case apart it stays an unknown column.
