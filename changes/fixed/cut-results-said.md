- A result that keeps only its first rows, as its temporary file reached `spill_limit` or could not be
  written, now always says so, on its tab and in Messages. For a statement before the last of a run,
  and for the result sets after the first of a SQL Server batch, nothing was said, and an export of
  `All rows` wrote the rows kept as if they were all. If you exported such a result of more than
  1 GB (or of the limit you set), it is worth checking the file.
