- `K` on a cell peeks at the rows a foreign key links, right below the row, without opening a
  tab: the row the cell's key references, or the rows that reference the cursor's row. The peek
  reads at most 100 rows on the tab's own session, has its own cursor, views and copies its cells,
  reads again with `r`, opens its rows in a tab with `g d` or `g r`, and closes with `Esc`.
- A foreign key column's values are drawn in a new theme colour, `link`, set in every built-in
  theme and overridable in a theme file; where `K` acts on the cursor's cell its value is
  underlined and the hint line offers it.
