- SQL Server: a `sql_variant` holding `char` or `varchar` text of code page 936 or 950 was decoded
  with tables that give other characters than the server's for some bytes (936's `0xA2E3`
  showed as `€`), with no mark. A result holding such text outside ASCII now fails, as one
  holding text of code page 437 or 850 already did.
- SQL Server: a result that fails because a `sql_variant` holds text that can't be read exactly
  now says so and names the code page, where it said the server could not be reached. ASCII
  text in a `sql_variant` reads under every code page, 437 and 850 included.
