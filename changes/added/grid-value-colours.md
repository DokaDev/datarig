- The result grid colours values by their type: numbers, dates and times, booleans, and
  structured values (JSON, arrays, binary data, UUIDs) each have a colour, and text keeps the
  normal one. A peek and the inspector's Row tab use the same colours. NULL, foreign key values
  and pending changes keep their own look. `:set grid.cell_colors=off` turns it off, and a theme
  file sets the colours with `cell_number`, `cell_date`, `cell_bool` and `cell_structured`.
