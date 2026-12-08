- SQL Server: a table's structure and its DDL read while another session has a
  schema change of another table not committed yet; they said "locked" before. The table being
  changed itself still says it is locked until the change is committed or rolled back. Beside a
  table made or dropped, or a column or an index added, the table's estimates of rows and size
  are those of the schema's list.
