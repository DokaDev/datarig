- On MySQL and MariaDB, a tab's first run that its session may read differently from the profile's
  other session now waits for the tab's session to connect and is checked for that one. You no
  longer have to run it a second time. The status line says it waits, and `Ctrl+C` cancels it.
