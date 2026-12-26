- SQLite: disconnecting or quitting moves the last committed rows from the `-wal` file into the database. They
  could stay in the `-wal` file: nothing was lost while the two files stayed together, but a copy of the database
  alone lacked them, and a file that took its place was overwritten with the old rows. When another program is
  using the file they have to stay: datarig then says so, and does not open another file in that place.
