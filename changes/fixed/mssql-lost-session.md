- SQL Server: when the server ends a session that waits, datarig says so at once. Before, a tab went on showing `TX
  open` for a transaction that the server had rolled back, and the explorer was shown as connected while every refresh
  failed, until a disconnect.
