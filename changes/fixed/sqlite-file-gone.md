- SQLite: when the file is moved, deleted or replaced while it is open, datarig says so and writes nothing
  more. A write or a commit was reported as done, while the file at that path never got it. An open transaction
  stays open: its rows can be read and exported, and it can be committed once the file is back.
- SQLite: when files of SQLite's (`-wal`, `-shm`, `-journal`) stay beside a path whose file was replaced or
  moved, datarig names them, says what they can do to the new file, and what helps. It does so as you
  disconnect and quit too. It never touches them.
