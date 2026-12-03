- MySQL and MariaDB behind a proxy that greets as the other engine: each chunk of a table's
  export now carries its lock wait in the server's own form, as a count does. On MariaDB behind
  a MySQL greeting a chunk could wait for another session's lock as long as the session's own
  lock wait (MariaDB read the bound as a comment); on MySQL behind a MariaDB greeting the export
  failed with a syntax error.
