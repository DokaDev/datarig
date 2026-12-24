- When the server refuses a row of an [import](https://dokadev.github.io/datarig/guide/import.html), the report names
  that row and its line, and no longer up to 1,000 rows of which it is one. Where another row could be meant, it still
  names the rows of the statement: for a table with a trigger, a foreign key to itself or a check that calls a function
  of your own, and often for a key that is taken after the first 1,000 rows (SQL Server: 100).
