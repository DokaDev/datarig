- SQL Server query plans: `Space e x` shows a statement's plan from the server's XML showplan
  (`SET SHOWPLAN_XML`, nothing run), and `Space e a` measures it (`SET STATISTICS XML`): the
  statement runs inside a transaction that is rolled back, and DDL, procedures and writes a
  rollback may not undo (a table with a trigger, a view, a synonym, another database's table,
  or any write of an account without `VIEW DEFINITION`) are refused with nothing sent. A
  filtered table gives the planner's row estimate.
