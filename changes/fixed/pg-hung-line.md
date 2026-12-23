- PostgreSQL: on a network that hangs, a connection is closed 2 seconds after you disconnect, and 10
  seconds after a cancel that nothing answers. It stayed open until you quit, although the app said that it
  was closed. The cancel of a statement that was still running is sent again for up to a minute, so
  that its locks go once the network is back.
- After a disconnect or a closed tab, the app no longer says that the open transaction was rolled back or that the query
  was cancelled: the server does that once it sees the connection end. When a cancel had no answer, it
  says that neither could be confirmed.
