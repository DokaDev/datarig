- SQL Server: edits of `char`, `varchar` and `text` columns in code pages 936 and 950 (Chinese)
  and 437 and 850 (DOS) take every character the server keeps there, checked against tables
  read from SQL Server itself, where they took ASCII alone. A character the server would store
  as `?` or as another one is still refused, naming it.
