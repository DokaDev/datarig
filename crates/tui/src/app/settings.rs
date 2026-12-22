//! The settings screen: every setting of the `:set` table
//! ([`command::SETTINGS`]) in one list under its category (display, editor, results,
//! clipboard, language, secrets), with its current value and a localized description of the
//! selected one. A change applies at once and is saved to the config file through the same
//! path as `:set` (toml_edit keeps comments and order), so the screen, `:set` and the file
//! always agree. A config file with errors is said so on top (nothing is saved then).
//!
//! The theme row lists the built-in themes and the theme files found when the screen opens;
//! moving over its values previews a theme, and `c` copies the theme shown to a new theme file
//! (see [`super::themes`]).
//!
//! It is a large modal like the profile form rather than a workspace tab: settings are global
//! and belong to no connection, so a tab would need exceptions in the tab binding, restore
//! and autosave rules for nothing.

use super::command::{SETTINGS, Setting, SettingGroup, Values};
use super::themes::ThemeRow;
use super::*;

/// The screen's state: the selected row of [`order`], and the theme row's names and preview.
pub struct SettingsScreen {
    pub selected: usize,
    pub themes: ThemeRow,
    /// Each row drawn (mouse), kept by the renderer.
    pub rows: Vec<SettingsRow>,
    /// The row under the pointer (highlighted; the selection does not move to it).
    pub hover: Option<usize>,
}

/// A row of the settings as drawn: its line, its index in [`order`], and its `‹`, value and `›`
/// (`next` is empty when the box cut the value off before it).
#[derive(Clone, Copy, Debug)]
pub struct SettingsRow {
    pub line: ratatui::layout::Rect,
    pub row: usize,
    pub prev: ratatui::layout::Rect,
    pub value: ratatui::layout::Rect,
    pub next: ratatui::layout::Rect,
}

/// The rows: indices into [`SETTINGS`], by category, then in table order.
pub fn order() -> Vec<usize> {
    let mut v: Vec<usize> = (0..SETTINGS.len()).collect();
    v.sort_by_key(|&i| (SETTINGS[i].group, i));
    v
}

/// The categories in screen order, each with its rows (indices into [`SETTINGS`]).
pub fn groups() -> Vec<(SettingGroup, Vec<usize>)> {
    let mut out: Vec<(SettingGroup, Vec<usize>)> = Vec::new();
    for i in order() {
        match out.last_mut() {
            Some((g, v)) if *g == SETTINGS[i].group => v.push(i),
            _ => out.push((SETTINGS[i].group, vec![i])),
        }
    }
    out
}

impl App {
    /// `Space ,` / `:settings`.
    pub(super) fn open_settings(&mut self) {
        self.overlays.close(OverlayKind::Commands);
        self.overlays.close(OverlayKind::WhichKey);
        self.key_state.clear();
        let themes = ThemeRow { names: self.theme_names(), preview: None };
        self.overlays.push(Overlay::Settings(SettingsScreen { selected: 0, themes, rows: Vec::new(), hover: None }));
    }

    /// Whether the values of a result are coloured by their kind (`[grid] cell_colors`).
    pub fn cell_kinds_on(&self) -> bool {
        self.prefs.cell_colors == datarig_core::config::CellColors::Type
    }

    /// The value setting `k` of [`SETTINGS`] has now (an index into its values).
    pub fn setting_value(&self, k: usize) -> Option<usize> {
        let now = |s: &Setting| match s {
            Setting::Language(l) => *l == self.lang_setting,
            Setting::Icons(i) => *i == self.icons,
            Setting::DefaultSource(d) => *d == self.default_source,
            Setting::CommandsPosition(p) => *p == self.prefs.commands_position,
            Setting::DetailView(v) => *v == self.prefs.detail_view,
            Setting::Clipboard(c) => *c == self.prefs.clipboard,
            Setting::CopyHeader(c) => *c == self.prefs.copy_header,
            Setting::CopyFormat(f) => *f == self.prefs.copy_format,
            Setting::CursorShape(c) => *c == self.prefs.cursor_shape,
            Setting::EditorClipboard(c) => *c == self.prefs.editor_clipboard,
            Setting::FormatCase(c) => *c == self.prefs.format_case,
            Setting::FormatIndent(i) => *i == self.prefs.format_indent,
            Setting::AutoPairs(a) => *a == self.prefs.auto_pairs,
            Setting::SoftTabBackspace(b) => *b == self.prefs.soft_tab_backspace,
            Setting::RunHints(h) => *h == self.prefs.run_hints,
            Setting::CompletionDelay(d) => *d == self.prefs.completion_delay,
            Setting::KeychainAccess(a) => *a == self.prefs.keychain_access,
            Setting::SizeHeat(h) => *h == self.prefs.size_heat,
            Setting::CellColors(c) => *c == self.prefs.cell_colors,
            Setting::YankFlash(f) => *f == self.prefs.yank_flash,
            Setting::Animations(a) => *a == self.prefs.animations,
            Setting::Tips(t) => *t == self.prefs.tips,
            Setting::ChangesView(v) => *v == self.prefs.changes_view,
            Setting::Background(b) => *b == self.prefs.background,
            Setting::PasteNull(n) => *n == self.prefs.paste_null,
            Setting::FilterHistory(h) => *h == self.prefs.filter_history,
            Setting::WhatsNew(w) => *w == self.prefs.whats_new,
            Setting::UpdateCheck(c) => *c == self.prefs.update_check,
            Setting::MonitorInterval(i) => *i == self.prefs.monitor_interval,
            Setting::IdleDisconnect(d) => *d == self.prefs.idle_disconnect,
            Setting::LockWait(d) => *d == self.prefs.lock_wait,
        };
        SETTINGS.get(k)?.values.fixed().iter().position(|v| now(&v.1))
    }

    /// What the settings screen shows for setting `k`: its value's name and label. The theme
    /// row shows the theme being previewed, else the configured one.
    pub fn setting_shown(&self, k: usize) -> Option<(String, Localized)> {
        let spec = SETTINGS.get(k)?;
        match spec.values {
            Values::Fixed(values) => match self.setting_value(k) {
                Some(i) => {
                    let (name, _, label) = values.get(i)?;
                    Some((name.to_string(), self.i18n.label(*label)))
                }
                // A duration `:set` or the file gave that is not one of the presets.
                None => {
                    let (d, label) = match spec.key {
                        "idle_disconnect" => (self.prefs.idle_disconnect, Label::SettingIdleDisconnectOn),
                        "lock_wait" => (self.prefs.lock_wait, Label::SettingLockWaitOn),
                        _ => return None,
                    };
                    Some((datarig_core::policy::format_timeout(d), self.i18n.label(label)))
                }
            },
            Values::Themes => {
                let row = &self.overlays.settings()?.themes;
                let name = match &row.preview {
                    Some(p) => row.names.get(p.index)?.clone(),
                    None => self.theme_name.clone(),
                };
                let label = if row.preview.is_none() && self.theme_problem().is_some() {
                    self.i18n.label(Label::SettingThemeNotUsed)
                } else {
                    self.theme_label(&name)
                };
                Some((name, label))
            }
        }
    }

    /// The config file settings are saved to, if there is one.
    pub fn config_file(&self) -> Option<String> {
        self.config_path.as_ref().map(|p| p.display().to_string())
    }

    /// Why changes are not saved, if the config file could not be used (its error, typed).
    pub fn config_problem(&self) -> Option<&Notice> {
        self.config_problem.as_ref()
    }

    /// Keys of the settings screen: move, change the selected setting (previous / next value),
    /// close.
    pub(super) fn settings_key(&mut self, key: KeyEvent, repeat: bool) {
        let rows = order();
        let Some(s) = self.overlays.settings_mut() else { return };
        s.hover = None;
        let n = rows.len();
        let step = match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                s.selected = (s.selected + 1) % n;
                return;
            }
            KeyCode::Char('k') | KeyCode::Up => {
                s.selected = (s.selected + n - 1) % n;
                return;
            }
            KeyCode::Esc | KeyCode::Char('q') if !repeat => {
                self.end_preview();
                self.overlays.close(OverlayKind::Settings);
                return;
            }
            // On the theme row: copy the theme shown to a new theme file.
            KeyCode::Char('c') if !repeat && SETTINGS[rows[s.selected]].values == Values::Themes => {
                self.open_copy_theme();
                return;
            }
            KeyCode::Char('h') | KeyCode::Left => -1,
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => 1,
            _ => return,
        };
        if repeat {
            return;
        }
        let k = rows[s.selected];
        let Values::Fixed(values) = SETTINGS[k].values else {
            // The theme row: h/l preview, Enter/Space keep the previewed theme.
            match key.code {
                KeyCode::Char('h' | 'l') | KeyCode::Left | KeyCode::Right => self.preview_theme(step),
                _ => self.keep_preview(),
            }
            return;
        };
        let now = self.setting_value(k).unwrap_or(0) as isize;
        let next = (now + step).rem_euclid(values.len() as isize) as usize;
        self.apply_setting(values[next].1);
    }
}
