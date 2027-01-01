- **Worth checking.** SQL Server: in a table whose primary key is masked for you, a change could go to another row. The
  server shows a mask in place of the key, such as `0` for a number, and datarig looked for the row with that key. Now
  nothing is applied and datarig says why. This concerns 0.68.2 and earlier.
