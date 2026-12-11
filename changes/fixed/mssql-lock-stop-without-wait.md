- SQL Server: a statement a lock stopped without any wait (`SET LOCK_TIMEOUT 0`, a `NOWAIT`
  hint) now shows the server's own error instead of saying it waited too long. An Apply that
  finds a row another session holds now says the row is locked, as on the other engines.
