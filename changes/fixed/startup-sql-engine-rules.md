- Startup SQL of a MySQL or MariaDB profile that calls a function only one engine has (such as
  MySQL's `BIN_TO_UUID` or `ANY_VALUE`) is no longer refused before the profile connects: each
  statement is checked again on the rules of the engine the server says it is, before it is
  sent, and refused only there.
