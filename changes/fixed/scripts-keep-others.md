- Saving a query no longer drops the connections of queries that another datarig saved since this one
  started, and a query that is open here no longer takes back the connection that another datarig gave it.
  When both windows changed it, the one saved first stays, and the other window says so.
- When `scripts.toml` cannot be written, saving, renaming or deleting a query says that its connection was
  not saved. It is written as soon as it can be. What a later version adds to `scripts.toml` or
  `keychain.toml` stays there.
