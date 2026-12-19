- SQL Server: read-only profiles connect when the login's permissions prove it can write
  nothing (for example `db_datareader` alone in every database it may open), checked as each
  session opens; anything that writes refuses the session and says which permission did.
