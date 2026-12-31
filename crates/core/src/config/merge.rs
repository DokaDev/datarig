//! Saving next to others: a second datarig or an editor may write to the config file while this
//! one runs.
//!
//! **What changed here.** A [`Base`] keeps the file as it was read. A save compares what it would
//! have written then with what it writes now; the difference is what this process changed, and only
//! that goes into the file as it is at that moment. Not more, also when nobody else touched it: an
//! item that is only written out more fully (a port that was left to its default) would look
//! changed to another datarig.
//!
//! **What others wrote stays theirs.** This process does not read it in, so after a save the base
//! goes on without it: else it would look deleted here at the next save, and an item they changed
//! would look like the one this process knows.
//!
//! **The same item on both sides.** A connection, tunnel, environment, startup SQL preset and the
//! default rules are each one item: changed here and there, the file keeps theirs and the save fails
//! ([`FaultKind::ConfigConflict`]). They are not merged key by key: the host of one side with the
//! port or the environment of the other could reach a server nobody meant. Of any other setting the
//! value picked here is written, and the other one is told ([`Saved::replaced`]).
//!
//! **What this version does not know** ([`super::part`]) stays as it is, below an item that is changed
//! or gets another name here too. It goes only with the item it is in, when the user deletes that.
//!
//! **Two saves at a time** take turns, and a change by a program that does not is noticed
//! ([`crate::fsutil::change`]).

use super::part::{self, Left, Step, Unread};
use super::{
    ENV_ALIASES, Profiles, STARTUP_ALIASES, Settings, nested_setting, rename_in_place, render, setting, with_id_first,
};
use crate::engine::expected;
use crate::fault::{ConfigConflict, ConfigItem, Fault, FaultKind};
use crate::fsutil::{self, ChangeError};
use crate::policy;
use crate::profile::session;
use std::collections::BTreeSet;
use std::path::Path;
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value};

/// The config file as this process knows it.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Base {
    /// The file's text without what others wrote since (`None`: there was no file).
    known: Option<String>,
    /// What this process would have written into it at its last save (at the start: as if nothing
    /// had changed).
    ours: String,
    /// The file as last read or written: what is new since then is told once.
    seen: Option<String>,
    /// See [`Base::secret_of`].
    secret_of: Option<String>,
    /// What of [`Self::known`] this version does not know. It is not in [`Self::ours`], so nothing
    /// that is done here is a change of it.
    left: Left,
}

/// The text can hold passwords.
impl std::fmt::Debug for Base {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Base").finish_non_exhaustive()
    }
}

/// What a save found in the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// Somebody else changed it since it was last read or written here. That is still in it.
    pub foreign: bool,
    /// Settings changed on both sides: their key, and the value of the others that was replaced
    /// (`None`: they had put it back to its default).
    pub replaced: Vec<(String, Option<String>)>,
}

impl Base {
    /// The file that reads `text`, which `cfg` was read from.
    pub(super) fn of(text: &str, cfg: &super::Config) -> Self {
        Self::in_part(text, text, cfg, Left::default())
    }

    /// The file that reads `text`, of which `cfg` was read from `kept`: it is without what is `left`.
    pub(super) fn in_part(text: &str, kept: &str, cfg: &super::Config, left: Left) -> Self {
        let settings = Settings {
            version: cfg.version,
            language: &cfg.language,
            icons: cfg.icons,
            theme: &cfg.theme,
            default_source: cfg.default_source,
            prefs: cfg.prefs,
        };
        let profiles = Profiles {
            connections: &cfg.connections,
            tunnels: &cfg.tunnels,
            sessions: Some(&cfg.sessions),
            environments: Some(cfg.policies.environments()),
            default_rules: Some(cfg.policies.default_rules()),
            folders: &cfg.folders,
            last_used: cfg.last_used,
        };
        let ours = render(kept, settings, Some(profiles)).unwrap_or_else(|_| kept.to_string());
        Self { known: Some(text.to_string()), ours, seen: Some(text.to_string()), secret_of: None, left }
    }

    /// What of the file this version does not know, by the names and on the lines that it has after the
    /// last save.
    pub fn unread(&self) -> &[Unread] {
        &self.left.unread
    }

    /// The file as this process knows it, without what others wrote since (`None`: there was none).
    pub fn known(&self) -> Option<&str> {
        self.known.as_deref()
    }

    /// What was told of the changes of others stays told: as `before` had it.
    pub(super) fn seen_as(&mut self, before: &Self) {
        self.seen.clone_from(&before.seen);
    }

    /// Everything that was changed here is saved (but for the last used connection).
    pub fn all_saved(&self, settings: Settings, profiles: Profiles) -> bool {
        let now = render(&self.ours, settings, Some(profiles)).and_then(|t| parse(&t));
        matches!((parse(&self.ours), now), (Ok(saved), Ok(now)) if rest(&saved) == rest(&now))
    }

    /// Connection `id` is as it was saved.
    pub fn saved(&self, id: &str, settings: Settings, profiles: Profiles) -> bool {
        let now = render(&self.ours, settings, Some(profiles)).and_then(|t| parse(&t));
        let (Ok(saved), Ok(now)) = (parse(&self.ours), now) else { return false };
        let says = |doc: &DocumentMut| {
            let all = entries(doc, ConfigItem::Connection);
            all.iter().find(|e| e.id.as_deref() == Some(id)).map(Entry::body)
        };
        says(&now).is_some_and(|now| says(&saved) == Some(now))
    }

    /// Write what changed here into the file at `path`: see the module's docs. Creates the file and
    /// its directory if needed. A symbolic link (dotfiles) is written through to its target, and the
    /// write is atomic ([`crate::fsutil::atomic_write`]). On an error nothing was written.
    pub fn save(&mut self, path: &Path, settings: Settings, profiles: Profiles) -> Result<Saved, Fault> {
        self.write(path, |base, theirs| base.next(theirs, settings, profiles))
    }

    /// The next save goes with a password of the connection or tunnel `id`, which the file does not
    /// hold: it is refused if that one was changed or deleted elsewhere, also when nothing else of it
    /// changed here. The password was typed for the server this process knows.
    pub fn secret_of(&mut self, id: String) {
        self.secret_of = Some(id);
    }

    /// Whether the file has the connection or tunnel `id`, and a connection's tunnel, as this process
    /// has them now: a password is stored only for the server it was typed for. Not if a change here
    /// could not be saved, nor if somebody else changed them. (A file that is not there is written
    /// again with all of them.)
    pub fn shows(&self, path: &Path, id: &str, settings: Settings, profiles: Profiles) -> Result<(), Fault> {
        let (saved, now) = (parse(&self.ours)?, parse(&render(&self.ours, settings, Some(profiles))?)?);
        shown(id, &now, &saved, &now)?;
        let Some(theirs) = read(path)? else { return Ok(()) };
        let known = parse(self.known.as_deref().unwrap_or_default())?;
        shown(id, &now, &known, &parse(&theirs)?)
    }

    /// The connections made or changed here that are not saved, by the names they have here, and the
    /// settings that can refuse a save, by their keys.
    pub fn unsaved(&self, settings: Settings, profiles: Profiles) -> Vec<String> {
        let now = render(&self.ours, settings, Some(profiles)).and_then(|t| parse(&t));
        let (Ok(saved), Ok(now)) = (parse(&self.ours), now) else { return Vec::new() };
        let (was, is) = (self::settings(&saved), self::settings(&now));
        let saved = entries(&saved, ConfigItem::Connection);
        let same = |e: &Entry| find(&saved, e).is_some_and(|i| saved[i].says() == e.says());
        let says = |all: &[(String, Value)], key: &str| {
            all.iter().find(|(k, _)| k == key).map(|(_, v)| plain(&Item::Value(v.clone())))
        };
        let changed = PROTECTING.iter().filter(|key| says(&was, key) != says(&is, key)).map(|key| key.to_string());
        let connections = entries(&now, ConfigItem::Connection).into_iter().filter(|e| !same(e)).map(|e| e.name);
        connections.chain(changed).collect()
    }

    /// Whether [`Base::save`] would be refused as the file is now. Writes nothing.
    pub fn check(&self, path: &Path, settings: Settings, profiles: Profiles) -> Result<(), Fault> {
        self.next(read(path)?.as_deref(), settings, profiles).map(drop)
    }

    /// [`Base::save`] for the launch-time migration, which writes the file as a whole: only while it
    /// is still the one that was read.
    pub fn save_whole(&mut self, path: &Path, settings: Settings, profiles: Profiles) -> Result<(), Fault> {
        self.write(path, |base, theirs| {
            if theirs != base.known.as_deref() {
                return Err(Fault::new(FaultKind::FileBusy, "the config file changed since it was read"));
            }
            let text = render(theirs.unwrap_or_default(), settings, Some(profiles))?;
            // Read again: what a later save writes out more fully (a preset without `sql`) is no change.
            let base = super::parse(&text).map_or_else(|_| Self::whole(text.clone()), |cfg| Self::of(&text, &cfg));
            Ok((text, base, Saved::default()))
        })
        .map(drop)
    }

    fn whole(text: String) -> Self {
        Self { known: Some(text.clone()), ours: text.clone(), seen: Some(text), ..Self::default() }
    }

    /// Replaces the file by what `next` makes of its text (`None`: it is not there).
    fn write(
        &mut self,
        path: &Path,
        next: impl Fn(&Self, Option<&str>) -> Result<(String, Self, Saved), Fault>,
    ) -> Result<Saved, Fault> {
        let written = fsutil::change(path, self.known.is_some(), |theirs| {
            next(self, theirs).map(|(text, base, saved)| (Some(text), (base, saved)))
        });
        self.secret_of = None;
        let busy = |what: &str| Err(Fault::new(FaultKind::FileBusy, format!("{}: {what}", path.display())));
        match written {
            Ok((base, saved)) => {
                *self = base;
                Ok(saved)
            }
            Err(ChangeError::Refused(f)) => Err(f),
            Err(ChangeError::Io(e)) => Err(Fault::io_at(&e, path)),
            Err(ChangeError::Locked) => busy("another save is going on"),
            Err(ChangeError::Changing) => busy("it changes all the time"),
        }
    }

    /// The file's new text, and the base and the answer once it is written.
    fn next(&self, theirs: Option<&str>, s: Settings, p: Profiles) -> Result<(String, Self, Saved), Fault> {
        let known = self.known.as_deref().unwrap_or_default();
        let Some(theirs) = theirs.or_else(|| Some(known).filter(|_| !self.left.unread.is_empty())) else {
            // Deleted by somebody (or never there): all this process knows is written. (With what it
            // does not understand, as the file had it: the changes go into the text that was read.)
            let text = render(&self.ours, s, Some(p))?;
            return Ok((text.clone(), Self::whole(text), Saved::default()));
        };
        if theirs.trim().is_empty() && !known.trim().is_empty() {
            return Err(Fault::new(FaultKind::ConfigEmptied, "the config file is empty, and was not"));
        }
        let ours = render(&self.ours, s, Some(p))?;
        let (before, after) = (parse(&self.ours)?, parse(&ours)?);
        let known = parse(known)?;
        let theirs_doc = parse(theirs)?;
        let seen = parse(self.seen.as_deref().unwrap_or_default())?;
        let foreign = rest(&seen) != rest(&theirs_doc);
        let mut replaced = Vec::new();
        let paths = &self.left.paths;
        let merged = merge(&before, &after, &known, theirs_doc, paths, &mut replaced)?;
        let text = merged.to_string();
        // It loaded before: it must still.
        let unloadable = |e| Fault::other(format!("the merged config file would not load: {e:?}"));
        if super::parse(theirs).is_ok() {
            super::parse(&text).map_err(unloadable)?;
        } else if part::look(theirs).is_ok() {
            part::look(&text).map_err(unloadable)?;
        }
        // The same changes on the file as this process knows it.
        let known = merge(&before, &after, &known, known.clone(), paths, &mut Vec::new())?;
        if let Some(id) = &self.secret_of {
            shown(id, &after, &known, &merged)?;
        }
        let known = known.to_string();
        // By the names that the items have now: a connection stays closed for them.
        let left = match self.left.unread.is_empty() {
            true => Left::default(),
            false => part::look(&known).map_err(unloadable)?.left,
        };
        Ok((
            text.clone(),
            Self { known: Some(known), ours, seen: Some(text), secret_of: None, left },
            Saved { foreign, replaced },
        ))
    }
}

fn read(path: &Path) -> Result<Option<String>, Fault> {
    fsutil::read_if_there(path).map_err(|e| Fault::io_at(&e, path))
}

pub(super) fn parse(text: &str) -> Result<DocumentMut, Fault> {
    text.parse().map_err(|e: toml_edit::TomlError| Fault::toml_edit(text, &e))
}

/// What an item says, without its comments, its order and its form (a table or an inline one).
pub(super) fn plain(item: &Item) -> toml::Value {
    fn value(v: &Value) -> toml::Value {
        match v {
            Value::String(s) => toml::Value::String(s.value().clone()),
            Value::Integer(i) => toml::Value::Integer(*i.value()),
            Value::Boolean(b) => toml::Value::Boolean(*b.value()),
            Value::Float(f) => toml::Value::Float(*f.value()),
            // Not a string of the same text.
            Value::Datetime(d) => toml::Value::Array(vec![d.value().to_string().into()]),
            Value::Array(a) => toml::Value::Array(a.iter().map(value).collect()),
            Value::InlineTable(t) => toml::Value::Table(t.iter().map(|(k, v)| (k.to_string(), value(v))).collect()),
        }
    }
    match item {
        Item::None => toml::Value::Array(Vec::new()),
        Item::Value(v) => value(v),
        Item::Table(t) => plain_table(t),
        Item::ArrayOfTables(a) => toml::Value::Array(a.iter().map(|t| plain_table(t)).collect()),
    }
}

pub(super) fn plain_table(t: &dyn TableLike) -> toml::Value {
    toml::Value::Table(t.iter().map(|(k, v)| (k.to_string(), plain(v))).collect())
}

/// What the file says but for the last used profile, which every datarig writes as it connects.
pub(super) fn rest(doc: &DocumentMut) -> toml::Value {
    let mut all = plain_table(doc.as_table());
    if let toml::Value::Table(t) = &mut all {
        t.remove("last_used");
    }
    all
}

fn conflict(c: ConfigConflict) -> Fault {
    let detail = format!("the config file was changed by another program: {c:?}");
    Fault::new(FaultKind::ConfigConflict(Box::new(c)), detail)
}

/// Puts the changes from `before` to `after` into `doc`, where others may have changed what was
/// `known`. `unread`: the places in there of what is not known here.
fn merge(
    before: &DocumentMut,
    after: &DocumentMut,
    known: &DocumentMut,
    mut doc: DocumentMut,
    unread: &[Vec<Step>],
    replaced: &mut Vec<(String, Option<String>)>,
) -> Result<DocumentMut, Fault> {
    let theirs = doc.clone();
    let mut changed = Changed::default();
    for kind in [ConfigItem::Tunnel, ConfigItem::Startup, ConfigItem::Environment, ConfigItem::Connection] {
        merge_items(kind, before, after, known, &mut doc, unread, &mut changed)?;
    }
    merge_settings(before, after, known, &mut doc, replaced)?;
    merge_folders(before, after, &mut doc, unread);
    merge_last_used(before, after, &mut doc);
    check_names((before, after), known, &theirs, &doc, &changed)?;
    Ok(doc)
}

// ── items ───────────────────────────────────────────────────────────────────

/// A connection, a tunnel, an environment (the default rules too) or a startup SQL preset.
pub(super) struct Entry {
    /// Connections and tunnels have one; the others are told apart by their name.
    pub id: Option<String>,
    pub name: String,
    pub item: Item,
}

impl Entry {
    fn says(&self) -> (&str, toml::Value) {
        (&self.name, plain(&self.item))
    }

    /// What it says but for what it is told apart by.
    fn body(&self) -> toml::Value {
        let mut all = plain(&self.item);
        if let toml::Value::Table(t) = &mut all {
            t.remove("id");
            t.remove("name");
        }
        all
    }

    /// What it is called in the message.
    fn of_kind(&self, kind: ConfigItem) -> (ConfigItem, String) {
        match kind {
            ConfigItem::Environment if self.name == policy::DEFAULT => (ConfigItem::DefaultRules, self.name.clone()),
            _ => (kind, self.name.clone()),
        }
    }
}

/// The table of the file that holds the items of `kind`, by the name it has there.
pub(super) fn container(doc: &DocumentMut, kind: ConfigItem) -> &'static str {
    match kind {
        ConfigItem::Tunnel => "tunnels",
        ConfigItem::Environment | ConfigItem::DefaultRules => "policy",
        ConfigItem::Startup => {
            let [(key, alias), ..] = STARTUP_ALIASES;
            if doc.contains_key(alias) && !doc.contains_key(key) { alias } else { key }
        }
        ConfigItem::Connection | ConfigItem::Setting => "connections",
    }
}

fn text_of(t: &dyn TableLike, key: &str) -> Option<String> {
    t.get(key).and_then(Item::as_str).map(str::to_string)
}

pub(super) fn entries(doc: &DocumentMut, kind: ConfigItem) -> Vec<Entry> {
    let Some(all) = doc.get(container(doc, kind)) else { return Vec::new() };
    if kind == ConfigItem::Connection {
        let one = |t: &dyn TableLike, item: Item| Entry {
            id: text_of(t, "id"),
            name: text_of(t, "name").unwrap_or_default(),
            item,
        };
        return match all {
            Item::ArrayOfTables(a) => a.iter().map(|t| one(t, Item::Table(t.clone()))).collect(),
            Item::Value(Value::Array(a)) => a
                .iter()
                .filter_map(Value::as_inline_table)
                .map(|t| one(t, Item::Value(Value::InlineTable(t.clone()))))
                .collect(),
            _ => Vec::new(),
        };
    }
    let Some(all) = all.as_table_like() else { return Vec::new() };
    all.iter()
        .map(|(k, v)| Entry {
            id: v.as_table_like().filter(|_| kind == ConfigItem::Tunnel).and_then(|t| text_of(t, "id")),
            name: k.to_string(),
            item: v.clone(),
        })
        .collect()
}

/// The place of `e` in `all`: by its id, else by its name among those without one (a file from
/// before there were ids).
pub(super) fn find(all: &[Entry], e: &Entry) -> Option<usize> {
    let by_id = e.id.as_ref().and_then(|id| all.iter().position(|x| x.id.as_ref() == Some(id)));
    by_id.or_else(|| all.iter().position(|x| x.name == e.name && (x.id.is_none() || e.id.is_none())))
}

/// The place in the file of `e`. One that has no id in the file this process has `known` may have got
/// one from another datarig since, or another name: then it is the new one that says the same.
pub(super) fn place_of(known: &[Entry], theirs: &[Entry], e: &Entry) -> Option<usize> {
    find(theirs, e).or_else(|| {
        let k = find(known, e).map(|k| &known[k]).filter(|k| k.id.is_none())?;
        let new = |t: &Entry| find(known, t).is_none() && t.body() == k.body();
        theirs.iter().position(|t| t.name == k.name).or_else(|| theirs.iter().position(new))
    })
}

/// Refuses unless `doc` has the connection or tunnel `id` of `ours` as it is in the file this process
/// has `known`: a password is meant for that server. The tunnel of a connection decides on it too.
fn shown(id: &str, ours: &DocumentMut, known: &DocumentMut, doc: &DocumentMut) -> Result<(), Fault> {
    for kind in [ConfigItem::Connection, ConfigItem::Tunnel] {
        let Some(e) = entries(ours, kind).into_iter().find(|e| e.id.as_deref() == Some(id)) else { continue };
        let (all, there) = (entries(known, kind), entries(doc, kind));
        let name = e.name.clone();
        let Some(t) = place_of(&all, &there, &e) else {
            return Err(conflict(ConfigConflict::Gone { item: kind, name }));
        };
        if find(&all, &e).is_none_or(|k| all[k].says() != there[t].says()) {
            return Err(conflict(ConfigConflict::Changed { item: kind, name }));
        }
        let tunnel =
            e.item.as_table_like().filter(|_| kind == ConfigItem::Connection).and_then(|t| text_of(t, "tunnel"));
        if let Some(name) = tunnel
            && named(known, ConfigItem::Tunnel, &name) != named(doc, ConfigItem::Tunnel, &name)
        {
            return Err(conflict(ConfigConflict::Changed { item: ConfigItem::Tunnel, name }));
        }
        return Ok(());
    }
    Err(Fault::other(format!("{id} is not in the config file")))
}

/// What the item called `name` says.
fn named(doc: &DocumentMut, kind: ConfigItem, name: &str) -> Option<toml::Value> {
    entries(doc, kind).into_iter().find(|e| e.name == name).map(|e| plain(&e.item))
}

fn merge_items(
    kind: ConfigItem,
    before: &DocumentMut,
    after: &DocumentMut,
    known: &DocumentMut,
    doc: &mut DocumentMut,
    unread: &[Vec<Step>],
    changed: &mut Changed,
) -> Result<(), Fault> {
    let (old, new) = (entries(before, kind), entries(after, kind));
    let table = container(known, kind);
    let known = entries(known, kind);
    // The places in `e`, as this process knows it, of what is not known here.
    let strange = |e: &Entry| -> Vec<Vec<Step>> {
        let Some(k) = find(&known, e) else { return Vec::new() };
        let here = |step: &Step| match step {
            Step::Key(name) => *name == known[k].name,
            Step::Nth(i) => *i == k,
        };
        let below = |path: &Vec<Step>| match path.as_slice() {
            [Step::Key(t), step, rest @ ..] if t == table && here(step) => Some(rest.to_vec()),
            _ => None,
        };
        unread.iter().filter_map(below).collect()
    };
    // Whether the file still has `e` as this process knows it.
    let untouched = |theirs: Option<&Entry>, e: &Entry| match (theirs, find(&known, e)) {
        (Some(t), Some(k)) => t.says() == known[k].says(),
        (None, None) => true,
        _ => false,
    };
    let both = |e: &Entry| {
        let (item, name) = e.of_kind(kind);
        conflict(ConfigConflict::Changed { item, name })
    };
    let gone: Vec<usize> = (0..old.len()).filter(|i| find(&new, &old[*i]).is_none()).collect();
    let made: Vec<usize> = (0..new.len()).filter(|i| find(&old, &new[*i]).is_none()).collect();
    // One without an id that has another name in the same place was renamed.
    let renamed = match (gone.as_slice(), made.as_slice()) {
        ([i], [j]) if i == j && old[*i].id.is_none() && old.len() == new.len() => Some(*i),
        _ => None,
    };
    // The deleted ones first: another may take their name.
    for e in gone.iter().filter(|i| Some(**i) != renamed).map(|i| &old[*i]) {
        let theirs = entries(doc, kind);
        let Some(i) = place_of(&known, &theirs, e) else { continue };
        if !untouched(Some(&theirs[i]), e) {
            return Err(both(e));
        }
        changed.add(kind, e);
        let places = strange(e);
        if e.of_kind(kind).0 == ConfigItem::DefaultRules && !places.is_empty() {
            // Not deleted: all the rules that are known are the built-in ones again, which need no table.
            change(doc, kind, (i, &theirs[i].name), e, &empty(e), places)?;
        } else {
            remove(doc, kind, i, &theirs[i].name);
        }
    }
    for (n, e) in new.iter().enumerate() {
        let was = if Some(n) == renamed { Some(&old[n]) } else { find(&old, e).map(|i| &old[i]) };
        if was.is_some_and(|w| w.says() == e.says()) {
            continue;
        }
        changed.add(kind, e);
        let theirs = entries(doc, kind);
        // As others know it: by the name it had.
        let place = place_of(&known, &theirs, was.unwrap_or(e));
        let there = place.map(|i| &theirs[i]);
        let was_strange = was.map(&strange).unwrap_or_default();
        // The same change was made there.
        let same_there = |t: &Entry| {
            let mut mine = was.and_then(|w| find(&known, w)).map(|k| known[k].item.clone());
            if let (Some(mine), Some(was), Some(is)) = (
                mine.as_mut().and_then(Item::as_table_like_mut),
                was.and_then(|w| w.item.as_table_like()),
                e.item.as_table_like(),
            ) {
                apply(mine, was, is, &was_strange);
            }
            t.name == e.name && mine.is_some_and(|m| plain(&m) == plain(&t.item))
        };
        if there.is_some_and(|t| t.says() == e.says() || same_there(t)) {
            continue;
        }
        let (item, name) = e.of_kind(kind);
        if let (Some(was), None) = (was, there) {
            return Err(conflict(ConfigConflict::Gone { item, name: was.name.clone() }));
        }
        if was.is_none() && there.is_some() && item != ConfigItem::DefaultRules {
            return Err(conflict(ConfigConflict::Taken { item, name }));
        }
        if !untouched(there, was.unwrap_or(e)) {
            return Err(both(was.unwrap_or(e)));
        }
        // A new name here that somebody else gave to another one meanwhile, or that one has of which
        // nothing could be read.
        let same = |a: &str| a.trim().to_lowercase() == e.name.trim().to_lowercase();
        let took = |(i, t): (usize, &Entry)| {
            let read = || find(&old, t).is_some();
            Some(i) != place && same(&t.name) && !(find(&known, t).is_some_and(|k| same(&known[k].name)) && read())
        };
        if was.is_none_or(|w| w.name != e.name) && theirs.iter().enumerate().any(took) {
            return Err(conflict(ConfigConflict::Taken { item, name }));
        }
        // Startup SQL that changes gets the name its tables have now.
        let (key, alias) = STARTUP_ALIASES[0];
        if kind == ConfigItem::Startup && container(doc, kind) == alias {
            rename_in_place(doc.as_table_mut(), &[(key, alias)]);
        }
        match (was, place) {
            (Some(was), Some(i)) => change(doc, kind, (i, &theirs[i].name), was, e, was_strange)?,
            // The default rules, in a table that has nothing known yet.
            (None, Some(i)) => change(doc, kind, (i, &theirs[i].name), &empty(e), e, strange(e))?,
            _ => add(doc, kind, e)?,
        }
    }
    Ok(())
}

/// `e` with nothing in it.
fn empty(e: &Entry) -> Entry {
    Entry { id: e.id.clone(), name: e.name.clone(), item: Item::Table(Table::new()) }
}

fn shape(key: &str) -> Fault {
    Fault::new(FaultKind::Shape { key: key.into() }, format!("{key} does not have the expected form"))
}

/// The connections as tables, however the file writes them.
fn connections(doc: &mut DocumentMut) -> Result<&mut ArrayOfTables, Fault> {
    let item = doc.entry("connections").or_insert_with(|| Item::ArrayOfTables(ArrayOfTables::new()));
    if !item.is_array_of_tables() {
        let tables = std::mem::take(item).into_array_of_tables().map_err(|_| shape("connections"))?;
        *item = Item::ArrayOfTables(tables);
    }
    item.as_array_of_tables_mut().ok_or_else(|| shape("connections"))
}

fn remove(doc: &mut DocumentMut, kind: ConfigItem, place: usize, name: &str) {
    if kind == ConfigItem::Connection {
        if let Ok(all) = connections(doc) {
            all.remove(place);
        }
        return;
    }
    let key = container(doc, kind);
    let Some(all) = doc.get_mut(key).and_then(Item::as_table_like_mut) else { return };
    all.remove(name);
    let bare = |t: &Table| {
        let d = t.decor();
        ![d.prefix(), d.suffix()].into_iter().flatten().any(|r| r.as_str().is_some_and(|s| s.contains('#')))
    };
    if all.is_empty() && doc.get(key).and_then(Item::as_table).is_none_or(bare) {
        doc.remove(key);
    }
}

fn add(doc: &mut DocumentMut, kind: ConfigItem, e: &Entry) -> Result<(), Fault> {
    let item = placeless(e.item.clone());
    if kind == ConfigItem::Connection {
        let table = item.into_table().map_err(|_| shape("connections"))?;
        connections(doc)?.push(table);
        return Ok(());
    }
    let key = container(doc, kind);
    let all = doc.entry(key).or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    all.as_table_like_mut().ok_or_else(|| shape(key))?.insert(&e.name, item);
    Ok(())
}

fn change(
    doc: &mut DocumentMut,
    kind: ConfigItem,
    (place, name): (usize, &str),
    was: &Entry,
    e: &Entry,
    mut strange: Vec<Vec<Step>>,
) -> Result<(), Fault> {
    let key = container(doc, kind);
    let (Some(old), Some(new)) = (was.item.as_table_like(), e.item.as_table_like()) else { return Err(shape(key)) };
    if kind == ConfigItem::Connection {
        let table = connections(doc)?.get_mut(place).ok_or_else(|| shape(key))?;
        old_names(table, new, &STARTUP_ALIASES[1..]);
        apply(table, old, new, &strange);
        with_id(table, e);
        return Ok(());
    }
    let all = doc.get_mut(key).and_then(Item::as_table_like_mut).ok_or_else(|| shape(key))?;
    let mut item = all.get(name).cloned().ok_or_else(|| shape(key))?;
    if let (ConfigItem::Environment, Item::Table(t)) = (kind, &mut item) {
        old_names(t, new, &ENV_ALIASES);
        for step in strange.iter_mut().filter_map(|p| p.first_mut()) {
            if let Some((key, _)) = ENV_ALIASES.iter().find(|(_, a)| is_key(step, a) && !t.contains_key(a)) {
                *step = Step::Key(key.to_string());
            }
        }
    }
    apply(item.as_table_like_mut().ok_or_else(|| shape(key))?, old, new, &strange);
    if let (ConfigItem::Tunnel, Item::Table(t)) = (kind, &mut item) {
        with_id(t, e);
    }
    if e.name != name {
        all.remove(name);
    }
    match all.get_mut(&e.name) {
        Some(there) => *there = item,
        None => {
            all.insert(&e.name, item);
        }
    }
    Ok(())
}

/// A file from before there were ids has none in it.
fn with_id(t: &mut Table, e: &Entry) {
    if let Some(id) = e.id.as_deref().filter(|_| !t.contains_key("id")) {
        *t = with_id_first(t, id);
    }
}

/// A table that has keys by their old names gets the ones it is written with now.
fn old_names(t: &mut Table, new: &dyn TableLike, names: &[(&str, &str)]) {
    if names.iter().any(|(_, alias)| t.contains_key(alias) && !new.contains_key(alias)) {
        rename_in_place(t, names);
    }
}

fn is_key(step: &Step, k: &str) -> bool {
    matches!(step, Step::Key(s) if s == k)
}

/// The places in the table `k` of those in the table it is in.
fn below(strange: &[Vec<Step>], k: &str) -> Vec<Vec<Step>> {
    let of = |path: &Vec<Step>| match path.as_slice() {
        [first, rest @ ..] if is_key(first, k) && !rest.is_empty() => Some(rest.to_vec()),
        _ => None,
    };
    strange.iter().filter_map(of).collect()
}

/// Removes all of `t` but what is at the places `strange`.
fn clear(t: &mut dyn TableLike, strange: &[Vec<Step>]) {
    for k in t.iter().map(|(k, _)| k.to_string()).collect::<Vec<_>>() {
        if strange.iter().any(|p| matches!(p.as_slice(), [step] if is_key(step, &k))) {
            continue;
        }
        let strange = below(strange, &k);
        match t.get_mut(&k).and_then(Item::as_table_like_mut).filter(|_| !strange.is_empty()) {
            Some(t) => clear(t, &strange),
            None => {
                t.remove(&k);
            }
        }
    }
}

/// Makes the changes from `old` to `new` in `t`, its other keys and its comments left as they are. A
/// table in it that goes stays with what is at the places `strange`, which is not known here.
fn apply(t: &mut dyn TableLike, old: &dyn TableLike, new: &dyn TableLike, strange: &[Vec<Step>]) {
    for (k, was) in old.iter() {
        if new.contains_key(k) || was.is_none() {
            continue;
        }
        let strange = below(strange, k);
        match t.get_mut(k).and_then(Item::as_table_like_mut).filter(|_| !strange.is_empty()) {
            Some(there) => clear(there, &strange),
            None => {
                t.remove(k);
            }
        }
    }
    let nothing = Item::Table(Table::new());
    for (k, item) in new.iter() {
        let strange = below(strange, k);
        let was = old.get(k).or_else(|| Some(&nothing).filter(|_| !strange.is_empty()));
        if was.is_some_and(|w| plain(w) == plain(item)) {
            continue;
        }
        let nested = was.and_then(Item::as_table_like).zip(item.as_table_like());
        if let (Some((was, item)), Some(there)) = (nested, t.get_mut(k).and_then(Item::as_table_like_mut)) {
            apply(there, was, item, &strange);
            continue;
        }
        match (t.get_mut(k).and_then(Item::as_value_mut), item.as_value()) {
            (Some(there), Some(v)) => {
                let mut v = v.clone();
                *v.decor_mut() = there.decor().clone();
                *there = v;
            }
            _ => {
                t.insert(k, placeless(item.clone()));
            }
        }
    }
}

/// `item` without the comments and the places it had in this process's own text.
fn placeless(mut item: Item) -> Item {
    fn table(t: &mut Table) {
        t.set_position(None);
        for (_, v) in t.iter_mut() {
            match v {
                Item::Table(t) => table(t),
                Item::Value(v) => v.decor_mut().clear(),
                _ => {}
            }
        }
    }
    match &mut item {
        Item::Table(t) => table(t),
        Item::Value(v) => v.decor_mut().clear(),
        _ => {}
    }
    item
}

// ── names ───────────────────────────────────────────────────────────────────

/// Who names something: its kind, and its id or name.
fn owner(kind: ConfigItem, e: &Entry) -> (String, String) {
    (format!("{kind:?}"), e.id.clone().unwrap_or_else(|| e.name.clone()))
}

/// An item that names another one: a connection its environment (or the default rules), its tunnel
/// and its startup SQL, an environment its startup SQL.
struct Ref {
    owner: (String, String),
    kind: ConfigItem,
    /// What the owner is called.
    user: String,
    item: ConfigItem,
    name: String,
}

impl Ref {
    fn is(&self, other: &Ref) -> bool {
        (&self.owner, self.item, &self.name) == (&other.owner, other.item, &other.name)
    }
}

fn refs(doc: &DocumentMut) -> Vec<Ref> {
    let mut out = Vec::new();
    let mut add = |kind, e: &Entry, item, name: Option<String>| {
        if let Some(name) = name {
            out.push(Ref { owner: owner(kind, e), kind, user: e.name.clone(), item, name });
        }
    };
    let preset = |n: &String| !session::same_name(n, session::NONE);
    for e in entries(doc, ConfigItem::Connection) {
        let Some(t) = e.item.as_table_like() else { continue };
        let env = text_of(t, "policy").unwrap_or_else(|| policy::DEFAULT.into());
        add(ConfigItem::Connection, &e, ConfigItem::Environment, Some(env));
        add(ConfigItem::Connection, &e, ConfigItem::Tunnel, text_of(t, "tunnel"));
        let startup = text_of(t, "startup").or_else(|| text_of(t, "session")).filter(preset);
        add(ConfigItem::Connection, &e, ConfigItem::Startup, startup);
    }
    for e in entries(doc, ConfigItem::Environment) {
        let map = e.item.as_table_like().and_then(|t| t.get("startup").or_else(|| t.get("session")));
        for (_, v) in map.and_then(Item::as_table_like).into_iter().flat_map(|t| t.iter()) {
            add(ConfigItem::Environment, &e, ConfigItem::Startup, v.as_str().map(str::to_string).filter(preset));
        }
    }
    out
}

/// [`refs`], and for a connection the startup SQL that it gets from its environment.
fn reach(doc: &DocumentMut) -> Vec<Ref> {
    let mut out = refs(doc);
    let envs = entries(doc, ConfigItem::Environment);
    for e in entries(doc, ConfigItem::Connection) {
        let Some(t) = e.item.as_table_like().filter(|t| !t.contains_key("startup") && !t.contains_key("session"))
        else {
            continue;
        };
        let env = text_of(t, "policy").unwrap_or_else(|| policy::DEFAULT.into());
        let env = envs.iter().find(|e| e.name == env).and_then(|e| e.item.as_table_like());
        let map = env.and_then(|t| t.get("startup").or_else(|| t.get("session"))).and_then(Item::as_table_like);
        let driver = text_of(t, "driver").unwrap_or_else(|| "postgres".into());
        let dbms = expected(&driver).preset().map(|d| d.as_str());
        let name = map.zip(dbms).and_then(|(map, dbms)| text_of(map, dbms));
        if let Some(name) = name.filter(|n| !session::same_name(n, session::NONE)) {
            let (owner, kind) = (owner(ConfigItem::Connection, &e), ConfigItem::Connection);
            out.push(Ref { owner, kind, user: e.name, item: ConfigItem::Startup, name });
        }
    }
    out
}

/// The ones that name what is not in `doc`. (The default rules are always there.)
fn broken(doc: &DocumentMut) -> Vec<Ref> {
    let names = |kind| entries(doc, kind).into_iter().map(|e| e.name).collect::<BTreeSet<_>>();
    let (tunnels, envs, presets) =
        (names(ConfigItem::Tunnel), names(ConfigItem::Environment), names(ConfigItem::Startup));
    let there = |r: &Ref| match r.item {
        ConfigItem::Tunnel => tunnels.contains(&r.name),
        ConfigItem::Startup => presets.contains(&r.name),
        _ => r.name == policy::DEFAULT || envs.contains(&r.name),
    };
    refs(doc).into_iter().filter(|r| !there(r)).collect()
}

/// What a merge changed: by [`owner`], and by the names the changed items have now.
#[derive(Default)]
struct Changed {
    owners: BTreeSet<(String, String)>,
    names: BTreeSet<(String, String)>,
}

impl Changed {
    fn add(&mut self, kind: ConfigItem, e: &Entry) {
        self.owners.insert(owner(kind, e));
        self.names.insert((format!("{kind:?}"), e.name.clone()));
    }

    fn names(&self, r: &Ref) -> bool {
        self.names.contains(&(format!("{:?}", r.item), r.name.clone()))
    }
}

/// Items that are fine each on its own can protect less together than either side meant. Refused:
///
/// * an item that names one the two sides together took away: without its environment a connection
///   has lost its rules. What names nothing already, here (the user was told as it was deleted) or
///   there, does not keep others from being saved. Nor does a name in what is not known here, which
///   may be one that comes with a newer version;
/// * one changed here that names one changed there: what the user sees of it here (read-only, say) is
///   not what it is in the file;
/// * one changed here that an item is under which was put there elsewhere: the user here was not
///   told whom it is for.
fn check_names(
    (before, after): (&DocumentMut, &DocumentMut),
    known: &DocumentMut,
    theirs: &DocumentMut,
    doc: &DocumentMut,
    changed: &Changed,
) -> Result<(), Fault> {
    let (here, there) = (broken(after), broken(theirs));
    let has = |all: &[Ref], r: &Ref| all.iter().any(|x| x.is(r));
    let read = broken(before);
    let unread: Vec<Ref> = broken(known).into_iter().filter(|r| !has(&read, r)).collect();
    // Its owner may have another name now.
    let strange = |r: &Ref| unread.iter().any(|x| (x.kind, x.item, &x.name) == (r.kind, r.item, &r.name));
    if let Some(r) = broken(doc)
        .into_iter()
        .find(|r| !has(&here, r) && !strange(r) && (changed.owners.contains(&r.owner) || !has(&there, r)))
    {
        return Err(conflict(ConfigConflict::Missing { item: r.item, name: r.name, user: r.user }));
    }
    for r in reach(after).iter().filter(|r| changed.owners.contains(&r.owner) && !changed.names(r)) {
        if named(theirs, r.item, &r.name) != named(known, r.item, &r.name) {
            let default = r.item == ConfigItem::Environment && r.name == policy::DEFAULT;
            let item = if default { ConfigItem::DefaultRules } else { r.item };
            return Err(conflict(ConfigConflict::Changed { item, name: r.name.clone() }));
        }
    }
    let known = reach(known);
    match reach(theirs).into_iter().find(|r| changed.names(r) && !has(&known, r)) {
        Some(r) => Err(conflict(ConfigConflict::Changed { item: r.kind, name: r.user })),
        None => Ok(()),
    }
}

// ── the rest ────────────────────────────────────────────────────────────────

/// The keys that are not settings.
const NOT_SETTINGS: [&str; 7] = ["connections", "tunnels", "policy", "startup", "sessions", "folders", "last_used"];

/// Settings that protect the user (where new secrets are kept): somebody else's choice is not
/// undone in passing. (The others of that kind have two values: changed on both sides, they agree.)
const PROTECTING: [&str; 1] = ["secrets.default_source"];

/// The settings of `doc` by their path (`theme`, `editor.clipboard`).
fn settings(doc: &DocumentMut) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for (k, item) in doc.iter().filter(|(k, _)| !NOT_SETTINGS.contains(k)) {
        match item.as_table_like() {
            Some(t) => out.extend(t.iter().filter_map(|(n, v)| Some((format!("{k}.{n}"), v.as_value()?.clone())))),
            None => out.extend(item.as_value().map(|v| (k.to_string(), v.clone()))),
        }
    }
    out
}

fn merge_settings(
    before: &DocumentMut,
    after: &DocumentMut,
    known: &DocumentMut,
    doc: &mut DocumentMut,
    replaced: &mut Vec<(String, Option<String>)>,
) -> Result<(), Fault> {
    let (old, new, known, theirs) = (settings(before), settings(after), settings(known), settings(doc));
    let get = |all: &[(String, Value)], key: &str| all.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let says = |v: &Option<Value>| v.clone().map(|v| plain(&Item::Value(v)));
    let keys: BTreeSet<&String> = old.iter().chain(&new).map(|(k, _)| k).collect();
    for key in keys {
        let (was, is, there) = (get(&old, key), get(&new, key), get(&theirs, key));
        if says(&was) == says(&is) || says(&there) == says(&is) {
            continue;
        }
        if says(&there) != says(&get(&known, key)) {
            if PROTECTING.contains(&key.as_str()) {
                let name = key.clone();
                return Err(conflict(ConfigConflict::Changed { item: ConfigItem::Setting, name }));
            }
            let value = there.as_ref().map(|v| v.as_str().map_or_else(|| v.to_string().trim().into(), str::to_string));
            replaced.push((key.clone(), value));
        }
        // `None`: back at its default, which the file does not say.
        let default = is.is_none();
        let mut value = is.unwrap_or_else(|| "".into());
        value.decor_mut().clear();
        let left = match key.split_once('.') {
            Some((table, key)) => nested_setting(doc, table, key, (value, default))?,
            None => setting(doc.as_table_mut(), key, value, default)?,
        };
        if !left.is_empty() {
            let trailing = doc.trailing().as_str().unwrap_or_default().to_string();
            doc.set_trailing(format!("{trailing}{left}"));
        }
    }
    Ok(())
}

fn folders(doc: &DocumentMut) -> Vec<String> {
    let all = doc.get("folders").and_then(Item::as_array);
    all.into_iter().flat_map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string))).collect()
}

fn merge_folders(before: &DocumentMut, after: &DocumentMut, doc: &mut DocumentMut, unread: &[Vec<Step>]) {
    let (old, new) = (folders(before), folders(after));
    if unread.iter().any(|p| p.first().is_some_and(|s| is_key(s, "folders"))) {
        // In a form that is not known here: the names that are changed here go in and out, if it is a list.
        let theirs = folders(doc);
        let Some(all) = doc.get_mut("folders").and_then(Item::as_array_mut) else { return };
        let gone = |f: &str| old.iter().any(|o| o == f) && !new.iter().any(|n| n == f);
        all.retain(|v| !v.as_str().is_some_and(gone));
        new.iter().filter(|f| !old.contains(f) && !theirs.contains(f)).for_each(|f| all.push(f.as_str()));
        return;
    }
    let theirs = folders(doc);
    let mut all: Vec<&String> = theirs.iter().filter(|f| new.contains(f) || !old.contains(f)).collect();
    all.extend(new.iter().filter(|f| !old.contains(f) && !theirs.contains(f)));
    if all.len() != theirs.len() || all.iter().zip(&theirs).any(|(a, b)| *a != b) {
        super::set(doc.as_table_mut(), "folders", all.into_iter().map(String::as_str).collect::<Array>());
    }
}

/// The profile connected to last, if it is (still) in the file. One in a form that is not known here
/// stays.
fn merge_last_used(before: &DocumentMut, after: &DocumentMut, doc: &mut DocumentMut) {
    let has = |doc: &DocumentMut, id: &str| {
        entries(doc, ConfigItem::Connection).iter().any(|e| e.id.as_deref() == Some(id) || e.name == id)
    };
    let last = |d: &DocumentMut| text_of(d.as_table(), "last_used");
    if last(doc).is_none() && doc.contains_key("last_used") {
        return;
    }
    match last(after) {
        Some(id) if last(before).as_ref() != Some(&id) && has(doc, &id) => {
            super::set(doc.as_table_mut(), "last_used", id);
        }
        // None any more (it was deleted here), and nobody else wrote another.
        None if last(before).is_some() && last(doc) == last(before) => {
            doc.remove("last_used");
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests;
