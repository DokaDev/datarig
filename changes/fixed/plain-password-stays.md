- When a connection has its password in plain text in the config file and gets a new one, datarig now says so if
  the file could not be saved without the old one: where the new password is, and that the next start uses the
  old one. Before, it could say that the connection was saved, or that the new password was in the config file
  when it was not.
