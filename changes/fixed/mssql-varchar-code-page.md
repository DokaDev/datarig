- SQL Server: a value with characters outside ASCII is taken for a `char`, `varchar` or `text`
  column when the column's code page holds them (any character under a `_UTF8` collation, `é`
  under Latin1, Hangul under a Korean collation), and refused, naming the character, only when
  it doesn't. A type of your own over `varchar` is checked the same way, and `varchar(n)` is
  checked in bytes of its code page.
