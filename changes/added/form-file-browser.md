- The profile form browses for the SQLite database file: `Ctrl+O` on the File field, or a click
  on its `[…]`, opens a tree of the file system that starts at the field's folder, else the
  folder datarig was started from, else your home folder. Names that look like SQLite databases
  stand out, `.` in the tree shows hidden names, and the file you pick goes into the field as its
  absolute path.
- The TLS CA file, client certificate and client key fields browse for their file the same way.
- The action `form.pick_key_file` is now called "Browse for a file"; its id and its key are
  unchanged.
