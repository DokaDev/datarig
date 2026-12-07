- A Relations tab draws a table and the tables one link away as cards joined by lines: the
  tables it references on the left, the tables that reference it on the right, "1", "0..1" and
  "N" at the ends of each line, read from the keys datarig already reads when it connects
  (nothing more is sent to the server). Open it with `E` on a table or schema in the explorer
  or in a table tab, or with `:relations [schema.table]` (`:erd`). `j` `k` `h` `l` walk the
  cards and light the focused card's lines and key columns; `Enter` (or a double click) starts
  again from the focused table, `Backspace` and `[` `]` walk back and forward; `c` shows every
  column, the keys only or the table names; `t` and `D` open the table's rows and DDL; `y`
  copies a line's join condition and `i` shows it in full; `/` searches tables and columns;
  `<` `>` and the wheel move the view; `r` reads the relations again.
