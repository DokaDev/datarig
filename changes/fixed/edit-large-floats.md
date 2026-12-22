- **Worth checking.** SQL Server: some numbers from 2^54 (about 1.8e16) up to about 7e25 in a `float` column,
  written with an exponent as the grid shows them, were stored as the double next to them, and a filter by one
  did not find it: `6.811786198285142e16` became `6.8117861982851416e16`. That is about one in seventy of those with
  many digits. The grid, the copy and the export as SQL and the filter write them in full now.
- MySQL and MariaDB: the character U+6661 in a column of the character set `cp932` is refused at the cell: the
  server stores another one, U+6659, and says nothing.
- SQLite: a large number with an exponent in a `NUMERIC` or `DECIMAL` column is refused when the library would keep
  it as a whole number with other digits: `6.811786198285142e16` was kept as `68117861982851424`.
