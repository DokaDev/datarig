//! Command line: `datarig [--config <path>] [<profile>]`, `--help`, `--version`.

use std::path::PathBuf;

const USAGE: &str = "usage: datarig [--config <path>] [<profile>]";

pub(crate) const HELP: &str = "datarig: a terminal database client and SQL editor (TUI)

usage: datarig [--config <path>] [<profile>]

  <profile>          connect to this connection profile and open a console
                     (without it, nothing connects until you pick a profile)
  --config <path>    config file (default: $XDG_CONFIG_HOME/datarig/config.toml,
                     else ~/.config/datarig/config.toml)
  -h, --help         show this help
  -V, --version      show the version

environment:
  DATARIG_SECRET_STORE=memory   keep passwords in memory only, never touch the OS
                                  keychain (default: keychain)
";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Cli {
    Run { config: Option<PathBuf>, profile: Option<String> },
    Help,
    Version,
}

/// `datarig [--config <path>] [<profile>]`, `--help`, `--version`. `--` ends the options
/// (for a profile name that starts with `-`).
pub(crate) fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Cli, String> {
    let mut args = args.into_iter();
    let (mut config, mut profile) = (None, None);
    let mut options = true;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" if options => return Ok(Cli::Help),
            "-V" | "--version" if options => return Ok(Cli::Version),
            "--config" if options => config = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            "--" if options => options = false,
            _ if options && a.starts_with("--config=") => config = Some(PathBuf::from(&a["--config=".len()..])),
            _ if options && a.starts_with('-') && a.len() > 1 => {
                // Not what follows it: that can be a password (`--password=...`, `-p...`).
                let long = a.starts_with("--");
                let name =
                    if long { a.split('=').next().unwrap_or(&a).into() } else { a.chars().take(2).collect::<String>() };
                return Err(format!("unknown option {}\n{USAGE}", without_password(&name)));
            }
            _ if profile.is_none() => profile = Some(a),
            _ => return Err(format!("only one profile name is allowed\n{USAGE}")),
        }
    }
    if config.as_deref().is_some_and(|c| c.to_string_lossy().contains("://")) {
        return Err(format!("--config takes the path of a file, not an address\n{USAGE}"));
    }
    Ok(Cli::Run { config, profile })
}

/// Option `name` without what may be a password: it ends after the first word for one, and where something is
/// that no option has in its name.
fn without_password(name: &str) -> &str {
    let end = name.find(|c: char| !c.is_ascii_alphanumeric() && !"-_".contains(c));
    let name = end.map_or(name, |end| &name[..end]);
    let lower = name.to_ascii_lowercase();
    // The one that begins first, and of two in the same place the longer one.
    let words = ["password", "passwd", "pass", "pwd"].into_iter().filter_map(|w| Some((lower.find(w)?, w.len())));
    words.min_by_key(|(at, len)| (*at, usize::MAX - len)).map_or(name, |(at, len)| &name[..at + len])
}

#[cfg(test)]
mod tests;
