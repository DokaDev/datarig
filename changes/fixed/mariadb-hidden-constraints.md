- MariaDB: a user with privileges on a table alone, not on its database, sees the table's foreign
  keys and check constraints in the explorer, and its JSON columns as JSON in the table tab. They
  were missing, as if the table had none. An import into a table that refers to itself could take
  it for one that does not when it looked for a refused row.
- MySQL and MariaDB: for a user of single columns of a table, the explorer says that the foreign
  keys are not known when some are not listed; on MariaDB the check constraints too.
