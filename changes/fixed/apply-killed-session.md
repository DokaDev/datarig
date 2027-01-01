- SQL Server: when another session ends yours with `KILL` while an Apply writes, datarig now says that nothing was
  applied, or that a trigger had committed a part. Before, it said that the result was not known.
