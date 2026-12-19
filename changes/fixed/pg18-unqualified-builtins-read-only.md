- On a read-only PostgreSQL profile the built-ins PostgreSQL 18 adds run without their schema
  (`uuidv7()`) when the tab's session reported PostgreSQL 18 or later and reaches the server
  directly. Behind a pooler, or on an older server, they still need `pg_catalog.`.
