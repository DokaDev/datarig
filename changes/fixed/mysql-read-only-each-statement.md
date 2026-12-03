- Read-only MySQL and MariaDB sessions confirm their read-only mode after every statement, with a
  short request of their own, so it holds for every statement as the profile says; a session
  that has lost it is closed.
