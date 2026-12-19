- SQL Server: with `paging = "no_hold"` (the default) a plain read with more rows than a page
  ends its request after the first page, so no lock is left while you read; the next page runs
  it again and skips the rows you have, as on the other databases. Results inside a transaction,
  and writes that return rows, are read to their end as before.
