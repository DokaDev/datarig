- On MySQL and MariaDB, when the server has `performance_schema` off (MariaDB ships it off), the
  Monitor tab now says that this is why cancel `c` and end `X` send nothing, and that turning
  `performance_schema` on lets them act. Other causes (the account cannot read it, a proxy in
  between) keep the general words.
