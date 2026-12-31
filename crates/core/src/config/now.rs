//! The config file as it is now, against what this process goes by: may a connection still open?
//!
//! Another datarig or an editor may change the file while this process runs, and make a rule stricter.
//! The changes of others are not read in (see [`super::merge`]), so before a connection opens it is
//! asked whether what holds for it is still the same ([`judge`]).
//!
//! **What is compared** is what comes out for one connection: its address, tunnel, Startup SQL and the
//! rules of its environment (or the default rules, without one). Not the text, and not the names: an
//! environment that was renamed and has the same rules changes nothing.
//!
//! **Three sides.** Only what the file says otherwise than this process has `known` it was changed by
//! others. That is held against what the connection would open with here. The two are not the same when
//! a change made here could not be saved.
//!
//! **Which differences count.** A rule that has an order (stricter, looser) keeps the connection closed
//! only when the file is stricter. Anything else keeps it closed when it is different at all. Display
//! settings and where a password is stored are not looked at. That the password in the file is another one
//! is told beside the verdict ([`password`]): the server is the same, so it keeps nothing closed.
//! [`facts`] takes the settings apart without `..`: a new one does not compile until it is decided here
//! what it does.
//!
//! No value leaves this module: a DSN or a command can hold a password. A [`Change`] has the key and
//! the line.

use super::merge::{Entry, entries, find, parse, place_of, plain, plain_table};
use super::part::{Step, Unread, line_of, look, named};
use super::{Config, ConfigError, ENV_ALIASES, STARTUP_ALIASES};
use crate::fault::ConfigItem;
use crate::policy::{self, CommitRule, PagingMode, Policies, Policy};
use crate::profile::ConnectionConfig;
use crate::profile::dsn;
use crate::profile::session::{SessionPreset, SessionRef};
use crate::profile::ssh::SshSettings;
use crate::profile::tunnel::{self, Route, TunnelPreset};
use crate::secret::PasswordSource;
use crate::tls::TlsMode;
use std::time::Duration;
use toml_edit::{Document, DocumentMut, Item};

/// A config file's text, read as far as this version knows it.
pub struct View {
    pub(super) text: String,
    config: Config,
    unread: Vec<Unread>,
    /// The connections in the file's order, as [`Config::connections`]: with the ids that are written there.
    /// One without gets another id at each reading.
    pub(super) written: Vec<Entry>,
    pub(super) doc: DocumentMut,
}

/// What a connection opens with in this process.
#[derive(Clone, Copy)]
pub struct Here<'a> {
    pub connection: &'a ConnectionConfig,
    pub policies: &'a Policies,
    pub tunnels: &'a [TunnelPreset],
    pub sessions: &'a [SessionPreset],
    /// The top-level settings, for rules that leave them out.
    pub lock_wait: Option<Duration>,
    pub idle_disconnect: Option<Duration>,
}

/// Where the file says something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// As the file has it: `policy.prod.read_only`, `connections.port`.
    pub key: String,
    /// `None`: the file does not have the key any more, so its default counts.
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nobody changed anything that concerns the connection.
    Same,
    /// It may open: the file only allows more than this process does. The first such place.
    Looser(Change),
    /// It must not open: the file is stricter, or says something else.
    Changed(Change),
    /// It must not open: something that concerns it is new in the file and not known to this version.
    Unknown(Change),
    /// It must not open: the file does not have it any more.
    Gone,
}

impl View {
    pub fn of(text: &str) -> Result<Self, ConfigError> {
        let looked = look(text)?;
        let doc = parse(text).map_err(ConfigError::Syntax)?;
        let written = entries(&doc, ConfigItem::Connection);
        Ok(Self { text: text.to_string(), config: looked.config, unread: looked.left.unread, written, doc })
    }

    /// The connections of that name that have no id in the file.
    fn nameless(&self, name: &str) -> Vec<usize> {
        let of = |(i, e): (usize, &Entry)| (e.id.is_none() && e.name == name).then_some(i);
        self.written.iter().enumerate().filter_map(of).collect()
    }

    pub(super) fn here(&self, i: usize) -> Here<'_> {
        self.with(&self.config.connections[i])
    }

    /// Connection `c` with all else as the file has it.
    fn with<'a>(&'a self, connection: &'a ConnectionConfig) -> Here<'a> {
        Here {
            connection,
            policies: &self.config.policies,
            tunnels: &self.config.tunnels,
            sessions: &self.config.sessions,
            lock_wait: self.config.prefs.lock_wait,
            idle_disconnect: self.config.prefs.idle_disconnect,
        }
    }

    /// What keeps connection `i` closed as this version does not know it.
    pub(super) fn closed(&self, i: usize) -> Option<&Unread> {
        self.unread.iter().find(|u| u.closes(&self.config.connections[i], &self.config.policies))
    }

    /// What the file has at `path`.
    fn at(&self, path: &[Step]) -> Option<toml::Value> {
        let mut item = self.doc.as_item();
        let mut inline = None;
        for (i, step) in path.iter().enumerate() {
            item = match step {
                Step::Key(k) => item.get(k.as_str())?,
                Step::Nth(n) => match item {
                    Item::ArrayOfTables(a) => {
                        let mut value = plain_table(a.get(*n)?);
                        for step in &path[i + 1..] {
                            let Step::Key(k) = step else { return None };
                            value = value.get(k)?.clone();
                        }
                        inline = Some(value);
                        break;
                    }
                    item => item.get(*n)?,
                },
            };
        }
        inline.or_else(|| Some(plain(item)))
    }
}

/// How the password in the file stands to the one that this process read there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordNow {
    /// Another one.
    Another,
    /// There is one, and there was none: it may be the one that is stored.
    New,
    /// It is gone from the connection string.
    Gone,
    /// The one beside the address is gone: datarig itself moves it to a store.
    Moved,
}

/// The password in the file is not the one that was read ([`password`]). It has what is there now, so that
/// the same change is known again. That never leaves it, also not by `Debug`.
#[derive(Clone)]
pub struct Password {
    pub is: PasswordNow,
    /// The connection string can be told from its password, so it can be taken over.
    pub clear: bool,
    there: Secrets,
}

/// The same change of the file. How it stands to the password that this process has is no part of that: one from a
/// store is not here before it was read, and is after that.
impl PartialEq for Password {
    fn eq(&self, other: &Self) -> bool {
        self.there == other.there
    }
}

impl Eq for Password {}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Password").field("is", &self.is).field("clear", &self.clear).finish_non_exhaustive()
    }
}

/// The passwords that a connection has in the file. No `Debug`.
#[derive(Clone, PartialEq, Eq)]
struct Secrets {
    /// Of its connection string, or all of a string that is not known for certain.
    dsn: Result<Vec<(String, String)>, String>,
    /// The one beside the address, where it is used.
    plain: String,
}

impl Secrets {
    fn of(c: &ConnectionConfig) -> Self {
        let dsn = c.dsn.as_deref().map_or(Ok(Vec::new()), |d| dsn::passwords(d).ok_or_else(|| d.to_string()));
        let plain = if super::has_movable_plaintext(c) { c.password.clone() } else { String::new() };
        Self { dsn, plain }
    }

    fn in_dsn(&self) -> bool {
        self.dsn.as_ref().map_or(true, |all| !all.is_empty())
    }

    fn any(&self) -> bool {
        self.in_dsn() || !self.plain.is_empty()
    }
}

/// Whether others changed the password of the connection that would open as `here`. `None` as well when it is
/// the one that `here` has, or when the connection has no id to be found by.
pub fn password(known: &View, now: &View, here: &Here) -> Option<Password> {
    let id = here.connection.id.to_string();
    let find = |v: &View| {
        let i = v.written.iter().position(|e| e.id.as_deref() == Some(&id))?;
        Some(Secrets::of(&v.config.connections[i]))
    };
    let (before, there, mine) = (find(known)?, find(now)?, Secrets::of(here.connection));
    if there == before || there == mine {
        return None;
    }
    let is = match () {
        () if there.dsn == before.dsn && there.plain.is_empty() => PasswordNow::Moved,
        () if there.any() && (before.any() || mine.any()) => PasswordNow::Another,
        () if there.any() => PasswordNow::New,
        () if before.in_dsn() => PasswordNow::Gone,
        () => PasswordNow::Moved,
    };
    Some(Password { is, clear: before.dsn.is_ok() && there.dsn.is_ok(), there })
}

/// Which of `places` made the difference, for the connection that is number `was` in `known` and number
/// `is` in `now`: the first that is new or another one, else the first that is gone.
fn change(known: &View, was: Option<usize>, now: &View, is: usize, places: &[Place]) -> Change {
    let here = |p: &Place| now.at(&p.path(is));
    let before = |p: &Place| was.and_then(|w| known.at(&p.path(w)));
    let place = (places.iter().find(|p| here(p).is_some_and(|v| before(p).as_ref() != Some(&v))))
        .or_else(|| places.iter().find(|p| here(p).is_none() && before(p).is_some()))
        .or_else(|| places.iter().find(|p| here(p).is_some()))
        .or(places.first());
    let path = place.map(|p| p.path(is)).unwrap_or_default();
    let spans = Document::parse(now.text.as_str()).ok();
    Change { key: named(&path), line: spans.and_then(|s| line_of(&now.text, s.as_table(), &path)) }
}

/// Whether the connection that would open as `here` may, with the file as it is `now`. `known`: the file
/// as this process knows it ([`super::Base::known`]).
pub fn judge(known: &View, now: &View, here: &Here) -> Verdict {
    if known.text == now.text {
        return Verdict::Same;
    }
    let c = here.connection;
    let e = Entry {
        id: Some(c.id.to_string()),
        name: c.origin.clone().unwrap_or_else(|| c.name.clone()),
        item: Item::None,
    };
    let by_id = |all: &[Entry]| all.iter().position(|x| x.id == e.id);
    let Some(was) = find(&known.written, &e) else {
        // It was made here and could not be saved, so the file has it only by its id.
        return by_id(&now.written).map_or(Verdict::Same, |is| compare(known, None, now, is, here));
    };
    // Several of its name and without an id: which one it is cannot be told, so none of them may have
    // changed.
    let (before, after) = (known.nameless(&e.name), now.nameless(&e.name));
    if by_id(&now.written).is_none() && (after.len() > 1 || by_id(&known.written).is_none() && before.len() > 1) {
        if before.len() != after.len() {
            return Verdict::Gone;
        }
        let all = before.iter().zip(&after).map(|(w, i)| compare(known, Some(*w), now, *i, &known.here(*w)));
        let mut looser = Verdict::Same;
        for v in all {
            match v {
                Verdict::Same => {}
                Verdict::Looser(_) => looser = v,
                refused => return refused,
            }
        }
        return looser;
    }
    match place_of(&known.written, &now.written, &e) {
        Some(is) => compare(known, Some(was), now, is, here),
        None => Verdict::Gone,
    }
}

/// [`judge`] for a connection that is not one of the file but of a form: only what it takes from
/// elsewhere there is compared, the rules, the tunnel and the Startup SQL that it names.
pub fn judge_with(known: &View, now: &View, here: &Here) -> Verdict {
    if known.text == now.text {
        return Verdict::Same;
    }
    let c = here.connection;
    let closed = |v: &View| v.unread.iter().find(|u| u.closes(c, &v.config.policies)).map(|u| (u.key.clone(), u.line));
    if let (Some((key, line)), None) = (closed(now), closed(known)) {
        return Verdict::Unknown(Change { key, line });
    }
    let of = |v: &View| facts(&v.with(c));
    differ(known, None, now, usize::MAX, (of(known), of(now), facts(here)))
}

/// [`judge`] for the connection that is number `was` in `known` and number `is` in `now`.
fn compare(known: &View, was: Option<usize>, now: &View, is: usize, here: &Here) -> Verdict {
    if let Some(u) = now.closed(is).filter(|_| was.is_none_or(|w| known.closed(w).is_none())) {
        return Verdict::Unknown(Change { key: u.key.clone(), line: u.line });
    }
    // One that was not in the file: all that is there counts.
    let before = was.map(|w| facts(&known.here(w))).unwrap_or_default();
    differ(known, was, now, is, (before, facts(&now.here(is)), facts(here)))
}

/// The first of the facts that keeps the connection closed: `before` as the file was (or none), `theirs`
/// as it is now, `mine` as it would open with.
fn differ(
    known: &View,
    was: Option<usize>,
    now: &View,
    is: usize,
    (before, theirs, mine): (Vec<Fact>, Vec<Fact>, Vec<Fact>),
) -> Verdict {
    let mut looser = None;
    for (i, (there, mine)) in theirs.iter().zip(&mine).enumerate() {
        // Nobody else changed it. If it is another one here, that is a change that could not be saved.
        if before.get(i).is_some_and(|b| b.holds == there.holds) {
            continue;
        }
        match there.holds.against(&mine.holds) {
            Against::Same => {}
            Against::Looser => looser = looser.or(Some(&there.places)),
            Against::Stricter => return Verdict::Changed(change(known, was, now, is, &there.places)),
        }
    }
    looser.map_or(Verdict::Same, |places| Verdict::Looser(change(known, was, now, is, places)))
}

/// One thing that holds for a connection.
pub(super) struct Fact {
    pub(super) holds: Holds,
    /// Its value for the user to see. `None`: it can hold a password, or is not one value.
    pub(super) shown: Option<String>,
    /// It decides on the server that is reached: it has to be seen.
    pub(super) decides: bool,
    /// It names something that is not there.
    pub(super) missing: bool,
    /// The keys that it may come from, the closest first.
    places: Vec<Place>,
}

/// A key of the file.
enum Place {
    /// Of the connection itself.
    Own(Vec<&'static str>),
    /// Of an entry of a table of entries: `[policy.<name>]`.
    Entry(&'static str, String, &'static str),
    Top(&'static str),
}

impl Fact {
    fn new(holds: Holds, places: Vec<Place>) -> Self {
        Self { holds, shown: None, decides: false, missing: false, places }
    }

    fn shown(mut self, shown: Option<String>) -> Self {
        self.shown = shown;
        self
    }

    /// Where it comes from first, as the user knows it.
    pub(super) fn key(&self) -> String {
        let key = self.places.first().map(|p| named(&p.path(0))).unwrap_or_default();
        key.strip_prefix("connections.").map_or(key.clone(), str::to_string)
    }
}

/// Whether `there` allows more or protects less than `here`, as far as it can be told: also of what only
/// counts as another one in [`judge`].
pub(super) fn shown_less(there: &Fact, here: &Fact) -> bool {
    let key = there.key();
    // Whatever the driver calls them.
    let rank = |f: &Fact| match &f.holds {
        Holds::Exactly(v) => TlsMode::ALL.iter().position(|m| v.first().is_some_and(|v| *v == format!("{m:?}"))),
        _ => None,
    };
    match (&there.holds, key.as_str()) {
        (Holds::Exactly(_), "sslmode") => rank(there) < rank(here),
        (Holds::Exactly(v), "tunnel") => v.iter().any(|v| v == "direct"),
        (Holds::Exactly(v), "allow_public_key_retrieval") => v.iter().any(|v| v == "true"),
        (Holds::Exactly(v), "server_public_key_file" | "sslrootcert") => v.is_empty(),
        (Holds::Exactly(_), _) => false,
        _ => matches!(there.holds.against(&here.holds), Against::Looser),
    }
}

impl Place {
    fn path(&self, i: usize) -> Vec<Step> {
        let key = |k: &str| Step::Key(k.to_string());
        match self {
            Place::Own(keys) => {
                [key("connections"), Step::Nth(i)].into_iter().chain(keys.iter().map(|k| key(k))).collect()
            }
            Place::Entry(table, name, k) => vec![key(table), key(name), key(k)],
            Place::Top(k) => vec![key(k)],
        }
    }
}

/// No `Debug`: it can hold a password.
#[derive(PartialEq, Eq)]
pub(super) enum Holds {
    /// Has no order: any other one is stricter.
    Exactly(Vec<String>),
    /// On is the stricter one.
    Guard(bool),
    /// The shorter, the stricter; `None`: no limit.
    Limit(Option<Duration>),
    /// What is allowed; the fewer, the stricter. `None`: everything.
    Allowed(Option<Vec<String>>),
}

/// How the file stands to what is here.
enum Against {
    Same,
    Looser,
    Stricter,
}

impl Holds {
    fn against(&self, here: &Holds) -> Against {
        if self == here {
            return Against::Same;
        }
        let looser = match (self, here) {
            (Holds::Guard(there), Holds::Guard(_)) => !there,
            (Holds::Limit(there), Holds::Limit(here)) => match (there, here) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(there), Some(here)) => there >= here,
            },
            (Holds::Allowed(there), Holds::Allowed(here)) => match (there, here) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(there), Some(here)) => here.iter().all(|h| there.contains(h)),
            },
            _ => false,
        };
        if looser { Against::Looser } else { Against::Stricter }
    }
}

/// What holds for a connection, always the same things in the same order.
pub(super) fn facts(here: &Here) -> Vec<Fact> {
    let ConnectionConfig {
        id: _,
        name: _,
        driver,
        host,
        port,
        user,
        // By [`password`].
        password: _,
        database,
        path,
        sslmode,
        sslrootcert,
        sslcert,
        sslkey,
        dsn,
        folder: _,
        color: _,
        icon: _,
        policy,
        // By `source` below.
        password_source: _,
        password_command: _,
        password_env: _,
        statement_cache,
        server_public_key_file,
        allow_public_key_retrieval,
        // By `route` below.
        ssh: _,
        tunnel,
        session,
        session_sql,
        // Moved to the two above as the file is read.
        old_session: _,
        old_session_sql: _,
        origin: _,
    } = here.connection;
    let mut out = Vec::new();
    // Settings that do not fit together, such as a check without its file, still name their mode.
    let mode = here.connection.tls().map(|t| t.mode).ok();
    let mode = mode.or_else(|| TlsMode::parse(here.connection.scheme(), sslmode.trim()));
    let mut own = |key: &'static str, value: Vec<String>| {
        let shown = match key {
            "dsn" => dsn.as_deref().map_or(Some(String::new()), dsn::without_passwords),
            "password_command" | "password_env" => None,
            // As the driver spells it, and not how the mode is called here.
            "sslmode" => mode.map(|m| m.name(here.connection.scheme()).to_string()),
            _ => field_shown(key, value.first()),
        };
        let decides = matches!(key, "host" | "port" | "path" | "dsn" | "driver");
        let holds = Holds::Exactly(value);
        out.push(Fact { decides, ..Fact::new(holds, vec![Place::Own(vec![key])]).shown(shown) });
    };
    let optional = |v: &Option<String>| v.iter().cloned().collect::<Vec<_>>();
    own("driver", vec![driver.clone()]);
    own("host", vec![host.clone()]);
    own("port", vec![port.to_string()]);
    own("user", vec![user.clone()]);
    own("database", vec![database.clone()]);
    own("path", optional(path));
    // Without its password, for the same reason.
    own("dsn", dsn.iter().map(|d| bare(d)).collect());
    own("sslrootcert", optional(sslrootcert));
    own("sslcert", optional(sslcert));
    own("sslkey", optional(sslkey));
    own("server_public_key_file", optional(server_public_key_file));
    // The mode that counts: one that is written out as the default is no change. After the files, as they
    // make another mode of it.
    own("sslmode", vec![mode.map_or(sslmode.clone(), |m| format!("{m:?}"))]);
    own("allow_public_key_retrieval", vec![allow_public_key_retrieval.to_string()]);
    own("statement_cache", vec![statement_cache.to_string()]);
    let [command, env] = runs(&here.connection.source());
    own("password_command", command);
    own("password_env", env);
    route(here, tunnel.as_deref(), &mut out);

    let name = policy.as_deref().unwrap_or(policy::DEFAULT);
    let found = here.policies.get(Some(name)).ok();
    let there = vec![Place::Own(vec!["policy"])];
    let missing = found.is_none();
    out.push(Fact { missing, ..Fact::new(Holds::Exactly(vec![found.is_some().to_string()]), there) });
    let rules = found.unwrap_or_default();
    startup(here, name, &rules, session, session_sql, &mut out);
    self::rules(here, name, &rules, &mut out);
    out
}

/// The value of field `key` for the user to see. `None` when something else may be in it, as after an address
/// was pasted there: that can have a password.
fn field_shown(key: &str, value: Option<&String>) -> Option<String> {
    let Some(value) = value else { return Some(String::new()) };
    let more = match key {
        "host" => !dsn::shows_server(value),
        "user" => dsn::secret_of_user(value).is_some(),
        "driver" => crate::profile::shown_name(value) != value,
        _ => value.contains("://") || dsn::secret_of_field(value).is_some(),
    };
    (!more).then(|| value.clone())
}

/// What a DSN says but for its passwords, to be compared and never shown.
fn bare(text: &str) -> String {
    if let Some(shown) = dsn::without_passwords(text) {
        return shown;
    }
    let secret = |key: &str| dsn::holds_password(key) == Some(true);
    let Some((server, options)) = text.split_once('?').filter(|_| text.contains("://")) else {
        return match dsn::conninfo(text) {
            Some(all) if !text.contains("://") => {
                all.iter().filter(|p| !secret(&p.key)).map(|p| format!("{}={:?} ", p.key, p.value)).collect()
            }
            _ => without_login(text),
        };
    };
    let rest = options.split('&').filter(|p| !secret(p.split('=').next().unwrap_or_default()));
    format!("{} {}", without_login(server), rest.collect::<Vec<_>>().join("&"))
}

/// URL `text` without the password before its server.
fn without_login(text: &str) -> String {
    match dsn::secret_span(text) {
        // With the colon before it.
        Some((from, to)) => format!("{}{}", &text[..from - 1], &text[to..]),
        None => text.to_string(),
    }
}

/// The command and the variable that a password comes from. A store or the prompt is neither: the
/// password may be moved between them.
fn runs(source: &PasswordSource) -> [Vec<String>; 2] {
    match source {
        PasswordSource::Command(c) => [vec![c.clone()], Vec::new()],
        PasswordSource::Env(v) => [Vec::new(), vec![v.clone()]],
        PasswordSource::Keychain | PasswordSource::File | PasswordSource::Prompt => [Vec::new(), Vec::new()],
    }
}

/// How the connection is reached.
fn route(here: &Here, tunnel: Option<&str>, out: &mut Vec<Fact>) {
    let none = SshSettings::default();
    let (how, settings) = match tunnel::route(here.connection, here.tunnels) {
        Ok(Route::Direct) => ("direct", &none),
        // Its own or a preset with the same settings: the same way.
        Ok(r) => ("tunnel", r.settings().unwrap_or(&none)),
        Err(_) => ("wrong", &none),
    };
    let which = [vec!["tunnel"], vec!["ssh", "enabled"], vec!["ssh"]].map(Place::Own);
    let way = Fact::new(Holds::Exactly(vec![how.to_string()]), which.into()).shown(Some(how.to_string()));
    out.push(Fact { missing: how == "wrong", decides: true, ..way });
    let SshSettings {
        enabled: _,
        host,
        port,
        user,
        auth,
        key_file,
        // By `source`, as the connection's.
        secret_source: _,
        secret_command: _,
        secret_env: _,
        // How long a dead tunnel is waited for: comfort.
        keepalive: _,
        timeout: _,
    } = settings;
    let [command, env] = if auth.has_secret() { runs(&settings.source()) } else { [Vec::new(), Vec::new()] };
    let mut hop = |key: &'static str, value: Vec<String>| {
        let places = match tunnel {
            // Or it is another tunnel that the connection names now.
            Some(name) => vec![Place::Entry("tunnels", name.to_string(), key), Place::Own(vec!["tunnel"])],
            None => vec![Place::Own(vec!["ssh", key])],
        };
        // Without a tunnel there is nothing to say of it, not even what it would be by default.
        let first = value.first().filter(|_| how != "direct");
        let shown = field_shown(key, first).filter(|_| !key.starts_with("secret_"));
        let decides = matches!(key, "host" | "port");
        out.push(Fact { decides, ..Fact::new(Holds::Exactly(value), places).shown(shown) });
    };
    hop("host", vec![host.clone()]);
    hop("port", vec![port.to_string()]);
    hop("user", vec![user.clone()]);
    hop("auth", vec![format!("{auth:?}")]);
    hop("key_file", key_file.iter().cloned().collect());
    hop("secret_command", command);
    hop("secret_env", env);
}

/// The statements that its query sessions start with: the preset's, then its own.
fn startup(here: &Here, env: &str, rules: &Policy, session: &SessionRef, own: &[String], out: &mut Vec<Fact>) {
    let mapped = || here.connection.dbms().and_then(|d| rules.session.get(d)).map(str::to_string);
    let name = match session {
        SessionRef::Off => None,
        SessionRef::Named(n) => Some(n.clone()),
        SessionRef::Inherit => mapped(),
    };
    let preset = name.as_ref().map(|n| here.sessions.iter().find(|p| p.name == *n));
    let says = match preset {
        None => Vec::new(),
        Some(None) => vec!["missing".to_string()],
        Some(Some(p)) => std::iter::once(format!("{:?}", p.dbms)).chain(p.sql.iter().cloned()).collect(),
    };
    let [(table, old_table), (_, old_ref), (own_key, old_own)] = STARTUP_ALIASES;
    let entry = |t| name.clone().map(|n| Place::Entry(t, n, "sql"));
    let mut places: Vec<Place> = [table, old_table].into_iter().filter_map(entry).collect();
    places.extend([table, old_ref].map(|k| Place::Own(vec![k])));
    places.extend([table, old_ref].map(|k| Place::Entry("policy", env.to_string(), k)));
    // Or the one of another environment that the connection has now.
    places.push(Place::Own(vec!["policy"]));
    let missing = matches!(preset, Some(None));
    out.push(Fact { missing, ..Fact::new(Holds::Exactly(says), places) });
    let places = [own_key, old_own].map(|k| Place::Own(vec![k])).into();
    out.push(Fact::new(Holds::Exactly(own.to_vec()), places));
}

/// The rules that its environment `env` comes to.
fn rules(here: &Here, env: &str, rules: &Policy, out: &mut Vec<Fact>) {
    let Policy {
        paging,
        paging_idle_timeout,
        // This machine's disk.
        spill_limit: _,
        read_only,
        confirm,
        commit,
        tx_idle_warning,
        tx_idle_rollback,
        idle_disconnect,
        lock_wait,
        // By `startup`.
        session: _,
        read_only_functions,
        read_only_extensions,
    } = rules;
    let mut rule = |key: &'static str, holds: Holds| {
        let old = ENV_ALIASES.iter().find(|(k, _)| *k == key).map(|(_, old)| *old);
        // What an environment leaves out is built in, but for the two that have a setting at the top.
        let mut places: Vec<Place> =
            std::iter::once(key).chain(old).map(|k| Place::Entry("policy", env.to_string(), k)).collect();
        if ["lock_wait", "idle_disconnect"].contains(&key) {
            places.push(Place::Top(key));
        }
        // The rule may be the one of another environment that the connection has now.
        places.push(Place::Own(vec!["policy"]));
        let shown = match (&holds, key) {
            (Holds::Guard(on), "confirm") => if *on { "writes" } else { "destructive" }.to_string(),
            (Holds::Guard(on), "commit") => if *on { "manual" } else { "auto" }.to_string(),
            (Holds::Guard(on), "paging") => if *on { "no_hold" } else { "hold" }.to_string(),
            (Holds::Guard(on), _) => on.to_string(),
            // Nothing is held, so nothing is closed.
            (Holds::Limit(Some(Duration::ZERO)), _) => String::new(),
            (Holds::Limit(d), _) => policy::format_timeout(*d),
            // Nothing is refused, so nothing has to be allowed.
            (Holds::Allowed(None), _) => String::new(),
            (Holds::Allowed(Some(all)), _) => all.join(", "),
            (Holds::Exactly(_), _) => String::new(),
        };
        out.push(Fact::new(holds, places).shown(Some(shown)));
    };
    rule("read_only", Holds::Guard(*read_only));
    rule("confirm", Holds::Guard(confirm.writes()));
    rule("commit", Holds::Guard(matches!(commit, CommitRule::Manual)));
    // They count only where nothing else may run.
    let allowed = |mut all: Vec<String>| {
        all.sort();
        all.dedup();
        Holds::Allowed(read_only.then_some(all))
    };
    rule("read_only_functions", allowed(read_only_functions.iter().map(|f| f.entry.trim().to_string()).collect()));
    rule("read_only_extensions", allowed(read_only_extensions.clone()));
    let holds = matches!(paging, PagingMode::Hold);
    rule("paging", Holds::Guard(!holds));
    // Without a portal that is held there is nothing to close.
    rule("paging_idle_timeout", Holds::Limit(if holds { *paging_idle_timeout } else { Some(Duration::ZERO) }));
    rule("tx_idle_warning", Holds::Limit(*tx_idle_warning));
    rule("tx_idle_rollback", Holds::Limit(*tx_idle_rollback));
    rule("idle_disconnect", Holds::Limit(idle_disconnect.unwrap_or(here.idle_disconnect)));
    rule("lock_wait", Holds::Limit(lock_wait.unwrap_or(here.lock_wait)));
}

#[cfg(test)]
mod tests;
