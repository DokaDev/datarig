- Hidden columns and the choice of reading a table's invisible columns (`Space r u`) belong to
  the table tab: a change in one tab of a table no longer changes its other open tabs, and the
  filter dialog's undo only takes back that tab's own change. A new tab of the table starts from
  the last choice made in any tab of it, and a duplicated tab from the tab it copies.
- `workspace.toml` gains two keys in a table tab's entry, `hidden` and `invisible`, so that each
  tab comes back after a restart with its own hidden columns and choice. The file's version does
  not change, and older versions keep the two keys as they are.
