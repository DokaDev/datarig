- On MariaDB the server monitor cancels a session's statement (`c`) and ends a session (`X`) as
  on MySQL, with the same checks and questions. It needs `performance_schema` on, which MariaDB
  ships off; otherwise both are refused and nothing is sent.
