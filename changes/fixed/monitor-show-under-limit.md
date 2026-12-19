- The MySQL and MariaDB monitor gives the statements the server does not stop at its statement
  limit (on MySQL the status counters and the replication status, `SHOW` statements; on MariaDB
  `SHOW ALL REPLICAS STATUS`) that same limit itself, instead of the whole read's limit and a few
  seconds more. Past it the read fails as unanswered and the monitor connection opens again.
