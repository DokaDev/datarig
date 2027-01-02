- SQL Server: when the server took longer than 30 seconds to undo a cancelled statement, datarig gave up and closed the
  connection. The same happened after a measured plan (`Space e a`), and the plan was lost. Now datarig waits for as
  long as it takes, and the status bar says for how long. `Ctrl+C` again closes the connection. The server goes on
  undoing the changes then, and rows may stay locked until it is done. datarig says so, also when you close the tab,
  disconnect or quit.
