- SQL Server: a `char`, `varchar` or `text` value whose bytes the app's table for its code page
  does not decode (949's and 950's user-defined areas, a few bytes of 932 and 936) failed the
  whole result, and a column under code page 437 or 850 could not be read at all. Such a value
  is now shown as its bytes marked not decoded, the rest of the result reads as usual, and Copy
  as SQL, the text copies, every export, a filter by its value and an edit that must find its
  row refuse it. Values all in ASCII under 437 and 850 read as anywhere else.
