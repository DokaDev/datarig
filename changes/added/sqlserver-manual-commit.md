- SQL Server: manual commit (`commit = "manual"`). A transaction opens right before the first
  statement that may write and stays open until you commit or roll it back, with the same keys
  and dialogs as on the other databases; a run that opened it and failed rolls it back, and a
  transaction the server ends by itself (`XACT_ABORT`, a procedure that commits) is said so.
