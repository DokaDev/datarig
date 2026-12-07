- SQLite: a read of a table's keys that fails (a file another connection locks between two
  reads) is shown as an error, instead of the table having no keys. A key written as
  `REFERENCES t` whose table `t` cannot be read is an error too, instead of a key to no
  columns. A table of a virtual-table module that is not compiled in is still left out, as
  before.
