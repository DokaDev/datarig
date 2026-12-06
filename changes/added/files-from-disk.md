- `.sql` files from anywhere on disk open in tabs of their own: `:e <path>` (the `:` line
  completes the path) and `Space f o` open one, `Ctrl+S` and `:w` save it only when asked,
  `:w <path>` and `Space f a` save a tab as a file, and `:e!` reloads it. `*` and the status line
  show text that is not in the file yet; that text is kept, so quitting asks nothing and the next
  start brings it back, and closing the tab asks. Files changed on disk are reloaded or asked
  about, read-only files open and refuse saves with a hint, and UTF-8 and UTF-16 files keep their
  encoding and line endings. See the new Files guide.
