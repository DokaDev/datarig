- The Monitor tab cancels a running statement on MariaDB with `performance_schema` off, as
  MariaDB ships: by the statement's query id (`KILL QUERY ID`), sent in one statement that first
  checks, on the server that runs it, that the session still runs the statement shown and that
  the monitor's connection is its own. Ending a session
  there stays refused, and the message says turning `performance_schema` on allows it.
