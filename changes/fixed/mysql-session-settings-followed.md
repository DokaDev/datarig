- On MySQL and MariaDB, the check before a run follows more of the session's settings: when a
  session's settings keep datarig from reading statements reliably, every statement asks for a
  confirmation, the text runs as one statement, and datarig sends no text it cannot send
  reliably for that session. A run stops right after a statement that changes those settings
  so; run the rest on its own.
