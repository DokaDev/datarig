- **Worth checking.** SQL Server: when a trigger of another table, reached by a cascade, committed while changes were
  being applied and the Apply then failed or was cancelled, datarig said that nothing was applied, though a part of the
  changes had stayed. Now it says so, and asks before it applies them again. When the connection is lost in the middle of
  a change, it says that the result is not known.
