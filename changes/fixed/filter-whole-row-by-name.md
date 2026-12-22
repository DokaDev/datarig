- On PostgreSQL, the filter dialog sees that a condition on a table's whole row by the table's name
  (`to_jsonb(users)->>'status' = 'paid'`) may be one on any column: the few values such a filter
  loads are no longer remembered as a column's values without a condition.
