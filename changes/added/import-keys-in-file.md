- Import: the check finds rows of the file that have the same primary key or unique key as an earlier row, before
  anything is written, and names both rows with their lines. Until now the server refused such a file while the rows
  went in.
