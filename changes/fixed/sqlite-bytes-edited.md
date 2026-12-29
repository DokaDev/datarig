- SQLite: editing a cell whose column takes text but that holds bytes (shown as `0x…`) no longer
  stores those characters in place of the bytes. The editor starts empty there and says why, and with
  nothing typed the value stays. Rows selected with such a cell are safe in the same way.
