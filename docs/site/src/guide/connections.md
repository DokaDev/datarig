# Connections

A **connection profile** says how to reach one database server: driver, host, port, user,
database, how to get the password, and optionally TLS, an SSH tunnel and an environment. The
explorer's **Connections** section lists every profile, in nested folders, each with its own
colour and icon.

```text
{{#include ../screens/profile-form.txt}}
```

## Make and edit profiles

- `Space c n` (or `n` in the explorer) opens a new profile form; `e` in the explorer edits the
  selected profile, `c` duplicates it, `d` deletes it, `m` moves it to a folder and `N` makes a
  folder.
- A connection URL can be pasted into the form, for example
  `postgres://me@db.internal:5432/app?sslmode=verify-full`. MySQL URLs start with `mysql://`
  (or `mariadb://`), SQL Server URLs with `sqlserver://` (or `mssql://`). A URL with several
  hosts is refused. A SQLite profile has no URL: it names its file ([SQLite](sqlite.md)).
- **Test** (`t` in the explorer, `Space c t` for the active tab's connection) connects once
  and shows the server version, the latency, how the connection is encrypted and, through a
  tunnel, the tunnel's time.

## Connect and switch

- `Ctrl+O` (or `Space c c`) opens quick connect: a fuzzy list of the profiles. `Enter` goes to
  the profile's most recently used tab, or connects and opens a console when it has none.
  `Right` on a profile lists its server's databases (and on a database its schemas), `Left`
  goes back; `Enter` there opens a console in that database or schema.
- `:conn <profile>` does the same from the command line, and `datarig <profile>` at start.
- `o` on a profile in the explorer opens a new console on it. `Ctrl+T` opens one on the active
  tab's connection, or without a connection when that tab has none: a run there asks for one.
- Every tab has its own database and schema: `:use db.schema` or `Space c d` picks them.
  `Space c s` moves the tab to another connection.
- `Space c x` disconnects the tab's connection and `Space c r` reconnects it.

Several connections can be open at once. Each has its own metadata session, schema tree and
completion catalog, and each tab belongs to one connection. A tab's number shows its
connection's colour while connected, is muted while not, and turns into a spinner while a
statement runs. `◆` after a tab's name marks an open transaction of yours, `◆!` one that has sat
idle past its warning, `!` an aborted transaction or a lost connection.

## Passwords

Passwords are never written to the config file. Each profile picks a source with
`password_source`:

| Source | Where the password is |
|---|---|
| `keychain` (the default) | The OS credential store: macOS Keychain, Linux Secret Service, Windows Credential Manager. |
| `file` | `secrets.toml` next to the config file, readable by you only (mode `0600`). |
| `command` | The standard output of `password_command`, for example a password manager's CLI. |
| `env` | The environment variable named by `password_env`, read at connect time. |
| `prompt` | Asked on every connect, never stored. |

- Every keychain call runs off the UI thread with a 10-second limit, so a locked or slow
  keychain cannot freeze the app. When the keychain does not work, datarig asks for the
  password when connecting and keeps it in memory only. A password that could not be saved is kept
  until you quit, and datarig says so. When it cannot tell whether the keychain saved or removed a
  password, it says that too; for a removal it names the entry to look for.
- When a PostgreSQL server asks for a password and none was given (nothing is saved for the
  profile yet), the status bar says a password is needed and the password prompt opens, on
  connect and on Test connection. The test's prompt tests with what you type and saves
  nothing. A password from a command or an environment variable is not asked for: it is fixed
  where it comes from. MySQL, MariaDB and SQL Server refuse such a login themselves, and their
  message is shown.
- A password command is split into words like a shell would, but runs **without a shell**:
  no pipes, variables or `~`. Write `sh -c '…'` when you need them. It gets 10 seconds, and
  one trailing newline is removed from its output.
- `[secrets] default_source` (or `:set secrets.default_source=prompt`) picks the source new
  profiles start with; `auto`, the default, is the keychain when it works.
- A plaintext `password` found in an older config file is moved to the profile's store at
  launch and removed from the file. When the store has another one for that connection, both stay at
  first. datarig uses the one in the file, and once the server took it, asks which one stays: `y`
  puts it in the store, where the other one is then gone for good, and takes it out of the file.
  `Enter` keeps both, and datarig asks again after the next start. It does not ask when the server
  let you in without a password. If another program writes or reads the password in the file, keep
  both, or use `password_source = "command"`.
- `DATARIG_SECRET_STORE=memory` keeps every password in memory only, for this run; it replaces
  both the keychain and the secrets file.

### macOS: keychain access through `security`

datarig's release binaries are not signed. macOS ties the "Always Allow" you give a keychain
item to the program that asked, so after every upgrade it sees a new program and asks for your
login password again for each saved password.

To avoid that, datarig can reach its keychain items through Apple's own `/usr/bin/security`
tool, which is signed by Apple and does not change when datarig is upgraded:

```toml
[secrets]
macos_keychain_access = "security_tool"   # direct (the default) | security_tool
```

The same setting is on the settings screen (`Space ,`, Secrets group) and is
`:set secrets.macos_keychain_access=security_tool`. It applies at once; turning it on asks
first.

- **What to expect.** The first time each existing password is read or changed through
  `security`, macOS may ask once whether `security` may use it: enter your login password and
  choose **Always Allow**. After that, upgrades no longer ask.
- **The trade-off.** Any program running as your user can then read these passwords with
  `security` (for example `security find-generic-password -s datarig -g`) without being asked.
  With `direct`, macOS asks before another program reads them.
- **Limits.** In this mode a password containing a line break, or longer than about 3.5 KB,
  cannot be saved (datarig says so and saves nothing). Passwords saved earlier still read.
- **The items are the same** in both modes (generic passwords, service `datarig`, account
  `profile:<id>`, in your default keychain), so switching moves nothing. Passwords are handed
  to the tool on its standard input, never on its command line.
- **Switching back** to `direct` keeps every password working; items saved while
  `security_tool` was on trust only `security`, so macOS may ask once per item.
- The setting is accepted on every platform and has no effect outside macOS.

**The one-time offer.** In `direct` mode on macOS, when a keychain call most likely waited for
you to approve it after an upgrade, datarig asks once whether to switch to `security_tool`,
after the operation that used the keychain has finished. `y` switches, `n` keeps `direct` for
good, `Esc` or `Enter` keep `direct` and decide later.

- A call counts as such a prompt when it took at least one second (or hit the 10-second limit)
  **and** the binary is not the one that last read a saved password directly. A slow keychain
  with an unchanged binary does not count.
- If you answer the macOS dialog in under a second, the prompt is missed and the offer comes
  at the next one.
- It is never offered outside macOS, over SSH (`SSH_CONNECTION`, `SSH_CLIENT` or `SSH_TTY`
  set), in `security_tool` mode, with `DATARIG_SECRET_STORE=memory`, or once answered.
- The answer is kept in `keychain.toml` in the state directory, not in the config file.
  Deleting that file makes datarig forget it.

A signed release would be the proper fix; until releases are signed, this setting is the
workaround.

## The config file

The config file is `--config <path>`, else `$XDG_CONFIG_HOME/datarig/config.toml`, else
`~/.config/datarig/config.toml`, on every OS. The app creates and edits it (comments and key
order are kept), and you can write it by hand. Every key is listed on the
[configuration reference](../reference/configuration.md) page. A profile looks like this:

```toml
[[connections]]
name = "prod-replica"
driver = "postgres"            # postgres | mysql | mariadb | sqlite | sqlserver
host = "db.internal"
port = 5432
user = "readonly"
database = "app"
color = "red"
folder = "work/prod"           # nested folders are written with /
policy = "prod"                # its environment (see Environments and safety)
password_source = "command"
password_command = "my-password-tool get prod-db"   # your password manager's command line
tunnel = "office"              # a tunnel preset (see SSH tunnels)
sslmode = "verify-full"        # see TLS
```

The `driver` name may be written in any case: `MySQL` and `PG` are `mysql` and `pg`, for the
connection, the form, the session presets and the profile's default icon alike.

<a id="changed-elsewhere"></a>**When something else changes the file.** You can edit the file while datarig runs, and have more
than one datarig open. A save writes only what you changed in that window; everything else stays as it
is in the file. What was changed elsewhere shows after a restart, and Messages says once that there is
something.

- **The same thing changed on both sides:** a connection, a tunnel, an environment, a Startup SQL, or the
  default rules. The file keeps what is there, your change is not saved, and datarig names it. The form
  stays open, so you can copy what you typed. Restart datarig, then make the change again. The same goes
  for something you delete that was changed or renamed elsewhere, for a new name that is taken there, and
  for a new password of a connection or tunnel that was changed or deleted elsewhere.
- **A connection and what it uses:** when the environment, tunnel or Startup SQL of a connection you save
  was changed or deleted elsewhere, the connection is not saved, as it would not get the rules this window
  shows. For a connection without an environment that goes for the default rules. It is the same when you
  change an environment, and a connection was put under it elsewhere.
- **The same setting:** the value you choose last is saved, and datarig names the other one. Only
  `secrets.default_source` is not overwritten.
- **A password you type while connecting** is saved only while the file has that connection and its tunnel
  as this window shows them. If not, you are connected, datarig keeps the password until you quit, and
  says that it was not saved.
- **A file that is empty or half written** at that moment is left alone.

A connection or folder that could not be saved is not changed in the window either. There is one exception:
when the file cannot be written at all, as you have no right to or it is on a read-only file system, what
you change holds until you quit. datarig says so, and does not store the password of a connection you made
or changed that way. If the file can be written again later, but that connection or its environment, tunnel
or Startup SQL was changed in it meanwhile, nothing more is saved until you restart datarig. Your earlier
changes are dropped then; datarig names the connections.

An editor does not know about datarig: when it saves an older text of the file, what datarig wrote in the
meantime is gone. Load the file again in the editor before you change it. **A datarig older than 0.65.1
still overwrites** what others changed. Quit it before you change anything elsewhere.

Related pages: [SSH tunnels](ssh-tunnels.md), [TLS](tls.md), [Poolers](poolers.md),
[Environments and safety](environments.md), [Startup SQL](startup-sql.md).

<a id="unknown-settings"></a>**Settings that datarig does not know.** A newer datarig on the same machine may have written a
setting that this one does not know, or a setting is misspelt. This datarig cannot tell which, and the
setting may be a restriction. So it uses the rest of the file, and where the unknown setting stands decides
what follows:

| Unknown in | Then |
|---|---|
| a connection | it stays closed |
| an environment, a tunnel or a Startup SQL | the connections that use it stay closed |
| `[policy.default]`, `lock_wait` or `idle_disconnect`, or a name at the top level | every connection stays closed |
| `[secrets]` | no new password is stored; stored ones are still used |
| `[updates]` | updates are not looked for |
| `[history]` | no new filter is kept |
| anything else, such as `icons` or `[ui]` | the default is used |

A value that is not understood counts as well. The colour, icon and folder of a connection, and the colour
and badge of an environment, close nothing.

- A line at the top of the explorer says how many there are, and `!` marks what stays closed, with the
  reason after its name. `Enter` on either, or `:unknown`, lists them all with their lines. The list shows
  names, not values, as a value can be a password; only that of a display setting is shown.
- **To open the connections again:** when a newer datarig wrote the setting, update this one. When it is
  misspelt, correct that line. Then start datarig again. It has no way to open them all the same.
- Everything unknown stays in the file as it is when you save something else. A closed connection can be
  moved and deleted, but not edited or copied here, and an environment, tunnel or Startup SQL with an unknown
  setting is not copied.
- A display setting whose value is not understood stays in the file too. Change that line, or pick another
  value in the settings and then the default.
- Passwords in plain text are not moved from such a file to the keychain. Messages names their connections at
  the start.
- One that another program writes while this datarig runs counts at once: see below.
- A file that is not valid TOML, or of a newer format `version`, is not used at all, and nothing is saved.

<a id="changed-file"></a>**When another program changes the file.** Another datarig or an editor may
change the config file while this one runs. This one does not read the changes in, but it looks at the
file right before it opens a connection, and before it asks for a password, runs a password command or
opens a tunnel for it:

| In the file now | Then |
|---|---|
| a rule of the connection is stricter, such as `read_only = true` or a shorter `lock_wait` | it is not opened |
| its address, user, TLS, tunnel, password command or Startup SQL is another one | it is not opened |
| it was deleted, or something new concerns it that this datarig does not know | it is not opened |
| a rule allows more | it opens by the stricter rule that this datarig read, and Messages says so |
| another password is in its address, or in plain text beside it | it asks whether to use that one |
| a name, a colour, a display setting, the place of a password, or another connection | it opens |

- The message names the setting and its line. When the file is as it was, the next try opens the connection.
- **To use the new settings without a restart**, open the connection: datarig shows what is different, what
  this window has and what the file has, and marks what allows more. `y` takes the settings of the file over
  for this connection and opens it, `Enter` and `Esc` leave it closed. Nothing of the new settings is used
  before that, and a password that this window remembers for the connection or for a changed tunnel is
  dropped, as the server may be another one.
- **A password that changed in the file** is one line of that question, such as `password: another one (not
  shown here)`. datarig compares the two in memory and shows neither. With `y` the one in the file is used.
  With `Enter` and `Esc` the connection stays closed, so no login is tried before you say so.
  A password in the keychain is not touched: it is used again after a restart if the file has none then.
  When nothing but the password is another one, datarig asks as well while cell edits wait or something else in
  this window is not saved: they stay as they are.
- When only the password is another one and datarig cannot ask (see below), the connection opens with the
  password that this window has. Messages says so once for each change of the file. It also says so when a
  connected one opens a further session, or when the password is gone from a connection string. A test of a
  connection that is not open sends nothing then: open the connection to take the new password over. A
  password that is gone from beside the address is no change, as datarig itself moves it to the store. With
  `password_source` set to `command`, `env` or `prompt` a plain text `password` is not used, so it is not
  compared.
- When the server ended the explorer's session and a tab still has its own, that tab goes on, with the
  transaction it has open. Nothing new opens for the connection by a password that the file no longer has:
  disconnect it, and connect again.
- An environment, a tunnel or a Startup SQL is taken over as a whole, so the other connections that use it
  change as well. They are named, and have to be disconnected first.
- Start datarig again instead when it does not ask: when the default rules or a setting at the top of the
  file changed, when a change of yours in this window is not saved yet (for another password alone: a change
  of that connection), when a new tunnel has no `id` in the file, or when a connection string has a part that
  datarig cannot tell from a password.
- A file that is missing, empty, not valid or not readable at that moment opens nothing either, as datarig
  cannot tell what its rules are. It has 5 seconds to answer. After that nobody waits for it again for half
  a minute, and what is opened meanwhile is refused at once.
- The same goes for every further session of a connection: the one of a tab, a monitor, an import, an
  export, and the tests of a connection or a tunnel.
- Sessions that are already open go on by the rules that they were opened with.
