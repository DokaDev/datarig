- A read-only MySQL or MariaDB profile that refuses a call of a function that is not a built-in
  (such as `date_trunc`) now also says that profiles of that engine refuse it as a stored or
  loadable function: it is not one of the engine's built-ins they check.
