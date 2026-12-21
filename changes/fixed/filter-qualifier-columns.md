- The filter dialog no longer takes the schema or the table a condition names a column through
  (`shop.status.id`) for a column of that name, so that column's values are remembered for the
  `earlier load` list as they should be.
- On SQL Server and SQLite, the filter dialog sees that a condition with an `OR` or a function names
  a column written in brackets (`[status]`): the few values such a filter loads are no longer
  remembered as the column's values without a condition.
