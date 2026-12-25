- When the connection is lost while a statement that may write runs, datarig says that it is not known
  if it was committed, and to check the data. It said only that the connection was lost, though
  PostgreSQL, MySQL and MariaDB run such a statement to its end and commit it: run again, it may put
  the same rows in twice. **After a lost connection, look at your data before you run a write again.**
- After an Apply whose result is not known because the connection was lost, the status bar keeps
  saying so. It showed for a moment only, and then just the lost connection.
