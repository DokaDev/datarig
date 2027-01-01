- SQL Server: cancelling a statement in an open transaction closed the tab's session when `XACT_ABORT` was `ON`. Now the
  session goes on, and datarig says that the transaction is over, as the server rolls it back with the cancel.
