- On MySQL and MariaDB, a table tab can read its invisible columns too (`Space r u`, the
  grid's menu, or the command line). It is off by default and kept per table; the tab's copies
  and exports then carry those columns as well. Choosing it writes `table-view.toml` as
  version 2, which older versions of datarig do not read.
