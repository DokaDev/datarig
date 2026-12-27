- When a password or SSH secret cannot be saved, datarig says that it is not saved and is only kept until you
  quit, or that it stays in the config file. Before, it only named the error.
- When the keychain fails while it saves or removes a password, or does not answer in time, datarig says that
  it does not know the outcome. For a removal it names the entry to look for. Before, it claimed that the
  password was still there.
