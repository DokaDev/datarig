- When one statement commits the open transaction and begins another (`EXEC` on SQL Server, `CALL` on MySQL and
  MariaDB), datarig says so, with how many earlier changes were kept or rolled back. Before, it went on counting as if it
  was the same transaction, and `:rollback` said that changes were rolled back which had been committed. For the new
  transaction it gives no number, as it can't know what that statement changed in it.
