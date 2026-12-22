- SQL Server: a Parquet export takes the type of a `time`, `datetime2` or `datetimeoffset` column
  from the precision it declares, not from its first values, so a value with 7 digits of a second
  after rows of NULL no longer stops the export. A column of 7 digits that holds only NULL now has
  the type it has with values (TIME in nanoseconds, or text).
