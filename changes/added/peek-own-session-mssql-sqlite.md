- SQL Server and SQLite: `K` beside a result the tab is still reading reads on a session of its
  own (SQLite: a second connection to the file), as on MySQL, instead of being refused. It is
  still refused inside a transaction, and on SQL Server after a `TEXTSIZE` or
  `IMPLICIT_TRANSACTIONS` set in the tab.
