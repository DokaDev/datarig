- SQL Server: an Apply now reads the table's triggers again inside its transaction, once its
  locks keep them as they are, and is undone when a trigger was made after the table was read
  (one with `SET NOCOUNT ON`, an `INSTEAD OF` trigger, or one that is off). Nothing is written.
