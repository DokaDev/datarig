- On MySQL and MariaDB the Monitor tab's details show a statement's whole text only when the
  statement event the list showed still runs after the text was read. Before, a later statement
  of the session that began alike and seemed to start at the same second (a session can move its
  start with `SET timestamp`) could have its text shown, and copied, as the listed one's. Without
  the performance schema's statement events, the details show the start and say what would show
  the rest.
