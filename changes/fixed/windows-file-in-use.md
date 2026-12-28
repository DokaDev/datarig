- On Windows a save of the config file, `secrets.toml`, `scripts.toml` or `update.toml` could fail with
  "access denied" when another datarig saved the same file at that moment.
- On Windows a save that is refused while another program, such as a virus scanner, has the file open is
  tried again for up to a second. If it is still refused, the file stays as it is, and `errors.log` says
  which step failed.
