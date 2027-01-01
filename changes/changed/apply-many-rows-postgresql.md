- PostgreSQL: applying changes to many rows over a slow connection takes seconds, where it took minutes, and the rows
  are locked for as much less. With 50 ms to the server and back, 1,000 deleted rows took 126 seconds and take 1.5 now.
  Every row is still checked before anything is written, and all changes are made or none. In a table with a trigger, a
  rule or partitions, and in one that others inherit from, the changes are still written one after the other.
