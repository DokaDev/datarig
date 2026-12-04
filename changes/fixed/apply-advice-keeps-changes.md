- Following an Apply refusal's advice no longer drops the pending changes: running
  `SET ANSI_WARNINGS ON` (SQL Server) or `SET SESSION sql_notes = 1` (MySQL, MariaDB) in the
  tab asked to drop them first, so the changes the Apply was for were lost. Exactly those
  settings now run without the question and the changes stay; any other statement still asks.
