- An import into SQL Server stores a number written with a plus sign as the file has it. Beside numbers of
  fewer digits, `+0.25` was stored as `0.30` in a `decimal` column, and `money` columns did the same, without
  a word; beside whole numbers the server refused the file. A `-0` in a `float` column keeps its sign, too.
