- **Worth checking.** A new row in the grid showed NULL for a column that is left out and has its default from
  elsewhere: from its domain on PostgreSQL (`CREATE DOMAIN … DEFAULT …`), or bound to it on SQL Server
  (`sp_bindefault`). The server stored that default. The new row shows it now, and such a column that is `NOT NULL`
  no longer asks for a value.
