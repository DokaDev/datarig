- A connection no longer opens by rules that another program has made stricter in the config file since
  datarig started, such as `read_only = true` set in another window. datarig looks at the file before it
  opens a session, and names the setting and its line. The same goes for another address, tunnel or
  Startup SQL, and for a file that cannot be read. Names, colours and display settings hold up nothing.
