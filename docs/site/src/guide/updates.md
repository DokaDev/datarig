# Updates

datarig tells you when a newer release is out, and shows what changed after you update. Both
can be turned off.

## The update check

Once a day at most, when it starts, datarig asks GitHub for its latest release. It asks after
the screen is drawn, so starting is never slower, and quitting never waits for it.

**What is sent.** One HTTPS request:
`GET https://api.github.com/repos/DokaDev/datarig/releases/latest`, with the headers
`User-Agent: datarig`, `Accept: application/vnd.github+json`, `X-GitHub-Api-Version` and,
after the first answer, `If-None-Match` with the tag GitHub gave last time. Nothing else: no
identifier, no version, no operating system, no configuration, nothing about your connections
or databases. GitHub sees your IP address, as for any request (see GitHub's privacy statement).
The server's certificate is checked against the certificates your system trusts.

**Proxies.** The request goes through the HTTP proxy in `HTTPS_PROXY` (or `https_proxy`), else
`ALL_PROXY` (or `all_proxy`), with the user name and password the address gives, except for
hosts `NO_PROXY` lists. A proxy of another kind (SOCKS, HTTPS) means no check at all, never a
direct connection. The SSH tunnels and settings of your connections are never used.

**When it fails.** Offline, behind a firewall, without an answer within a few seconds, or when
GitHub limits requests from your address: nothing is shown, and datarig tries again the next
day. There is one attempt a day, whether it worked or not, and no retries.

datarig keeps what it learnt in `update.toml` in its state directory (see
[where datarig keeps its files](../faq.md#where-does-datarig-keep-its-files)): when it last
asked and how that ended, GitHub's tag for the answer, the latest version with its date and the
opening paragraph of its notes (as one line, at most 300 characters). And for each install, what is
[its own](#several-installs).

## The notice

When a newer release is known, the next start shows a notice, unless you skipped that version,
the notice has shown in the last week, or you turned the checks off. It shows the new version and
yours, the opening paragraph of its notes (when they open with one), how to update your install,
and where What's new is.

| Installed with | The notice says |
|---|---|
| Homebrew | `brew upgrade dokadev/tap/datarig`. From another tap (the install's `INSTALL_RECEIPT.json` says which) its name instead, and from homebrew/core `brew upgrade datarig` |
| A conda package in an environment of `pixi global` | `pixi global update` with the environment's name |
| A conda package in another environment | To update the package with the tool that manages the environment: conda, mamba and pixi use the same packages, and it cannot be told which of them you use |
| From the source: a binary in Cargo's `bin` folder (`$CARGO_HOME/bin`, else `~/.cargo/bin`), in a `target/release` or `target/debug` folder, or in another folder Cargo built it in (a target folder of another name set with `CARGO_TARGET_DIR` or `build.target-dir`, a `--target` build, a profile of your own) | `git pull`, then `cargo install --locked --path crates/tui` |
| A release archive, or anything else | Where to download it (the latest release's page) |

A conda package is recognised by its record in the environment's `conda-meta` folder, which must list the
program that runs: a datarig you built yourself inside such an environment keeps the commands for the source.
A package that others make, or that is made after the release, may not be there yet when the notice shows. The
notice says so for a conda package and for another tap than datarig's own. `pixi global update` changes nothing
when the environment was made with a fixed version of datarig.

| Key | What it does |
|---|---|
| `Enter` | Presses the button with the focus (Close at first) |
| `Esc`, `q` | Close: the notice comes back after a week, as it also does when you quit without an answer |
| `s` | Skip this version: not told about it again (a newer one is) |
| `o` | Turn off the checks (saved as `[updates] check = "off"`) |
| `Tab`, the arrows, `h`, `l` | Move the focus between the buttons |

The notice never covers the welcome panel's first steps, and comes after What's new when both
are due. A newer release found while datarig runs is said on the status line only; the notice
waits for the next start.

`:update` shows the notice when a newer release is known (even one you skipped or closed), and
otherwise says what is known: that the checks are off and why, that datarig is up to date and
when it last asked, or that it could not ask and why (it never says "up to date" after a check
that failed).

It also names the datarig that runs, with its version and how it was installed, and the
[other installs](#several-installs) in the folders of your `PATH`, and says which of them typing `datarig`
starts by that `PATH` (a shell alias is not seen). They are looked for while the dialog is open, for about
two seconds at most: a folder that does not answer, for example on a network, is named and holds nothing up. A link to a program already named is not another install.
The other programs are only looked at, never run: the version of one is named only when Homebrew or conda
recorded it. It also says when the one that runs was updated since it started. An install in no folder of your `PATH`, such as one in a conda environment that is not active, is
not found.

## Turning it off

Any of these turns the check off:

* `[updates] check = "off"` in the config file, `:set updates.check=off`, or the settings
  screen (`Space ,`, Updates);
* `o` in the notice;
* the environment variable `DATARIG_NO_UPDATE_CHECK` with any value but an empty one (it wins
  over the config): for a shell profile, a shared machine or scripts.

datarig does not check either when `CI` is set to a value that is not empty (a CI service), in a
development build (`cargo build` without `--release`), without a state directory, or when
`update.toml` cannot be read (it is then left as it is). A second datarig open at the same time does not
ask: it knows what the first one learnt.

## What's new

On the first start after an update, datarig shows the notes of every version since the one you
ran before. The notes come with the program: nothing is fetched, and they are the
[What's new](../whats-new.md) page of this site. `:whatsnew` shows them any time, and
`[updates] whats_new = "off"` stops them from showing by themselves. See
[Getting started](../getting-started.md#whats-new) for its keys.

## Several installs

You can have more than one datarig on a machine, for example from Homebrew and in a conda environment,
each with a version of its own. They share the update check: together they ask GitHub once a day at most.
Each has its own notice and What's new, so skipping a version in one says nothing about the others. When
you have several windows of the same install open, one of them shows them.

For each install `update.toml` keeps the folder it is in, the newest version that ran, a version you
skipped, when its notice last showed, the day it last ran, and that it has told you that writes to SQLite files
[wait for a commit](manual-commit.md) since 0.65.0. It tells you so once in each install where a version before
0.66.0 has run on the machine.
The folder can have your user name in it; the file is never sent anywhere. The 64 installs used last are
kept.

| Installed with | It is the same install as long as this stays the same |
|---|---|
| Homebrew | The formula's folder, `Cellar/datarig` |
| A conda package | The environment's folder |
| From the source, a release archive, or anything else | The path of the program, with links followed |

**An install that runs for the first time with 0.66.0 or later does not repeat notes that another one has
shown,** also when it was updated from an older version: `:whatsnew` shows them. Versions before 0.66.0 share
the skipped version and What's new among themselves, as before.
