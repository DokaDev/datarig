- **Worth checking.** PostgreSQL: a table with a rule (`CREATE RULE … DO INSTEAD`) that makes the change in another
  table and gives the row back: the grid said a new, changed or deleted row was applied, though this table stayed as
  it was and the other one was changed. Such a change is refused now, with the name of the rule. `SELECT * FROM
  pg_rules` lists the rules of your tables.
