- A plan asked on a `mariadb` profile before its server has answered (never connected yet, or
  right after a reconnect) is asked as MariaDB's `EXPLAIN FORMAT=JSON`, so it comes back as a
  plan. It was asked as MySQL's `EXPLAIN FORMAT=TREE`, which MariaDB refuses with a syntax error.
  After a reconnect a `mysql` profile whose server was found to be MariaDB does the same, until
  the server answers again.
