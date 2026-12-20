- A statement's result shown while its rows were still coming in (its tab picked during a run)
  no longer stops getting rows: it now gets every page.
- SQL Server: a long result whose batch fails after it keeps its last page, and rows read before
  an error in the middle of a batch are kept.
