- Reading statements no longer uses up the process's thread keys. Each PostgreSQL statement
  read to judge its risk took a key for good, so after a few hundred statements in one session
  a long-running datarig could fail in a system library on macOS (some crash) and leaked memory
  on every later reading. Statements are now read on a few threads that are kept and reused.
