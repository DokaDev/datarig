- SQL Server: a foreign key to a table the user cannot see is no longer dropped silently. The
  Foreign Keys group of the structure says it is not known whole, the key still marks its
  columns, and the table's DDL, which would be written without the key, is refused with the
  reason.
