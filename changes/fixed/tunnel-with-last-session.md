- The SSH tunnel of a connection closes with the last session through it: also when the explorer's session had ended
  before, when `idle_disconnect` closes the last one, and after a password command that failed. A server monitor that
  still reads keeps it open. When the server ended the last session, it stays for the next connect, until
  `idle_disconnect` or a disconnect.
- A statement in a new tab, run while a connection that had closed for being idle still opens its tunnel again, waits for
  the tunnel. Before, it failed with "the tunnel to the server is closed".
