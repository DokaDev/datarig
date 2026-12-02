- SQL Server tables can be filtered, sorted, counted and exported. The filter bar, the filter
  dialog and filter by value write T-SQL (`N'…'` text, `0x…` bytes, a pattern's `[`, `%` and `_`
  matched as typed; "contains" ignores case, "starts with" follows the column's collation), a
  limit is `OFFSET … ROWS FETCH NEXT … ROWS ONLY`, and a call of a function of your own in a
  filter is asked about first. Row and value counts give up behind another session's lock
  after 2 seconds. A table keyed by integers, exact decimals or Unicode text is exported in
  chunks by its key. Counts and exports are not run while a transaction is open in the tab,
  where an error could roll the whole transaction back.
