- SQLite profiles in the connection form: pick SQLite as the driver and give the database
  file's path in place of a server's host, port, user and password (no SSH or TLS settings).
  The form refuses a path that is not absolute, a `file:` name, and, on Linux and macOS, a path
  longer than SQLite opens (504 bytes); the explorer shows SQLite's icon, and a test connection
  says "local file".
