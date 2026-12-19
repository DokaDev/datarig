- `~/` in the TLS file paths and in MySQL's server public key path is now the same home folder
  as everywhere else in datarig (`HOME`, else `USERPROFILE`), so on Windows with `HOME` set the
  file browser and the connection read the same file.
