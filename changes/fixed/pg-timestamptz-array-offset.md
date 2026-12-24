- PostgreSQL: an exported `timestamptz[]` or `tstzrange` column goes back into a table when the session
  has another time zone than this computer, whose offsets the export has. The import took the same
  instants at another offset for changed values, and was refused.
