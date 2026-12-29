- **Server monitor for SQL Server** 2017 and later: `M` on a connection shows its load, its sessions with what each
  runs and waits for, and who waits for whom as a tree, with the table and index they wait for. `X` ends a session,
  only if it is still the one shown, and says how far its rollback is. The login needs
  `VIEW SERVER PERFORMANCE STATE` (`VIEW SERVER STATE` before SQL Server 2022), and `ALTER ANY CONNECTION` to end a
  session. See [Server monitor](https://dokadev.github.io/datarig/guide/monitoring.html).
