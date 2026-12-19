- On MySQL and MariaDB, `K` beside a result the tab's session still holds (paged with
  `paging = "hold"`, or still being read) now reads the peek on a session of its own instead of
  refusing; its title says so. Inside a transaction, or when the time zone or character set
  could differ from the tab's session, it still refuses and says why.
