//! What of the config file this version does not know ([`datarig_core::config::part`]), in the app: what
//! is said of it at the start, and the careful choices for the tables whose default is none.
//!
//! What keeps connections closed is asked in [`super::safety`]. The list (`:unknown`) and the marks in the
//! explorer only tell: nothing here opens or changes anything.

use super::overlay::Buttons;
use super::*;
use crate::text::{cut_middle, sanitize_cell};
use datarig_core::config::part::{Careful, Effect, Unread};
use datarig_core::fault::{ErrorLog, Fault, FaultKind};

/// The most columns of a key that is shown: the file can have any text there.
const KEY_MOST: usize = 60;

/// The list of what is not known.
#[derive(Clone, Debug, Default)]
pub struct UnreadList {
    /// The selected one, an index into [`App::unread_groups`]' entries in their order.
    pub selected: usize,
    /// The first line shown, and where each entry was drawn, kept by the renderer.
    pub scroll: usize,
    pub rows: Vec<(ratatui::layout::Rect, usize)>,
    pub buttons: Buttons,
}

impl App {
    /// `unread` is what is not known of the config file from now on.
    pub(super) fn set_unread(&mut self, unread: Vec<Unread>) {
        self.unread = unread;
        let secrets = self.unread.iter().find(|u| u.effect == Effect::Careful(Careful::Secrets));
        self.no_new.set(secrets.map(|u| {
            let kind = FaultKind::NotStored { name: Self::unread_key(u), line: u.line.unwrap_or_default() };
            Fault::new(kind, "no new password is stored while [secrets] has something unknown")
        }));
    }

    /// The key and the line of what is not known in the table of `careful`: its careful choice is taken.
    pub(super) fn careful(&self, careful: Careful) -> Option<(String, String)> {
        self.unread.iter().find(|u| u.effect == Effect::Careful(careful)).map(Self::unread_place)
    }

    /// Why no stored secret is moved to another store or account: none can be stored, so the one that is
    /// there would be lost or left behind. Asked before anything is written or removed.
    pub(super) fn secret_move_refused(&self) -> Option<Notice> {
        let (key, line) = self.careful(Careful::Secrets)?;
        let error = self.i18n.msg(&Msg::SecretErrorNoNew { key, line }).to_string();
        Some(Notice::new(Msg::SourceChangeFailed { error }, Level::Error))
    }

    /// At the start: what is not known and what follows, each once, and in the error log.
    pub(super) fn unread_at_launch(&mut self) {
        let log = ErrorLog::new(self.paths.errors_log());
        for u in &self.unread {
            let kind = FaultKind::Unknown { name: Self::unread_key(u), line: u.line.unwrap_or_default() };
            log.record("config.unread", &Fault::new(kind, format!("{:?}", u.effect)));
        }
        self.notices.extend(self.unread_summary());
    }

    /// What is said of all of it at once: one alone in its own words, several counted.
    fn unread_summary(&self) -> Option<Notice> {
        let msg = match self.unread.as_slice() {
            [] => return None,
            [one] => return Some(self.unread_notice(one)),
            all if self.all_closed() => Msg::ConfigUnreadManyAll { settings: all.len().to_string() },
            all => match self.closed_profiles() {
                0 => {
                    let m = Msg::ConfigUnreadMany { settings: all.len().to_string() };
                    return Some(Notice::new(m, Level::Warning));
                }
                n => Msg::ConfigUnreadManyClosed { settings: all.len().to_string(), count: n as u64 },
            },
        };
        Some(Notice::new(msg, Level::Error))
    }

    /// The key of `u` as it is shown: on one line, and not longer than fits.
    pub(crate) fn unread_key(u: &Unread) -> String {
        cut_middle(&sanitize_cell(&u.key), KEY_MOST)
    }

    /// What `u` has below the item that it is in: `mask` of `policy.prod.mask`.
    fn unread_below(u: &Unread) -> String {
        let above = match &u.effect {
            Effect::Connection(_) => "connections.".to_string(),
            Effect::Environment(n) => format!("policy.{n}."),
            Effect::Tunnel(n) => format!("tunnels.{n}."),
            // By either name of the table.
            Effect::Startup(n) if u.key.starts_with("sessions.") => format!("sessions.{n}."),
            Effect::Startup(n) => format!("startup.{n}."),
            _ => String::new(),
        };
        cut_middle(&sanitize_cell(u.key.strip_prefix(&above).unwrap_or(&u.key)), KEY_MOST)
    }

    /// No connection opens, whatever it is.
    pub(crate) fn all_closed(&self) -> bool {
        self.unread.iter().any(|u| u.effect == Effect::All)
    }

    /// How many connections stay closed.
    pub(crate) fn closed_profiles(&self) -> usize {
        self.profiles.iter().filter(|p| self.unread.iter().any(|u| u.closes(p, &self.policies))).count()
    }

    /// What of [`App::unread`] keeps connection `id` closed: the first.
    pub(super) fn closed_index(&self, id: ProfileId) -> Option<usize> {
        let p = self.profile(id)?;
        self.unread.iter().position(|u| u.closes(p, &self.policies))
    }

    /// In a word or two why connection `c` stays closed: its own key, or the name of what it uses. Empty:
    /// for something that closes them all, which is said once ([`App::all_closed`]).
    pub(crate) fn closed_reason(&self, c: &ConnectionConfig) -> Option<String> {
        let u = self.unread.iter().find(|u| u.closes(c, &self.policies))?;
        Some(match &u.effect {
            Effect::Connection(_) => Self::unread_below(u),
            Effect::Environment(name) | Effect::Tunnel(name) | Effect::Startup(name) => name.clone(),
            _ => String::new(),
        })
    }

    /// What is not known in the item that `of` is of.
    pub(crate) fn unread_reason(&self, of: &Effect) -> Option<String> {
        self.unread.iter().find(|u| u.effect == *of).map(Self::unread_below)
    }

    /// What is not known in the default rules (and not in a name at the top of the file).
    pub(crate) fn default_rules_unread(&self) -> Option<String> {
        let rules = |u: &&Unread| {
            u.effect == Effect::All
                && (u.key.starts_with("policy.default") || ["lock_wait", "idle_disconnect"].contains(&u.key.as_str()))
        };
        let u = self.unread.iter().find(rules)?;
        Some(sanitize_cell(u.key.strip_prefix("policy.default.").unwrap_or(&u.key)))
    }

    /// What is not known, as the list has it: under a head for what follows, by its line.
    pub(crate) fn unread_groups(&self) -> Vec<(Label, Vec<&Unread>)> {
        let group = |label: Label, of: fn(&Effect) -> bool| {
            let mut found: Vec<&Unread> = self.unread.iter().filter(|u| of(&u.effect)).collect();
            found.sort_by_key(|u| u.line);
            (label, found)
        };
        let all = [
            group(Label::UnknownClosed, |e| !matches!(e, Effect::Default | Effect::Careful(_))),
            group(Label::UnknownCareful, |e| matches!(e, Effect::Careful(_))),
            group(Label::UnknownDefault, |e| *e == Effect::Default),
        ];
        all.into_iter().filter(|(_, found)| !found.is_empty()).collect()
    }

    /// The name of the connection that `u` stands in.
    fn unread_connection(&self, u: &Unread) -> Option<String> {
        self.profile(u.connection?).map(|p| p.name.clone())
    }

    /// What `u` does, in a few words beside its key.
    pub(crate) fn unread_brief(&self, u: &Unread) -> String {
        let names = || {
            let closed = self.profiles.iter().filter(|p| u.closes(p, &self.policies));
            let names: Vec<&str> = closed.map(|p| p.name.as_str()).collect();
            match names.is_empty() {
                true => self.i18n.label(Label::UnknownUnused).to_string(),
                false => names.join(", "),
            }
        };
        let label = |l| self.i18n.label(l).to_string();
        let msg = |m| self.i18n.msg(&m).to_string();
        match &u.effect {
            Effect::All => label(Label::UnknownEvery),
            Effect::Connection(_) => names(),
            Effect::Environment(n) => msg(Msg::UnknownEnvironment { name: n.clone(), names: names() }),
            Effect::Tunnel(n) => msg(Msg::UnknownTunnel { name: n.clone(), names: names() }),
            Effect::Startup(n) => msg(Msg::UnknownStartup { name: n.clone(), names: names() }),
            Effect::Careful(Careful::Secrets) => label(Label::UnknownSecrets),
            Effect::Careful(Careful::Updates) => label(Label::UnknownUpdates),
            Effect::Careful(Careful::History) => label(Label::UnknownHistory),
            Effect::Default if !u.value => label(Label::UnknownIgnored),
            Effect::Default => match (&u.said, self.unread_connection(u)) {
                (Some(v), _) => msg(Msg::UnknownValueSaid { value: sanitize_cell(v) }),
                (None, Some(name)) => msg(Msg::UnknownValueOf { name }),
                (None, None) => label(Label::UnknownValue),
            },
        }
    }

    /// Opens the list, on `at` of [`App::unread`] when it is given. Without anything in it that is said.
    pub(super) fn open_unread(&mut self, at: Option<usize>) {
        if self.unread.is_empty() {
            return self.flash(Notice::new(Label::ConfigUnreadNone, Level::Info));
        }
        let at = at.and_then(|i| self.unread.get(i));
        let mut shown = self.unread_groups().into_iter().flat_map(|(_, found)| found);
        let selected = at.and_then(|at| shown.position(|u| std::ptr::eq(u, at))).unwrap_or(0);
        self.overlays.close(OverlayKind::Commands);
        self.overlays.close(OverlayKind::WhichKey);
        self.overlays.close(OverlayKind::Unread);
        self.overlays.push(Overlay::Unread(UnreadList { selected, ..UnreadList::default() }));
    }

    /// Keys of the list: it is gone through and closed, and nothing else.
    pub(super) fn unread_key_pressed(&mut self, key: KeyEvent, repeat: bool) {
        let last = self.unread.len().saturating_sub(1);
        let Some(l) = self.overlays.unread_mut() else { return };
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => l.selected = (l.selected + 1).min(last),
            KeyCode::Char('k') | KeyCode::Up => l.selected = l.selected.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => l.selected = 0,
            KeyCode::Char('G') | KeyCode::End => l.selected = last,
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') if !repeat => self.overlays.close(OverlayKind::Unread),
            _ => {}
        }
    }

    /// The mouse on the list: the wheel and a click select, a click on Close closes.
    pub(super) fn unread_mouse(&mut self, m: MouseEvent) {
        let now = self.now();
        let last = self.unread.len().saturating_sub(1);
        let Some(l) = self.overlays.unread_mut() else { return };
        match m.kind {
            MouseEventKind::ScrollDown => l.selected = (l.selected + 1).min(last),
            MouseEventKind::ScrollUp => l.selected = l.selected.saturating_sub(1),
            _ => {
                if l.buttons.press(m.kind, m.column, m.row, now).is_some() {
                    return self.overlays.close(OverlayKind::Unread);
                }
                let at = ratatui::layout::Position::new(m.column, m.row);
                if m.kind == MouseEventKind::Down(MouseButton::Left)
                    && let Some((_, i)) = l.rows.iter().find(|(r, _)| r.contains(at))
                {
                    l.selected = *i;
                }
            }
        }
    }

    /// What of the file concerns the setting `key` of the settings screen: its value that is not
    /// understood, or something that has the careful choice taken for it.
    pub(crate) fn setting_unread(&self, key: &str) -> Option<&Unread> {
        let careful = match key {
            "secrets.default_source" => Some(Careful::Secrets),
            "updates.check" => Some(Careful::Updates),
            "history.filters" => Some(Careful::History),
            _ => None,
        };
        let concerns = |u: &&Unread| match u.effect {
            Effect::Careful(c) => Some(c) == careful || u.key == key,
            Effect::Default | Effect::All => u.value && u.key == key,
            _ => false,
        };
        self.unread.iter().find(concerns)
    }

    /// The same in a few words, for its row.
    pub(crate) fn setting_unread_short(&self, key: &str) -> Option<String> {
        let u = self.setting_unread(key)?;
        Some(match (&u.effect, &u.said) {
            (Effect::Default, Some(v)) => {
                self.i18n.msg(&Msg::SettingUnreadSaid { value: sanitize_cell(v) }).to_string()
            }
            (Effect::Default, None) => self.i18n.label(Label::SettingUnread).to_string(),
            (Effect::All, _) => self.i18n.label(Label::ExplorerAllClosed).to_string(),
            _ => self.unread_brief(u),
        })
    }

    /// What `u` does, in words.
    pub fn unread_notice(&self, u: &Unread) -> Notice {
        let (key, line) = Self::unread_place(u);
        let msg = match &u.effect {
            Effect::Default if !u.value => Msg::ConfigUnreadIgnored { key, line },
            // One of the settings screen can be picked there; the default counts only after another value.
            Effect::Default if command::SETTINGS.iter().any(|s| s.key == u.key) => {
                Msg::ConfigUnreadSetting { key, line }
            }
            Effect::Default => match self.unread_connection(u) {
                Some(name) => Msg::ConfigUnreadValueOf { name, key, line },
                None => Msg::ConfigUnreadValue { key, line },
            },
            Effect::Careful(Careful::Secrets) => Msg::ConfigUnreadSecrets { key, line },
            Effect::Careful(Careful::Updates) => Msg::ConfigUnreadUpdates { key, line },
            Effect::Careful(Careful::History) => Msg::ConfigUnreadHistory { key, line },
            Effect::Connection(id) => {
                let name = self.profile(*id).map(|p| p.name.clone()).unwrap_or_default();
                Msg::ConfigUnreadConnection { name, key, line }
            }
            Effect::Environment(name) => Msg::ConfigUnreadEnvironment { name: name.clone(), key, line },
            Effect::Tunnel(name) => Msg::ConfigUnreadTunnel { name: name.clone(), key, line },
            Effect::Startup(name) => Msg::ConfigUnreadStartup { name: name.clone(), key, line },
            Effect::All => Msg::ConfigUnreadAll { key, line },
        };
        let level = match u.effect {
            Effect::Default => Level::Warning,
            _ => Level::Error,
        };
        Notice::new(msg, level)
    }
}
