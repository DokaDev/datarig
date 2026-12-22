- MySQL and MariaDB: a plan asked for as the first thing a tab does (`EXPLAIN` or its measured
  form) comes back as a plan also when the server is not the one the connection is set to. It
  waits for the tab's session to say which server it is instead of failing with a syntax error.
