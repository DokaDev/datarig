- SQLite: a foreign key whose target is written in another case than the table's name
  (`REFERENCES Users (ID)` for table `users`) names the table and its columns as the file keeps
  them, so opening the key in the explorer finds the table instead of saying it is missing.
