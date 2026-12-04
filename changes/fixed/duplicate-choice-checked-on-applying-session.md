- One or all of several identical rows (in a table without a key) is applied only where the table
  the tab's session changes has exactly the columns the rows were found the same in. A temporary
  table of the same name with one more column (MySQL and MariaDB), or another server behind a
  proxy, could make rows that look the same differ there, and the Apply changed them anyway. The
  Apply now reads the table's columns on that session after its row checks and, when they
  differ, applies nothing and names the difference.
