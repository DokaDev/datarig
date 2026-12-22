- **Worth checking.** SQLite: a column of type `ANY`, outside a `STRICT` table, stores text that reads as a
  number as that number, so `001` typed in the grid became 1 with nothing said. Such text is now refused at
  the cell. If you typed codes with zeros in front, or numbers such as `1.50`, into such a column, look at
  what it holds. A `TEXT` column, and `ANY` in a `STRICT` table, keep the text as it is.
