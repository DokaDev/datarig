- A password that another program changes in the config file, in a connection's address or in plain text beside
  it, is noticed while datarig runs. Before, the old one was used until a restart, and nothing said why the
  login failed. datarig now asks before it uses the new one, and shows neither of them. What is open stays
  open.
