- A read-only MySQL or MariaDB profile that refuses a call of a function that is not a built-in
  of its server (such as `date_trunc`) now also says that the function is a stored or loadable
  function there, which read-only profiles of that engine refuse.
