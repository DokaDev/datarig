- A commit that a cancel stopped on PostgreSQL said both that the transaction is still open and that
  the server rolled it back. It says only the first now: it is open, and the key that rolls it back.
- A commit that MySQL, MariaDB or SQL Server refused, for example as the server had become
  read-only, no longer adds in Messages that the cause was "a deadlock or a lock wait timeout".
- When a server says that a transaction is still open after a commit or rollback it refused,
  datarig says that it is open and how to end it.
