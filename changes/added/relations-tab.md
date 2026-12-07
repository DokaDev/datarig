- A Relations tab lists the tables a table references and the tables that reference it, with
  the columns of each link, read from the keys datarig already reads when it connects (nothing
  more is sent to the server). Open it with `E` on a table or schema in the explorer or in a
  table tab, or with `:relations [schema.table]` (`:erd`); `Enter` starts again from another
  table, `Backspace` and `[` `]` walk back and forward, `r` reads the relations again.
