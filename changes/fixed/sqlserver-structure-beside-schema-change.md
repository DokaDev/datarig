- SQL Server: a table's structure, its keys and its DDL read while another session has a
  schema change of another table not committed yet; they said "locked" before. The table being
  changed itself still says it is locked until the change is committed or rolled back.
