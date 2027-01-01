- SQL Server: applying changes to many rows over a slow connection takes seconds, where it took minutes, and the rows
  are locked for as much less. Every row is still checked before anything is written, and all changes are made or none.
