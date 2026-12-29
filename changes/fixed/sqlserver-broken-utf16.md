- SQL Server: a value, name or message that holds half of a character, such as an emoji cut in two,
  no longer ends the session and its open transaction. A long `FOR JSON` or `FOR XML` result could
  do this with valid data, because the server cuts it into rows in the middle of a character. Such a
  value is shown marked, with `�` in each broken place, and every copy, export, filter and row search
  refuses it, so that it is never written as if it were the value.
