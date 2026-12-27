- Several datarig installs on one machine, for example from Homebrew and in a conda environment, each keep
  their own skipped version, update notice and What's new. Before, skipping a version in one hid it in all
  of them, and only the first one updated showed What's new. The check on GitHub stays shared, once a day.
- With several datarig windows open, What's new and the update notice show in one window of each install,
  and a second window keeps your answer. The notice comes back after a week also when you quit without an
  answer to it.
- `update.toml` keeps the folder of each install. An older datarig beside this one works as before.
