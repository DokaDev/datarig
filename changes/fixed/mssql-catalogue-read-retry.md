- SQL Server: the explorer no longer says the tree, a table's structure or the keys are locked
  when the server held a lock only for a moment, as it does while it updates the statistics of
  its own catalogue after tables were created or dropped. A lookup asks again a few times
  within about 0.6 s; a schema change another session has not committed still shows as locked.
