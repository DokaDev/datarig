- SQL Server: when such a trigger began a transaction and left it open, datarig said that the changes were applied, though
  they were not committed and went with the session. Now the Apply fails and nothing is applied.
