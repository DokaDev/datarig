- SQL Server: every result set of a batch gets a result tab of its own, in the order the server
  sent them, a procedure's (`sp_help`) and an empty one included: `Result 1` for the first,
  `Result 1.2`, `Result 1.3` for those after it. The sets after the first are read-only. A batch
  shows its first 100 result sets and counts the rest in a note.
