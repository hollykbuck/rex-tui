//! Chrome and terminal theme resolution and interactive theme picker state.
use ratatui::{style::Color, widgets::ListState};
use rex_rune::{
    chrome_theme::{BUILTINS as CHROME_BUILTINS, ChromeTheme},
    connection::{HostCommand, HostConnection},
    settings::{Settings, TerminalThemeChoice},
    terminal_theme::{BUILTIN_PREFIX, ThemeDirs, builtin as builtin_terminal_theme},
};

use crate::state::{SettingId, TuiState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThemePickerKind {
    Chrome,
    Terminal,
}

#[derive(Clone)]
pub(crate) struct ThemePickerEntry {
    pub(crate) label: String,
    pub(crate) chrome: Option<ChromeTheme>,
    pub(crate) terminal: Option<TerminalThemeChoice>,
}

pub(crate) struct ThemePickerState {
    pub(crate) kind: ThemePickerKind,
    pub(crate) entries: Vec<ThemePickerEntry>,
    pub(crate) filter: String,
    pub(crate) list: ListState,
    pub(crate) original_chrome: ChromeTheme,
    pub(crate) original_terminal: TerminalThemeChoice,
    pub(crate) original_terminal_chosen: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TuiTheme {
    pub(crate) ground: Color,
    pub(crate) sidebar: Color,
    pub(crate) popover: Color,
    pub(crate) ink: Color,
    pub(crate) muted: Color,
    pub(crate) accent: Color,
    pub(crate) accent2: Color,
    pub(crate) live: Color,
    pub(crate) warning: Color,
    pub(crate) danger: Color,
    pub(crate) on_accent: Color,
    pub(crate) border_subtle: Color,
}

pub(crate) fn rgb_color(rgb: u32) -> Color {
    Color::Rgb(
        ((rgb >> 16) & 0xff) as u8,
        ((rgb >> 8) & 0xff) as u8,
        (rgb & 0xff) as u8,
    )
}

impl TuiTheme {
    pub(crate) fn from_chrome(chrome: &ChromeTheme) -> Self {
        let p = chrome.preset().palette;
        Self {
            ground: rgb_color(p.ground),
            sidebar: rgb_color(p.sidebar),
            popover: rgb_color(p.popover),
            ink: rgb_color(p.ink),
            muted: rgb_color(p.muted),
            accent: rgb_color(p.accent),
            accent2: rgb_color(p.accent2),
            live: rgb_color(p.live),
            warning: rgb_color(p.warning),
            danger: rgb_color(p.danger),
            on_accent: rgb_color(p.on_accent),
            border_subtle: rgb_color(p.border_subtle.unwrap_or(p.muted)),
        }
    }
}

pub(crate) fn resolve_set_theme(settings: &Settings) -> Option<rexrs::api::terminal::SetTheme> {
    let paired = settings.chrome_theme.preset().theme();
    let dirs = ThemeDirs::from_env();
    dirs.resolve(&settings.terminal_theme, &paired)
        .ok()
        .flatten()
        .map(|t| t.args())
}

pub(crate) fn terminal_theme_label(choice: &TerminalThemeChoice) -> String {
    match choice {
        TerminalThemeChoice::FollowServer => "Follow server".into(),
        TerminalThemeChoice::RexDefault => "Rex default".into(),
        TerminalThemeChoice::FollowChrome => "Follow chrome".into(),
        TerminalThemeChoice::Named(id) => builtin_terminal_theme(id)
            .map(|b| b.name.to_string())
            .unwrap_or_else(|| id.strip_prefix(BUILTIN_PREFIX).unwrap_or(id).to_string()),
    }
}

pub(crate) fn cycle_chrome_theme(current: &ChromeTheme, delta: isize) -> ChromeTheme {
    let len = CHROME_BUILTINS.len() as isize;
    if len == 0 {
        return ChromeTheme::default();
    }
    let idx = CHROME_BUILTINS
        .iter()
        .position(|b| &b.chrome == current)
        .unwrap_or(0) as isize;
    let next = (idx + delta).rem_euclid(len) as usize;
    CHROME_BUILTINS[next].chrome.clone()
}

pub(crate) fn cycle_terminal_theme(
    current: &TerminalThemeChoice,
    delta: isize,
) -> TerminalThemeChoice {
    let mut choices = Vec::with_capacity(3 + CHROME_BUILTINS.len());
    choices.push(TerminalThemeChoice::FollowServer);
    choices.push(TerminalThemeChoice::RexDefault);
    choices.push(TerminalThemeChoice::FollowChrome);
    for b in CHROME_BUILTINS {
        choices.push(TerminalThemeChoice::Named(format!(
            "{BUILTIN_PREFIX}{}",
            b.id
        )));
    }
    let len = choices.len() as isize;
    let idx = choices.iter().position(|c| c == current).unwrap_or(0) as isize;
    let next = (idx + delta).rem_euclid(len) as usize;
    choices.swap_remove(next)
}

pub(crate) fn open_theme_picker(state: &TuiState, kind: ThemePickerKind) -> ThemePickerState {
    let mut entries = Vec::new();
    let selected_idx = match kind {
        ThemePickerKind::Chrome => {
            for b in CHROME_BUILTINS {
                entries.push(ThemePickerEntry {
                    label: b.name.to_string(),
                    chrome: Some(b.chrome.clone()),
                    terminal: None,
                });
            }
            entries
                .iter()
                .position(|e| e.chrome.as_ref() == Some(&state.settings.chrome_theme))
                .unwrap_or(0)
        }
        ThemePickerKind::Terminal => {
            entries.push(ThemePickerEntry {
                label: "Follow server".into(),
                chrome: None,
                terminal: Some(TerminalThemeChoice::FollowServer),
            });
            entries.push(ThemePickerEntry {
                label: "Rex default".into(),
                chrome: None,
                terminal: Some(TerminalThemeChoice::RexDefault),
            });
            entries.push(ThemePickerEntry {
                label: "Follow chrome".into(),
                chrome: None,
                terminal: Some(TerminalThemeChoice::FollowChrome),
            });
            for b in CHROME_BUILTINS {
                entries.push(ThemePickerEntry {
                    label: b.name.to_string(),
                    chrome: None,
                    terminal: Some(TerminalThemeChoice::Named(format!(
                        "{BUILTIN_PREFIX}{}",
                        b.id
                    ))),
                });
            }
            entries
                .iter()
                .position(|e| e.terminal.as_ref() == Some(&state.settings.terminal_theme))
                .unwrap_or(0)
        }
    };
    let mut list = ListState::default();
    if !entries.is_empty() {
        list.select(Some(selected_idx));
    }
    ThemePickerState {
        kind,
        entries,
        filter: String::new(),
        list,
        original_chrome: state.settings.chrome_theme.clone(),
        original_terminal: state.settings.terminal_theme.clone(),
        original_terminal_chosen: state.settings.terminal_theme_chosen,
    }
}

pub(crate) fn filtered_theme_entries(picker: &ThemePickerState) -> Vec<&ThemePickerEntry> {
    if picker.filter.is_empty() {
        return picker.entries.iter().collect();
    }
    let needle = picker.filter.to_lowercase();
    picker
        .entries
        .iter()
        .filter(|e| e.label.to_lowercase().contains(&needle))
        .collect()
}

pub(crate) fn apply_theme_picker_entry(
    state: &mut TuiState,
    host: &HostConnection,
    kind: ThemePickerKind,
    entry: &ThemePickerEntry,
) {
    match kind {
        ThemePickerKind::Chrome => {
            if let Some(chrome) = &entry.chrome {
                state.settings.chrome_theme = chrome.clone();
                state.theme = TuiTheme::from_chrome(&state.settings.chrome_theme);
                if state.settings.terminal_theme == TerminalThemeChoice::FollowChrome {
                    let _ = host
                        .commands
                        .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
                }
            }
        }
        ThemePickerKind::Terminal => {
            if let Some(term) = &entry.terminal {
                state.settings.terminal_theme = term.clone();
                state.settings.terminal_theme_chosen = true;
                let _ = host
                    .commands
                    .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
            }
        }
    }
}

pub(crate) fn revert_theme_picker(
    state: &mut TuiState,
    host: &HostConnection,
    picker: ThemePickerState,
) {
    state.settings.chrome_theme = picker.original_chrome;
    state.settings.terminal_theme = picker.original_terminal;
    state.settings.terminal_theme_chosen = picker.original_terminal_chosen;
    state.theme = TuiTheme::from_chrome(&state.settings.chrome_theme);
    let _ = host
        .commands
        .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
}

pub(crate) fn step_theme_setting(
    state: &mut TuiState,
    host: &HostConnection,
    setting_id: SettingId,
    delta: isize,
) {
    match setting_id {
        SettingId::ChromeTheme => {
            state.settings.chrome_theme = cycle_chrome_theme(&state.settings.chrome_theme, delta);
            state.theme = TuiTheme::from_chrome(&state.settings.chrome_theme);
            if state.settings.terminal_theme == TerminalThemeChoice::FollowChrome {
                let _ = host
                    .commands
                    .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
            }
            state.save_settings();
        }
        SettingId::TerminalTheme => {
            state.settings.terminal_theme =
                cycle_terminal_theme(&state.settings.terminal_theme, delta);
            state.settings.terminal_theme_chosen = true;
            let _ = host
                .commands
                .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
            state.save_settings();
        }
        _ => {}
    }
}
