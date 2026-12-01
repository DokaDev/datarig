- On MariaDB, the plan with `ANALYZE` (`Space e a`, `:explain analyze`) now works: it is asked as
  `ANALYZE FORMAT=JSON` and shown as a measured plan. A write it runs is rolled back, and it is
  refused unsent when the rollback would not reach a table, as `EXPLAIN ANALYZE` on MySQL is.
