- Columns that `SELECT *` leaves out (`INVISIBLE`, on MySQL 8.0.23 and later and MariaDB) are
  marked `invisible` in a table's structure, and a table tab names them once in the status line.
  Table reads, copies and exports are unchanged.
