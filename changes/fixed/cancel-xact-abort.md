- SQL Server: cancelling a statement in an open transaction closed the tab's session when `XACT_ABORT` was `ON`. Now the
  session goes on, and datarig says how many changes are gone, as the server rolls the transaction back with the cancel.
