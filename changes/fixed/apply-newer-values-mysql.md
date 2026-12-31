- **Worth checking.** On MySQL and MariaDB, applying an edit could overwrite, without a word, a value that another
  program had changed since it was read, and a delete could remove a row that had changed. This happened for `FLOAT`,
  `DOUBLE`, spatial types, text in the character sets `sjis`, `cp932`, `gbk`, `euckr` and `latin2`, `JSON` on MySQL,
  and `UUID`, `INET4` and `INET6` on MariaDB. Now every column is checked, whatever its type. If a value was changed,
  nothing is applied and datarig says so.
- MySQL, MariaDB: the server rounds a `FLOAT` to about six digits. Only these are checked, and datarig says so before
  the changes are applied.
- MySQL, MariaDB: a cell with a very long text can be edited, and its row deleted. Before, datarig said that it can't
  apply the change.
