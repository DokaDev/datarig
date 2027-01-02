- When a connection has one password in the config file and another one in the keychain or the secrets file, datarig asks
  which one stays, once the server took the one in the file. `y` puts it in the store in place of the other and takes it
  out of the file; `Enter` keeps both. Before, both were kept and nothing was said again after the start.
