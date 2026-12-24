- The check of an [import](https://dokadev.github.io/datarig/guide/import.html) finds a row without a value for a
  PostgreSQL domain that takes no NULL. The server refused it only once the import ran.
- **Worth checking.** SQLite: setting a cell to its default in the grid could store the value of another column of the row,
  when the default is a word without single quotes (`DEFAULT active`, `DEFAULT "active"`) and a column has that name. The
  default is the word itself, and is stored so now. So it was since 0.44.0. Without such a column a bare word was refused.
