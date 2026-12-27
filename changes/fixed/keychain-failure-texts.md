- When a password or SSH secret cannot be saved, datarig says that it is not saved and is only kept until you
  quit, or that it stays in the config file. Before, it only named the error.
- When the keychain fails while it removes a password, datarig no longer claims that the password is still
  there: it may be gone. The message names the entry to look for.
