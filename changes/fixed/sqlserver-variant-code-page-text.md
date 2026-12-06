- SQL Server: text held in a `sql_variant` reads per value with the value's own code page, as
  `char` and `varchar` columns do: 936 and 950 (Chinese) as the server holds them, 437 and 850
  (DOS) too. Such a value outside ASCII of 936 or 950 failed the whole result, and so did 437
  and 850 text and bytes a code page does not define. A value its code page does not decode is
  now shown as its bytes and marked not decoded, the copies and exports refuse it, and the rest
  of the result reads.
