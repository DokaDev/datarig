//! A config file with settings that this version does not know, read as far as it goes.
//!
//! Another datarig on the machine may be newer, and save a setting that it brought along. This
//! version cannot know what that setting does, so its **place** decides what follows, never its
//! name or the kind of the error:
//!
//! **The rule for whoever adds a setting.** One that restricts, protects or changes what reaches a
//! server goes into a connection (with its `ssh`), an environment or the default rules
//! (`[policy.<name>]`), a tunnel preset or a Startup SQL preset. An older version keeps closed what
//! has something unknown in one of these. Everything else is display and comfort: an older version
//! uses its default and says so. So a new table of display settings never stands at the top level,
//! where an unknown name closes every connection (it may be a misspelt `[policy.default]`): it goes
//! below one that is there, such as `[ui.<name>]`. A setting that protects and cannot stand in one of
//! these places raises [`super::CONFIG_VERSION`], and older versions refuse the whole file.
//!
//! **How.** [`super::parse`] is the only judge of what is valid. When it refuses a file, each piece
//! of it (a connection, an environment, a preset, a top-level setting) is given to it alone. From
//! one that it refuses for a word that it does not know, the key is taken out without which its
//! answer is another one, until the piece is read. What is left is the file as far as this version
//! understands it. A file with a mistake of its own, such as a tunnel without a host, is refused as a
//! whole, as ever.

use super::{Base, CONFIG_VERSION, Config, ConfigError, parse};
use crate::fault::FaultKind;
use crate::policy::{self, Policies};
use crate::profile::session::SessionRef;
use crate::profile::{ConnectionConfig, ProfileId};
use toml::{Table, Value};
use toml_edit::{Document, DocumentMut, Item, TableLike};

/// What something unknown at a place does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing but that the default is used: display and comfort.
    Default,
    /// The careful choice is taken for the whole table, as the default may do what the user has
    /// forbidden: store a password in a place, ask a server, keep what was typed.
    Careful(Careful),
    /// This connection does not open.
    Connection(ProfileId),
    /// No connection with this environment opens.
    Environment(String),
    /// No connection through this tunnel preset opens.
    Tunnel(String),
    /// No connection that starts with this preset opens.
    Startup(String),
    /// No connection opens: the default rules, which fill what an environment leaves out, or
    /// something that may be anything.
    All,
}

/// The tables whose default is not the careful choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Careful {
    /// `[secrets]`: no password is stored.
    Secrets,
    /// `[updates]`: no server is asked.
    Updates,
    /// `[history]`: nothing is kept.
    History,
}

/// Something this version does not know, or a value it does not take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread {
    /// Where, as the file has it: `policy.prod.mask`, `connections.ssh.verify`, `polcy`.
    pub key: String,
    /// The line of the key.
    pub line: Option<usize>,
    /// The key is known here: its value is not understood.
    pub value: bool,
    /// What the file has there, only for a display setting that is known here (`icons = "some"`). The
    /// value of anything else is never kept: it can be a password, and this is shown and logged.
    pub said: Option<String>,
    /// The connection that it stands in, whatever it does there: the key alone does not say which.
    pub connection: Option<ProfileId>,
    pub effect: Effect,
}

/// A config read as far as it goes.
#[derive(Clone, Debug)]
pub struct InPart {
    pub config: Config,
    /// In the order of the file's pieces. Empty: all of it was read.
    pub unread: Vec<Unread>,
}

impl InPart {
    /// Why connection `c` of [`Self::config`] must not open: the first of what is unread that
    /// concerns it.
    pub fn closed(&self, c: &ConnectionConfig) -> Option<&Unread> {
        self.unread.iter().find(|u| u.closes(c, &self.config.policies))
    }
}

impl Unread {
    /// Whether connection `c`, with the environments `policies`, must not open for it.
    pub fn closes(&self, c: &ConnectionConfig, policies: &Policies) -> bool {
        match &self.effect {
            Effect::Default | Effect::Careful(_) => false,
            Effect::All => true,
            Effect::Connection(id) => c.id == *id,
            Effect::Environment(name) => c.policy.as_deref() == Some(name),
            Effect::Tunnel(name) => c.tunnel.as_deref() == Some(name),
            Effect::Startup(name) => match &c.session {
                SessionRef::Off => false,
                SessionRef::Named(n) => n == name,
                // Its environment's for its database. One whose environment is missing does not open
                // for that.
                SessionRef::Inherit => {
                    let rules = policies.get(c.policy.as_deref()).ok();
                    let mapped = rules.zip(c.dbms()).and_then(|(r, d)| r.session.get(d).map(str::to_string));
                    mapped.as_deref() == Some(name)
                }
            },
        }
    }
}

/// What something unknown in or below the top-level name `key` does; `None`: the name itself is not
/// known. The tables with a name for each entry are told by [`pieces`].
///
/// This list and the rule in the head of this file belong together: the tests hold that it has every
/// name the parser takes, and that the list of display settings does not grow.
fn mark(key: &str) -> Option<Effect> {
    Some(match key {
        // The rules every environment starts from ([`crate::policy`]).
        "lock_wait" | "idle_disconnect" => Effect::All,
        "secrets" => Effect::Careful(Careful::Secrets),
        "updates" => Effect::Careful(Careful::Updates),
        "history" => Effect::Careful(Careful::History),
        // Told one by one; a value of another shape is none of theirs.
        "connections" | "policy" | "tunnels" | "startup" | "sessions" => Effect::All,
        "version" => Effect::All,
        _ if DISPLAY.contains(&key) => Effect::Default,
        _ => return None,
    })
}

/// The top-level settings of display and comfort. **No new names**: see the head of this file.
const DISPLAY: [&str; 21] = [
    "language",
    "icons",
    "theme",
    "page_size",
    "result_window_rows",
    "spill_limit",
    "folders",
    "last_used",
    "editor",
    "explorer",
    "ui",
    "edit",
    "results",
    "grid",
    "monitor",
    "commands",
    "detail_view",
    "clipboard",
    "copy_header",
    "copy_format",
    "osc52_max_bytes",
];

/// `keymap` is comfort as well, but its keys are the user's own words, checked by the UI.
const KEYMAP: &str = "keymap";

/// Whether key `k` only shows something, in a piece whose other keys have `effect`. It is one that this
/// version knows there: only its value is not understood.
fn shown(effect: &Effect, k: &str) -> bool {
    match effect {
        Effect::Connection(_) => matches!(k, "color" | "icon" | "folder"),
        Effect::Environment(_) => matches!(k, "color" | "badge"),
        _ => false,
    }
}

/// A part of the file that can be read alone.
struct Piece {
    /// Its place: the top-level name, then the entry's name or number.
    path: Vec<Step>,
    value: Value,
    effect: Effect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Key(String),
    Nth(usize),
}

fn key(k: &str) -> Step {
    Step::Key(k.to_string())
}

/// Reads `text`, leaving out what this version does not know. An error when it cannot be read even
/// so: it is not TOML, it is of another format version (an older one would be migrated), or a
/// connection has no id that could be kept.
///
/// The config's [`Config::base`] knows what was left out, so a save leaves it in the file.
pub fn read(text: &str) -> Result<InPart, ConfigError> {
    let Looked { mut config, kept, left } = look(text)?;
    let unread = left.unread.clone();
    config.base = Base::in_part(text, kept.as_deref().unwrap_or(text), &config, left);
    Ok(InPart { config, unread })
}

/// What [`read`] left out of a file.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Left {
    pub unread: Vec<Unread>,
    /// Where each of [`Self::unread`] is.
    pub paths: Vec<Vec<Step>>,
}

pub(super) struct Looked {
    pub config: Config,
    /// The file's text without what is not known (`None`: all of it is).
    kept: Option<String>,
    pub left: Left,
}

/// [`read`], without the base for a save.
pub(super) fn look(text: &str) -> Result<Looked, ConfigError> {
    let refused = match parse(text) {
        Ok(config) => return Ok(Looked { config, kept: None, left: Left::default() }),
        Err(e) => e,
    };
    let (Ok(all), Ok(spans), Ok(mut kept)) =
        (text.parse::<Table>(), Document::parse(text), text.parse::<DocumentMut>())
    else {
        return Err(refused);
    };
    if all.get("version").and_then(Value::as_integer) != Some(CONFIG_VERSION.into()) {
        return Err(refused);
    }
    let mut left = Left::default();
    for mut piece in pieces(&all) {
        // A setting that is known here was taken out of it for its value.
        let mut lacks = false;
        while let Err((e, answer)) = alone(&piece) {
            // Not a word that is not known, but something that is missing, or there twice. That is
            // the file's own mistake, told as ever, unless it comes of what was taken out: then the
            // piece is told already, and only has to be read.
            let unknown = not_understood(&e);
            if !unknown && !lacks {
                return Err(refused);
            }
            let path = blame(&piece, &answer).unwrap_or_default();
            let full: Vec<Step> = piece.path.iter().chain(&path).cloned().collect();
            // Without its id it would get another one, and lose its password.
            let id = path == [key("id")];
            // A connection of which nothing can be read would be missing without a word.
            let whole = path.is_empty() && matches!(piece.effect, Effect::Connection(_));
            if id || whole || !remove(kept.as_table_mut(), &full) {
                return Err(refused);
            }
            let shown = matches!(path.as_slice(), [Step::Key(k)] if shown(&piece.effect, k));
            if unknown {
                let effect = if shown { Effect::Default } else { piece.effect.clone() };
                let (line, value) = (line_of(text, spans.as_table(), &full), !is_unknown_key(&e));
                let said =
                    Some(&full).filter(|_| value && effect == Effect::Default).and_then(|p| display_value(&all, p));
                let connection = match &piece.effect {
                    Effect::Connection(id) => Some(*id),
                    _ => None,
                };
                left.unread.push(Unread { key: named(&full), line, value, said, connection, effect });
                left.paths.push(full);
            }
            // A key that is not known here is not missed by anything.
            lacks |= !shown && !is_unknown_key(&e);
            if path.is_empty() {
                break;
            }
            take(&mut piece.value, &path);
        }
    }
    // Something about several pieces at once, such as an id that two connections have.
    let kept = kept.to_string();
    let config = parse(&kept).map_err(|_| refused.clone())?;
    if left.unread.is_empty() || config.ids_assigned {
        return Err(refused);
    }
    Ok(Looked { config, kept: Some(kept), left })
}

/// The pieces of a file.
fn pieces(all: &Table) -> Vec<Piece> {
    let mut out = Vec::new();
    for (name, value) in all {
        let entry = |effect: fn(String) -> Effect, t: &Table| -> Vec<Piece> {
            t.iter()
                .map(|(k, v)| Piece { path: vec![key(name), key(k)], value: v.clone(), effect: effect(k.clone()) })
                .collect()
        };
        match (name.as_str(), value) {
            ("version", _) => {}
            ("connections", Value::Array(a)) => out.extend(a.iter().enumerate().map(|(i, v)| Piece {
                path: vec![key(name), Step::Nth(i)],
                value: v.clone(),
                // One without an id gets the file refused.
                effect: Effect::Connection(id_of(v)),
            })),
            ("policy", Value::Table(t)) => {
                out.extend(entry(|k| if k == policy::DEFAULT { Effect::All } else { Effect::Environment(k) }, t))
            }
            ("tunnels", Value::Table(t)) => out.extend(entry(Effect::Tunnel, t)),
            ("startup" | "sessions", Value::Table(t)) => out.extend(entry(Effect::Startup, t)),
            (k, v) => {
                let effect = if k == KEYMAP { Some(Effect::Default) } else { mark(k) };
                out.push(Piece { path: vec![key(k)], value: v.clone(), effect: effect.unwrap_or(Effect::All) });
            }
        }
    }
    out
}

fn id_of(connection: &Value) -> ProfileId {
    connection.get("id").and_then(Value::as_str).and_then(ProfileId::parse).unwrap_or_else(ProfileId::unset)
}

/// What the parser says to a file with only `piece` in it: the error, and what tells it from another
/// one ([`says`]).
fn alone(piece: &Piece) -> Result<Config, (ConfigError, String)> {
    let mut file = Table::new();
    file.insert("version".into(), Value::Integer(CONFIG_VERSION.into()));
    let value = piece.value.clone();
    match piece.path.as_slice() {
        [Step::Key(k)] => file.insert(k.clone(), value),
        [Step::Key(k), Step::Key(entry)] => file.insert(k.clone(), Table::from_iter([(entry.clone(), value)]).into()),
        [Step::Key(k), _] => file.insert(k.clone(), Value::Array(vec![value])),
        _ => None,
    };
    let text = file.to_string();
    parse(&text).map_err(|e| {
        let says = says(&e, &text);
        (e, says)
    })
}

/// The error is about a key or a value that the parser does not take, and not about one that is missing
/// or there twice.
fn not_understood(e: &ConfigError) -> bool {
    matches!(e, ConfigError::Syntax(_) | ConfigError::Value { .. })
}

/// The error is about a key that the parser does not know, whatever its value.
fn is_unknown_key(e: &ConfigError) -> bool {
    matches!(e, ConfigError::Syntax(f) if f.detail.starts_with("unknown field"))
}

/// An error without the number of its line, as what stands before it may be taken out, but with what
/// the line says: two values can be wrong in the same words. An unknown key is named by the error, and
/// its line can be the head of a table, which changes with what is in it.
fn says(e: &ConfigError, text: &str) -> String {
    let f = match e {
        ConfigError::Syntax(f) => f,
        // Not the connection's name, which is another one without its key.
        ConfigError::Value { key, value, .. } => return format!("{key} = {value}"),
        e => return format!("{e:?}"),
    };
    let line = match &f.kind {
        _ if is_unknown_key(e) => None,
        FaultKind::Toml { line } => *line,
        FaultKind::Unknown { line, .. } => Some(*line),
        FaultKind::NotOneOf(v) => Some(v.line),
        _ => None,
    };
    let line = line.and_then(|n| text.lines().nth(n.checked_sub(1)?)).unwrap_or_default();
    format!("{}\n{line}", f.detail)
}

/// The key of `piece` that the parser's `answer` is about: the first one without which it gives
/// another answer, as deep as possible. `None`: it is none of its keys. That something is missing
/// without a key is another answer too, but says little: any key that is needed does that. So it
/// counts only when no other key is found.
fn blame(piece: &Piece, answer: &str) -> Option<Vec<Step>> {
    let mut paths = Vec::new();
    keys(&piece.value, &mut Vec::new(), &mut paths);
    let mut needed = None;
    for path in paths {
        let mut without = Piece { path: piece.path.clone(), value: piece.value.clone(), effect: piece.effect.clone() };
        take(&mut without.value, &path);
        match alone(&without) {
            Err((_, says)) if says == answer => {}
            Err((e, _)) if !not_understood(&e) => needed = needed.or(Some(path)),
            _ => return Some(path),
        }
    }
    needed
}

/// The paths of every key in `value`, each table's own keys before its name.
fn keys(value: &Value, at: &mut Vec<Step>, out: &mut Vec<Vec<Step>>) {
    let Value::Table(t) = value else { return };
    for (k, v) in t {
        at.push(key(k));
        keys(v, at, out);
        out.push(at.clone());
        at.pop();
    }
}

fn take(value: &mut Value, path: &[Step]) {
    match (value, path) {
        (Value::Table(t), [Step::Key(k)]) => {
            t.remove(k);
        }
        (Value::Table(t), [Step::Key(k), rest @ ..]) => {
            if let Some(v) = t.get_mut(k) {
                take(v, rest);
            }
        }
        _ => {}
    }
}

/// Takes the item at `path` out of the file; `false` when it is not found there.
fn remove(t: &mut dyn TableLike, path: &[Step]) -> bool {
    match path {
        [Step::Key(k)] => t.remove(k).is_some(),
        [Step::Key(k), Step::Nth(i), rest @ ..] => match t.get_mut(k) {
            Some(Item::ArrayOfTables(a)) => a.get_mut(*i).is_some_and(|t| remove(t, rest)),
            Some(item) => {
                let table = item.as_array_mut().and_then(|a| a.get_mut(*i)).and_then(|v| v.as_inline_table_mut());
                table.is_some_and(|t| remove(t, rest))
            }
            None => false,
        },
        [Step::Key(k), rest @ ..] => t.get_mut(k).and_then(Item::as_table_like_mut).is_some_and(|t| remove(t, rest)),
        _ => false,
    }
}

pub(super) fn line_of(text: &str, t: &dyn TableLike, path: &[Step]) -> Option<usize> {
    match path {
        [Step::Key(k)] => {
            let (key, item) = t.get_key_value(k)?;
            let at = key.span().or_else(|| item.span())?.start;
            Some(text[..at].matches('\n').count() + 1)
        }
        [Step::Key(k), Step::Nth(i), rest @ ..] => match t.get(k)? {
            Item::ArrayOfTables(a) => line_of(text, a.get(*i)?, rest),
            item => line_of(text, item.as_array()?.get(*i)?.as_inline_table()?, rest),
        },
        [Step::Key(k), rest @ ..] => line_of(text, t.get(k)?.as_table_like()?, rest),
        _ => None,
    }
}

/// The most of a value that [`Unread::said`] keeps.
const SAID: usize = 40;

/// What the file has at `path`, when that is a display setting: a word, a number or a switch, and none
/// of a list or a table.
fn display_value(file: &Table, path: &[Step]) -> Option<String> {
    let [Step::Key(top), rest @ ..] = path else { return None };
    if !DISPLAY.contains(&top.as_str()) {
        return None;
    }
    let mut value = file.get(top)?;
    for step in rest {
        let Step::Key(k) = step else { return None };
        value = value.get(k)?;
    }
    let text = match value {
        Value::String(s) => s.clone(),
        Value::Integer(_) | Value::Float(_) | Value::Boolean(_) => value.to_string(),
        _ => return None,
    };
    let cut = text.chars().count() > SAID;
    let kept: String = text.chars().take(if cut { SAID - 1 } else { SAID }).collect();
    Some(if cut { format!("{kept}…") } else { kept })
}

/// A path as it is shown: the number of a connection says nothing, its name is told beside it.
pub(super) fn named(path: &[Step]) -> String {
    let keys: Vec<&str> =
        path.iter().filter_map(|s| if let Step::Key(k) = s { Some(k.as_str()) } else { None }).collect();
    keys.join(".")
}

#[cfg(test)]
mod tests;
