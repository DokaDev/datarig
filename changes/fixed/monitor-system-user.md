- Server monitor on MySQL: when the server refuses to end or cancel another account's session, the reason says that
  `SYSTEM_USER` is needed as well as `CONNECTION_ADMIN` when that account holds it. Before, it read as if
  `SYSTEM_USER` alone would do.
