- MySQL and MariaDB: when you change one or all of several rows that look the same, the check
  of the table's columns before the change now sees `INVISIBLE` columns. A temporary table of
  the same name with an extra invisible column, on the session that applies the change, let
  "all" change rows that differ in that column; the change is now refused, as for any other
  column the rows were not compared on.
