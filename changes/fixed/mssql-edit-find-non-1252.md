- SQL Server: an edit now finds its row by the text of a `char` or `varchar` column in any code
  page. Text with characters outside code page 1252 (a `_UTF8`, Korean or Cyrillic collation,
  for example) found no row, so updating such a cell or deleting such a row was refused.
