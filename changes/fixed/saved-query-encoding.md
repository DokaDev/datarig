- A saved query written by another editor with a byte order mark no longer sends the mark to
  the server, where PostgreSQL and MySQL took it as part of the first statement; the mark stays
  in the file. A saved query with CRLF line breaks is edited as lines and written back with
  CRLF, and one in UTF-16 with a byte order mark opens instead of being refused. Each is saved
  in the form it was read in.
