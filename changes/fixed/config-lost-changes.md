- Saving no longer drops what another datarig or an editor changed in `config.toml` while this one runs.
  A save writes only what you changed in that window. Before, connecting to a profile was enough to lose
  connections, environments, tunnels and settings that were added elsewhere, without a word.
- When a connection, tunnel, environment or Startup SQL was changed on both sides, nothing is overwritten:
  datarig names it, and the form stays open. So it does when the environment or tunnel that a connection
  uses was changed elsewhere.
- A connection or folder that could not be saved is not changed in the window either. Before, it seemed to
  be there until the next start. With a config file that cannot be written at all it still holds until you
  quit, and datarig says so.
- Deleting a profile removes its saved password only once the config file is saved. When the file cannot be
  saved, the profile, its tabs and its password stay.
