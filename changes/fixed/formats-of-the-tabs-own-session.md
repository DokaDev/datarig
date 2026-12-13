- On a MySQL or MariaDB connection whose sessions reach different servers, each tab now asks for
  plans and writes edits as the server of its own session takes them. It used to follow
  whichever session of the connection had opened last, so a tab could be refused a plan or an
  edit that its own server takes.
