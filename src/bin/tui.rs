//! Terminal UI client for Rex servers.
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use clap::{Parser, Subcommand};
use crossterm::{
    cursor::SetCursorStyle,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
        MouseButton, MouseEvent, MouseEventKind, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
        supports_keyboard_enhancement,
    },
};
use ghostty_vt::style::Underline;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};
use rex_rune::{
    chrome_theme::{BUILTINS as CHROME_BUILTINS, ChromeTheme},
    connection::{
        Command, HostCommand, HostConnection, HumanClose, NewSession,
        activity::{ProgramState, TerminalProgress},
        hosts::SharedHostState,
        server_info::ServerInfo,
        tailscale::TailscaleAction,
    },
    hosts::{SharedHost, canonical_endpoint},
    layout::{self, Side},
    platform,
    settings::{
        Host, Settings, TerminalThemeChoice, terminal::CursorStyle as RexCursorStyle, validate_host,
    },
    terminal::{
        Cell, CursorShape, Frame,
        copy_mode::{CopyModeInput, CopyModeOp, CopyMotion, CopyUnit},
    },
    terminal_theme::{BUILTIN_PREFIX, ThemeDirs, builtin as builtin_terminal_theme},
    transport,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Stdout, Write},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Debug, Parser)]
#[command(name = "rex-tui", version, about = "TUI client for Rex servers")]
struct Args {
    #[command(subcommand)]
    cmd: Option<CliCommand>,
    /// Rex server endpoint (unix://, npipe://, wss://, https://, ssh://). Defaults to REX_SERVER or local socket.
    #[arg(long, global = true)]
    endpoint: Option<String>,
    /// Connect to a saved host by label or endpoint.
    #[arg(long, global = true)]
    host: Option<String>,
    /// Initially select a session by ID or exact label.
    #[arg(long)]
    session: Option<String>,
    /// Initially focus this terminal block.
    #[arg(long)]
    block: Option<String>,
    /// Create a new persistent session with this label on connect.
    #[arg(long, conflicts_with = "session")]
    new: Option<String>,
    /// List sessions on the target server and exit.
    #[arg(short = 'l', long)]
    list: bool,
    /// Output JSON in --list / ls mode.
    #[arg(long, global = true)]
    json: bool,
    /// Prefix key (e.g. ctrl+b, ctrl+a, alt+a, ctrl+space). Overrides REX_TUI_PREFIX and tui.json.
    #[arg(long)]
    prefix: Option<String>,
}

#[derive(Debug, Subcommand)]
enum CliCommand {
    /// List sessions on the target server and exit.
    Ls,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
struct TuiConfig {
    prefix: Option<String>,
    mouse_capture: bool,
    scroll_step: usize,
    show_status_bar: bool,
    sidebar_width: u16,
    hosts: Vec<TuiHostConfig>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            prefix: None,
            mouse_capture: true,
            scroll_step: 12,
            show_status_bar: true,
            sidebar_width: 26,
            hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TuiHostConfig {
    label: String,
    endpoint: String,
}

impl TuiConfig {
    fn path() -> PathBuf {
        platform::dirs::config().join("tui.json")
    }

    fn load() -> Self {
        let Ok(raw) = std::fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct PrefixKey {
    code: KeyCode,
    modifiers: KeyModifiers,
    label: String,
}

impl Default for PrefixKey {
    fn default() -> Self {
        Self {
            code: KeyCode::Char('b'),
            modifiers: KeyModifiers::CONTROL,
            label: "Ctrl+B".into(),
        }
    }
}

#[derive(Clone, Debug)]
struct HostEntry {
    label: String,
    endpoint: String,
    source: &'static str,
}

struct TerminalGuard {
    keyboard_enhanced: bool,
}

impl TerminalGuard {
    fn enter(mouse_capture: bool) -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
        if mouse_capture {
            execute!(stdout, EnableMouseCapture)?;
        }
        let keyboard_enhanced = supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::REPORT_EVENT_TYPES)
            )
            .is_ok();
        Ok(Self { keyboard_enhanced })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            stdout,
            SetCursorStyle::DefaultUserShape,
            SetTitle(""),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

#[derive(Clone)]
struct PaneView {
    block_id: String,
    rect: Rect,
    focused: bool,
    frame: Option<Arc<Frame>>,
    restore_generation: u64,
    copy_ended_epoch: u64,
}

struct SessionSummary {
    id: String,
    label: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabIndicator {
    None,
    Done,
    Working,
    Error,
    Blocked,
    Progress(u8),
    Indeterminate,
}

struct TabSummary {
    id: String,
    label: String,
    active: bool,
    indicator: TabIndicator,
}

struct ServerSnapshot {
    epoch: u64,
    server_info: ServerInfo,
    tailscale_in_flight: bool,
    tailscale_result: Option<String>,
    pairing_in_flight: bool,
    pairing_result: Option<String>,
    pairing_active: bool,
    pairing_qr_lines: Vec<String>,
    shared_raw: Vec<SharedHost>,
}

struct Snapshot {
    connected: bool,
    status: String,
    notice: Option<String>,
    session_id: Option<String>,
    session_label: String,
    sessions: Vec<SessionSummary>,
    shared_hosts: Vec<HostEntry>,
    server: ServerSnapshot,
    active_window_id: Option<String>,
    tabs: Vec<TabSummary>,
    panes: Vec<PaneView>,
    focused_block: Option<String>,
    zoomed: bool,
    /// Neighbour block IDs in order: [Left, Down, Up, Right].
    neighbours: [Option<String>; 4],
    yanked_texts: Vec<String>,
}

struct CopyModeState {
    session: String,
    block: String,
    epoch: u64,
    revision: u64,
    count_buf: String,
    pending_g: bool,
}

struct SearchState {
    session: String,
    block: String,
    query: String,
    editing: bool,
}

enum CloseConfirm {
    Pane {
        session: String,
        block: String,
    },
    Tab {
        session: String,
        window: String,
        label: String,
    },
}

struct HostEditState {
    original_endpoint: String,
    field: usize,
    label: String,
    endpoint: String,
    shell: String,
    remote_control: bool,
    prompts: bool,
    editing_text: bool,
}

struct HostSwitcherState {
    list: ListState,
    hosts: Vec<HostEntry>,
    custom_input: Option<String>,
    edit: Option<HostEditState>,
}

struct ServerPanelState {
    list: ListState,
    confirm_stop: bool,
    show_qr: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemePickerKind {
    Chrome,
    Terminal,
}

#[derive(Clone)]
struct ThemePickerEntry {
    label: String,
    chrome: Option<ChromeTheme>,
    terminal: Option<TerminalThemeChoice>,
}

struct ThemePickerState {
    kind: ThemePickerKind,
    entries: Vec<ThemePickerEntry>,
    filter: String,
    list: ListState,
    original_chrome: ChromeTheme,
    original_terminal: TerminalThemeChoice,
    original_terminal_chosen: bool,
}

struct SettingsModalState {
    list: ListState,
    editing_prefix: Option<String>,
    theme_picker: Option<ThemePickerState>,
}

#[derive(Clone, Debug)]
enum SidebarAction {
    SwitchHost(HostEntry),
    SelectSession(String),
    SelectTab { session: String, window: String },
}

#[derive(Clone, Debug)]
struct SidebarRow {
    label: String,
    indicator: TabIndicator,
    active: bool,
    action: SidebarAction,
}

#[derive(Clone, Debug)]
struct TabHit {
    rect: Rect,
    session: String,
    window: String,
    label: String,
}

struct TabMenuState {
    session: String,
    window: String,
    label: String,
    anchor_x: u16,
    anchor_y: u16,
    popup: Rect,
    list: ListState,
    renaming: Option<String>,
}

#[derive(Clone, Copy, Debug)]
struct TuiTheme {
    ground: Color,
    sidebar: Color,
    popover: Color,
    ink: Color,
    muted: Color,
    accent: Color,
    accent2: Color,
    live: Color,
    warning: Color,
    danger: Color,
    on_accent: Color,
    border_subtle: Color,
}

impl TuiTheme {
    fn from_chrome(chrome: &ChromeTheme) -> Self {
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

fn resolve_set_theme(settings: &Settings) -> Option<rexrs::api::terminal::SetTheme> {
    let paired = settings.chrome_theme.preset().theme();
    let dirs = ThemeDirs::from_env();
    dirs.resolve(&settings.terminal_theme, &paired)
        .ok()
        .flatten()
        .map(|t| t.args())
}

fn terminal_theme_label(choice: &TerminalThemeChoice) -> String {
    match choice {
        TerminalThemeChoice::FollowServer => "Follow server".into(),
        TerminalThemeChoice::RexDefault => "Rex default".into(),
        TerminalThemeChoice::FollowChrome => "Follow chrome".into(),
        TerminalThemeChoice::Named(id) => builtin_terminal_theme(id)
            .map(|b| b.name.to_string())
            .unwrap_or_else(|| id.strip_prefix(BUILTIN_PREFIX).unwrap_or(id).to_string()),
    }
}

fn cycle_chrome_theme(current: &ChromeTheme, delta: isize) -> ChromeTheme {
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

fn cycle_terminal_theme(current: &TerminalThemeChoice, delta: isize) -> TerminalThemeChoice {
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

struct TuiState {
    prefix: PrefixKey,
    prefix_active: bool,
    tui_config: TuiConfig,
    settings: Settings,
    settings_path: PathBuf,
    theme: TuiTheme,
    sidebar_focused: bool,
    sidebar_list: ListState,
    collapsed_hosts: HashSet<String>,
    collapsed_sessions: HashSet<String>,
    last_sidebar_rect: Option<Rect>,
    last_sidebar_rows: Vec<SidebarRow>,
    last_tab_hits: Vec<TabHit>,
    tab_menu: Option<TabMenuState>,
    session_picker: Option<ListState>,
    host_switcher: Option<HostSwitcherState>,
    server_panel: Option<ServerPanelState>,
    settings_modal: Option<SettingsModalState>,
    next_write_id: u64,
    help_open: bool,
    base_hosts: Vec<HostEntry>,
    current_endpoint: String,
    current_host_label: String,
    pending_switch: Option<HostEntry>,
    confirm_close: Option<CloseConfirm>,
    copy_mode: Option<CopyModeState>,
    next_copy_epoch: u64,
    search: Option<SearchState>,
    copy_notice: Option<String>,
    last_sizes: HashMap<String, (u16, u16)>,
    last_rects: Vec<(String, Rect)>,
    last_title: String,
    last_cursor_style: Option<(CursorShape, bool)>,
    should_quit: bool,
}

impl TuiState {
    fn new(
        prefix: PrefixKey,
        tui_config: TuiConfig,
        settings: Settings,
        settings_path: PathBuf,
        base_hosts: Vec<HostEntry>,
        current_endpoint: String,
        current_host_label: String,
    ) -> Self {
        let theme = TuiTheme::from_chrome(&settings.chrome_theme);
        Self {
            prefix,
            prefix_active: false,
            tui_config,
            settings,
            settings_path,
            theme,
            sidebar_focused: false,
            sidebar_list: ListState::default(),
            collapsed_hosts: HashSet::new(),
            collapsed_sessions: HashSet::new(),
            last_sidebar_rect: None,
            last_sidebar_rows: Vec::new(),
            last_tab_hits: Vec::new(),
            tab_menu: None,
            session_picker: None,
            host_switcher: None,
            server_panel: None,
            settings_modal: None,
            next_write_id: 1,
            help_open: false,
            base_hosts,
            current_endpoint,
            current_host_label,
            pending_switch: None,
            confirm_close: None,
            copy_mode: None,
            next_copy_epoch: 1,
            search: None,
            copy_notice: None,
            last_sizes: HashMap::new(),
            last_rects: Vec::new(),
            last_title: String::new(),
            last_cursor_style: None,
            should_quit: false,
        }
    }

    fn has_overlay(&self) -> bool {
        self.session_picker.is_some()
            || self.host_switcher.is_some()
            || self.server_panel.is_some()
            || self.settings_modal.is_some()
            || self.tab_menu.is_some()
            || self.help_open
            || self.confirm_close.is_some()
    }

    fn save_settings(&mut self) {
        if let Err(err) = self.settings.save_merged(&self.settings_path) {
            self.copy_notice = Some(format!("Save workspace.json failed: {err}"));
        }
    }

    fn save_tui_config(&mut self) {
        if let Err(err) = self.tui_config.save() {
            self.copy_notice = Some(format!("Save tui.json failed: {err}"));
        }
    }

    fn merged_hosts(&self, shared: &[HostEntry]) -> Vec<HostEntry> {
        let mut merged = Vec::new();
        let mut seen = HashSet::new();
        for entry in self.base_hosts.iter().chain(shared.iter()) {
            let canon = canonical_endpoint(&entry.endpoint);
            if seen.insert(canon) {
                merged.push(entry.clone());
            }
        }
        let cur_canon = canonical_endpoint(&self.current_endpoint);
        if seen.insert(cur_canon) {
            merged.push(HostEntry {
                label: self.current_host_label.clone(),
                endpoint: self.current_endpoint.clone(),
                source: "active",
            });
        }
        merged
    }
}

fn parse_prefix_spec(spec: &str) -> Result<PrefixKey> {
    let raw = spec.trim();
    if raw.is_empty() {
        anyhow::bail!("prefix specification cannot be empty");
    }
    let parts: Vec<&str> = raw.split('+').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        anyhow::bail!("invalid prefix specification: {spec}");
    }

    let mut mods = KeyModifiers::NONE;
    let mut mod_labels = Vec::new();
    for &part in &parts[..parts.len() - 1] {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "c" => {
                mods |= KeyModifiers::CONTROL;
                if !mod_labels.contains(&"Ctrl") {
                    mod_labels.push("Ctrl");
                }
            }
            "alt" | "meta" | "m" => {
                mods |= KeyModifiers::ALT;
                if !mod_labels.contains(&"Alt") {
                    mod_labels.push("Alt");
                }
            }
            "shift" | "s" => {
                mods |= KeyModifiers::SHIFT;
                if !mod_labels.contains(&"Shift") {
                    mod_labels.push("Shift");
                }
            }
            other => anyhow::bail!("unknown modifier '{other}' in prefix '{spec}'"),
        }
    }

    let key_part = parts[parts.len() - 1];
    let lower = key_part.to_ascii_lowercase();
    let (code, key_label) = match lower.as_str() {
        "space" => (KeyCode::Char(' '), "Space".to_string()),
        "tab" => (KeyCode::Tab, "Tab".to_string()),
        "enter" | "return" => (KeyCode::Enter, "Enter".to_string()),
        "esc" | "escape" => (KeyCode::Esc, "Esc".to_string()),
        _ if lower.starts_with('f') && lower[1..].parse::<u8>().is_ok() => {
            let n = lower[1..].parse::<u8>()?;
            if !(1..=12).contains(&n) {
                anyhow::bail!("function key out of range in prefix '{spec}'");
            }
            (KeyCode::F(n), format!("F{n}"))
        }
        _ => {
            let mut chars = key_part.chars();
            let Some(ch) = chars.next() else {
                anyhow::bail!("missing key in prefix '{spec}'");
            };
            if chars.next().is_some() {
                anyhow::bail!("unsupported key '{key_part}' in prefix '{spec}'");
            }
            let lower_ch = ch.to_ascii_lowercase();
            (KeyCode::Char(lower_ch), lower_ch.to_ascii_uppercase().to_string())
        }
    };

    let mut label = mod_labels.join("+");
    if !label.is_empty() {
        label.push('+');
    }
    label.push_str(&key_label);

    Ok(PrefixKey {
        code,
        modifiers: mods,
        label,
    })
}

fn build_base_hosts(
    settings: Option<&Settings>,
    tui_config: &TuiConfig,
    cli_endpoint: Option<&str>,
) -> Vec<HostEntry> {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();

    let mut push_host = |label: String, endpoint: String, source: &'static str| {
        if endpoint.trim().is_empty() {
            return;
        }
        let canon = canonical_endpoint(&endpoint);
        if seen.insert(canon) {
            hosts.push(HostEntry {
                label,
                endpoint,
                source,
            });
        }
    };

    if let Some(ep) = cli_endpoint {
        push_host(host_label_from_endpoint(ep), ep.to_string(), "cli");
    }

    if let Some(settings) = settings {
        for h in &settings.hosts {
            push_host(h.label.clone(), h.endpoint.clone(), "saved");
        }
    }

    for h in &tui_config.hosts {
        push_host(h.label.clone(), h.endpoint.clone(), "tui");
    }

    let local_ep = transport::local_endpoint();
    push_host("Local".into(), local_ep, "local");

    hosts
}

fn host_label_from_endpoint(endpoint: &str) -> String {
    if endpoint.starts_with("npipe://") || endpoint.starts_with("unix://") {
        return "Local".into();
    }
    endpoint
        .split("://")
        .nth(1)
        .unwrap_or(endpoint)
        .split('/')
        .next()
        .unwrap_or(endpoint)
        .to_string()
}

fn resolve_initial_host(args: &Args, base_hosts: &[HostEntry]) -> Result<(String, String)> {
    if let Some(ep) = &args.endpoint {
        let label = base_hosts
            .iter()
            .find(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(ep))
            .map(|h| h.label.clone())
            .unwrap_or_else(|| host_label_from_endpoint(ep));
        return Ok((ep.clone(), label));
    }

    if let Some(target) = &args.host {
        let needle = target.trim().to_ascii_lowercase();
        if let Some(found) = base_hosts.iter().find(|h| {
            h.label.to_ascii_lowercase() == needle
                || canonical_endpoint(&h.endpoint).to_ascii_lowercase() == needle
                || h.endpoint.to_ascii_lowercase() == needle
        }) {
            return Ok((found.endpoint.clone(), found.label.clone()));
        }
        anyhow::bail!(
            "host '{target}' not found in saved hosts (available: {})",
            base_hosts
                .iter()
                .map(|h| h.label.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    if let Ok(ep) = std::env::var("REX_SERVER")
        && !ep.trim().is_empty()
    {
        let label = base_hosts
            .iter()
            .find(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
            .map(|h| h.label.clone())
            .unwrap_or_else(|| host_label_from_endpoint(&ep));
        return Ok((ep, label));
    }

    let ep = transport::local_endpoint();
    let label = base_hosts
        .iter()
        .find(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
        .map(|h| h.label.clone())
        .unwrap_or_else(|| "Local".into());
    Ok((ep, label))
}

fn run_list_mode(endpoint: &str, host_label: &str, json_output: bool) -> Result<()> {
    let host = HostConnection::spawn(endpoint.to_string(), None, None, None, false, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut connected_at: Option<Instant> = None;

    loop {
        let (connected, status, sessions_snapshot) = {
            let model = host.model.lock().expect("host model");
            let list: Vec<(String, String, usize, bool)> = model
                .sessions
                .iter()
                .map(|s| {
                    let windows = model
                        .views
                        .get(&s.session_id)
                        .map_or(0, |v| v.windows.len());
                    let active = model.selected.as_deref() == Some(s.session_id.as_str());
                    (
                        s.session_id.clone(),
                        if s.label.is_empty() {
                            s.session_id.clone()
                        } else {
                            s.label.clone()
                        },
                        windows,
                        active,
                    )
                })
                .collect();
            (model.connected, model.status.clone(), list)
        };

        if connected {
            let since = *connected_at.get_or_insert_with(Instant::now);
            if !sessions_snapshot.is_empty() || since.elapsed() >= Duration::from_millis(250) {
                if json_output {
                    let items: Vec<_> = sessions_snapshot
                        .iter()
                        .map(|(id, label, windows, active)| {
                            json!({
                                "session_id": id,
                                "label": label,
                                "windows": windows,
                                "active": active,
                            })
                        })
                        .collect();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "host": host_label,
                            "endpoint": endpoint,
                            "sessions": items,
                        }))?
                    );
                } else if sessions_snapshot.is_empty() {
                    println!("No sessions on {host_label} ({endpoint})");
                } else {
                    println!("{:<18} {:<24} {}", "SESSION ID", "LABEL", "TABS");
                    for (id, label, windows, active) in sessions_snapshot {
                        let mark = if active { "*" } else { " " };
                        println!("{mark}{:<17} {:<24} {}", id, label, windows);
                    }
                }
                return Ok(());
            }
        }

        if Instant::now() >= deadline {
            anyhow::bail!("timed out connecting to {host_label} ({endpoint}): {status}");
        }

        let _ = host
            .wake
            .recv_timeout(Duration::from_millis(50));
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let tui_config = TuiConfig::load();
    let (settings, settings_path) =
        Settings::load_default().unwrap_or_else(|_| (Settings::default(), Settings::path()));
    let base_hosts = build_base_hosts(
        Some(&settings),
        &tui_config,
        args.endpoint.as_deref(),
    );
    let (endpoint, host_label) = resolve_initial_host(&args, &base_hosts)?;

    if args.list || matches!(args.cmd, Some(CliCommand::Ls)) {
        return run_list_mode(&endpoint, &host_label, args.json);
    }

    let prefix_spec = args
        .prefix
        .or_else(|| std::env::var("REX_TUI_PREFIX").ok().filter(|v| !v.trim().is_empty()))
        .or_else(|| tui_config.prefix.clone())
        .unwrap_or_else(|| "ctrl+b".into());
    let prefix = parse_prefix_spec(&prefix_spec)?;

    let create = args.new.map(|label| NewSession {
        label: Some(label),
        ..Default::default()
    });

    let _guard = TerminalGuard::enter(tui_config.mouse_capture)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let initial_session = args.session.or_else(|| {
        if create.is_some() {
            None
        } else {
            settings.sessions.get(&canonical_endpoint(&endpoint)).cloned()
        }
    });

    let initial_theme = resolve_set_theme(&settings);
    let mut host = HostConnection::spawn(
        endpoint.clone(),
        initial_session,
        create,
        args.block,
        true,
        initial_theme,
    );
    if settings.sync_shared_hosts {
        let _ = host.commands.send(HostCommand::WatchSharedHosts);
    }

    let mut state = TuiState::new(
        prefix,
        tui_config,
        settings,
        settings_path,
        base_hosts,
        endpoint,
        host_label,
    );
    let res = run_loop(&mut terminal, &mut host, &mut state);
    drop(host);
    res
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    host: &mut HostConnection,
    state: &mut TuiState,
) -> Result<()> {
    while !state.should_quit {
        if let Some(target) = state.pending_switch.take() {
            let saved_session = state
                .settings
                .sessions
                .get(&canonical_endpoint(&target.endpoint))
                .cloned();
            let switch_theme = resolve_set_theme(&state.settings);
            *host = HostConnection::spawn(
                target.endpoint.clone(),
                saved_session,
                None,
                None,
                true,
                switch_theme,
            );
            if state.settings.sync_shared_hosts {
                let _ = host.commands.send(HostCommand::WatchSharedHosts);
            }
            state.settings.last_host = Some(target.endpoint.clone());
            state.save_settings();
            state.current_endpoint = target.endpoint;
            state.current_host_label = target.label.clone();
            state.last_sizes.clear();
            state.last_rects.clear();
            state.copy_mode = None;
            state.search = None;
            state.confirm_close = None;
            state.session_picker = None;
            state.host_switcher = None;
            state.settings_modal = None;
            state.help_open = false;
            state.copy_notice = Some(format!("Switched to {}", target.label));
        }

        while host.wake.try_recv().is_ok() {}

        let term_size = terminal.size()?;
        let area = Rect::new(0, 0, term_size.width, term_size.height);
        let show_bar = state.tui_config.show_status_bar
            || state.prefix_active
            || state.copy_mode.is_some()
            || state.search.is_some()
            || state.copy_notice.is_some();
        let (sidebar_rect, pane_area, status_rect) = compute_layout(area, show_bar, state);
        let snap = capture_snapshot(host, pane_area);
        state.last_sidebar_rect = sidebar_rect;
        state.last_sidebar_rows = if sidebar_rect.is_some() {
            build_sidebar_rows(&snap, state)
        } else {
            Vec::new()
        };
        if state.last_sidebar_rows.is_empty() {
            state.sidebar_list.select(None);
        } else if state
            .sidebar_list
            .selected()
            .is_none_or(|i| i >= state.last_sidebar_rows.len())
        {
            let active_idx = state
                .last_sidebar_rows
                .iter()
                .position(|r| r.active)
                .unwrap_or(0);
            state.sidebar_list.select(Some(active_idx));
        }

        for yanked in &snap.yanked_texts {
            copy_to_clipboard_osc52(yanked);
            state.copy_notice = Some(format!("Copied {} chars", yanked.chars().count()));
        }
        if let Some(cm) = &state.copy_mode
            && snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .is_some_and(|p| p.copy_ended_epoch >= cm.epoch)
        {
            state.copy_mode = None;
        }

        sync_pane_sizes(host, &snap.panes, &mut state.last_sizes);
        state.last_rects = snap
            .panes
            .iter()
            .map(|p| (p.block_id.clone(), p.rect))
            .collect();

        let endpoint_display = state.current_endpoint.clone();
        terminal.draw(|f| {
            render(
                f,
                &snap,
                &endpoint_display,
                state,
                sidebar_rect,
                pane_area,
                status_rect,
            )
        })?;
        sync_terminal_chrome(&snap, state);

        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Release => {
                    if !state.prefix_active
                        && !state.has_overlay()
                        && state.copy_mode.is_none()
                        && !state.search.as_ref().is_some_and(|s| s.editing)
                    {
                        send_key_to_focused(host, &snap, key);
                    }
                }
                Event::Key(key) => {
                    handle_key(host, &snap, state, key);
                }
                Event::Paste(text) => {
                    if !state.has_overlay()
                        && let Some(block) = &snap.focused_block
                        && let Some(session) = &snap.session_id
                    {
                        let _ = host.commands.send(HostCommand::Terminal {
                            session: session.clone(),
                            block: block.clone(),
                            command: Command::Paste(text),
                        });
                    }
                }
                Event::Mouse(mouse) => {
                    handle_mouse(host, &snap, state, mouse);
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}

fn capture_snapshot(host: &HostConnection, body: Rect) -> Snapshot {

    let model = host.model.lock().expect("host model");
    let connected = model.connected;
    let status = model.status.clone();
    let notice = model.notice.clone();
    let session_id = model.selected.clone();
    let session_label = session_id
        .as_deref()
        .and_then(|id| model.sessions.iter().find(|s| s.session_id == id))
        .map(|s| s.label.clone())
        .filter(|l| !l.is_empty())
        .or_else(|| session_id.clone())
        .unwrap_or_else(|| "(no session)".into());

    let sessions = model
        .sessions
        .iter()
        .map(|s| SessionSummary {
            id: s.session_id.clone(),
            label: if s.label.is_empty() {
                s.session_id.clone()
            } else {
                s.label.clone()
            },
        })
        .collect();

    let (shared_hosts, shared_raw) = match &model.shared {
        SharedHostState::Loaded(list) => {
            let entries = list
                .hosts
                .iter()
                .filter_map(|h| {
                    h.first_valid_endpoint().map(|endpoint| HostEntry {
                        label: h.label.clone(),
                        endpoint,
                        source: "shared",
                    })
                })
                .collect();
            (entries, list.hosts.clone())
        }
        _ => (Vec::new(), Vec::new()),
    };

    let pairing_qr_lines = model
        .pairing_symbol
        .as_ref()
        .map(qr_half_block_lines)
        .unwrap_or_default();
    let server = ServerSnapshot {
        epoch: model.connection_epoch,
        server_info: model.server_info.clone(),
        tailscale_in_flight: model.tailscale_in_flight,
        tailscale_result: model.tailscale_result.clone(),
        pairing_in_flight: model.pairing_in_flight,
        pairing_result: model.pairing_result.clone(),
        pairing_active: model.pairing_link.is_some(),
        pairing_qr_lines,
        shared_raw,
    };

    let active_window_id = session_id
        .as_deref()
        .and_then(|sid| model.active_window_id(sid))
        .map(str::to_owned);

    let tabs = session_id
        .as_deref()
        .and_then(|sid| model.views.get(sid))
        .map(|view| {
            view.windows
                .iter()
                .enumerate()
                .filter_map(|(idx, w)| {
                    let id = w.window_id.clone()?;
                    let label = w
                        .label
                        .clone()
                        .unwrap_or_else(|| format!("tab {}", idx + 1));
                    let active = active_window_id.as_deref() == Some(id.as_str());
                    let indicator = tab_indicator(w, &model.activity, &model.progress);
                    Some(TabSummary {
                        id,
                        label,
                        active,
                        indicator,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut panes = Vec::new();
    let mut focused_block = None;
    let mut zoomed = false;
    let mut neighbours = [None, None, None, None];
    let mut yanked_texts = Vec::new();

    if let Some(window) = model.window() {
        focused_block = window.focused_block_id.clone();
        zoomed = window.zoomed_block_id.is_some();
        let (placements, _) = layout::placements(window, None);
        let multi = placements.len() > 1;
        for placement in placements {
            let rect = normalized_to_rect(placement.rect, body);
            let is_focused = focused_block.as_deref() == Some(placement.block.as_str());
            if focused_block.is_none() && is_focused {
                focused_block = Some(placement.block.clone());
            }
            let (frame, restore_generation, copy_ended_epoch) = model
                .terminals
                .get(&placement.block)
                .map(|conn| {
                    let mut term = conn.model.lock().expect("terminal model");
                    if let Some(yank) = term.copy_yank.take() {
                        yanked_texts.push(yank.text);
                    }
                    (
                        term.frame.clone(),
                        term.restore_generation,
                        term.copy_ended_epoch,
                    )
                })
                .unwrap_or((None, 0, 0));
            let inner = if multi && rect.width >= 3 && rect.height >= 3 {
                Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2)
            } else {
                rect
            };
            panes.push(PaneView {
                block_id: placement.block,
                rect: if multi { rect } else { inner },
                focused: is_focused,
                frame,
                restore_generation,
                copy_ended_epoch,
            });
        }
        if focused_block.is_none() {
            focused_block = panes.first().map(|p| p.block_id.clone());
            if let Some(first) = panes.first_mut() {
                first.focused = true;
            }
        }
        if let Some(block) = &focused_block {
            neighbours = [
                layout::neighbour(window, block, Side::Left),
                layout::neighbour(window, block, Side::Down),
                layout::neighbour(window, block, Side::Up),
                layout::neighbour(window, block, Side::Right),
            ];
        }
    }

    Snapshot {
        connected,
        status,
        notice,
        session_id,
        session_label,
        sessions,
        shared_hosts,
        server,
        active_window_id,
        tabs,
        panes,
        focused_block,
        zoomed,
        neighbours,
        yanked_texts,
    }
}

fn normalized_to_rect(norm: [f64; 4], area: Rect) -> Rect {
    let x0 = area.x + (norm[0] * area.width as f64).round() as u16;
    let y0 = area.y + (norm[1] * area.height as f64).round() as u16;
    let x1 = area.x + ((norm[0] + norm[2]) * area.width as f64).round() as u16;
    let y1 = area.y + ((norm[1] + norm[3]) * area.height as f64).round() as u16;
    let w = x1.saturating_sub(x0).max(1).min(area.width);
    let h = y1.saturating_sub(y0).max(1).min(area.height);
    Rect::new(x0.min(area.right().saturating_sub(1)), y0.min(area.bottom().saturating_sub(1)), w, h)
}

fn pane_content_rect(pane: &PaneView, multi: bool) -> Rect {
    if multi && pane.rect.width >= 3 && pane.rect.height >= 3 {
        Rect::new(
            pane.rect.x + 1,
            pane.rect.y + 1,
            pane.rect.width - 2,
            pane.rect.height - 2,
        )
    } else {
        pane.rect
    }
}

fn sync_pane_sizes(
    host: &HostConnection,
    panes: &[PaneView],
    last_sizes: &mut HashMap<String, (u16, u16)>,
) {
    let multi = panes.len() > 1;
    let session = {
        let model = host.model.lock().expect("host model");
        model.selected.clone()
    };
    let Some(session) = session else {
        return;
    };
    for pane in panes {
        let content = pane_content_rect(pane, multi);
        let size = (content.width.max(1), content.height.max(1));
        if last_sizes.get(&pane.block_id) != Some(&size) {
            last_sizes.insert(pane.block_id.clone(), size);
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: pane.block_id.clone(),
                command: Command::Resize(size.0, size.1, size.0.saturating_mul(8), size.1.saturating_mul(16)),
            });
        }
    }
}

fn compute_layout(area: Rect, show_bar: bool, state: &TuiState) -> (Option<Rect>, Rect, Option<Rect>) {
    let (body_area, status_rect) = if show_bar && area.height > 1 {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(area);
        (chunks[0], Some(chunks[1]))
    } else {
        (area, None)
    };

    if state.settings.sidebar_open && body_area.width >= 40 {
        let sb_w = state
            .tui_config
            .sidebar_width
            .clamp(18, 48)
            .min(body_area.width / 2);
        let sidebar_rect = Rect::new(body_area.x, body_area.y, sb_w, body_area.height);
        let pane_area = Rect::new(
            body_area.x + sb_w,
            body_area.y,
            body_area.width - sb_w,
            body_area.height,
        );
        (Some(sidebar_rect), pane_area, status_rect)
    } else {
        (None, body_area, status_rect)
    }
}

fn render(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &mut TuiState,
    sidebar_rect: Option<Rect>,
    main_area: Rect,
    status_area: Option<Rect>,
) {
    let full_area = f.area();
    if let Some(sb_rect) = sidebar_rect {
        render_sidebar(f, state, sb_rect);
    }

    if snap.panes.is_empty() {
        let msg = if snap.connected {
            "Connected, waiting for session/pane...".to_string()
        } else {
            format!("{} ({endpoint})", snap.status)
        };
        let empty = Paragraph::new(msg).style(Style::default().fg(state.theme.muted));
        f.render_widget(empty, main_area);
    } else {
        let multi = snap.panes.len() > 1;
        for pane in &snap.panes {
            let content = if multi {
                let border_style = if pane.focused {
                    Style::default().fg(state.theme.accent)
                } else {
                    Style::default().fg(state.theme.border_subtle)
                };
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(border_style);
                let inner = block.inner(pane.rect);
                f.render_widget(block, pane.rect);
                inner
            } else {
                pane.rect
            };

            if let Some(frame) = &pane.frame {
                let show_cursor = pane.focused && !state.has_overlay() && !state.sidebar_focused;
                render_vt_frame(f, frame, content, show_cursor);
            } else {
                let loading = Paragraph::new("Attaching terminal stream...")
                    .style(Style::default().fg(state.theme.muted));
                f.render_widget(loading, content);
            }
        }
    }

    if let Some(status_rect) = status_area {
        render_status_bar(f, snap, endpoint, state, status_rect);
    } else {
        state.last_tab_hits.clear();
    }

    if let Some(picker_state) = &mut state.session_picker {
        render_session_picker(f, snap, picker_state, &state.theme, full_area);
    }

    if let Some(switcher) = &mut state.host_switcher {
        render_host_switcher(f, switcher, &state.current_endpoint, full_area);
    }

    if let Some(panel) = &mut state.server_panel {
        render_server_panel(f, snap, panel, &state.current_host_label, full_area);
    }

    if state.settings_modal.is_some() {
        let rows = settings_rows(state);
        let theme = state.theme;
        if let Some(modal) = &mut state.settings_modal {
            render_settings_modal(f, &rows, modal, &theme, full_area);
        }
    }

    if let Some(menu) = &mut state.tab_menu {
        render_tab_menu(f, menu, &state.theme, full_area);
    }

    if state.help_open {
        render_help_modal(f, &state.prefix.label, &state.theme, full_area);
    }

    if let Some(confirm) = &state.confirm_close {
        render_close_confirm(f, confirm, &state.theme, full_area);
    }
}

fn render_vt_frame(
    f: &mut ratatui::Frame<'_>,
    frame: &Frame,
    area: Rect,
    show_cursor: bool,
) {
    let default_fg = rgb_color(frame.fg);
    let default_bg = rgb_color(frame.bg);
    let buf = f.buffer_mut();

    let rows = area.height.min(frame.rows);
    let cols = area.width.min(frame.cols);

    for r in 0..rows {
        let Some(row_cells) = frame.cells.get(r as usize) else {
            continue;
        };
        let sel_range = frame.selection_rows.get(r as usize).copied().flatten();
        let search_matches = frame
            .search
            .as_ref()
            .map(|s| s.on_row(r as usize))
            .unwrap_or(&[]);
        let y = area.y + r;
        for c in 0..cols {
            let Some(cell) = row_cells.get(c as usize) else {
                continue;
            };
            let x = area.x + c;
            let Some(buf_cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            if cell.spacer_tail {
                buf_cell.set_symbol("");
                continue;
            }
            let raw_symbol = if cell.text.is_empty() {
                " "
            } else {
                cell.text.as_str()
            };
            let has_tail_in_area =
                c + 1 < cols && row_cells.get(c as usize + 1).is_some_and(|n| n.spacer_tail);
            let max_width = if has_tail_in_area { 2 } else { 1 };
            let actual_width = Span::raw(raw_symbol).width();
            let symbol = if actual_width > max_width {
                if has_tail_in_area { "  " } else { " " }
            } else {
                raw_symbol
            };
            buf_cell.set_symbol(symbol);

            let mut style = cell_style(cell, default_fg, default_bg);
            let col_idx = c as usize;
            if let Some((start, end)) = sel_range
                && col_idx >= start
                && col_idx <= end
            {
                style = style.fg(Color::Black).bg(Color::LightBlue);
            } else if let Some((_, _, selected)) = search_matches
                .iter()
                .find(|&&(start, end, _)| col_idx >= start && col_idx <= end)
            {
                style = if *selected {
                    style.fg(Color::Black).bg(Color::Yellow)
                } else {
                    style.fg(Color::Black).bg(Color::DarkGray)
                };
            }
            buf_cell.set_style(style);
        }
    }

    if show_cursor {
        let cursor = frame.copy.map(|c| c.cursor).or(frame.cursor);
        if let Some((cx, cy)) = cursor
            && cx < area.width
            && cy < area.height
        {
            f.set_cursor_position((area.x + cx, area.y + cy));
        }
    }
}

fn cell_style(cell: &Cell, default_fg: Color, default_bg: Color) -> Style {
    let mut fg = rgb_color(cell.fg);
    let mut bg = if cell.explicit_bg {
        rgb_color(cell.bg)
    } else {
        default_bg
    };
    if cell.style.inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if fg == Color::Reset {
        fg = default_fg;
    }

    let mut mods = Modifier::empty();
    if cell.style.bold {
        mods |= Modifier::BOLD;
    }
    if cell.style.italic {
        mods |= Modifier::ITALIC;
    }
    if cell.style.faint {
        mods |= Modifier::DIM;
    }
    if cell.style.underline != Underline::None {
        mods |= Modifier::UNDERLINED;
    }
    if cell.style.strikethrough {
        mods |= Modifier::CROSSED_OUT;
    }

    Style::default().fg(fg).bg(bg).add_modifier(mods)
}

fn rgb_color(rgb: u32) -> Color {
    Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn format_status_endpoint(endpoint: &str) -> String {
    if endpoint.starts_with("npipe://") {
        return "local (pipe)".into();
    }
    if endpoint.starts_with("unix://") {
        return "local (unix)".into();
    }
    truncate_display_width(endpoint, 36)
}

fn truncate_display_width(text: &str, max_width: usize) -> String {
    if Span::raw(text).width() <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_width.saturating_sub(1);
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let s: &str = ch.encode_utf8(&mut buf);
        let w = Span::raw(s).width();
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

fn render_status_bar(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &mut TuiState,
    area: Rect,
) {
    state.last_tab_hits.clear();
    if let Some(search) = &state.search {
        let stats = snap
            .panes
            .iter()
            .find(|p| p.block_id == search.block)
            .and_then(|p| p.frame.as_ref())
            .and_then(|frame| frame.search.as_ref())
            .map(|res| {
                if res.total == 0 {
                    " [0/0]".to_string()
                } else if let Some(idx) = res.index {
                    format!(" [{}/{}]", idx + 1, res.total)
                } else {
                    format!(" [{}]", res.total)
                }
            })
            .unwrap_or_default();
        let hint = if search.editing {
            "  (Enter: lock  Esc: clear)"
        } else {
            "  (n/N: next/prev  /: edit  Esc: clear)"
        };
        let line = Line::from(vec![
            Span::styled(
                " SEARCH ",
                Style::default()
                    .fg(state.theme.on_accent)
                    .bg(state.theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" /{}", search.query),
                Style::default().fg(state.theme.ink),
            ),
            Span::styled(stats, Style::default().fg(state.theme.accent)),
            Span::styled(hint, Style::default().fg(state.theme.muted)),
        ]);
        let bar = Paragraph::new(line).style(Style::default().bg(state.theme.ground));
        f.render_widget(bar, area);
        return;
    }

    let mut spans = Vec::new();
    if state.prefix_active {
        spans.push(Span::styled(
            format!(" {} ", state.prefix.label),
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    } else if let Some(cm) = &state.copy_mode {
        let unit_label = snap
            .panes
            .iter()
            .find(|p| p.block_id == cm.block)
            .and_then(|p| p.frame.as_ref())
            .and_then(|fr| fr.copy)
            .and_then(|c| c.unit)
            .map(|u| match u {
                CopyUnit::Char => " VISUAL ",
                CopyUnit::Line => " V-LINE ",
                CopyUnit::Block => " V-BLOCK ",
            })
            .unwrap_or(" COPY ");
        spans.push(Span::styled(
            unit_label,
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent2)
                .add_modifier(Modifier::BOLD),
        ));
    } else if snap.connected {
        spans.push(Span::styled(
            " REX ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled(
            " OFFLINE ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.danger)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if snap.zoomed {
        spans.push(Span::styled(
            " ZOOM ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.live)
                .add_modifier(Modifier::BOLD),
        ));
    }

    spans.push(Span::styled(
        format!(" [{}] {} ", state.current_host_label, snap.session_label),
        Style::default().fg(state.theme.ink),
    ));

    for (i, tab) in snap.tabs.iter().enumerate() {
        let style = if tab.active {
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(state.theme.muted)
                .bg(state.theme.sidebar)
        };
        let suffix = match tab.indicator {
            TabIndicator::None => String::new(),
            TabIndicator::Done => " ✓".into(),
            TabIndicator::Working => " *".into(),
            TabIndicator::Error => " !".into(),
            TabIndicator::Blocked => " ?".into(),
            TabIndicator::Progress(p) => format!(" {p}%"),
            TabIndicator::Indeterminate => " …".into(),
        };
        let pill = Span::styled(format!(" {}:{}{} ", i + 1, tab.label, suffix), style);
        let pill_x = area.x + spans.iter().map(|s| s.width()).sum::<usize>() as u16;
        let pill_w = pill.width() as u16;
        if let Some(sid) = &snap.session_id
            && pill_x < area.right()
        {
            state.last_tab_hits.push(TabHit {
                rect: Rect::new(pill_x, area.y, pill_w.min(area.right() - pill_x), 1),
                session: sid.clone(),
                window: tab.id.clone(),
                label: tab.label.clone(),
            });
        }
        spans.push(pill);
        if !tab.active && tab.indicator != TabIndicator::None {
            let dot_color = match tab.indicator {
                TabIndicator::Blocked | TabIndicator::Error => state.theme.danger,
                TabIndicator::Working | TabIndicator::Indeterminate => state.theme.warning,
                TabIndicator::Done => state.theme.live,
                TabIndicator::Progress(_) => state.theme.accent,
                TabIndicator::None => state.theme.muted,
            };
            spans.push(Span::styled("• ", Style::default().fg(dot_color)));
        } else {
            spans.push(Span::raw(" "));
        }
    }

    let endpoint_short = format_status_endpoint(endpoint);
    let right_text = if state.prefix_active {
        "%:split  \":vsplit  [:copy  /:search  H:hosts  ,:settings  ?:help  q:quit"
    } else if state.copy_mode.is_some() {
        "hjkl/wb0$:move  v/V/C-v:sel  y:yank  /:search  n/N:match  q/Esc:exit"
    } else if let Some(notice) = state.copy_notice.as_deref().or(snap.notice.as_deref()) {
        notice
    } else {
        endpoint_short.as_str()
    };

    let left_len: usize = spans.iter().map(|s| s.width()).sum();
    let avail = area.width as usize;
    if avail > left_len + 1 {
        let pad = avail.saturating_sub(left_len + right_text.len() + 1);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            right_text,
            Style::default().fg(state.theme.muted),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(state.theme.ground));
    f.render_widget(bar, area);
}

fn render_session_picker(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    picker_state: &mut ListState,
    theme: &TuiTheme,
    area: Rect,
) {
    let width = area.width.min(56).max(24);
    let height = area.height.min((snap.sessions.len() as u16 + 4).max(6));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = snap
        .sessions
        .iter()
        .map(|s| {
            let mark = if snap.session_id.as_deref() == Some(s.id.as_str()) {
                "* "
            } else {
                "  "
            };
            ListItem::new(format!("{mark}{}", s.label))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(" Sessions (Enter: switch, c: new, Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(
            Style::default()
                .fg(theme.on_accent)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, picker_state);
}

fn render_host_switcher(
    f: &mut ratatui::Frame<'_>,
    switcher: &mut HostSwitcherState,
    current_endpoint: &str,
    area: Rect,
) {
    if let Some(edit) = &switcher.edit {
        let width = area.width.min(68).max(34);
        let height = 9.min(area.height);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let marker = |idx: usize| -> &'static str {
            if edit.field == idx {
                if edit.editing_text { "> " } else { "* " }
            } else {
                "  "
            }
        };
        let shell_disp = if edit.shell.is_empty() {
            "(default)"
        } else {
            edit.shell.as_str()
        };
        let lines = vec![
            Line::from(format!("{}Label:          {}", marker(0), edit.label)),
            Line::from(format!("{}Endpoint:       {}", marker(1), edit.endpoint)),
            Line::from(format!("{}Default Shell:  {}", marker(2), shell_disp)),
            Line::from(format!(
                "{}Remote Control: {}",
                marker(3),
                if edit.remote_control { "on" } else { "off" }
            )),
            Line::from(format!(
                "{}Prompts:        {}",
                marker(4),
                if edit.prompts { "on" } else { "off" }
            )),
            Line::from(""),
            Line::from(Span::styled(
                if edit.editing_text {
                    "Type text   Enter: confirm field   Esc: stop editing"
                } else {
                    "j/k: field   Enter/Space: edit/toggle   s: save   Esc: cancel"
                },
                Style::default().fg(Color::DarkGray),
            )),
        ];
        let dialog = Paragraph::new(lines).block(
            Block::default()
                .title(" Edit Host ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    if let Some(input) = &switcher.custom_input {
        let width = area.width.min(68).max(32);
        let height = 5.min(area.height);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(format!("> {input}_")),
            Line::from(Span::styled(
                "Enter: connect (https://, ssh://, unix://, npipe://)   Esc: back",
                Style::default().fg(Color::DarkGray),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            Block::default()
                .title(" Connect to Endpoint ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let width = area.width.min(72).max(32);
    let height = area.height.min((switcher.hosts.len() as u16 + 4).max(6));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let active_canon = canonical_endpoint(current_endpoint);
    let items: Vec<ListItem> = switcher
        .hosts
        .iter()
        .map(|h| {
            let mark = if canonical_endpoint(&h.endpoint) == active_canon {
                "* "
            } else {
                "  "
            };
            ListItem::new(format!("{mark}{:<16} [{}]  {}", h.label, h.source, h.endpoint))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(" Hosts (Enter: switch, a: add, e: edit, d: del, p: sync, Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, &mut switcher.list);
}

fn render_tab_menu(
    f: &mut ratatui::Frame<'_>,
    menu: &mut TabMenuState,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(buf) = &menu.renaming {
        let width = area.width.min(48).max(26);
        let height = 5.min(area.height);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        menu.popup = popup;
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("> {buf}_"),
                Style::default().fg(theme.ink),
            )),
            Line::from(Span::styled(
                "Enter: save   Esc: cancel",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            Block::default()
                .title(format!(" Rename \"{}\" ", menu.label))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let items = vec![
        ListItem::new("  Switch to Tab"),
        ListItem::new("  Rename Tab"),
        ListItem::new("  New Tab"),
        ListItem::new("  Close Tab"),
    ];
    let width = 24u16.min(area.width);
    let height = (items.len() as u16 + 2).min(area.height);
    let x = menu.anchor_x.min(area.right().saturating_sub(width));
    let y = menu
        .anchor_y
        .saturating_sub(height)
        .max(area.y)
        .min(area.bottom().saturating_sub(height));
    let popup = Rect::new(x, y, width, height);
    menu.popup = popup;
    f.render_widget(Clear, popup);

    let list = List::new(items)
        .block(
            Block::default()
                .title(format!(" {} ", menu.label))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(
            Style::default()
                .fg(theme.on_accent)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, &mut menu.list);
}

fn qr_half_block_lines(symbol: &rex_rune::qr::Symbol) -> Vec<String> {
    let n = symbol.size();
    let mut lines = Vec::new();
    let mut y = 0usize;
    while y < n {
        let mut row = String::with_capacity(n);
        for x in 0..n {
            let top = symbol.dark(x, y);
            let bot = y + 1 < n && symbol.dark(x, y + 1);
            let ch = match (top, bot) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            row.push(ch);
        }
        lines.push(row);
        y += 2;
    }
    lines
}

#[derive(Clone, Copy)]
enum ServerAction {
    InfoOnly,
    ReloadConfig,
    ToggleTailscale,
    ToggleTailnetMembers,
    ToggleOutbound,
    TailscaleLogin,
    OpenPairing,
    ClosePairing,
    StopServer,
}

fn server_panel_items(snap: &Snapshot) -> Vec<(String, ServerAction)> {
    let mut items = Vec::new();
    let build = snap.server.server_info.build.reported();
    let proc_info = snap.server.server_info.process.reported();

    let version_str = build
        .and_then(|b| b.rex_version.as_deref())
        .unwrap_or("unknown");
    let platform_str = build
        .and_then(|b| b.platform.as_deref())
        .unwrap_or("-");
    items.push((
        format!("Version: {version_str} ({platform_str})"),
        ServerAction::InfoOnly,
    ));

    let pid_str = proc_info
        .and_then(|p| p.pid)
        .map_or_else(|| "-".into(), |p| p.to_string());
    let listeners = proc_info.map_or(0, |p| p.listeners.len());
    items.push((
        format!("PID: {pid_str}   Listeners: {listeners}   Epoch: {}", snap.server.epoch),
        ServerAction::InfoOnly,
    ));

    items.push(("Reload Server Config".into(), ServerAction::ReloadConfig));

    if let Some(ts) = proc_info.and_then(|p| p.tailscale.as_ref()) {
        let busy = if snap.server.tailscale_in_flight {
            " (busy...)"
        } else {
            ""
        };
        items.push((
            format!("Tailscale: {}{busy}  [toggle on/off]", ts.state),
            ServerAction::ToggleTailscale,
        ));
        if let Some(dns) = ts.dns_name.as_deref() {
            items.push((format!("  DNS: {dns}"), ServerAction::InfoOnly));
        }
        items.push((
            format!(
                "  Tailnet Members: {}",
                if ts.allow_tailnet_members { "allowed" } else { "owner-only" }
            ),
            ServerAction::ToggleTailnetMembers,
        ));
        if let Some(outbound) = ts.outbound {
            items.push((
                format!("  Outbound Proxy: {}", if outbound { "on" } else { "off" }),
                ServerAction::ToggleOutbound,
            ));
        }
        if ts.state == "needs_login" || ts.auth_url.is_some() {
            let suffix = ts.auth_url.as_deref().unwrap_or("request login link");
            items.push((
                format!("  Tailscale Login: {suffix}"),
                ServerAction::TailscaleLogin,
            ));
        }
    } else {
        items.push(("Tailscale: unavailable on this connection".into(), ServerAction::InfoOnly));
    }

    if proc_info.and_then(|p| p.pairing.as_ref()).is_some() {
        if snap.server.pairing_active {
            items.push(("Pairing Active (show QR)".into(), ServerAction::OpenPairing));
            items.push(("Close Pairing".into(), ServerAction::ClosePairing));
        } else {
            items.push((
                if snap.server.pairing_in_flight {
                    "Open Device Pairing (opening...)".into()
                } else {
                    "Open Device Pairing (QR)".into()
                },
                ServerAction::OpenPairing,
            ));
        }
    }

    if let Some(res) = &snap.server.tailscale_result {
        items.push((format!("  Tailscale Note: {res}"), ServerAction::InfoOnly));
    }
    if let Some(res) = &snap.server.pairing_result {
        items.push((format!("  Pairing Note: {res}"), ServerAction::InfoOnly));
    }

    items.push(("Stop Rex Server".into(), ServerAction::StopServer));
    items
}

fn render_server_panel(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    panel: &mut ServerPanelState,
    host_label: &str,
    area: Rect,
) {
    if panel.show_qr && !snap.server.pairing_qr_lines.is_empty() {
        let qr_w = snap.server.pairing_qr_lines.first().map_or(20, |l| l.chars().count()) as u16;
        let width = area.width.min(qr_w + 6).max(32);
        let height = area.height.min(snap.server.pairing_qr_lines.len() as u16 + 6).max(10);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let lines: Vec<Line> = snap
            .server
            .pairing_qr_lines
            .iter()
            .map(|l| Line::from(format!("  {l}")))
            .collect();
        let dialog = Paragraph::new(lines).block(
            Block::default()
                .title(" Device Pairing QR (Esc: back) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    if panel.confirm_stop {
        let width = area.width.min(48).max(30);
        let height = 5.min(area.height);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("Stop Rex server on {host_label}?"),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "y / Enter: stop server   n / Esc: cancel",
                Style::default().fg(Color::DarkGray),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            Block::default()
                .title(" Confirm Stop Server ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Red)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let rows = server_panel_items(snap);
    let width = area.width.min(76).max(40);
    let height = area.height.min((rows.len() as u16 + 4).max(10));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = rows
        .into_iter()
        .map(|(text, _)| ListItem::new(format!("  {text}")))
        .collect();

    let title = format!(" Server: {host_label} (Enter: action, q/Esc: close) ");
    let list = List::new(items)
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, &mut panel.list);
}

fn execute_tab_menu_action(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    menu: TabMenuState,
    idx: usize,
) {
    match idx {
        0 => {
            let _ = host.commands.send(HostCommand::Request {
                method: "session.focus_window".into(),
                payload: json!({"session_id": menu.session, "window_id": menu.window}),
            });
        }
        1 => {
            let label = menu.label.clone();
            state.tab_menu = Some(TabMenuState {
                renaming: Some(label),
                ..menu
            });
        }
        2 => {
            new_tab(host, snap);
        }
        3 => {
            state.confirm_close = Some(CloseConfirm::Tab {
                session: menu.session,
                window: menu.window,
                label: menu.label,
            });
        }
        _ => {}
    }
}

fn open_theme_picker(state: &TuiState, kind: ThemePickerKind) -> ThemePickerState {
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

fn filtered_theme_entries(picker: &ThemePickerState) -> Vec<&ThemePickerEntry> {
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

fn apply_theme_picker_entry(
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

fn revert_theme_picker(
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

fn step_theme_setting(
    state: &mut TuiState,
    host: &HostConnection,
    row_idx: usize,
    delta: isize,
) {
    match row_idx {
        11 => {
            state.settings.chrome_theme = cycle_chrome_theme(&state.settings.chrome_theme, delta);
            state.theme = TuiTheme::from_chrome(&state.settings.chrome_theme);
            if state.settings.terminal_theme == TerminalThemeChoice::FollowChrome {
                let _ = host
                    .commands
                    .send(HostCommand::Theme(resolve_set_theme(&state.settings)));
            }
            state.save_settings();
        }
        12 => {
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

fn settings_rows(state: &TuiState) -> Vec<(&'static str, String, &'static str)> {
    let cursor_style = match state.settings.terminal.cursor_style {
        RexCursorStyle::Block => "block",
        RexCursorStyle::Bar => "bar",
        RexCursorStyle::Underline => "underline",
    };
    vec![
        ("Prefix Key", state.prefix.label.clone(), "tui.json"),
        (
            "Mouse Capture",
            if state.tui_config.mouse_capture { "on" } else { "off" }.into(),
            "tui.json",
        ),
        (
            "Scroll Step",
            format!("{} lines", state.tui_config.scroll_step),
            "tui.json",
        ),
        (
            "Status Bar",
            if state.tui_config.show_status_bar {
                "visible"
            } else {
                "auto-hide"
            }
            .into(),
            "tui.json",
        ),
        (
            "Sidebar",
            if state.settings.sidebar_open {
                "open"
            } else {
                "closed"
            }
            .into(),
            "workspace.json",
        ),
        (
            "Sync Shared Hosts",
            if state.settings.sync_shared_hosts { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Local Rex Config",
            if state.settings.local_rex_config { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Generated Titles",
            if state.settings.generated_titles { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Agent Session Naming",
            if state.settings.agent_session_naming {
                "on"
            } else {
                "off"
            }
            .into(),
            "workspace.json",
        ),
        (
            "Force Cursor Style",
            if state.settings.terminal.cursor_force {
                "on"
            } else {
                "off"
            }
            .into(),
            "workspace.json",
        ),
        ("Cursor Style", cursor_style.into(), "workspace.json"),
        (
            "Chrome Theme",
            state.settings.chrome_theme.name().to_string(),
            "workspace.json",
        ),
        (
            "Terminal Theme",
            terminal_theme_label(&state.settings.terminal_theme),
            "workspace.json",
        ),
    ]
}

fn render_settings_modal(
    f: &mut ratatui::Frame<'_>,
    rows: &[(&'static str, String, &'static str)],
    modal: &mut SettingsModalState,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(picker) = &mut modal.theme_picker {
        let filtered = filtered_theme_entries(picker);
        let width = area.width.min(68).max(36);
        let height = area.height.min(22).max(10);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);

        let kind_label = match picker.kind {
            ThemePickerKind::Chrome => "Chrome Theme",
            ThemePickerKind::Terminal => "Terminal Theme",
        };
        let title = if picker.filter.is_empty() {
            format!(" {kind_label} (↑/↓: preview, type: filter, Enter: save, Esc: cancel) ")
        } else {
            format!(" {kind_label} [filter: {}_] ", picker.filter)
        };
        let items: Vec<ListItem> = if filtered.is_empty() {
            vec![ListItem::new("  (no matching themes)").style(Style::default().fg(theme.muted))]
        } else {
            filtered
                .iter()
                .map(|entry| {
                    let is_saved = match picker.kind {
                        ThemePickerKind::Chrome => {
                            entry.chrome.as_ref() == Some(&picker.original_chrome)
                        }
                        ThemePickerKind::Terminal => {
                            entry.terminal.as_ref() == Some(&picker.original_terminal)
                        }
                    };
                    let suffix = if is_saved { " ✓" } else { "" };
                    ListItem::new(format!("  {}{}", entry.label, suffix))
                })
                .collect()
        };

        let list = List::new(items)
            .block(
                Block::default()
                    .title(title)
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(theme.accent))
                    .style(Style::default().bg(theme.popover).fg(theme.ink)),
            )
            .highlight_style(
                Style::default()
                    .fg(theme.on_accent)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD),
            );
        f.render_stateful_widget(list, popup, &mut picker.list);
        return;
    }

    if let Some(buf) = &modal.editing_prefix {
        let width = area.width.min(54).max(28);
        let height = 5.min(area.height);
        let popup = Rect::new(
            area.x + (area.width.saturating_sub(width)) / 2,
            area.y + (area.height.saturating_sub(height)) / 2,
            width,
            height,
        );
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("> {buf}_"),
                Style::default().fg(theme.ink),
            )),
            Line::from(Span::styled(
                "e.g. ctrl+b, ctrl+a, alt+a, f2   Enter: save   Esc: cancel",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            Block::default()
                .title(" Set Prefix Key ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let width = area.width.min(72).max(36);
    let height = area.height.min((rows.len() as u16 + 4).max(8));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|(name, value, src)| {
            ListItem::new(format!("  {:<22} {:<18} [{}]", name, value, src))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .title(" Settings (Enter/←/→: change, Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(theme.accent))
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(
            Style::default()
                .fg(theme.on_accent)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, &mut modal.list);
}

fn render_help_modal(
    f: &mut ratatui::Frame<'_>,
    prefix_label: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    let lines = vec![
        Line::from(Span::styled(
            format!("Prefix key: {prefix_label}  (press twice to send to pane)"),
            Style::default().fg(theme.warning).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  % / \"          Split pane horizontally / vertically"),
        Line::from("  h j k l / ←↓↑→ Focus neighbour pane"),
        Line::from("  o              Cycle panes"),
        Line::from("  z              Toggle pane zoom"),
        Line::from("  x / &          Close pane / tab (with confirmation)"),
        Line::from("  t              New tab"),
        Line::from("  n / p / 1..9   Next / prev / jump to tab"),
        Line::from("  [              Enter Vim Copy Mode (v/V/C-v, y, /, n/N)"),
        Line::from("  /              Search scrollback"),
        Line::from("  PgUp / PgDn    Scroll up / down"),
        Line::from("  s / c          Session picker / new session"),
        Line::from("  H              Host switcher (saved + shared + custom)"),
        Line::from("  I              Server info, Tailscale, & Device Pairing"),
        Line::from("  b / e          Toggle sidebar / focus sidebar"),
        Line::from("  ,              Settings (tui.json + workspace.json)"),
        Line::from("  ? / q          This help / detach & quit"),
    ];
    let width = area.width.min(68).max(36);
    let height = area.height.min((lines.len() as u16 + 2).max(10));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);
    let modal = Paragraph::new(lines).block(
        Block::default()
            .title(" Keybindings Help (Esc / q / ? to close) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.accent))
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
    );
    f.render_widget(modal, popup);
}

fn build_sidebar_rows(snap: &Snapshot, state: &TuiState) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let hosts = state.merged_hosts(&snap.shared_hosts);
    let active_canon = canonical_endpoint(&state.current_endpoint);

    for host in hosts {
        let host_canon = canonical_endpoint(&host.endpoint);
        let is_active_host = host_canon == active_canon;
        let host_expanded = is_active_host && !state.collapsed_hosts.contains(&host_canon);
        let host_prefix = if host_expanded { "▾" } else { "▸" };
        rows.push(SidebarRow {
            label: format!("{host_prefix} {}", host.label),
            indicator: TabIndicator::None,
            active: is_active_host && snap.session_id.is_none(),
            action: SidebarAction::SwitchHost(host),
        });

        if host_expanded {
            for sess in &snap.sessions {
                let is_active_sess = snap.session_id.as_deref() == Some(sess.id.as_str());
                let sess_expanded =
                    is_active_sess && !state.collapsed_sessions.contains(&sess.id);
                let sess_prefix = if sess_expanded { "▾" } else { "▸" };
                rows.push(SidebarRow {
                    label: format!("  {sess_prefix} {}", sess.label),
                    indicator: TabIndicator::None,
                    active: is_active_sess && snap.tabs.is_empty(),
                    action: SidebarAction::SelectSession(sess.id.clone()),
                });

                if sess_expanded {
                    for (idx, tab) in snap.tabs.iter().enumerate() {
                        rows.push(SidebarRow {
                            label: format!("    {}:{}", idx + 1, tab.label),
                            indicator: tab.indicator,
                            active: tab.active,
                            action: SidebarAction::SelectTab {
                                session: sess.id.clone(),
                                window: tab.id.clone(),
                            },
                        });
                    }
                }
            }
        }
    }
    rows
}

fn render_sidebar(f: &mut ratatui::Frame<'_>, state: &mut TuiState, area: Rect) {
    let theme = state.theme;
    let border_style = if state.sidebar_focused {
        Style::default().fg(theme.accent)
    } else {
        Style::default().fg(theme.border_subtle)
    };
    let items: Vec<ListItem> = state
        .last_sidebar_rows
        .iter()
        .map(|row| {
            let suffix = match row.indicator {
                TabIndicator::None => String::new(),
                TabIndicator::Done => " ✓".into(),
                TabIndicator::Working => " *".into(),
                TabIndicator::Error => " !".into(),
                TabIndicator::Blocked => " ?".into(),
                TabIndicator::Progress(p) => format!(" {p}%"),
                TabIndicator::Indeterminate => " …".into(),
            };
            let style = if row.active {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.ink)
            };
            ListItem::new(format!("{}{}", row.label, suffix)).style(style)
        })
        .collect();

    let title = if state.sidebar_focused {
        " Explorer (Enter/Esc) "
    } else {
        " Explorer "
    };
    let highlight = if state.sidebar_focused {
        Style::default()
            .fg(theme.on_accent)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let list = List::new(items)
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(border_style)
                .style(Style::default().bg(theme.sidebar).fg(theme.ink)),
        )
        .highlight_style(highlight);
    f.render_stateful_widget(list, area, &mut state.sidebar_list);
}

fn set_sidebar_collapsed(
    snap: &Snapshot,
    state: &mut TuiState,
    idx: usize,
    collapse: Option<bool>,
) -> bool {
    let Some(row) = state.last_sidebar_rows.get(idx).cloned() else {
        return false;
    };
    match row.action {
        SidebarAction::SwitchHost(entry) => {
            let canon = canonical_endpoint(&entry.endpoint);
            if canon != canonical_endpoint(&state.current_endpoint) {
                return false;
            }
            let currently_collapsed = state.collapsed_hosts.contains(&canon);
            let target = collapse.unwrap_or(!currently_collapsed);
            if target {
                state.collapsed_hosts.insert(canon);
            } else {
                state.collapsed_hosts.remove(&canon);
            }
            true
        }
        SidebarAction::SelectSession(session_id) => {
            if snap.session_id.as_deref() != Some(session_id.as_str()) {
                return false;
            }
            let currently_collapsed = state.collapsed_sessions.contains(&session_id);
            let target = collapse.unwrap_or(!currently_collapsed);
            if target {
                state.collapsed_sessions.insert(session_id);
            } else {
                state.collapsed_sessions.remove(&session_id);
            }
            true
        }
        SidebarAction::SelectTab { .. } => false,
    }
}

fn activate_sidebar_row(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    idx: usize,
) {
    let Some(row) = state.last_sidebar_rows.get(idx).cloned() else {
        return;
    };
    match row.action {
        SidebarAction::SwitchHost(entry) => {
            let canon = canonical_endpoint(&entry.endpoint);
            if canon != canonical_endpoint(&state.current_endpoint) {
                state.collapsed_hosts.remove(&canon);
                state.pending_switch = Some(entry);
            } else {
                set_sidebar_collapsed(snap, state, idx, None);
            }
        }
        SidebarAction::SelectSession(session_id) => {
            if snap.session_id.as_deref() == Some(session_id.as_str()) {
                set_sidebar_collapsed(snap, state, idx, None);
            } else {
                state.collapsed_sessions.remove(&session_id);
                let _ = host.commands.send(HostCommand::Select(session_id.clone()));
                state
                    .settings
                    .sessions
                    .insert(canonical_endpoint(&state.current_endpoint), session_id);
                state.save_settings();
            }
        }
        SidebarAction::SelectTab { session, window } => {
            let _ = host.commands.send(HostCommand::Request {
                method: "session.focus_window".into(),
                payload: json!({"session_id": session, "window_id": window}),
            });
        }
    }
}

fn render_close_confirm(
    f: &mut ratatui::Frame<'_>,
    confirm: &CloseConfirm,
    theme: &TuiTheme,
    area: Rect,
) {
    let prompt = match confirm {
        CloseConfirm::Pane { block, .. } => format!("Close pane {block}?"),
        CloseConfirm::Tab { label, .. } => format!("Close tab \"{label}\"?"),
    };
    let width = area.width.min((prompt.len() as u16 + 10).max(38)).max(24);
    let height = 5.min(area.height);
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let text = vec![
        Line::from(Span::styled(
            prompt,
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "y / Enter: confirm   n / Esc: cancel",
            Style::default().fg(theme.muted),
        )),
    ];
    let dialog = Paragraph::new(text).block(
        Block::default()
            .title(" Confirm Close ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.danger))
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
    );
    f.render_widget(dialog, popup);
}

fn handle_key(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, key: KeyEvent) {
    if let Some(confirm) = state.confirm_close.take() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                send_close(host, confirm);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {}
            _ => {
                state.confirm_close = Some(confirm);
            }
        }
        return;
    }

    if let Some(mut menu) = state.tab_menu.take() {
        if let Some(buf) = &mut menu.renaming {
            match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let trimmed = buf.trim().to_string();
                    if !trimmed.is_empty() {
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.set_window_label".into(),
                            payload: json!({
                                "session_id": menu.session,
                                "window_id": menu.window,
                                "label": trimmed,
                            }),
                        });
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                    state.tab_menu = Some(menu);
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.push(c);
                    state.tab_menu = Some(menu);
                }
                _ => {
                    state.tab_menu = Some(menu);
                }
            }
            return;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Up | KeyCode::Char('k') => {
                let next = menu.list.selected().map_or(0, |i| i.saturating_sub(1));
                menu.list.select(Some(next));
                state.tab_menu = Some(menu);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let next = menu.list.selected().map_or(0, |i| (i + 1).min(3));
                menu.list.select(Some(next));
                state.tab_menu = Some(menu);
            }
            KeyCode::Enter => {
                let idx = menu.list.selected().unwrap_or(0);
                execute_tab_menu_action(host, snap, state, menu, idx);
            }
            _ => {
                state.tab_menu = Some(menu);
            }
        }
        return;
    }

    if state.help_open {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter => {
                state.help_open = false;
            }
            _ => {}
        }
        return;
    }

    if let Some(modal) = &mut state.settings_modal {
        if let Some(picker) = &mut modal.theme_picker {
            let filtered_len = filtered_theme_entries(picker).len();
            match key.code {
                KeyCode::Esc => {
                    if let Some(taken) = modal.theme_picker.take() {
                        revert_theme_picker(state, host, taken);
                    }
                }
                KeyCode::Enter => {
                    modal.theme_picker = None;
                    state.save_settings();
                }
                KeyCode::Up => {
                    if filtered_len > 0 {
                        let next = picker.list.selected().map_or(0, |i| i.saturating_sub(1));
                        picker.list.select(Some(next));
                        let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::Down => {
                    if filtered_len > 0 {
                        let next = picker
                            .list
                            .selected()
                            .map_or(0, |i| (i + 1).min(filtered_len - 1));
                        picker.list.select(Some(next));
                        let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::PageUp => {
                    if filtered_len > 0 {
                        let next = picker.list.selected().map_or(0, |i| i.saturating_sub(8));
                        picker.list.select(Some(next));
                        let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::PageDown => {
                    if filtered_len > 0 {
                        let next = picker
                            .list
                            .selected()
                            .map_or(0, |i| (i + 8).min(filtered_len - 1));
                        picker.list.select(Some(next));
                        let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::Home => {
                    if filtered_len > 0 {
                        picker.list.select(Some(0));
                        let entry = filtered_theme_entries(picker).first().cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::End => {
                    if filtered_len > 0 {
                        let next = filtered_len - 1;
                        picker.list.select(Some(next));
                        let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                        let kind = picker.kind;
                        if let Some(entry) = entry {
                            apply_theme_picker_entry(state, host, kind, &entry);
                        }
                    }
                }
                KeyCode::Backspace => {
                    picker.filter.pop();
                    let first = filtered_theme_entries(picker).first().cloned().cloned();
                    if let Some(entry) = first {
                        picker.list.select(Some(0));
                        let kind = picker.kind;
                        apply_theme_picker_entry(state, host, kind, &entry);
                    } else {
                        picker.list.select(None);
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    picker.filter.push(c);
                    let first = filtered_theme_entries(picker).first().cloned().cloned();
                    if let Some(entry) = first {
                        picker.list.select(Some(0));
                        let kind = picker.kind;
                        apply_theme_picker_entry(state, host, kind, &entry);
                    } else {
                        picker.list.select(None);
                    }
                }
                _ => {}
            }
            return;
        }

        if let Some(buf) = &mut modal.editing_prefix {
            match key.code {
                KeyCode::Esc => {
                    modal.editing_prefix = None;
                }
                KeyCode::Enter => {
                    let spec = buf.trim().to_string();
                    match parse_prefix_spec(&spec) {
                        Ok(parsed) => {
                            state.prefix = parsed;
                            state.tui_config.prefix = Some(spec);
                            let _ = state.tui_config.save();
                            state.copy_notice = Some(format!("Prefix set to {}", state.prefix.label));
                            modal.editing_prefix = None;
                        }
                        Err(err) => {
                            state.copy_notice = Some(format!("Invalid prefix: {err}"));
                        }
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.push(c);
                }
                _ => {}
            }
            return;
        }

        let row_count = 13usize;
        let selected = modal.list.selected().unwrap_or(0);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                state.settings_modal = None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let next = modal.list.selected().map_or(0, |i| i.saturating_sub(1));
                modal.list.select(Some(next));
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let next = modal
                    .list
                    .selected()
                    .map_or(0, |i| (i + 1).min(row_count - 1));
                modal.list.select(Some(next));
            }
            KeyCode::Left | KeyCode::Char('h') => {
                step_theme_setting(state, host, selected, -1);
            }
            KeyCode::Right | KeyCode::Char('l') => {
                step_theme_setting(state, host, selected, 1);
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                match selected {
                    0 => {
                        let cur = state
                            .tui_config
                            .prefix
                            .clone()
                            .unwrap_or_else(|| "ctrl+b".into());
                        modal.editing_prefix = Some(cur);
                    }
                    1 => {
                        state.tui_config.mouse_capture = !state.tui_config.mouse_capture;
                        let mut stdout = io::stdout();
                        if state.tui_config.mouse_capture {
                            let _ = execute!(stdout, EnableMouseCapture);
                        } else {
                            let _ = execute!(stdout, DisableMouseCapture);
                        }
                        state.save_tui_config();
                    }
                    2 => {
                        state.tui_config.scroll_step = match state.tui_config.scroll_step {
                            6 => 12,
                            12 => 24,
                            24 => 48,
                            _ => 6,
                        };
                        state.save_tui_config();
                    }
                    3 => {
                        state.tui_config.show_status_bar = !state.tui_config.show_status_bar;
                        state.save_tui_config();
                    }
                    4 => {
                        state.settings.sidebar_open = !state.settings.sidebar_open;
                        if !state.settings.sidebar_open {
                            state.sidebar_focused = false;
                        }
                        state.save_settings();
                    }
                    5 => {
                        state.settings.sync_shared_hosts = !state.settings.sync_shared_hosts;
                        if state.settings.sync_shared_hosts {
                            let _ = host.commands.send(HostCommand::WatchSharedHosts);
                        }
                        state.save_settings();
                    }
                    6 => {
                        state.settings.local_rex_config = !state.settings.local_rex_config;
                        state.save_settings();
                    }
                    7 => {
                        state.settings.generated_titles = !state.settings.generated_titles;
                        state.save_settings();
                    }
                    8 => {
                        state.settings.agent_session_naming = !state.settings.agent_session_naming;
                        state.save_settings();
                    }
                    9 => {
                        state.settings.terminal.cursor_force = !state.settings.terminal.cursor_force;
                        state.last_cursor_style = None;
                        state.save_settings();
                    }
                    10 => {
                        state.settings.terminal.cursor_style =
                            match state.settings.terminal.cursor_style {
                                RexCursorStyle::Block => RexCursorStyle::Bar,
                                RexCursorStyle::Bar => RexCursorStyle::Underline,
                                RexCursorStyle::Underline => RexCursorStyle::Block,
                            };
                        state.last_cursor_style = None;
                        state.save_settings();
                    }
                    11 => {
                        let picker = open_theme_picker(state, ThemePickerKind::Chrome);
                        if let Some(modal) = &mut state.settings_modal {
                            modal.theme_picker = Some(picker);
                        }
                    }
                    12 => {
                        let picker = open_theme_picker(state, ThemePickerKind::Terminal);
                        if let Some(modal) = &mut state.settings_modal {
                            modal.theme_picker = Some(picker);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        return;
    }

    if let Some(mut panel) = state.server_panel.take() {
        if panel.show_qr {
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter) {
                panel.show_qr = false;
            }
            state.server_panel = Some(panel);
            return;
        }
        if panel.confirm_stop {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    let _ = host.commands.send(HostCommand::StopServer {
                        epoch: snap.server.epoch,
                    });
                    state.copy_notice = Some("Sent StopServer".into());
                    return;
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                    panel.confirm_stop = false;
                    state.server_panel = Some(panel);
                }
                _ => {
                    state.server_panel = Some(panel);
                }
            }
            return;
        }

        let rows = server_panel_items(snap);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Up | KeyCode::Char('k') => {
                if !rows.is_empty() {
                    let next = panel.list.selected().map_or(0, |i| i.saturating_sub(1));
                    panel.list.select(Some(next));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if !rows.is_empty() {
                    let next = panel.list.selected().map_or(0, |i| (i + 1).min(rows.len() - 1));
                    panel.list.select(Some(next));
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(idx) = panel.list.selected()
                    && let Some(action) = rows.get(idx).map(|(_, a)| *a)
                {
                    let epoch = snap.server.epoch;
                    let ts = snap
                        .server
                        .server_info
                        .process
                        .reported()
                        .and_then(|p| p.tailscale.as_ref());
                    match action {
                        ServerAction::InfoOnly => {}
                        ServerAction::ReloadConfig => {
                            let _ = host.commands.send(HostCommand::ReloadConfig { epoch });
                            state.copy_notice = Some("Reloading server config...".into());
                        }
                        ServerAction::ToggleTailscale => {
                            if let Some(ts) = ts {
                                let act = if ts.state == "disabled" || ts.state == "off" {
                                    TailscaleAction::Enable {
                                        allow_tailnet_members: ts.allow_tailnet_members,
                                    }
                                } else {
                                    TailscaleAction::Disable
                                };
                                let _ = host.commands.send(HostCommand::Tailscale {
                                    epoch,
                                    action: act,
                                });
                            }
                        }
                        ServerAction::ToggleTailnetMembers => {
                            if let Some(ts) = ts {
                                let _ = host.commands.send(HostCommand::Tailscale {
                                    epoch,
                                    action: TailscaleAction::SetMemberAccess {
                                        allow_tailnet_members: !ts.allow_tailnet_members,
                                    },
                                });
                            }
                        }
                        ServerAction::ToggleOutbound => {
                            if let Some(ts) = ts
                                && let Some(outbound) = ts.outbound
                            {
                                let _ = host.commands.send(HostCommand::Tailscale {
                                    epoch,
                                    action: TailscaleAction::SetOutbound {
                                        outbound: !outbound,
                                    },
                                });
                            }
                        }
                        ServerAction::TailscaleLogin => {
                            let _ = host.commands.send(HostCommand::Tailscale {
                                epoch,
                                action: TailscaleAction::Login,
                            });
                        }
                        ServerAction::OpenPairing => {
                            if snap.server.pairing_active
                                && !snap.server.pairing_qr_lines.is_empty()
                            {
                                panel.show_qr = true;
                            } else {
                                let _ = host.commands.send(HostCommand::OpenPairing { epoch });
                                panel.show_qr = true;
                            }
                        }
                        ServerAction::ClosePairing => {
                            let _ = host.commands.send(HostCommand::ClosePairing { epoch });
                        }
                        ServerAction::StopServer => {
                            panel.confirm_stop = true;
                        }
                    }
                }
            }
            _ => {}
        }
        state.server_panel = Some(panel);
        return;
    }

    if let Some(mut switcher) = state.host_switcher.take() {
        if let Some(edit) = &mut switcher.edit {
            if edit.editing_text {
                match key.code {
                    KeyCode::Esc | KeyCode::Enter => {
                        edit.editing_text = false;
                    }
                    KeyCode::Backspace => {
                        match edit.field {
                            0 => { edit.label.pop(); }
                            1 => { edit.endpoint.pop(); }
                            2 => { edit.shell.pop(); }
                            _ => {}
                        }
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        match edit.field {
                            0 => edit.label.push(c),
                            1 => edit.endpoint.push(c),
                            2 => edit.shell.push(c),
                            _ => {}
                        }
                    }
                    _ => {}
                }
                state.host_switcher = Some(switcher);
                return;
            }

            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    switcher.edit = None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    edit.field = edit.field.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    edit.field = (edit.field + 1).min(4);
                }
                KeyCode::Enter | KeyCode::Char(' ') => match edit.field {
                    0..=2 => edit.editing_text = true,
                    3 => edit.remote_control = !edit.remote_control,
                    4 => edit.prompts = !edit.prompts,
                    _ => {}
                },
                KeyCode::Char('s') => {
                    let new_label = edit.label.trim().to_string();
                    let new_ep = edit.endpoint.trim().to_string();
                    let new_shell = (!edit.shell.trim().is_empty()).then(|| edit.shell.trim().to_string());
                    if !new_label.is_empty() && !new_ep.is_empty() {
                        let orig_canon = canonical_endpoint(&edit.original_endpoint);
                        if let Some(saved) = state
                            .settings
                            .hosts
                            .iter_mut()
                            .find(|h| canonical_endpoint(&h.endpoint) == orig_canon)
                        {
                            saved.label = new_label.clone();
                            saved.endpoint = new_ep.clone();
                            saved.shell = new_shell;
                            saved.remote_control = edit.remote_control;
                            saved.prompts = edit.prompts;
                            state.save_settings();
                        } else if validate_host(&new_label, &new_ep).is_ok() {
                            state.settings.hosts.push(Host {
                                label: new_label.clone(),
                                endpoint: new_ep.clone(),
                                remote_control: edit.remote_control,
                                prompts: edit.prompts,
                                collapsed: false,
                                shell: new_shell,
                                shared: None,
                            });
                            state.save_settings();
                        }
                        if let Some(base) = state
                            .base_hosts
                            .iter_mut()
                            .find(|h| canonical_endpoint(&h.endpoint) == orig_canon)
                        {
                            base.label = new_label.clone();
                            base.endpoint = new_ep.clone();
                        }
                        if canonical_endpoint(&state.current_endpoint) == orig_canon {
                            state.current_host_label = new_label;
                        }
                        switcher.hosts = state.merged_hosts(&snap.shared_hosts);
                        switcher.edit = None;
                        state.copy_notice = Some("Saved host changes".into());
                    }
                }
                _ => {}
            }
            state.host_switcher = Some(switcher);
            return;
        }

        if let Some(input) = &mut switcher.custom_input {
            match key.code {
                KeyCode::Esc => {
                    switcher.custom_input = None;
                }
                KeyCode::Enter => {
                    let ep = input.trim().to_string();
                    if !ep.is_empty() {
                        let label = host_label_from_endpoint(&ep);
                        let mut saved_to_workspace = false;
                        if validate_host(&label, &ep).is_ok()
                            && !state
                                .settings
                                .hosts
                                .iter()
                                .any(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
                        {
                            state.settings.hosts.push(Host {
                                label: label.clone(),
                                endpoint: ep.clone(),
                                remote_control: false,
                                prompts: true,
                                collapsed: false,
                                shell: None,
                                shared: None,
                            });
                            state.save_settings();
                            saved_to_workspace = true;
                        } else if !state
                            .tui_config
                            .hosts
                            .iter()
                            .any(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
                        {
                            state.tui_config.hosts.push(TuiHostConfig {
                                label: label.clone(),
                                endpoint: ep.clone(),
                            });
                            state.save_tui_config();
                        }
                        let entry = HostEntry {
                            label,
                            endpoint: ep,
                            source: if saved_to_workspace { "saved" } else { "tui" },
                        };
                        if !state
                            .base_hosts
                            .iter()
                            .any(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&entry.endpoint))
                        {
                            state.base_hosts.push(entry.clone());
                        }
                        state.pending_switch = Some(entry);
                    }
                    return;
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    input.push(c);
                }
                _ => {}
            }
            state.host_switcher = Some(switcher);
            return;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                return;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = switcher.hosts.len();
                if len > 0 {
                    let next = switcher.list.selected().map_or(0, |i| i.saturating_sub(1));
                    switcher.list.select(Some(next));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = switcher.hosts.len();
                if len > 0 {
                    let next = switcher.list.selected().map_or(0, |i| (i + 1).min(len - 1));
                    switcher.list.select(Some(next));
                }
            }
            KeyCode::Enter => {
                if let Some(idx) = switcher.list.selected()
                    && let Some(entry) = switcher.hosts.get(idx).cloned()
                    && canonical_endpoint(&entry.endpoint)
                        != canonical_endpoint(&state.current_endpoint)
                {
                    state.pending_switch = Some(entry);
                }
                return;
            }
            KeyCode::Char('a') | KeyCode::Char('c') => {
                switcher.custom_input = Some(String::new());
            }
            KeyCode::Char('e') => {
                if let Some(idx) = switcher.list.selected()
                    && let Some(entry) = switcher.hosts.get(idx).cloned()
                {
                    let canon = canonical_endpoint(&entry.endpoint);
                    let saved = state
                        .settings
                        .hosts
                        .iter()
                        .find(|h| canonical_endpoint(&h.endpoint) == canon);
                    switcher.edit = Some(HostEditState {
                        original_endpoint: entry.endpoint.clone(),
                        field: 0,
                        label: saved.map_or(entry.label, |h| h.label.clone()),
                        endpoint: saved.map_or(entry.endpoint, |h| h.endpoint.clone()),
                        shell: saved.and_then(|h| h.shell.clone()).unwrap_or_default(),
                        remote_control: saved.is_some_and(|h| h.remote_control),
                        prompts: saved.is_none_or(|h| h.prompts),
                        editing_text: false,
                    });
                }
            }
            KeyCode::Char('p') => {
                if let Some(idx) = switcher.list.selected()
                    && let Some(entry) = switcher.hosts.get(idx).cloned()
                {
                    let id = state.next_write_id;
                    state.next_write_id += 1;
                    let _ = host.commands.send(HostCommand::PutSharedHost {
                        id,
                        epoch: snap.server.epoch,
                        host: json!({
                            "label": entry.label,
                            "endpoints": [entry.endpoint],
                        }),
                    });
                    state.copy_notice = Some(format!("Synced {} to server hosts", entry.label));
                }
            }
            KeyCode::Char('d') => {
                if let Some(idx) = switcher.list.selected()
                    && let Some(entry) = switcher.hosts.get(idx).cloned()
                {
                    let target_canon = canonical_endpoint(&entry.endpoint);
                    if entry.source == "shared" {
                        if let Some(shared) = snap.server.shared_raw.iter().find(|sh| {
                            sh.first_valid_endpoint()
                                .is_some_and(|ep| canonical_endpoint(&ep) == target_canon)
                        }) {
                            let id = state.next_write_id;
                            state.next_write_id += 1;
                            let _ = host.commands.send(HostCommand::RemoveSharedHost {
                                id,
                                epoch: snap.server.epoch,
                                host_id: shared.id.clone(),
                            });
                            state.copy_notice = Some(format!("Removing shared host {}", entry.label));
                        }
                    } else if entry.source == "saved" || entry.source == "tui" {
                        state
                            .settings
                            .hosts
                            .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                        let _ = state.settings.save_merged(&state.settings_path);
                        state
                            .tui_config
                            .hosts
                            .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                        let _ = state.tui_config.save();
                        state
                            .base_hosts
                            .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                        switcher.hosts.remove(idx);
                        if switcher.hosts.is_empty() {
                            switcher.list.select(None);
                        } else {
                            switcher.list.select(Some(idx.min(switcher.hosts.len() - 1)));
                        }
                        state.copy_notice = Some(format!("Removed host {}", entry.label));
                    }
                }
            }
            _ => {}
        }
        state.host_switcher = Some(switcher);
        return;
    }

    if let Some(picker) = &mut state.session_picker {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                state.session_picker = None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = snap.sessions.len();
                if len > 0 {
                    let next = picker.selected().map_or(0, |i| i.saturating_sub(1));
                    picker.select(Some(next));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = snap.sessions.len();
                if len > 0 {
                    let next = picker.selected().map_or(0, |i| (i + 1).min(len - 1));
                    picker.select(Some(next));
                }
            }
            KeyCode::Enter => {
                if let Some(idx) = picker.selected()
                    && let Some(session) = snap.sessions.get(idx)
                {
                    let _ = host.commands.send(HostCommand::Select(session.id.clone()));
                    state
                        .settings
                        .sessions
                        .insert(canonical_endpoint(&state.current_endpoint), session.id.clone());
                    state.save_settings();
                }
                state.session_picker = None;
            }
            KeyCode::Char('c') => {
                let _ = host.commands.send(HostCommand::CreateSession {
                    label: None,
                    shell: None,
                });
                state.session_picker = None;
            }
            _ => {}
        }
        return;
    }

    if state.search.as_ref().is_some_and(|s| s.editing) {
        handle_search_edit_key(host, state, key);
        return;
    }

    if state.copy_mode.is_some() {
        handle_copy_mode_key(host, snap, state, key);
        return;
    }

    if let Some(search) = &state.search {
        match key.code {
            KeyCode::Esc => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::Search(String::new()),
                });
                state.search = None;
                return;
            }
            KeyCode::Char('n') => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::SearchStep(true),
                });
                return;
            }
            KeyCode::Char('N') => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::SearchStep(false),
                });
                return;
            }
            KeyCode::Char('/') => {
                if let Some(s) = &mut state.search {
                    s.editing = true;
                }
                return;
            }
            _ => {}
        }
    }

    if state.sidebar_focused && !state.prefix_active {
        if key.code == state.prefix.code && key.modifiers == state.prefix.modifiers {
            state.prefix_active = true;
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Tab | KeyCode::Char('q') => {
                state.sidebar_focused = false;
            }
            KeyCode::Left | KeyCode::Char('h') => {
                if let Some(idx) = state.sidebar_list.selected() {
                    set_sidebar_collapsed(snap, state, idx, Some(true));
                }
            }
            KeyCode::Right | KeyCode::Char('l') => {
                let expanded = state
                    .sidebar_list
                    .selected()
                    .is_some_and(|idx| set_sidebar_collapsed(snap, state, idx, Some(false)));
                if !expanded {
                    state.sidebar_focused = false;
                }
            }
            KeyCode::Char(' ') => {
                if let Some(idx) = state.sidebar_list.selected() {
                    set_sidebar_collapsed(snap, state, idx, None);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = state.last_sidebar_rows.len();
                if len > 0 {
                    let next = state
                        .sidebar_list
                        .selected()
                        .map_or(0, |i| i.saturating_sub(1));
                    state.sidebar_list.select(Some(next));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = state.last_sidebar_rows.len();
                if len > 0 {
                    let next = state
                        .sidebar_list
                        .selected()
                        .map_or(0, |i| (i + 1).min(len - 1));
                    state.sidebar_list.select(Some(next));
                }
            }
            KeyCode::Enter => {
                if let Some(idx) = state.sidebar_list.selected() {
                    activate_sidebar_row(host, snap, state, idx);
                }
            }
            KeyCode::Char('b') => {
                state.settings.sidebar_open = false;
                state.sidebar_focused = false;
                state.save_settings();
            }
            KeyCode::Char('n') => new_tab(host, snap),
            KeyCode::Char('c') => {
                let _ = host.commands.send(HostCommand::CreateSession {
                    label: None,
                    shell: None,
                });
            }
            _ => {}
        }
        return;
    }

    state.copy_notice = None;

    if state.prefix_active {
        state.prefix_active = false;
        match key.code {
            KeyCode::Char('q') => {
                state.should_quit = true;
            }
            KeyCode::Char('[') => enter_copy_mode(host, snap, state),
            KeyCode::Char('/') => enter_search(host, snap, state, true),
            KeyCode::PageUp => scroll_focused(host, snap, -(state.tui_config.scroll_step as isize)),
            KeyCode::PageDown => scroll_focused(host, snap, state.tui_config.scroll_step as isize),
            KeyCode::Char(',') => {
                let mut list = ListState::default();
                list.select(Some(0));
                state.settings_modal = Some(SettingsModalState {
                    list,
                    editing_prefix: None,
                    theme_picker: None,
                });
            }
            KeyCode::Char('b') => {
                state.settings.sidebar_open = !state.settings.sidebar_open;
                if !state.settings.sidebar_open {
                    state.sidebar_focused = false;
                }
                state.save_settings();
            }
            KeyCode::Char('e') => {
                if !state.settings.sidebar_open {
                    state.settings.sidebar_open = true;
                    state.save_settings();
                }
                state.sidebar_focused = !state.sidebar_focused;
            }
            KeyCode::Char('?') => {
                state.help_open = true;
            }
            KeyCode::Char('H') => {
                let hosts = state.merged_hosts(&snap.shared_hosts);
                let active_canon = canonical_endpoint(&state.current_endpoint);
                let selected = hosts
                    .iter()
                    .position(|h| canonical_endpoint(&h.endpoint) == active_canon)
                    .or_else(|| (!hosts.is_empty()).then_some(0));
                let mut list = ListState::default();
                list.select(selected);
                state.host_switcher = Some(HostSwitcherState {
                    list,
                    hosts,
                    custom_input: None,
                    edit: None,
                });
            }
            KeyCode::Char('I') => {
                let mut list = ListState::default();
                list.select(Some(0));
                state.server_panel = Some(ServerPanelState {
                    list,
                    confirm_stop: false,
                    show_qr: false,
                });
            }
            KeyCode::Char('s') => {
                let mut list = ListState::default();
                let current_idx = snap
                    .session_id
                    .as_deref()
                    .and_then(|id| snap.sessions.iter().position(|s| s.id == id))
                    .or_else(|| (!snap.sessions.is_empty()).then_some(0));
                list.select(current_idx);
                state.session_picker = Some(list);
            }
            KeyCode::Char('c') => {
                let _ = host.commands.send(HostCommand::CreateSession {
                    label: None,
                    shell: None,
                });
            }
            KeyCode::Char('%') => split_pane(host, snap, "horizontal"),
            KeyCode::Char('"') => split_pane(host, snap, "vertical"),
            KeyCode::Char('t') => new_tab(host, snap),
            KeyCode::Char('z') => toggle_zoom(host, snap),
            KeyCode::Char('x') => {
                if let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) {
                    state.confirm_close = Some(CloseConfirm::Pane {
                        session: session.clone(),
                        block: block.clone(),
                    });
                }
            }
            KeyCode::Char('&') => {
                if let (Some(session), Some(window)) = (&snap.session_id, &snap.active_window_id) {
                    let label = snap
                        .tabs
                        .iter()
                        .find(|t| t.id == *window)
                        .map_or_else(|| "tab".into(), |t| t.label.clone());
                    state.confirm_close = Some(CloseConfirm::Tab {
                        session: session.clone(),
                        window: window.clone(),
                        label,
                    });
                }
            }
            KeyCode::Char('n') => cycle_tab(host, snap, 1),
            KeyCode::Char('p') => cycle_tab(host, snap, -1),
            KeyCode::Char(d @ '1'..='9') => {
                select_tab(host, snap, (d as u8 - b'1') as usize);
            }
            KeyCode::Char('o') => cycle_pane(host, snap),
            KeyCode::Left | KeyCode::Char('h') => focus_neighbour(host, snap, 0),
            KeyCode::Down | KeyCode::Char('j') => focus_neighbour(host, snap, 1),
            KeyCode::Up | KeyCode::Char('k') => focus_neighbour(host, snap, 2),
            KeyCode::Right | KeyCode::Char('l') => focus_neighbour(host, snap, 3),
            _ if key.code == state.prefix.code && key.modifiers == state.prefix.modifiers => {
                send_key_to_focused(host, snap, key);
            }
            _ => {}
        }
        return;
    }

    if key.code == state.prefix.code && key.modifiers == state.prefix.modifiers {
        state.prefix_active = true;
        return;
    }

    send_key_to_focused(host, snap, key);
}

fn split_pane(host: &HostConnection, snap: &Snapshot, direction: &str) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    let payload = json!({
        "session_id": session,
        "anchor_id": block,
        "direction": direction,
        "side": "after",
        "layout": layout::shell_layout(None, None),
        "focus": true,
    });
    let _ = host.commands.send(HostCommand::NewTerminal {
        method: "session.new_split".into(),
        payload,
        cwd_from: block.clone(),
    });
}

fn new_tab(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let payload = json!({
        "session_id": session,
        "window_label": rex_rune::connection::DEFAULT_TAB_LABEL,
        "layout": layout::shell_layout(None, None),
        "focus": true,
    });
    let cmd = match &snap.focused_block {
        Some(block) => HostCommand::NewTerminal {
            method: "session.new_window".into(),
            payload,
            cwd_from: block.clone(),
        },
        None => HostCommand::Request {
            method: "session.new_window".into(),
            payload,
        },
    };
    let _ = host.commands.send(cmd);
}

fn toggle_zoom(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    let _ = host.commands.send(HostCommand::Request {
        method: "session.zoom_block".into(),
        payload: json!({
            "session_id": session,
            "block_id": block,
            "zoomed": !snap.zoomed,
        }),
    });
}

fn send_close(host: &HostConnection, confirm: CloseConfirm) {
    let (kind, payload) = match confirm {
        CloseConfirm::Pane { session, block } => (
            HumanClose::Pane,
            json!({"session_id": session, "block_id": block}),
        ),
        CloseConfirm::Tab {
            session, window, ..
        } => (
            HumanClose::Tab,
            json!({"session_id": session, "window_id": window}),
        ),
    };
    let _ = host.commands.send(HostCommand::Close {
        kind,
        payload,
        epoch: None,
        undo_for_secs: None,
    });
}

fn select_tab(host: &HostConnection, snap: &Snapshot, index: usize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if let Some(tab) = snap.tabs.get(index) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_window".into(),
            payload: json!({"session_id": session, "window_id": tab.id}),
        });
    }
}

fn focus_neighbour(host: &HostConnection, snap: &Snapshot, dir_idx: usize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if let Some(target) = snap.neighbours.get(dir_idx).and_then(|n| n.as_ref()) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_block".into(),
            payload: json!({"session_id": session, "block_id": target}),
        });
    }
}

fn cycle_tab(host: &HostConnection, snap: &Snapshot, delta: isize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if snap.tabs.len() <= 1 {
        return;
    }
    let current = snap.tabs.iter().position(|t| t.active).unwrap_or(0) as isize;
    let len = snap.tabs.len() as isize;
    let next = ((current + delta).rem_euclid(len)) as usize;
    if let Some(tab) = snap.tabs.get(next) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_window".into(),
            payload: json!({"session_id": session, "window_id": tab.id}),
        });
    }
}

fn cycle_pane(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if snap.panes.len() <= 1 {
        return;
    }
    let current = snap
        .focused_block
        .as_deref()
        .and_then(|id| snap.panes.iter().position(|p| p.block_id == id))
        .unwrap_or(0);
    let next = (current + 1) % snap.panes.len();
    if let Some(pane) = snap.panes.get(next) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_block".into(),
            payload: json!({"session_id": session, "block_id": pane.block_id}),
        });
    }
}

fn open_tab_menu(state: &mut TuiState, session: String, window: String, label: String, x: u16, y: u16) {
    let mut list = ListState::default();
    list.select(Some(0));
    state.tab_menu = Some(TabMenuState {
        session,
        window,
        label,
        anchor_x: x,
        anchor_y: y,
        popup: Rect::default(),
        list,
        renaming: None,
    });
}

fn handle_mouse(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, mouse: MouseEvent) {
    if let Some(menu) = state.tab_menu.take() {
        if menu.renaming.is_some() {
            state.tab_menu = Some(menu);
            return;
        }
        let p = menu.popup;
        let inside = mouse.column >= p.x
            && mouse.column < p.right()
            && mouse.row >= p.y
            && mouse.row < p.bottom();
        if inside && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            if mouse.row > p.y && mouse.row + 1 < p.bottom() {
                let idx = (mouse.row - p.y - 1) as usize;
                execute_tab_menu_action(host, snap, state, menu, idx);
            } else {
                state.tab_menu = Some(menu);
            }
        } else if !matches!(mouse.kind, MouseEventKind::Down(_)) {
            state.tab_menu = Some(menu);
        }
        return;
    }

    if state.has_overlay() {
        return;
    }

    if let Some(hit) = state.last_tab_hits.iter().find(|h| {
        mouse.column >= h.rect.x
            && mouse.column < h.rect.right()
            && mouse.row >= h.rect.y
            && mouse.row < h.rect.bottom()
    }).cloned() {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let _ = host.commands.send(HostCommand::Request {
                    method: "session.focus_window".into(),
                    payload: json!({"session_id": hit.session, "window_id": hit.window}),
                });
            }
            MouseEventKind::Down(MouseButton::Right) => {
                open_tab_menu(
                    state,
                    hit.session,
                    hit.window,
                    hit.label,
                    mouse.column,
                    mouse.row,
                );
            }
            _ => {}
        }
        return;
    }

    if let Some(sb) = state.last_sidebar_rect
        && mouse.column >= sb.x
        && mouse.column < sb.right()
        && mouse.row >= sb.y
        && mouse.row < sb.bottom()
    {
        if matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left | MouseButton::Right)
        ) {
            state.sidebar_focused = true;
            if mouse.row > sb.y && mouse.row + 1 < sb.bottom() {
                let rel_row = (mouse.row - sb.y - 1) as usize;
                let idx = state.sidebar_list.offset() + rel_row;
                if idx < state.last_sidebar_rows.len() {
                    state.sidebar_list.select(Some(idx));
                    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right)) {
                        if let Some(row) = state.last_sidebar_rows.get(idx).cloned()
                            && let SidebarAction::SelectTab { session, window } = row.action
                        {
                            let label = row
                                .label
                                .trim()
                                .split_once(':')
                                .map_or_else(|| row.label.trim().to_string(), |(_, r)| r.to_string());
                            open_tab_menu(state, session, window, label, mouse.column, mouse.row);
                        }
                    } else {
                        activate_sidebar_row(host, snap, state, idx);
                    }
                }
            }
        }
        return;
    }
    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        state.sidebar_focused = false;
    }
    let Some(session) = &snap.session_id else {
        return;
    };
    let target = state
        .last_rects
        .iter()
        .find(|(_, r)| {
            mouse.column >= r.x
                && mouse.column < r.right()
                && mouse.row >= r.y
                && mouse.row < r.bottom()
        })
        .map(|(id, r)| (id.clone(), *r));

    let Some((block_id, rect)) = target else {
        return;
    };

    let rel_x = mouse.column.saturating_sub(rect.x);
    let rel_y = mouse.row.saturating_sub(rect.y);

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if snap.focused_block.as_deref() != Some(block_id.as_str()) {
                let _ = host.commands.send(HostCommand::Request {
                    method: "session.focus_block".into(),
                    payload: json!({"session_id": session, "block_id": block_id}),
                });
            }
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Mouse(json!({
                    "action": "press",
                    "button": "left",
                    "x": rel_x,
                    "y": rel_y,
                    "mods": mods_string(mouse.modifiers),
                })),
            });
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Mouse(json!({
                    "action": "release",
                    "button": "left",
                    "x": rel_x,
                    "y": rel_y,
                    "mods": mods_string(mouse.modifiers),
                })),
            });
        }
        MouseEventKind::ScrollUp => {
            let mouse_tracking = snap
                .panes
                .iter()
                .find(|p| p.block_id == block_id)
                .and_then(|p| p.frame.as_ref())
                .is_some_and(|f| f.mouse_tracking);
            let command = if mouse_tracking {
                Command::Wheel(json!({
                    "x": rel_x,
                    "y": rel_y,
                    "delta_x": 0,
                    "delta_y": -3,
                }))
            } else {
                Command::Scroll(-3)
            };
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command,
            });
        }
        MouseEventKind::ScrollDown => {
            let mouse_tracking = snap
                .panes
                .iter()
                .find(|p| p.block_id == block_id)
                .and_then(|p| p.frame.as_ref())
                .is_some_and(|f| f.mouse_tracking);
            let command = if mouse_tracking {
                Command::Wheel(json!({
                    "x": rel_x,
                    "y": rel_y,
                    "delta_x": 0,
                    "delta_y": 3,
                }))
            } else {
                Command::Scroll(3)
            };
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command,
            });
        }
        _ => {}
    }
}

fn send_key_to_focused(host: &HostConnection, snap: &Snapshot, key: KeyEvent) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    if let KeyCode::Char(c) = key.code
        && !c.is_ascii()
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        if key.kind != KeyEventKind::Release {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block.clone(),
                command: Command::Paste(c.to_string()),
            });
        }
        return;
    }
    let Some(payload) = crossterm_key_payload(key) else {
        return;
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: session.clone(),
        block: block.clone(),
        command: Command::Key(payload),
    });
}

fn crossterm_key_payload(key: KeyEvent) -> Option<serde_json::Value> {
    let (name, text) = match key.code {
        KeyCode::Enter => ("enter".to_owned(), "\n".to_owned()),
        KeyCode::Tab => ("tab".to_owned(), "\t".to_owned()),
        KeyCode::BackTab => ("tab".to_owned(), String::new()),
        KeyCode::Backspace => ("backspace".to_owned(), String::new()),
        KeyCode::Delete => ("delete".to_owned(), String::new()),
        KeyCode::Esc => ("escape".to_owned(), String::new()),
        KeyCode::Left => ("arrow_left".to_owned(), String::new()),
        KeyCode::Right => ("arrow_right".to_owned(), String::new()),
        KeyCode::Up => ("arrow_up".to_owned(), String::new()),
        KeyCode::Down => ("arrow_down".to_owned(), String::new()),
        KeyCode::Home => ("home".to_owned(), String::new()),
        KeyCode::End => ("end".to_owned(), String::new()),
        KeyCode::PageUp => ("page_up".to_owned(), String::new()),
        KeyCode::PageDown => ("page_down".to_owned(), String::new()),
        KeyCode::Insert => ("insert".to_owned(), String::new()),
        KeyCode::F(n) => (format!("f{n}"), String::new()),
        KeyCode::Char(c) => {
            let name = char_key_name(c)?;
            let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
            let text = if plain || key.modifiers.contains(KeyModifiers::CONTROL) {
                c.to_string()
            } else {
                String::new()
            };
            (name, text)
        }
        _ => return None,
    };

    let mut mods = key.modifiers;
    if key.code == KeyCode::BackTab {
        mods |= KeyModifiers::SHIFT;
    }

    let action = match key.kind {
        KeyEventKind::Press => "press",
        KeyEventKind::Repeat => "repeat",
        KeyEventKind::Release => "release",
    };
    let text = if key.kind == KeyEventKind::Release {
        String::new()
    } else {
        text
    };

    Some(json!({
        "key": name,
        "mods": mods_string(mods),
        "text": text,
        "action": action,
        "composing": false,
    }))
}

fn char_key_name(c: char) -> Option<String> {
    let lower = c.to_ascii_lowercase();
    Some(match lower {
        'a'..='z' => format!("key_{lower}"),
        '0' | ')' => "digit_0".into(),
        '1' | '!' => "digit_1".into(),
        '2' | '@' => "digit_2".into(),
        '3' | '#' => "digit_3".into(),
        '4' | '$' => "digit_4".into(),
        '5' | '%' => "digit_5".into(),
        '6' | '^' => "digit_6".into(),
        '7' | '&' => "digit_7".into(),
        '8' | '*' => "digit_8".into(),
        '9' | '(' => "digit_9".into(),
        '-' | '_' => "minus".into(),
        '=' | '+' => "equal".into(),
        '[' | '{' => "bracket_left".into(),
        ']' | '}' => "bracket_right".into(),
        '\\' | '|' => "backslash".into(),
        ';' | ':' => "semicolon".into(),
        '\'' | '"' => "quote".into(),
        ',' | '<' => "comma".into(),
        '.' | '>' => "period".into(),
        '/' | '?' => "slash".into(),
        '`' | '~' => "backquote".into(),
        ' ' => "space".into(),
        _ => return None,
    })
}

fn mods_string(mods: KeyModifiers) -> String {
    [
        (mods.contains(KeyModifiers::SHIFT), "shift"),
        (mods.contains(KeyModifiers::CONTROL), "ctrl"),
        (mods.contains(KeyModifiers::ALT), "alt"),
        (mods.contains(KeyModifiers::SUPER), "super"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect::<Vec<_>>()
    .join("+")
}

fn copy_to_clipboard_osc52(text: &str) {
    let encoded = BASE64.encode(text.as_bytes());
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
    let _ = stdout.flush();
}

fn sync_terminal_chrome(snap: &Snapshot, state: &mut TuiState) {
    let active_tab = snap
        .tabs
        .iter()
        .find(|t| t.active)
        .map(|t| t.label.as_str());
    let title = match active_tab {
        Some(tab) => format!("[{}] {} - {}", state.current_host_label, snap.session_label, tab),
        None => format!("[{}] {}", state.current_host_label, snap.session_label),
    };
    if title != state.last_title {
        state.last_title = title.clone();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, SetTitle(title));
    }

    let focused_cursor = if state.settings.terminal.cursor_force {
        let shape = match state.settings.terminal.cursor_style {
            RexCursorStyle::Block => CursorShape::Block,
            RexCursorStyle::Bar => CursorShape::Bar,
            RexCursorStyle::Underline => CursorShape::Underline,
        };
        Some((shape, false))
    } else {
        snap.panes
            .iter()
            .find(|p| p.focused)
            .and_then(|p| p.frame.as_ref())
            .map(|f| (f.cursor_shape, f.cursor_steady))
    };
    if focused_cursor != state.last_cursor_style {
        state.last_cursor_style = focused_cursor;
        if let Some((shape, steady)) = focused_cursor {
            let style = match (shape, steady) {
                (CursorShape::Bar, true) => SetCursorStyle::SteadyBar,
                (CursorShape::Bar, false) => SetCursorStyle::BlinkingBar,
                (CursorShape::Underline, true) => SetCursorStyle::SteadyUnderScore,
                (CursorShape::Underline, false) => SetCursorStyle::BlinkingUnderScore,
                (CursorShape::Block | CursorShape::Hollow, true) => SetCursorStyle::SteadyBlock,
                (CursorShape::Block | CursorShape::Hollow, false) => SetCursorStyle::BlinkingBlock,
            };
            let mut stdout = io::stdout();
            let _ = execute!(stdout, style);
        }
    }
}

fn tab_indicator(
    window: &rexrs::api::session::Window,
    activity: &HashMap<String, std::collections::BTreeMap<String, rex_rune::connection::activity::StatusRecord>>,
    progress: &HashMap<String, TerminalProgress>,
) -> TabIndicator {
    let (placements, _) = layout::placements(window, None);
    let mut best_prog: Option<ProgramState> = None;
    let mut best_progress: Option<TerminalProgress> = None;

    for placement in placements {
        if let Some(records) = activity.get(&placement.block) {
            for rec in records.values() {
                let rank = |s: ProgramState| match s {
                    ProgramState::Idle => 0,
                    ProgramState::Done => 1,
                    ProgramState::Working => 2,
                    ProgramState::Error => 3,
                    ProgramState::Blocked => 4,
                };
                if best_prog.map_or(true, |cur| rank(rec.state) > rank(cur)) {
                    best_prog = Some(rec.state);
                }
            }
        }
        if let Some(&prog) = progress.get(&placement.block)
            && best_progress.map_or(true, |cur| prog.rank() > cur.rank())
        {
            best_progress = Some(prog);
        }
    }

    match best_prog {
        Some(ProgramState::Blocked) => return TabIndicator::Blocked,
        Some(ProgramState::Error) => return TabIndicator::Error,
        Some(ProgramState::Working) => {
            if let Some(TerminalProgress::Set(Some(p))) = best_progress {
                return TabIndicator::Progress(p);
            }
            return TabIndicator::Working;
        }
        Some(ProgramState::Done) => return TabIndicator::Done,
        _ => {}
    }

    match best_progress {
        Some(TerminalProgress::Error(_)) => TabIndicator::Error,
        Some(TerminalProgress::Set(Some(p))) | Some(TerminalProgress::Paused(Some(p))) => {
            TabIndicator::Progress(p)
        }
        Some(TerminalProgress::Indeterminate)
        | Some(TerminalProgress::Set(None))
        | Some(TerminalProgress::Paused(None)) => TabIndicator::Indeterminate,
        None => TabIndicator::None,
    }
}

fn scroll_focused(host: &HostConnection, snap: &Snapshot, delta: isize) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: session.clone(),
        block: block.clone(),
        command: Command::Scroll(delta),
    });
}

fn enter_search(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, editing: bool) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    if let Some(prev) = &state.search
        && (prev.session != *session || prev.block != *block)
    {
        let _ = host.commands.send(HostCommand::Terminal {
            session: prev.session.clone(),
            block: prev.block.clone(),
            command: Command::Search(String::new()),
        });
    }
    state.search = Some(SearchState {
        session: session.clone(),
        block: block.clone(),
        query: String::new(),
        editing,
    });
}

fn handle_search_edit_key(host: &HostConnection, state: &mut TuiState, key: KeyEvent) {
    let Some(search) = &mut state.search else {
        return;
    };
    match key.code {
        KeyCode::Esc => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(String::new()),
            });
            state.search = None;
        }
        KeyCode::Enter => {
            search.editing = false;
            if state.copy_mode.is_some() {
                let session = search.session.clone();
                let block = search.block.clone();
                let _ = host.commands.send(HostCommand::Terminal {
                    session,
                    block,
                    command: Command::SearchStep(false),
                });
            }
        }
        KeyCode::Backspace => {
            search.query.pop();
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(search.query.clone()),
            });
        }
        KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
            search.query.push(c);
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(search.query.clone()),
            });
        }
        _ => {}
    }
}

fn enter_copy_mode(host: &HostConnection, snap: &Snapshot, state: &mut TuiState) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    let Some(pane) = snap.panes.iter().find(|p| p.block_id == *block) else {
        return;
    };
    let epoch = state.next_copy_epoch;
    state.next_copy_epoch += 1;
    let cm = CopyModeState {
        session: session.clone(),
        block: block.clone(),
        epoch,
        revision: 1,
        count_buf: String::new(),
        pending_g: false,
    };
    let multi = snap.panes.len() > 1;
    let rows = pane_content_rect(pane, multi).height.max(1);
    let _ = host.commands.send(HostCommand::Terminal {
        session: cm.session.clone(),
        block: cm.block.clone(),
        command: Command::CopyMode(CopyModeInput {
            generation: pane.restore_generation,
            epoch: cm.epoch,
            revision: cm.revision,
            visible_rows: Some(rows),
            op: CopyModeOp::Begin,
        }),
    });
    state.copy_mode = Some(cm);
}

fn send_copy_op(host: &HostConnection, snap: &Snapshot, cm: &mut CopyModeState, op: CopyModeOp) {
    let Some(pane) = snap.panes.iter().find(|p| p.block_id == cm.block) else {
        return;
    };
    cm.revision += 1;
    let multi = snap.panes.len() > 1;
    let rows = pane_content_rect(pane, multi).height.max(1);
    let _ = host.commands.send(HostCommand::Terminal {
        session: cm.session.clone(),
        block: cm.block.clone(),
        command: Command::CopyMode(CopyModeInput {
            generation: pane.restore_generation,
            epoch: cm.epoch,
            revision: cm.revision,
            visible_rows: Some(rows),
            op,
        }),
    });
}

fn handle_copy_mode_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    key: KeyEvent,
) {
    let Some(mut cm) = state.copy_mode.take() else {
        return;
    };
    let take_count = |cm: &mut CopyModeState| -> u32 {
        if cm.count_buf.is_empty() {
            1
        } else {
            let c = cm.count_buf.parse::<u32>().unwrap_or(1).max(1);
            cm.count_buf.clear();
            c
        }
    };

    if cm.pending_g {
        cm.pending_g = false;
        if key.code == KeyCode::Char('g') {
            let op = if cm.count_buf.is_empty() {
                CopyModeOp::Move {
                    motion: CopyMotion::Top,
                    count: 1,
                }
            } else {
                let line = cm.count_buf.parse::<usize>().unwrap_or(1).max(1);
                cm.count_buf.clear();
                CopyModeOp::Move {
                    motion: CopyMotion::LineNumber(line),
                    count: 1,
                }
            };
            send_copy_op(host, snap, &mut cm, op);
            state.copy_mode = Some(cm);
            return;
        }
    }

    match key.code {
        KeyCode::Char('q') => {
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Esc => {
            let has_sel = snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .and_then(|p| p.frame.as_ref())
                .and_then(|f| f.copy)
                .is_some_and(|c| c.unit.is_some());
            if has_sel {
                send_copy_op(host, snap, &mut cm, CopyModeOp::ClearSelection);
                state.copy_mode = Some(cm);
            } else {
                send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            }
            return;
        }
        KeyCode::Char('g') => {
            cm.pending_g = true;
        }
        KeyCode::Char('G') => {
            let op = if cm.count_buf.is_empty() {
                CopyModeOp::Move {
                    motion: CopyMotion::Bottom,
                    count: 1,
                }
            } else {
                let line = cm.count_buf.parse::<usize>().unwrap_or(1).max(1);
                cm.count_buf.clear();
                CopyModeOp::Move {
                    motion: CopyMotion::LineNumber(line),
                    count: 1,
                }
            };
            send_copy_op(host, snap, &mut cm, op);
        }
        KeyCode::Char(d @ '1'..='9') => {
            if cm.count_buf.len() < 4 {
                cm.count_buf.push(d);
            }
        }
        KeyCode::Char('0') if !cm.count_buf.is_empty() => {
            if cm.count_buf.len() < 4 {
                cm.count_buf.push('0');
            }
        }
        KeyCode::Char('0') => {
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::LineStart,
                    count: 1,
                },
            );
        }
        KeyCode::Char('^') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::FirstNonBlank,
                    count: 1,
                },
            );
        }
        KeyCode::Char('$') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::LineEnd,
                    count: 1,
                },
            );
        }
        KeyCode::Char('h') | KeyCode::Left => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Left,
                    count,
                },
            );
        }
        KeyCode::Char('j') | KeyCode::Down => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Down,
                    count,
                },
            );
        }
        KeyCode::Char('k') | KeyCode::Up => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Up,
                    count,
                },
            );
        }
        KeyCode::Char('l') | KeyCode::Right => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Right,
                    count,
                },
            );
        }
        KeyCode::Char('w') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordForward,
                    count,
                },
            );
        }
        KeyCode::Char('b') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordBackward,
                    count,
                },
            );
        }
        KeyCode::Char('e') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordEnd,
                    count,
                },
            );
        }
        KeyCode::Char('W') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordForward,
                    count,
                },
            );
        }
        KeyCode::Char('B') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordBackward,
                    count,
                },
            );
        }
        KeyCode::Char('E') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordEnd,
                    count,
                },
            );
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::HalfPageUp,
                    count,
                },
            );
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::HalfPageDown,
                    count,
                },
            );
        }
        KeyCode::PageUp | KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) || key.code == KeyCode::PageUp => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::PageUp,
                    count,
                },
            );
        }
        KeyCode::PageDown | KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) || key.code == KeyCode::PageDown => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::PageDown,
                    count,
                },
            );
        }
        KeyCode::Char('H') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportTop,
                    count: 1,
                },
            );
        }
        KeyCode::Char('M') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportMiddle,
                    count: 1,
                },
            );
        }
        KeyCode::Char('L') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportBottom,
                    count: 1,
                },
            );
        }
        KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Block));
        }
        KeyCode::Char('v') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Char));
        }
        KeyCode::Char('V') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Line));
        }
        KeyCode::Char('o') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::SwapEnds);
        }
        KeyCode::Char('y') | KeyCode::Enter => {
            let has_sel = snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .and_then(|p| p.frame.as_ref())
                .and_then(|f| f.copy)
                .is_some_and(|c| c.unit.is_some());
            if has_sel {
                cm.count_buf.clear();
                send_copy_op(host, snap, &mut cm, CopyModeOp::Yank);
            } else {
                let count = take_count(&mut cm);
                send_copy_op(host, snap, &mut cm, CopyModeOp::YankLine { count });
            }
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Char('Y') => {
            let count = take_count(&mut cm);
            send_copy_op(host, snap, &mut cm, CopyModeOp::YankLine { count });
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Char('/') => {
            state.copy_mode = Some(cm);
            enter_search(host, snap, state, true);
            return;
        }
        KeyCode::Char('n') => {
            if state.search.is_some() {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: cm.session.clone(),
                    block: cm.block.clone(),
                    command: Command::SearchStep(true),
                });
                send_copy_op(host, snap, &mut cm, CopyModeOp::ToMatch);
            }
        }
        KeyCode::Char('N') => {
            if state.search.is_some() {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: cm.session.clone(),
                    block: cm.block.clone(),
                    command: Command::SearchStep(false),
                });
                send_copy_op(host, snap, &mut cm, CopyModeOp::ToMatch);
            }
        }
        _ => {}
    }

    state.copy_mode = Some(cm);
}
