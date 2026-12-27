- Saving no longer drops what another datarig or an editor changed in `config.toml` while this one runs.
  A save writes only what you changed in that window. Before, connecting to a profile was enough to lose
  connections, environments, tunnels and settings that were added elsewhere, without a word.
- When a connection, tunnel, environment or Startup SQL was changed on both sides, nothing is overwritten:
  datarig names it, and the form stays open.
- Deleting a profile removes its saved password only once the config file is saved. When the file cannot be
  saved, the profile, its tabs and its password stay.
