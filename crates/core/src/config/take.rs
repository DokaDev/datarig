//! Taking the settings of one connection over from the config file that others changed, when the user
//! says so ([`offer`]).
//!
//! What is taken are whole items: the connection's table, and the environment, the tunnel and the
//! Startup SQL that it names there, if they are other ones. Never a part of one, which would be rules
//! that stand in no file. Nor what nearly every connection goes by: the default rules and the settings at
//! the top.
//!
//! They are put into the file as this process knows it ([`super::Base::known`]), and that is read. So
//! there is an offer only when the connection then says what the file says, and when nothing else that
//! refers to these items is left without them.
//!
//! The user has to see what changes. So there is none either when a value that decides on the server
//! cannot be shown without a password, or when there is more than fits.

use super::merge::{container, entries, plain, rest};
use super::now::{Fact, Here, Holds, PasswordNow, Verdict, View, facts, judge, password, shown_less};
use super::{Base, Config, ConfigError, part};
use crate::fault::ConfigItem;
use crate::profile::ProfileId;
use crate::profile::session::SessionRef;
use crate::profile::tunnel::TunnelId;
use toml_edit::{DocumentMut, Item, Table};

/// The key of the row that tells of a password.
const PASSWORD: &str = "password";

/// The most lines that are shown.
const MOST: usize = 12;

/// One setting that changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Its key, without the name of the connections' table.
    pub key: String,
    pub values: Values,
    /// The file allows more, or protects less.
    pub looser: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Values {
    /// Here, and in the file. Empty: not set.
    Shown(String, String),
    /// They can hold a password.
    Hidden,
    /// There is one in the file now, and it is not shown.
    New,
    /// There was one, and it is gone.
    Gone,
}

/// What the user is asked.
#[derive(Clone, PartialEq, Eq)]
pub struct Offer {
    /// What allows more first.
    pub rows: Vec<Row>,
    /// The other connections that change with it.
    pub others: Vec<ProfileId>,
    /// The tunnel that the connection names, by the id that stands in the file.
    pub tunnel: Option<TunnelId>,
    /// The file as this process knew it, and as it knows it then.
    was: String,
    then: String,
    /// Then the file says nothing that this process does not know.
    all: bool,
    /// No item but the connection's own is another one.
    alone: bool,
}

impl Offer {
    /// Only the password is another one: the server, the user, the database and every rule are the same.
    pub fn password_only(&self) -> bool {
        self.others.is_empty() && self.rows.iter().all(|r| r.key == PASSWORD)
    }

    /// Nothing but the connection itself is taken over.
    pub fn alone(&self) -> bool {
        self.alone
    }
}

/// The texts can hold passwords.
impl std::fmt::Debug for Offer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Offer").field("rows", &self.rows).field("others", &self.others).finish_non_exhaustive()
    }
}

/// What can be taken over for the connection that would open as `here`, `None` when nothing can.
pub(super) fn offer(known: &View, now: &View, here: &Here) -> Option<Offer> {
    let id = here.connection.id.to_string();
    let place = |v: &View| v.written.iter().position(|e| e.id.as_deref() == Some(&id));
    let (was, is) = (place(known)?, place(now)?);
    let there = now.here(is);
    let mut doc = known.doc.clone();
    let table = now.doc.get("connections")?.as_array_of_tables()?.get(is)?.clone();
    *doc.get_mut("connections")?.as_array_of_tables_mut()?.get_mut(was)? = table;

    let connection = doc.to_string();

    let c = there.connection;
    let rules = there.policies.get(c.policy.as_deref()).ok()?;
    if let Some(name) = c.policy.as_deref().filter(|n| *n != crate::policy::DEFAULT) {
        take(&mut doc, &now.doc, ConfigItem::Environment, name)?;
    }
    let mut tunnel = None;
    if let Some(name) = c.tunnel.as_deref() {
        let find = |v: &View| entries(&v.doc, ConfigItem::Tunnel).into_iter().find(|e| e.name == name);
        let entry = find(now)?;
        let its = there.tunnels.iter().find(|t| t.name == name)?.id;
        match entry.id {
            Some(_) => tunnel = Some(its),
            // It gets another id at each reading, so it could not be told from the one that is here.
            None if find(known).is_none_or(|old| old.id.is_some() || plain(&old.item) != plain(&entry.item)) => {
                return None;
            }
            None => {}
        }
        // Under another name here: it is renamed.
        let old = here.tunnels.iter().find(|t| t.id == its && t.name != name).map(|t| t.name.clone());
        if let (Some(old), Some(all)) = (old, doc.get_mut("tunnels").and_then(Item::as_table_like_mut)) {
            all.remove(&old);
        }
        take(&mut doc, &now.doc, ConfigItem::Tunnel, name)?;
    }
    let startup = match &c.session {
        SessionRef::Off => None,
        SessionRef::Named(n) => Some(n.clone()),
        SessionRef::Inherit => c.dbms().and_then(|d| rules.session.get(d)).map(str::to_string),
    };
    if let Some(name) = startup {
        take(&mut doc, &now.doc, ConfigItem::Startup, &name)?;
    }

    let then = doc.to_string();
    let after = View::of(&then).ok()?;
    let mine = after.here(was);
    if mine.connection.id != here.connection.id
        || after.closed(was).is_some()
        || !matches!(judge(&after, now, &mine), Verdict::Same | Verdict::Looser(_))
    {
        return None;
    }
    let mut others = Vec::new();
    for i in (0..known.written.len()).filter(|i| *i != was) {
        let (old, new) = (facts(&known.here(i)), facts(&after.here(i)));
        let closed = after.closed(i).is_some() && known.closed(i).is_none();
        if !closed && old.iter().zip(&new).all(|(a, b)| a.holds == b.holds) {
            continue;
        }
        // Without what it names, or not to be told from the others by its id.
        if closed || new.iter().zip(&old).any(|(n, o)| n.missing && !o.missing) {
            return None;
        }
        known.written[i].id.as_ref()?;
        others.push(known.here(i).connection.id);
    }
    let mut rows = rows(&facts(here), &facts(&mine), here, &mine)?;
    if let Some(p) = password(known, now, here) {
        if !p.clear {
            return None;
        }
        let values = match p.is {
            PasswordNow::Another => Values::Hidden,
            PasswordNow::New => Values::New,
            PasswordNow::Gone | PasswordNow::Moved => Values::Gone,
        };
        rows.push(Row { key: PASSWORD.into(), values, looser: false });
    }
    let (all, alone) = (rest(&doc) == rest(&now.doc), then == connection);
    let was = known.text.clone();
    (!rows.is_empty() && rows.len() <= MOST).then_some(Offer { rows, others, tunnel, was, then, all, alone })
}

/// The item `name` of `kind` as `from` has it, into `doc`.
fn take(doc: &mut DocumentMut, from: &DocumentMut, kind: ConfigItem, name: &str) -> Option<()> {
    let item = from.get(container(from, kind))?.as_table_like()?.get(name)?;
    let key = container(doc, kind);
    let all = doc.entry(key).or_insert_with(|| {
        let mut t = Table::new();
        t.set_implicit(true);
        Item::Table(t)
    });
    let all = all.as_table_like_mut()?;
    if all.get(name).is_none_or(|old| plain(old) != plain(item)) {
        all.insert(name, item.clone());
    }
    Some(())
}

/// `None`: one that has to be shown cannot be.
fn rows(old: &[Fact], new: &[Fact], here: &Here, then: &Here) -> Option<Vec<Row>> {
    let mut out = Vec::new();
    let name = |h: &Here| h.connection.policy.clone().unwrap_or_else(|| crate::policy::DEFAULT.to_string());
    if name(here) != name(then) {
        out.push(Row { key: "policy".into(), values: Values::Shown(name(here), name(then)), looser: false });
    }
    if here.connection.name != then.connection.name {
        let values = Values::Shown(here.connection.name.clone(), then.connection.name.clone());
        out.push(Row { key: "name".into(), values, looser: false });
    }
    let direct = here.connection.inline_ssh().is_some() || here.connection.tunnel.is_some();
    let direct = direct && then.connection.inline_ssh().is_none() && then.connection.tunnel.is_none();
    for (o, n) in old.iter().zip(new).filter(|(o, n)| o.holds != n.holds) {
        // That the tunnel goes says it all.
        if direct && n.key().starts_with("ssh.") {
            continue;
        }
        // What is allowed on read-only comes and goes with that: said only when something is.
        if matches!(n.holds, Holds::Allowed(_)) && o.shown == n.shown || matches!(n.holds, Holds::Allowed(None)) {
            continue;
        }
        let values = match (&o.shown, &n.shown) {
            (Some(a), Some(b)) if a != b => Values::Shown(a.clone(), b.clone()),
            _ if n.decides => return None,
            _ => Values::Hidden,
        };
        out.push(Row { key: n.key(), values, looser: shown_less(n, o) });
    }
    out.sort_by_key(|r| !r.looser);
    Some(out)
}

impl Base {
    /// The file as this process knows it once `offer` is taken over, and the config that it says. `None`:
    /// it knows another one by now. The next save sees no change in what was taken.
    pub fn taken(&self, offer: &Offer) -> Option<Result<Config, ConfigError>> {
        if self.known() != Some(offer.was.as_str()) {
            return None;
        }
        Some(part::read(&offer.then).map(|read| {
            let mut config = read.config;
            // What others changed besides is told at the next save.
            if !offer.all {
                config.base.seen_as(self);
            }
            config
        }))
    }
}

#[cfg(test)]
mod tests;
