- SQL Server: a `USE` typed in a statement is refused before anything is sent. It moved the
  session to another database without datarig following it, so a row edit could write into a
  table of the same name in that database.
