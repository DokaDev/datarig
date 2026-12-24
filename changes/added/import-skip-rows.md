- An import can skip the rows whose key is in the table already, instead of stopping at the first one:
  choose the key at **If a key is there already**, below the columns. The review says how many rows go in
  and how many are skipped before anything is written. Only the key is compared: the other columns of a
  skipped row are neither compared nor changed. The keys are looked up again as the rows go in, and if any
  of them has changed by then, no row is kept.
