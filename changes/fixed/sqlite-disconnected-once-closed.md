- SQLite: datarig says that a connection is disconnected, closed for being idle or deleted once its file
  is closed, not before. When that takes longer than a moment, it says that it is still closing the file.
