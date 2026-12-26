- SQLite: the status bar says `file locked` while your open transaction holds the file's write lock. A
  write in another tab that waited for it names the tab that holds the file, and an import into the
  file is refused at once instead of failing after a wait.
