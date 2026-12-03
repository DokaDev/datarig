- SQL Server: text read from a `char`, `varchar` or `text` column under code page 936 or 950
  (Chinese collations) could show, copy as SQL and export other characters than the server holds
  (936's `0xA2E3`, a private-use character on the server, came out as `€`). Such a value with any
  character outside ASCII now counts as not shown whole: the grid still shows it, and copying it
  as SQL, an SQL export, a filter by its value and an edit that must find its row refuse it with
  that reason. ASCII values, the other code pages and Unicode columns are not affected.
