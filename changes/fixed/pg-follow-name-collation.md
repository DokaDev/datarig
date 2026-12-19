- PostgreSQL: following a key (`g d`, `g r`) or peeking at its rows (`K`) where the rows would
  be filtered on a `name` column with another collation than `"C"` is now refused in words,
  instead of failing with the server's "could not determine which collation to use".
