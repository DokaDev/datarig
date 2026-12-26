- SQLite: when the file is moved, deleted or replaced while it is open, datarig says so and writes nothing
  more. A write or a commit was reported as done, while the file at that path never got it. An open transaction
  stays open: its rows can be read and exported, and it can be committed when the file is back
  unchanged.
- SQLite: when files of SQLite's (`-wal`, `-shm`, `-journal`) stay beside the path of a file that was replaced
  or moved, datarig names them, also as you disconnect and quit, and opens no new connection to that path while
  they are there. A new tab, an import or a reconnect wrote the old rows over the new file. datarig never touches
  these files: [the guide](https://dokadev.github.io/datarig/guide/sqlite.html#file-gone) says what to do with them.
