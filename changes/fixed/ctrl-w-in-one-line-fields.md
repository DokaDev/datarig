- `Ctrl+W` typed in the explorer's `/` filter, the `LIMIT` field of a table tab, the Monitor
  tab's `/` filter or the cell editor closed the tab instead of editing the field, and what was
  typed was lost (with no pending changes, the tab closed without a question). In every field of
  one line, dialogs included, `Ctrl+W` now deletes the word before the cursor, as it does in the
  editor's Insert mode; in a masked field, such as a password, it deletes everything before the
  cursor. Outside text input it still closes the tab.
