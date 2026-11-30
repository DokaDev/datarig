- SQLite tables: the filter bar, the filter dialog, filter by value, value counts, the row
  count and export work on SQLite. A table keyed by whole numbers, text or bytes is exported in
  chunks by its key, so the file is not held while the export is written. A pattern that
  ignores case takes only ASCII letters with a case, as SQLite folds no others.
