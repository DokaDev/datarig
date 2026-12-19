- The Monitor tab cancels a running statement on MariaDB with `performance_schema` off, as
  MariaDB ships: by the statement's query id (`KILL QUERY ID`), only when the session still runs
  the statement shown and the server gives the monitor its own connection id. Ending a session
  there stays refused, and the message says turning `performance_schema` on allows it.
