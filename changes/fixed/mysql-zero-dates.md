- MySQL, MariaDB: the check of an import names a date with a zero month or day, such as `0000-00-00`, that the
  session's `sql_mode` refuses. Such a file was said to be fine, and the server then refused it; with rows
  skipped by a key of dates, the check ended without a reason.
