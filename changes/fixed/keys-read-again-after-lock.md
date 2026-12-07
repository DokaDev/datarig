- Key columns that could not be read because another session held a lock are read again by
  themselves (after 2, 10 and 30 seconds), and a copy as SQL or an export that needs them reads
  them again at once and says to copy again in a moment. Before, every such copy and export was
  refused until the explorer was refreshed (`r`).
