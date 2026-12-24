- MariaDB: a column made with `COMPRESSED` can be filled by an import, and a cell of one says at
  once that a value is too long. The type was not recognised, so an import left the column out and
  the cell left the check to the server. The same goes for dates and times kept in MariaDB's older
  format, which the server shows as `datetime /* mariadb-5.3 */`: an import fills them too.
