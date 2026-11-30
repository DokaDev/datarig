- SQLite plans: the plan action asks SQLite for `EXPLAIN QUERY PLAN` of the statement, which
  never runs it, and shows its steps as a tree, as the `sqlite3` shell draws them. SQLite gives
  no cost, row estimate or time, so the plan shows its steps only (Tree, Boxes and Raw), the plan
  with `ANALYZE` is refused, and a filtered table offers the exact count but no estimate. A typed
  `EXPLAIN QUERY PLAN` is shown as a plan too.
