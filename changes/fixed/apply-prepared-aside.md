- An Apply of many long values no longer makes datarig stand still before it asks. On SQLite, 100 changes of 1 MB each
  could take from half a second to several seconds, in which no key was read. Now the status bar says `Preparing 100
  changes…`, and any key cancels before something is sent. Writing the statements also takes less time.
- When an Apply is cancelled, datarig says that the changes are still pending.
