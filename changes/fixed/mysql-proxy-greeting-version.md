- MySQL and MariaDB behind a proxy that greets as the other engine: every session now names its
  settings as the server's own version answer says, not as the greeting does. A MariaDB server
  behind a proxy that greets as MySQL connects (before 11.1 it could not connect at all), and its
  tree and Monitor tab load (on every version they failed on an unknown `max_execution_time`);
  a MySQL server behind a proxy that greets as MariaDB connects the same way.
