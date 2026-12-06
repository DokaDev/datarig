- SQL Server: text of `char`, `varchar` and `text` columns in code pages 936 and 950 (Chinese)
  and 437 and 850 (DOS) reads as the server holds it, decoded with tables read from SQL Server
  itself. Under 936 and 950 some characters read as others (`0xA2E3` showed `€`, where the
  server holds a private-use character) and every value outside ASCII was refused by copies,
  exports, filters and edits; under 437 and 850 every value outside ASCII was not decoded at
  all. Copy, export, filter by value and edit now work for these values.
