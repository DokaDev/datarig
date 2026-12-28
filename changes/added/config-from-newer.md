- A config file with settings that this datarig does not know, for example from a newer one on the same
  machine, opens now. Before, the whole file was refused and no connection showed. What is not known stays in
  the file as it is, also when you change something else.
- An unknown setting never weakens a protection quietly. In a connection, its environment, tunnel or Startup
  SQL it keeps those connections closed; in the default rules, or as an unknown name at the top level, all of
  them. In `[secrets]` no new password is stored, in `[updates]` no update is looked for, and in `[history]`
  no new filter is kept. For display settings the default is used.
- A line at the top of the explorer says how many settings are not known, and closed connections have a `!`
  with the reason. `:unknown` lists them with their lines. A misspelt setting shows up there too.
