- When datarig is killed right while it saves, a copy of the config file, `secrets.toml`, `scripts.toml` or
  `update.toml` can stay beside it. datarig now removes such a copy at a later start, once it is 10 minutes
  old and only when it is certain that it is its own.
- Copies that 0.66.0 and earlier left are not removed. They are named `.tmp-` and 32 letters and digits, beside
  the file, and one of the config file has your password in it if that has one in plain text. Quit every
  datarig, then you can delete them. See the
  [FAQ](https://dokadev.github.io/datarig/faq.html).
- Two datarigs that save a password to `secrets.toml` at the same time no longer lose one of them.
