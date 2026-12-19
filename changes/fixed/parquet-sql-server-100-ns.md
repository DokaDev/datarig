- A Parquet export of a SQL Server `datetime2`, `time` or `datetimeoffset` column of 7 digits of
  a second (the types' default) no longer fails: a `time` is written in nanoseconds and a
  timestamp as its text, every digit kept. A `datetimeoffset` of fewer digits, which failed
  before too, is now a timestamp converted to UTC.
