//! Application state, CLI arguments, TUI config persistence, and modal state structs.
use anyhow::Result;
use clap::{Parser, Subcommand};
use crossterm::event::{KeyCode, KeyModifiers};
use ratatui::{layout::Rect, widgets::ListState};
use rex_rune::{
    connection::tunnels::{TunnelEndpoint, TunnelMode, TunnelRequest},
    hosts::canonical_endpoint,
    notify_coord::Coordinator,
    platform,
    settings::Settings,
    terminal::CursorShape,
    transport,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use crate::{
    snapshot::TabIndicator,
    theme::{ThemePickerState, TuiTheme},
};

#[derive(Debug, Parser)]
#[command(name = "rex-tui", version, about = "TUI client for Rex servers")]
pub(crate) struct Args {
    #[command(subcommand)]
    pub(crate) cmd: Option<CliCommand>,
    /// Rex server endpoint (unix://, npipe://, wss://, https://, ssh://). Defaults to REX_SERVER or local socket.
    #[arg(long, global = true)]
    pub(crate) endpoint: Option<String>,
    /// Connect to a saved host by label or endpoint.
    #[arg(long, global = true)]
    pub(crate) host: Option<String>,
    /// Initially select a session by ID or exact label.
    #[arg(long)]
    pub(crate) session: Option<String>,
    /// Initially focus this terminal block.
    #[arg(long)]
    pub(crate) block: Option<String>,
    /// Create a new persistent session with this label on connect.
    #[arg(long, conflicts_with = "session")]
    pub(crate) new: Option<String>,
    /// List sessions on the target server and exit.
    #[arg(short = 'l', long)]
    pub(crate) list: bool,
    /// Output JSON in --list / ls mode.
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Prefix key (e.g. ctrl+b, ctrl+a, alt+a, ctrl+space). Overrides REX_TUI_PREFIX and tui.json.
    #[arg(long)]
    pub(crate) prefix: Option<String>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum CliCommand {
    /// List sessions on the target server and exit.
    Ls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToastDelivery {
    Off,
    #[default]
    Tui,
    Terminal,
    Both,
}

impl ToastDelivery {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Tui => "tui",
            Self::Terminal => "terminal",
            Self::Both => "tui + terminal",
        }
    }

    pub(crate) fn show_tui(self) -> bool {
        matches!(self, Self::Tui | Self::Both)
    }

    pub(crate) fn send_terminal(self) -> bool {
        matches!(self, Self::Terminal | Self::Both)
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Off => Self::Tui,
            Self::Tui => Self::Terminal,
            Self::Terminal => Self::Both,
            Self::Both => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToastPosition {
    #[default]
    TopRight,
    BottomRight,
}

impl ToastPosition {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::TopRight => "top-right",
            Self::BottomRight => "bottom-right",
        }
    }

    pub(crate) fn toggle(self) -> Self {
        match self {
            Self::TopRight => Self::BottomRight,
            Self::BottomRight => Self::TopRight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SoundMode {
    #[default]
    Bel,
    Off,
}

impl SoundMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Bel => "terminal bell",
            Self::Off => "off",
        }
    }

    pub(crate) fn toggle(self) -> Self {
        match self {
            Self::Bel => Self::Off,
            Self::Off => Self::Bel,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub(crate) struct ToastItem {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) level: ToastLevel,
    pub(crate) expires_at: Instant,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TuiConfig {
    pub(crate) prefix: Option<String>,
    pub(crate) mouse_capture: bool,
    pub(crate) scroll_step: usize,
    pub(crate) show_status_bar: bool,
    pub(crate) sidebar_width: u16,
    pub(crate) toast_delivery: ToastDelivery,
    pub(crate) toast_position: ToastPosition,
    pub(crate) toast_seconds: u64,
    pub(crate) sound_mode: SoundMode,
    pub(crate) hosts: Vec<TuiHostConfig>,
}

impl Default for TuiConfig {
    fn default() -> Self {
        Self {
            prefix: None,
            mouse_capture: true,
            scroll_step: 12,
            show_status_bar: true,
            sidebar_width: 26,
            toast_delivery: ToastDelivery::default(),
            toast_position: ToastPosition::default(),
            toast_seconds: 4,
            sound_mode: SoundMode::default(),
            hosts: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct TuiHostConfig {
    pub(crate) label: String,
    pub(crate) endpoint: String,
}

impl TuiConfig {
    pub(crate) fn path() -> PathBuf {
        platform::dirs::config().join("tui.json")
    }

    pub(crate) fn load() -> Self {
        let Ok(raw) = std::fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub(crate) fn save(&self) -> Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PrefixKey {
    pub(crate) code: KeyCode,
    pub(crate) modifiers: KeyModifiers,
    pub(crate) label: String,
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
pub(crate) struct HostEntry {
    pub(crate) label: String,
    pub(crate) endpoint: String,
    pub(crate) source: &'static str,
}

pub(crate) struct CopyModeState {
    pub(crate) session: String,
    pub(crate) block: String,
    pub(crate) epoch: u64,
    pub(crate) revision: u64,
    pub(crate) count_buf: String,
    pub(crate) pending_g: bool,
}

pub(crate) struct SearchState {
    pub(crate) session: String,
    pub(crate) block: String,
    pub(crate) query: String,
    pub(crate) editing: bool,
}

pub(crate) enum CloseConfirm {
    Pane {
        session: String,
        block: String,
    },
    Tab {
        session: String,
        window: String,
        label: String,
    },
    Session {
        session: String,
        label: String,
    },
}

pub(crate) struct HostEditState {
    pub(crate) original_endpoint: String,
    pub(crate) field: usize,
    pub(crate) label: String,
    pub(crate) endpoint: String,
    pub(crate) shell: String,
    pub(crate) remote_control: bool,
    pub(crate) prompts: bool,
    pub(crate) editing_text: bool,
}

pub(crate) struct HostSwitcherState {
    pub(crate) list: ListState,
    pub(crate) hosts: Vec<HostEntry>,
    pub(crate) custom_input: Option<String>,
    pub(crate) edit: Option<HostEditState>,
}

pub(crate) struct ServerPanelState {
    pub(crate) list: ListState,
    pub(crate) confirm_stop: bool,
    pub(crate) show_qr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ForwardField {
    Mode,
    ListenType,
    ListenHost,
    ListenPort,
    ListenPath,
    TargetType,
    TargetHost,
    TargetPort,
    TargetPath,
    AgentSocket,
    Submit,
}

impl ForwardField {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Mode => "Direction",
            Self::ListenType => "Listen type",
            Self::ListenHost => "Listen address",
            Self::ListenPort => "Listen port",
            Self::ListenPath => "Listen socket",
            Self::TargetType => "Connect type",
            Self::TargetHost => "Connect host",
            Self::TargetPort => "Connect port",
            Self::TargetPath => "Connect socket",
            Self::AgentSocket => "Agent socket",
            Self::Submit => "",
        }
    }
    pub(crate) fn is_text(self) -> bool {
        matches!(
            self,
            Self::ListenHost
                | Self::ListenPort
                | Self::ListenPath
                | Self::TargetHost
                | Self::TargetPort
                | Self::TargetPath
                | Self::AgentSocket
        )
    }
    pub(crate) fn is_toggle(self) -> bool {
        matches!(self, Self::Mode | Self::ListenType | Self::TargetType)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ForwardFormState {
    pub(crate) mode: TunnelMode,
    pub(crate) listen_unix: bool,
    pub(crate) listen_host: String,
    pub(crate) listen_port: String,
    pub(crate) listen_path: String,
    pub(crate) target_unix: bool,
    pub(crate) target_host: String,
    pub(crate) target_port: String,
    pub(crate) target_path: String,
    pub(crate) agent_socket: String,
    pub(crate) field: usize,
    pub(crate) editing: bool,
    pub(crate) error: Option<String>,
}

impl ForwardFormState {
    pub(crate) fn new(mode: TunnelMode) -> Self {
        Self {
            mode,
            listen_unix: false,
            listen_host: "127.0.0.1".into(),
            listen_port: "0".into(),
            listen_path: "/tmp/forward.sock".into(),
            target_unix: false,
            target_host: "127.0.0.1".into(),
            target_port: String::new(),
            target_path: "/run/app.sock".into(),
            agent_socket: std::env::var("SSH_AUTH_SOCK")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_default(),
            field: 0,
            editing: false,
            error: None,
        }
    }

    pub(crate) fn fields(&self) -> Vec<ForwardField> {
        let mut fields = vec![ForwardField::Mode];
        match self.mode {
            TunnelMode::Local | TunnelMode::Remote => {
                fields.push(ForwardField::ListenType);
                if self.listen_unix {
                    fields.push(ForwardField::ListenPath);
                } else {
                    fields.push(ForwardField::ListenHost);
                    fields.push(ForwardField::ListenPort);
                }
                fields.push(ForwardField::TargetType);
                if self.target_unix {
                    fields.push(ForwardField::TargetPath);
                } else {
                    fields.push(ForwardField::TargetHost);
                    fields.push(ForwardField::TargetPort);
                }
            }
            TunnelMode::SshAgent => {
                fields.push(ForwardField::AgentSocket);
            }
        }
        fields.push(ForwardField::Submit);
        fields
    }

    pub(crate) fn current_field(&self) -> Option<ForwardField> {
        self.fields().get(self.field).copied()
    }

    pub(crate) fn move_field(&mut self, delta: isize) {
        let len = self.fields().len() as isize;
        if len == 0 {
            return;
        }
        self.editing = false;
        self.field = ((self.field as isize + delta).rem_euclid(len)) as usize;
    }

    pub(crate) fn text(&self, field: ForwardField) -> Option<&String> {
        match field {
            ForwardField::ListenHost => Some(&self.listen_host),
            ForwardField::ListenPort => Some(&self.listen_port),
            ForwardField::ListenPath => Some(&self.listen_path),
            ForwardField::TargetHost => Some(&self.target_host),
            ForwardField::TargetPort => Some(&self.target_port),
            ForwardField::TargetPath => Some(&self.target_path),
            ForwardField::AgentSocket => Some(&self.agent_socket),
            _ => None,
        }
    }

    pub(crate) fn text_mut(&mut self, field: ForwardField) -> Option<&mut String> {
        match field {
            ForwardField::ListenHost => Some(&mut self.listen_host),
            ForwardField::ListenPort => Some(&mut self.listen_port),
            ForwardField::ListenPath => Some(&mut self.listen_path),
            ForwardField::TargetHost => Some(&mut self.target_host),
            ForwardField::TargetPort => Some(&mut self.target_port),
            ForwardField::TargetPath => Some(&mut self.target_path),
            ForwardField::AgentSocket => Some(&mut self.agent_socket),
            _ => None,
        }
    }

    pub(crate) fn change_toggle(&mut self, field: ForwardField, forward: bool) {
        match field {
            ForwardField::Mode => {
                self.mode = match (self.mode, forward) {
                    (TunnelMode::Local, true) => TunnelMode::Remote,
                    (TunnelMode::Remote, true) => TunnelMode::SshAgent,
                    (TunnelMode::SshAgent, true) => TunnelMode::Local,
                    (TunnelMode::Local, false) => TunnelMode::SshAgent,
                    (TunnelMode::Remote, false) => TunnelMode::Local,
                    (TunnelMode::SshAgent, false) => TunnelMode::Remote,
                };
                let len = self.fields().len();
                self.field = self.field.min(len.saturating_sub(1));
            }
            ForwardField::ListenType => self.listen_unix = !self.listen_unix,
            ForwardField::TargetType => self.target_unix = !self.target_unix,
            _ => {}
        }
    }

    pub(crate) fn build_request(&self, session: &str) -> Result<TunnelRequest, String> {
        match self.mode {
            TunnelMode::Local | TunnelMode::Remote => {
                let listen = if self.listen_unix {
                    let path = self.listen_path.trim();
                    if path.is_empty() {
                        return Err("listen socket path cannot be empty".into());
                    }
                    TunnelEndpoint::Unix { path: path.into() }
                } else {
                    let host = self.listen_host.trim();
                    if host.is_empty() {
                        return Err("listen address cannot be empty".into());
                    }
                    let port: u16 = self
                        .listen_port
                        .trim()
                        .parse()
                        .map_err(|_| "listen port must be a number from 0 to 65535")?;
                    TunnelEndpoint::Tcp {
                        host: host.into(),
                        port,
                    }
                };
                let target = if self.target_unix {
                    let path = self.target_path.trim();
                    if path.is_empty() {
                        return Err("connect socket path cannot be empty".into());
                    }
                    TunnelEndpoint::Unix { path: path.into() }
                } else {
                    let host = self.target_host.trim();
                    if host.is_empty() {
                        return Err("connect host cannot be empty".into());
                    }
                    let port: u16 = self
                        .target_port
                        .trim()
                        .parse()
                        .map_err(|_| "connect port must be a number from 1 to 65535")?;
                    if port == 0 {
                        return Err("connect port must be between 1 and 65535".into());
                    }
                    TunnelEndpoint::Tcp {
                        host: host.into(),
                        port,
                    }
                };
                if self.mode == TunnelMode::Local {
                    Ok(TunnelRequest::Local {
                        session: session.into(),
                        listen,
                        target,
                    })
                } else {
                    Ok(TunnelRequest::Remote {
                        session: session.into(),
                        listen,
                        target,
                    })
                }
            }
            TunnelMode::SshAgent => {
                let agent = self.agent_socket.trim();
                if agent.is_empty() {
                    return Err("SSH_AUTH_SOCK is not set; enter an agent socket path".into());
                }
                Ok(TunnelRequest::SshAgent {
                    session: session.into(),
                    agent: agent.into(),
                })
            }
        }
    }
}

pub(crate) struct ForwardPanelState {
    pub(crate) list: ListState,
    pub(crate) all_sessions: bool,
    pub(crate) form: Option<ForwardFormState>,
    pub(crate) last_keys: Vec<(String, String)>,
    pub(crate) watch: Option<(u64, String, bool)>,
    /// Case-insensitive tokens that every shown forward must contain.
    pub(crate) filter: String,
    pub(crate) editing_filter: bool,
}

impl ForwardPanelState {
    pub(crate) fn new(all_sessions: bool) -> Self {
        let mut list = ListState::default();
        list.select(Some(0));
        Self {
            list,
            all_sessions,
            form: None,
            last_keys: Vec::new(),
            watch: None,
            filter: String::new(),
            editing_filter: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    General,
    Appearance,
    ToastSound,
    Notifications,
}

impl SettingsSection {
    pub(crate) const ALL: [Self; 4] = [
        Self::General,
        Self::Appearance,
        Self::ToastSound,
        Self::Notifications,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => "1:General",
            Self::Appearance => "2:Appearance",
            Self::ToastSound => "3:Toast & Sound",
            Self::Notifications => "4:Notifications",
        }
    }

    pub(crate) fn step(self, delta: isize) -> Self {
        let len = Self::ALL.len() as isize;
        let idx = Self::ALL.iter().position(|&s| s == self).unwrap_or(0) as isize;
        let next = (idx + delta).rem_euclid(len) as usize;
        Self::ALL[next]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SettingId {
    PrefixKey,
    MouseCapture,
    ScrollStep,
    StatusBar,
    Sidebar,
    SyncSharedHosts,
    LocalRexConfig,
    GeneratedTitles,
    AgentSessionNaming,
    ForceCursorStyle,
    CursorStyle,
    ChromeTheme,
    TerminalTheme,
    ToastDelivery,
    ToastPosition,
    ToastDuration,
    SoundMode,
    PlaySounds,
    SystemNotifications,
    ShowInTabs,
    ShowWorkingInTabs,
    NotifyDone,
    NotifyBlocked,
    NotifyError,
    NotifyWorking,
    ProgramMessages,
}

pub(crate) struct SettingsModalState {
    pub(crate) section: SettingsSection,
    pub(crate) list: ListState,
    pub(crate) editing_prefix: Option<String>,
    pub(crate) theme_picker: Option<ThemePickerState>,
    pub(crate) tab_hits: Vec<(Rect, SettingsSection)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum SidebarRowKey {
    Host(String),
    Session(String),
    Tab { session: String, window: String },
}

impl SidebarAction {
    pub(crate) fn key(&self) -> SidebarRowKey {
        match self {
            Self::SwitchHost(entry) => SidebarRowKey::Host(entry.endpoint.clone()),
            Self::SelectSession(session) => SidebarRowKey::Session(session.clone()),
            Self::SelectTab { session, window } => SidebarRowKey::Tab {
                session: session.clone(),
                window: window.clone(),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum SidebarAction {
    SwitchHost(HostEntry),
    SelectSession(String),
    SelectTab { session: String, window: String },
}

#[derive(Clone, Debug)]
pub(crate) struct SidebarRow {
    pub(crate) label: String,
    pub(crate) indicator: TabIndicator,
    pub(crate) program: Option<String>,
    pub(crate) active: bool,
    pub(crate) action: SidebarAction,
    pub(crate) default_title: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TabHit {
    pub(crate) rect: Rect,
    pub(crate) session: String,
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) default_title: bool,
}

pub(crate) struct TreePickerState {
    pub(crate) list: ListState,
    pub(crate) expanded: HashSet<String>,
    pub(crate) expand_all_tabs: bool,
}

pub(crate) struct TabMenuState {
    pub(crate) session: String,
    pub(crate) window: Option<String>,
    pub(crate) label: String,
    pub(crate) anchor_x: u16,
    pub(crate) anchor_y: u16,
    pub(crate) popup: Rect,
    pub(crate) list: ListState,
    pub(crate) renaming: Option<String>,
    pub(crate) default_title: bool,
}

#[derive(Clone)]
pub(crate) struct SelectionState {
    pub(crate) session: String,
    pub(crate) block: String,
    pub(crate) generation: u64,
    pub(crate) dragging: bool,
    pub(crate) moved: bool,
}

pub(crate) struct MouseDragState {
    pub(crate) session: String,
    pub(crate) block: String,
    pub(crate) content: Rect,
    pub(crate) cols: u16,
    pub(crate) rows: u16,
}

pub(crate) struct TabDragState {
    pub(crate) session: String,
    pub(crate) window: String,
    pub(crate) start_column: u16,
    pub(crate) column: u16,
    pub(crate) row: u16,
    pub(crate) moved: bool,
    pub(crate) epoch: u64,
}

pub(crate) struct TuiState {
    pub(crate) prefix: PrefixKey,
    pub(crate) prefix_active: bool,
    pub(crate) tui_config: TuiConfig,
    pub(crate) settings: Settings,
    pub(crate) settings_path: PathBuf,
    pub(crate) theme: TuiTheme,
    pub(crate) sidebar_focused: bool,
    pub(crate) sidebar_list: ListState,
    pub(crate) collapsed_hosts: HashSet<String>,
    pub(crate) collapsed_sessions: HashSet<String>,
    pub(crate) expanded_sessions: HashSet<String>,
    pub(crate) prefetched_views: HashSet<String>,
    pub(crate) last_sidebar_rect: Option<Rect>,
    pub(crate) last_sidebar_rows: Vec<SidebarRow>,
    pub(crate) last_tab_bar_rect: Option<Rect>,
    pub(crate) last_tab_hits: Vec<TabHit>,
    pub(crate) tab_drag: Option<TabDragState>,
    pub(crate) tab_menu: Option<TabMenuState>,
    pub(crate) session_picker: Option<TreePickerState>,
    pub(crate) host_switcher: Option<HostSwitcherState>,
    pub(crate) server_panel: Option<ServerPanelState>,
    pub(crate) forward_panel: Option<ForwardPanelState>,
    pub(crate) settings_modal: Option<SettingsModalState>,
    pub(crate) next_write_id: u64,
    pub(crate) help_open: bool,
    pub(crate) base_hosts: Vec<HostEntry>,
    pub(crate) current_endpoint: String,
    pub(crate) current_host_label: String,
    pub(crate) pending_switch: Option<HostEntry>,
    pub(crate) confirm_close: Option<CloseConfirm>,
    pub(crate) display_panes_until: Option<Instant>,
    pub(crate) copy_mode: Option<CopyModeState>,
    pub(crate) next_copy_epoch: u64,
    pub(crate) search: Option<SearchState>,
    pub(crate) copy_notice: Option<String>,
    pub(crate) toasts: Vec<ToastItem>,
    pub(crate) notify_coord: Coordinator,
    pub(crate) prev_tab_indicators: HashMap<String, TabIndicator>,
    pub(crate) last_sizes: HashMap<String, (u16, u16)>,
    pub(crate) selection: Option<SelectionState>,
    pub(crate) mouse_drag: Option<MouseDragState>,
    pub(crate) next_selection_revision: u64,
    pub(crate) pending_selection_copy: Option<(String, String, u64, u64)>,
    pub(crate) last_title: String,
    pub(crate) last_cursor_style: Option<(CursorShape, bool)>,
    pub(crate) should_quit: bool,
}

impl TuiState {
    pub(crate) fn new(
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
            expanded_sessions: HashSet::new(),
            prefetched_views: HashSet::new(),
            last_sidebar_rect: None,
            last_sidebar_rows: Vec::new(),
            last_tab_bar_rect: None,
            last_tab_hits: Vec::new(),
            tab_drag: None,
            tab_menu: None,
            session_picker: None,
            host_switcher: None,
            server_panel: None,
            forward_panel: None,
            settings_modal: None,
            next_write_id: 1,
            help_open: false,
            base_hosts,
            current_endpoint,
            current_host_label,
            pending_switch: None,
            confirm_close: None,
            display_panes_until: None,
            copy_mode: None,
            next_copy_epoch: 1,
            search: None,
            copy_notice: None,
            toasts: Vec::new(),
            notify_coord: Coordinator::runtime(),
            prev_tab_indicators: HashMap::new(),
            last_sizes: HashMap::new(),
            selection: None,
            mouse_drag: None,
            next_selection_revision: 1,
            pending_selection_copy: None,
            last_title: String::new(),
            last_cursor_style: None,
            should_quit: false,
        }
    }

    pub(crate) fn has_overlay(&self) -> bool {
        self.session_picker.is_some()
            || self.host_switcher.is_some()
            || self.server_panel.is_some()
            || self.forward_panel.is_some()
            || self.settings_modal.is_some()
            || self.tab_menu.is_some()
            || self.help_open
            || self.confirm_close.is_some()
            || self.display_panes_until.is_some()
    }

    pub(crate) fn save_settings(&mut self) {
        if let Err(err) = self.settings.save_merged(&self.settings_path) {
            self.copy_notice = Some(format!("Save workspace.json failed: {err}"));
        }
    }

    pub(crate) fn save_tui_config(&mut self) {
        if let Err(err) = self.tui_config.save() {
            self.copy_notice = Some(format!("Save tui.json failed: {err}"));
        }
    }

    pub(crate) fn push_toast(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        level: ToastLevel,
    ) {
        if !self.tui_config.toast_delivery.show_tui() {
            return;
        }
        let secs = self.tui_config.toast_seconds.clamp(1, 30);
        self.toasts.push(ToastItem {
            title: title.into(),
            body: body.into(),
            level,
            expires_at: Instant::now() + Duration::from_secs(secs),
        });
        if self.toasts.len() > 3 {
            let overflow = self.toasts.len() - 3;
            self.toasts.drain(0..overflow);
        }
    }

    pub(crate) fn prune_toasts(&mut self) {
        let now = Instant::now();
        self.toasts.retain(|t| t.expires_at > now);
        if self.display_panes_until.is_some_and(|until| now >= until) {
            self.display_panes_until = None;
        }
    }

    pub(crate) fn merged_hosts(&self, shared: &[HostEntry]) -> Vec<HostEntry> {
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

pub(crate) fn parse_prefix_spec(spec: &str) -> Result<PrefixKey> {
    let raw = spec.trim();
    if raw.is_empty() {
        anyhow::bail!("prefix specification cannot be empty");
    }
    let parts: Vec<&str> = raw
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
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
            (
                KeyCode::Char(lower_ch),
                lower_ch.to_ascii_uppercase().to_string(),
            )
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

pub(crate) fn build_base_hosts(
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

pub(crate) fn host_label_from_endpoint(endpoint: &str) -> String {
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

pub(crate) fn resolve_initial_host(
    args: &Args,
    base_hosts: &[HostEntry],
) -> Result<(String, String)> {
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
