- SQL Server: Copy as SQL and the SQL export wrote a `date` as `N'2026-01-02'`, which a
  `datetime` or `smalldatetime` column reads by the session's date format: run into such a column
  of another table under `SET LANGUAGE British` it stored 1 February, and failed for a day after
  the 12th. A date is now written as `CAST(N'2026-01-02' AS date)`, the same day under every
  language and date format, and the same text in a text column; edits write it so too.
