- **Worth checking.** On SQL Server, an edit or a delete in the grid could reach another row: when the values that find the
  row have a backslash right before a line break, and there is another row that is the same without them. This could
  happen with a primary key too, when the key is such a text. It was said to be applied. So it was since 0.46.0.
  `WHERE c LIKE '%\' + CHAR(13) + '%' OR c LIKE '%\' + CHAR(10) + '%'` finds the rows whose text `c` has a backslash
  before a line break. Look at these, and at rows that are like them without the two.
- **Worth checking.** On SQL Server, a text with a backslash right before a line break was stored without them: `C:\in\`,
  a line break and `D:\out` became `C:\inD:\out`. Before a carriage return alone, the backslash was lost, or, in a text of
  more than 4,000 characters, the last character of the text. So it was since 0.46.0 for values typed or pasted into the
  grid and for what Copy as SQL and the SQL export wrote, and since 0.60.0 for imports. What was lost cannot be seen in
  the table. If you wrote shell scripts, LaTeX or lists of folders to SQL Server with datarig, compare those values with
  where they came from.
