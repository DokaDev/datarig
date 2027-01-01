- MySQL, MariaDB: deleting many rows over a slow connection takes seconds, where it took minutes, when they are found
  by the primary key, and the rows are locked for as much less. Changing many cells takes about half the time: the rows
  are checked together, and written one after the other as before.
