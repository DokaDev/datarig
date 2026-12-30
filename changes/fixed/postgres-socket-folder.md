- PostgreSQL: some connections that were refused since 0.67.1, as an address that can be read in two ways, work again:
  through a socket whose folder has `@`, a space or another special character in its name, such as
  `/opt/homebrew/var/postgresql@17`; with nothing after the colon of the port (`host:/db`); with a space after a comma
  between hosts; and with a `hostaddr` beside a `host` that is only a label.
