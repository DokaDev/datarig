- SQLite: `VACUUM` works. It always failed with `authorization denied`, as SQLite builds the new file in
  a temporary database of its own, and datarig refuses every `ATTACH`. Only that database is let
  through, and only while `VACUUM` runs: `ATTACH`, `DETACH` and `VACUUM INTO` are refused as before.
