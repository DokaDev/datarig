- SQL Server: a statement for which the server sends nothing for more than 30 seconds no longer loses the
  session and its open transaction. It happened while a statement waited for a lock, or worked that long before
  its first row, also when it saved cell edits. A statement runs for as long as it takes now, and `Ctrl+C`
  cancels it.
