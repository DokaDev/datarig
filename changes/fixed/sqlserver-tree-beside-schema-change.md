- SQL Server: the explorer lists a schema's tables and views while another session holds a
  schema change not committed yet, instead of saying it is locked. The objects being made,
  renamed or altered are counted on a dim "⟳ N changing" line, never by name; a table being
  dropped stays hidden until the drop ends.
