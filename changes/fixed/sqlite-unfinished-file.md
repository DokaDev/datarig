- SQLite: a file that another program left with an unfinished transaction, as it was killed, can be
  opened again with a profile that may write. Connecting failed with "attempt to write a readonly
  database". SQLite rolls the transaction back, and the status line and Messages say so. A read-only
  profile, Test, and a file or folder that may not be written say what is wrong instead.
