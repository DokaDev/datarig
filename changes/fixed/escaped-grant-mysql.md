- MySQL: `EXPLAIN ANALYZE` of a statement that writes could run on a table with a trigger that your account can't see,
  when `TRIGGER` was granted on the database, but another grant that fits its name, a role, or the moment of the grant
  kept it from your session. What the trigger writes outside of transactions would have stayed. Now it is refused
  unless datarig can be sure.
- MySQL, MariaDB: a grant on a database whose name is written with an escaped underscore (`my\_db`) is recognised, so
  that `EXPLAIN ANALYZE` of a statement that writes is no longer refused for it on MySQL.
