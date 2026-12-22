- On MySQL and MariaDB every result set of a `CALL` has a result tab of its own (`Result 1.2`), read
  whole, where only the first was shown, and only its first page by default. What a procedure
  returned before it failed or was cancelled stays.
