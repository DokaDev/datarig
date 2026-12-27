//! datarig terminal UI (Ratatui). The library holds all state and rendering so it can be
//! tested headless; the `datarig` binary (`main.rs`) only owns the terminal and the event loop.
//!
//! * [`app`] — application state and update logic (actions, profiles, execution, overlays).
//! * [`keymap`] — key contexts, default bindings, remapping, conflict checks, key docs.
//! * [`screens`] — the workspace layout (explorer, tabs, welcome panel) and the overlay order.
//! * [`widgets`] — editor, result grid, explorer tree, text input and the smaller drawn parts.
//! * [`input`] — key event normalization and the kitty keyboard protocol.
//! * [`icons`] — Nerd Font icons of connection profiles.
//! * [`clipboard`] — where copies go: the system clipboard or OSC 52.
//! * [`terminal`] — the terminal modes the binary sets and restores, and the cursor's shape.
//! * [`external`] — editing a query in the user's own editor (`$VISUAL` / `$EDITOR`).
//!
//! UI-independent logic lives in `datarig-core`; drivers are registered in `drivers`.

pub mod app;
pub mod clipboard;
pub mod drivers;
pub mod external;
pub mod icons;
pub mod input;
pub mod keymap;
pub mod screens;
pub mod terminal;
pub mod text;
pub mod theme;
pub mod widgets;

/// The environment variables datarig reads, with what each does, for the generated command line
/// reference (`tests/cli_doc.rs`). That test fails when the code reads a variable that is not
/// here (or in its short list of internal ones: the performance harness's). A variable set to
/// an empty value counts as unset. Text is Markdown: no `|`.
pub const ENV_VARS: &[(&str, &str)] = &[
    (
        "DATARIG_NO_UPDATE_CHECK",
        "Any value (but an empty one): no update check in this process, whatever `[updates] check` \
         says. Nothing is sent to GitHub.",
    ),
    ("CI", "Set (not empty): no update check, as on a CI service."),
    (
        "HTTPS_PROXY",
        "The HTTP proxy of the update check (`http://[user:password@]host:port`, or without \
         `http://`); `https_proxy` when it is not set. Any other kind of proxy: no check, never a \
         direct connection.",
    ),
    ("ALL_PROXY", "As `HTTPS_PROXY`, when neither it nor `https_proxy` is set; `all_proxy` when it is not set."),
    (
        "NO_PROXY",
        "Host names (with their subdomains) the update check reaches without the proxy, \
         separated by commas; `*` for every host. `no_proxy` when it is not set.",
    ),
    (
        "CARGO_HOME",
        "Cargo's home (else `.cargo` in the home directory): a datarig in its `bin` was built \
         from the source, and the update notice names the commands for that.",
    ),
    (
        "PATH",
        "`:update` looks in its folders for other installs of datarig, and names them. It never runs \
         what it finds there.",
    ),
    (
        "DATARIG_SECRET_STORE",
        "`memory` keeps passwords in memory only: the OS keychain and the secrets file are never \
         touched. `keychain`, or unset (or empty): the profiles' own password stores. Any other \
         value is an error and datarig does not start.",
    ),
    (
        "XDG_CONFIG_HOME",
        "The config file is `$XDG_CONFIG_HOME/datarig/config.toml` when it is set (and `--config` is not given).",
    ),
    (
        "HOME",
        "The home directory: the config file is `~/.config/datarig/config.toml` without \
         `XDG_CONFIG_HOME`, the data and state directories default to places under it, and `~` \
         in an SSH key file is it.",
    ),
    ("USERPROFILE", "The home directory where `HOME` is not set (Windows)."),
    (
        "COLORTERM",
        "`truecolor` or `24bit`: the terminal draws 24-bit colours, and the themes' tints are drawn \
         as they are.",
    ),
    (
        "TERM",
        "A name with `256color` in it (such as `xterm-256color`), and `COLORTERM` not saying \
         24-bit: a terminal of 256 colours, where the cursor and selection tints that the palette \
         would draw as their background get a palette colour of their own.",
    ),
    ("DATARIG_DATA_DIR", "The data directory (saved queries, datarig's own `known_hosts`), over every other rule."),
    (
        "DATARIG_STATE_DIR",
        "The state directory (restored tabs, console buffers, one-time notices, the log of failures \
         `errors.log` ([where it is](../faq.md#where-is-errorslog)), the log of deleted passwords, the keychain offer's answer, what the tips remember, the filter history of \
         table tabs), over every other rule.",
    ),
    (
        "XDG_DATA_HOME",
        "The data directory is `$XDG_DATA_HOME/datarig` when it is set, on every OS. Otherwise \
         `~/.local/share/datarig` (Linux and other Unix), `~/Library/Application Support/datarig` \
         (macOS) or `%APPDATA%\\datarig` (Windows).",
    ),
    (
        "XDG_STATE_HOME",
        "The state directory is `$XDG_STATE_HOME/datarig` when it is set, on every OS. Otherwise \
         `~/.local/state/datarig`, `~/Library/Application Support/datarig/state` or \
         `%LOCALAPPDATA%\\datarig`.",
    ),
    ("APPDATA", "Windows: the data directory's default is `%APPDATA%\\datarig`."),
    ("LOCALAPPDATA", "Windows: the state directory's default is `%LOCALAPPDATA%\\datarig`."),
    (
        "LC_ALL",
        "With `language = \"auto\"`, the first of `LC_ALL`, `LC_MESSAGES` and `LANG` that is set \
         picks the language: Korean when it starts with `ko`, else English.",
    ),
    ("LC_MESSAGES", "As `LC_ALL`, when that is not set."),
    ("LANG", "As `LC_ALL`, when neither it nor `LC_MESSAGES` is set."),
    (
        "VISUAL",
        "The editor a query is opened in to edit it outside datarig, split into words as a shell \
         would.",
    ),
    ("EDITOR", "As `VISUAL`, when that is not set; without either, `vi` (`notepad` on Windows)."),
    (
        "SSH_CONNECTION",
        "Set (or `SSH_TTY`): datarig runs in an SSH session, so `clipboard = \"auto\"` copies \
         through OSC 52 (the terminal), and the macOS keychain offer is never made.",
    ),
    ("SSH_TTY", "As `SSH_CONNECTION`."),
    ("SSH_CLIENT", "Set: the macOS keychain offer is never made (as in an SSH session)."),
    ("SSH_AUTH_SOCK", "The ssh-agent an SSH tunnel with `auth = \"agent\"` logs in with."),
    ("TMUX", "Set: the status bar says that an OSC 52 copy needs `set -g set-clipboard on` in tmux."),
];
