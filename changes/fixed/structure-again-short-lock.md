- PostgreSQL: starting an edit and an export read a table's structure once more after half a second when the
  table is locked. They gave up at once, also when only the server's own autovacuum held the table for a moment:
  the edit was refused, and the export read the table with one statement instead of in chunks by its key.
