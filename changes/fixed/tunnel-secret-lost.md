- Changing where the password or key passphrase of an SSH tunnel is kept no longer deletes it. For the tunnel
  of a connection itself this happened each time the secret field was left empty, and for every tunnel when
  the new place could not be written. Now the secret is written to its new place first. If that fails, nothing
  changes, and datarig says so. **If a connection asks for its tunnel's password or passphrase since you changed
  where it is kept, it was deleted: type it once more and save it.**
- When the password of a connection and the secret of its own tunnel change their place in one save, both move,
  or neither does.
- When saving a form removes a stored password or SSH secret, datarig says so.
