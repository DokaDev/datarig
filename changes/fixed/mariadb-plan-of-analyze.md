- On MariaDB, asking for the plan of a statement that starts with `ANALYZE`
  (`ANALYZE SELECT …`) says that it is a request for a plan already and names the key that runs
  it, instead of sending a statement the server refuses as a syntax error.
