//! Workspace state and behavior: hosts, sessions, tabs, panes, popups and preferences.
//! Rendering lives in the sibling view modules; nothing here builds elements.
use super::{
    activity::TabStates,
    appearance::ChromeState,
    notify::{Note, Notifier},
    panel::*,
    term::{Term, TermColors},
    theme::{native_scheme, set_palette},
    widgets::ScrollFx,
};
use rex_rune::{
    connection::{
        AutoRetry, Command, HostCommand, HostConnection, HostModel, HumanClose, NewSession,
        Options, OwnMode,
        block_ui::BlockUiExt,
        quiet_close::{self, Closing},
        session_close::{self, Blocks},
    },
    layout::{Divider, shell_layout},
    platform::local::{default_socket_endpoint, env_endpoint},
    settings::{
        Host, HostFilter, NoticePosition, Settings, TabPosition, TerminalThemeChoice,
        endpoint_label, interface::CloseConfirm, local_host_label, terminal::OptionSides,
        validate_host,
    },
    terminal_theme::{TerminalTheme, ThemeDirs, ThemeInfo},
};
use rexrs::api::terminal::SetTheme;
use rune::{AppHandle, TextEdit, Tx};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

/// A host's identity for this run. Indices shift when a host is removed; ids never repeat,
/// so a late wake or a stored terminal can't land on another host.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostId(pub u64);

pub struct HostState {
    pub id: HostId,
    pub connection: HostConnection,
    pub model: HostModel,
    pub worker_selected: Option<String>,
    /// The sessions this host's worker was last told to load views of.
    pub prefetch: HashSet<String>,
    /// Settings-source diagnostic sets already announced for this host, across reconnects.
    pub keymap_notices: HashSet<String>,
    /// Sessions awaiting a block inventory on this connection.
    pub(super) session_close_checks: HashSet<String>,
    /// Remote URL budget for this saved host, retained across connection epochs.
    pub(super) url_opens: super::remote::UrlOpenRate,
}

/// How a close is sent. The default is how a confirmed close, or one under Never, always
/// has been.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Hold {
    /// The connection the close was checked on; the worker drops it on any other.
    pub epoch: Option<u64>,
    /// How long Rex holds it for Undo close when the close asks for more than the Undo
    /// Close time limit: a close that skipped its question for an idle shell.
    pub undo_for_secs: Option<u32>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct StartupSession {
    pub preferred: Option<String>,
    pub create: Option<NewSession>,
}

pub struct DividerDrag {
    pub host: usize,
    pub session: String,
    pub divider: Divider,
    pub start: f64,
    pub ratio: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NoticeTone {
    Info,
    Warning,
    Error,
    Update,
}

pub struct Notice {
    pub(super) tone: NoticeTone,
    pub id: u64,
    pub text: String,
    /// Errors stay until closed; information leaves after six seconds.
    pub sticky: bool,
    pub at: std::time::Instant,
}

pub struct Workspace {
    pub logo: Option<rune::Image>,
    pub images: Option<rune::ImageCache>,
    pub options: Options,
    pub settings: Settings,
    force_close_confirmation: bool,
    /// The host a command launch (`--exec`, `--dir` or `--title` without `--new`) created
    /// its session on. Its remembered session is left as it was for this window's lifetime,
    /// so the next plain launch, and other windows, do not reopen that launch's session.
    launch_endpoint: Option<String>,
    pub settings_path: PathBuf,
    /// Tests: the private folder this window's settings file lives in, removed with the
    /// window. A relaunch on the same path borrows the first window's folder and owns none.
    #[cfg(test)]
    pub test_folder: Option<super::scratch::Folder>,
    pub hosts: Vec<HostState>,
    pub active: usize,
    pub slots: super::slots::Slots,
    pub slot_drag: Option<super::slots::SlotDrag>,
    pub remote_dispatch: Option<HostId>,
    pub terminals: HashMap<(HostId, String), Term>,
    pub panel: Option<Panel>,
    pub clipboard_read: super::clipboard_read::State,
    pub(super) ports_watch: Option<super::ports::Watch>,
    pub(super) program_resume_watch: Option<super::program_resume::Watch>,
    pub(super) pairing_watch: Option<(HostId, u64)>,
    pub notices: Vec<Notice>,
    next_notice: u64,
    zoom_notice: Option<u64>,
    pub drag: Option<DividerDrag>,
    pub layer_drag: Option<super::floating_drag::LayerDrag>,
    pub(super) rearrange: super::drag::State,
    pub copy_mode: Option<super::copy_mode::Session>,
    /// Keys whose press went to a terminal, with what that press sent.
    pub forwarded: HashMap<super::bindings::Identity, super::input::Forwarded>,
    pub bindings: super::bindings::State,
    /// The client's own keymap without any server: the fallback while a host has none.
    pub local_keymap: rex_rune::keymap::Resolved,
    pub keymap_generation: u64,
    /// This computer's Rex config layered over other hosts' sessions; see `home.rs`.
    pub home: super::home::Home,
    /// The relay this computer's Rex server offers to saved tailnet hosts, while it may
    /// connect out through its Tailscale node; see `tailnet_relay.rs`.
    pub tailnet_relay: super::tailnet_relay::Relay,
    /// Shortcut hints derived from one effective keymap, rebuilt when its identity changes.
    shortcut_cache: std::cell::RefCell<Option<super::keycaps::Cache>>,
    pub navigation: super::navigation::History,
    pub pending_pin: Option<super::pinned_tabs::PendingPin>,
    pub focus_history: super::focus_history::State,
    /// The last key in the main view or edit of a terminal's search field, shortcuts and
    /// other keys that never reach a terminal included. `rex.ui` prompts wait for a pause
    /// in it before they open.
    pub last_keypress: Option<std::time::Instant>,
    /// When a live terminal last took typing from this window (`typed_into_terminal`).
    /// Remote navigation waits for a pause in this alone, so the shortcut that opened a
    /// picker does not hold up the picker's own `session.select`.
    pub last_terminal_input: Option<std::time::Instant>,
    pub remote_off_notices: HashSet<HostId>,
    pub remote_navigation: Option<super::remote::Navigation>,
    pub remote_mutes: Vec<super::remote::PendingMute>,
    pub next_fetch_id: u64,
    /// Panes this window has taken size ownership of since it last came forward.
    pub claimed: HashSet<(HostId, String)>,
    pub handle: AppHandle<Workspace>,
    pub window_focused: bool,
    /// Bumped on every window focus change so clipboard replies from an earlier focus
    /// generation can never be sent.
    pub focus_generation: u64,
    /// Whether Rex draws the window's frame (`platform::chrome`): its own window buttons and
    /// resize bands. Headless tests draw it on every platform unless they turn it off.
    pub own_frame: bool,
    /// The window's own buttons as the desktop lays them out (`platform::chrome::buttons`):
    /// Close alone at the right until a desktop names another layout.
    pub window_buttons: super::platform::chrome::buttons::ButtonLayout,
    /// What the window system said of the window when the view last ran: whether it is
    /// maximized, and whether it can minimize and maximize.
    pub window_state: std::cell::Cell<super::window_controls::WindowState>,
    /// Until when each host may still hold a close this client sent: the latest deadline of
    /// any close sent with a hold. It keeps Undo close offered while the Undo Close time
    /// limit is Off, and only time changes it.
    pub(super) undo_until: HashMap<HostId, std::time::Instant>,
    /// Whether the desktop shows what is behind the window where it draws nothing
    /// (`platform::chrome::composited`), as last asked. Only Rounded window corners and
    /// Background opacity read it.
    pub window_composited: bool,
    /// The blink of the cursor that has the keyboard, steady unless Blink speed is set.
    pub cursor_blink: super::cursor_blink::CursorBlink,
    /// The Blink cycle field on the Terminal page, shown under Custom.
    pub blink_cycle_input: rune_kit::NumberFieldState,
    /// The window buttons pressed, in order.
    #[cfg(test)]
    pub window_presses: Vec<super::platform::chrome::buttons::Button>,
    /// Whether the toolbar is the window's title bar (`platform::chrome::UNIFIED`, macOS):
    /// one shorter row beside the traffic lights, holding a lone pane's header too. Headless
    /// tests draw the separate toolbar unless they turn it on.
    pub unified_title: bool,
    /// What the traffic lights take of the title row's leading end, in window points: 0 in
    /// full screen, where they are hidden, and wherever Rex has no unified title row.
    pub title_inset: f32,
    /// The traffic lights are hidden for full screen. Known only where Rex's title row is.
    pub full_screen: bool,
    /// The window says it is full screen (`Cx::is_full_screen`); read when it resizes or
    /// its traffic lights move. On X11 the window manager entering or leaving full screen is
    /// not seen: after it takes Rex out of a full screen Rex entered, this stays true until
    /// Rex toggles it again.
    pub window_full_screen: bool,
    /// The title row's session button, where its list opens.
    pub title_session: [f32; 4],
    /// Whether Alt is a Mac's Option key and Terminal settings offer what it does
    /// (`platform::keys::OPTION_COMPOSES`). Headless tests leave it out unless they turn it on.
    pub option_choice: bool,
    /// Whether the layout in use is U.S., read again when the person picks another one.
    pub us_layout: Option<bool>,
    /// A physical press whose layout spent Option producing text. The following logical
    /// press carries the same physical code.
    pub composed_option: Option<rune::PhysicalKeyCode>,
    /// Physical Option presses, so Shift+Option can distinguish the configured Alt side
    /// from the composing side when both modifiers are reported as consumed.
    pub held_option: OptionSides,
    /// The pane a file drag from another app is over.
    pub drop_hover: Option<(HostId, String)>,
    /// Pane headers brought out by the pointer or by Reveal pane headers.
    pub header_reveal: super::pane_header::Reveal,
    /// Where Focus follows mouse saw the pointer cross into a pane.
    pub pane_follow: super::pane_focus::Follow,
    pub toolbar_reveal: super::toolbar_reveal::Reveal,
    /// The pane area in window points, for divider drags and target outlines.
    pub area: [f32; 4],
    pub viewport: [f32; 2],
    /// Last resize awaiting the one-second settle delay before saving preferences.
    pub resized: Option<std::time::Instant>,
    pub sidebar: rune_kit::PaneState,
    /// Optional `--background-opacity` override for this launch; cleared when changed in Settings.
    launch_background_opacity: Option<f32>,
    pub fonts: super::font_picker::FontState,
    pub title: String,
    #[cfg(test)]
    pub opened_links: Vec<String>,
    #[cfg(test)]
    pub(super) url_opener_result: Option<fn() -> Result<(), super::platform::open::LaunchUrlError>>,
    /// (active tab and its place, pane width, sidebar open, chips in the bar, what the window
    /// buttons take of the bar's two ends) when the active tab was last revealed.
    pub last_tab: (Option<(String, usize)>, i32, bool, u8, [i32; 2]),
    pub reveal_tab_again: bool,
    pub tab_strip: TabStrip,
    pub sidebar_fx: ScrollFx,
    pub switcher_fx: ScrollFx,
    /// The Settings page's scroll thumb.
    pub settings_fx: ScrollFx,
    /// What is typed in Settings → Shortcuts' filter.
    pub shortcut_filter: TextEdit,
    /// The Shortcuts row that is taking a new key.
    pub recorder: Option<super::recorder::Recorder>,
    pub sidebar_drag_start: Option<f32>,
    scratch: TextEdit,
    next_host: u64,
    pub settings_section: SettingsSection,
    pub settings_nav: super::settings_nav::Nav,
    /// Each tab's folded activity state when last synced.
    pub tab_states: TabStates,
    pub activity_times: HashMap<(HostId, String), super::activity_list::TabTime>,
    pub terminal_list: super::terminal_list::List,
    /// Tabs whose programs finished while the user wasn't looking; they show "Done".
    pub unseen_done: HashSet<(HostId, String)>,
    /// Tabs whose programs rang the bell while the user wasn't looking; they show "Bell".
    pub unseen_bells: HashSet<(HostId, String)>,
    pub activity_epochs: HashMap<HostId, u64>,
    pub notifier: Option<Notifier>,
    pub notify_coord: rex_rune::notify_coord::Coordinator,
    pub last_published_seen: rex_rune::notify_coord::SeenSnapshot,
    pub sounds: super::sounds::Sounds,
    pub sound_health: super::sounds::Health,
    /// Notifications headless tests would have sent.
    pub outbox: Vec<Note>,
    pub notification_health: super::notify::Health,
    /// Tabs with a desktop notification sent since they were last on screen.
    pub notified_tabs: std::collections::HashSet<super::notify::NoteTarget>,
    #[cfg(test)]
    pub notification_outbox: super::notify::Outbox,
    pub integrations: super::integrations::Integrations,
    pub shared_hosts: super::shared_hosts::SharedHostsState,
    pub ssh_agent: super::ssh_agent::SshAgentState,
    pub ssh_setup: super::ssh_setup::Setup,
    pub(super) ssh_install: Option<super::ssh_install::Install>,
    pub(super) install_serial: u64,
    pub(super) host_key: super::host_key::Check,
    /// The tailnet's machines, for Add host.
    pub discovery: super::discover::Discovery,
    /// The terminal theme this client declares, from Settings; none is Follow server.
    pub term_theme: Option<TerminalTheme>,
    pub chrome: ChromeState,
    /// Where Ghostty themes are read from.
    pub theme_dirs: ThemeDirs,
    /// The Ghostty themes the theme picker lists, read when it opens.
    pub themes: Vec<ThemeInfo>,
    /// Imported terminal swatches use the same derivation as Ghostty chrome themes.
    pub theme_swatches: HashMap<String, [u32; 2]>,
    pub updates: super::updates::Updates,
    pub restart: std::sync::Arc<std::sync::Mutex<Option<PathBuf>>>,
    /// What this launch's downloads have told the person, and what finished rows may offer.
    pub downloads: super::downloads::Downloads,
    /// Arrival-ordered `rex.ui` prompt queue and modal drafts (kept outside `Panel`).
    pub prompts: super::prompts::PromptStore,
    /// `rex://session` links this window opens; see `session_link.rs`.
    pub links: super::session_link::Links,
    /// The setup view a first launch shows instead of a connection failure; see `first_run.rs`.
    pub first_run: super::first_run::FirstRun,
}

/// Each horizontal strip owns its measurements and scroll position. Compare
/// content with the space *without* arrows so they also disappear on resize.
#[derive(Clone, Debug)]
pub struct TabStrip {
    pub room: f32,
    pub viewport: [f32; 4],
    /// The selected tab as its strip last saw it (`tab_rail::follow_selected`).
    pub followed: Option<super::tab_rail::Followed>,
    pub content: f32,
    pub pos: rune::Live<[f32; 2]>,
    /// The viewport's width as the scroller reported it the time before last and last;
    /// `tab_rail::follow_selected` levels the two once it has read them.
    pub told: rune::Live<[f32; 2]>,
    pub fade: [rune::Live<f32>; 2],
}

impl Default for TabStrip {
    fn default() -> Self {
        Self {
            room: 0.,
            viewport: [0.; 4],
            followed: None,
            content: 0.,
            pos: rune::Live::new([0.; 2]),
            told: rune::Live::new([0.; 2]),
            fade: [rune::Live::new(0.35), rune::Live::new(1.)],
        }
    }
}

impl Workspace {
    pub fn new(
        options: Options,
        settings: Settings,
        path: PathBuf,
        handle: AppHandle<Workspace>,
        terminal_family: Option<&'static str>,
    ) -> Self {
        Self::new_with_connector(
            options,
            settings,
            path,
            handle,
            terminal_family,
            env_endpoint().as_deref(),
            Self::launch_host,
        )
    }

    pub(super) fn new_with_connector(
        options: Options,
        mut settings: Settings,
        path: PathBuf,
        handle: AppHandle<Workspace>,
        terminal_family: Option<&'static str>,
        env_endpoint: Option<&str>,
        mut connect: impl FnMut(&mut Self, usize, bool),
    ) -> Self {
        let mut fonts = super::font_picker::FontState::new(&options, &settings);
        fonts.terminal = terminal_family;
        let launch_background_opacity = options.background_opacity;
        // A link names a saved host or none: neither REX_SERVER nor the link adds one.
        let link = options.session_link.clone();
        let raw_env_endpoint = env_endpoint;
        let env_endpoint = env_endpoint.filter(|_| link.is_none());
        let link_host = link.as_ref().map(|link| {
            super::session_link::resolve(link, settings.hosts.iter().map(|h| h.endpoint.as_str()))
        });
        let link_index = link_host.and_then(Result::ok);
        let explicit_endpoint = options.endpoint.as_deref().or(env_endpoint);
        let explicit_launch = explicit_endpoint.is_some()
            || options.session.is_some()
            || options.block.is_some()
            || options.creates_session()
            || link_index.is_some();
        let local = default_socket_endpoint();
        let added_endpoint = match explicit_endpoint {
            Some(ep) if !settings.hosts.iter().any(|h| h.endpoint == ep) => Some(ep.to_owned()),
            _ if settings.hosts.is_empty() => Some(local.clone()),
            _ => None,
        };
        // A host named only for this launch is not one the person saved: it never dials through
        // this computer's Tailscale or offers it. Without `hosts` in the settings file, the
        // default host list is `REX_SERVER`'s, so neither it nor the named host is saved.
        let launch_only: Vec<String> = explicit_endpoint
            .filter(|_| added_endpoint.is_some() || !settings.hosts_read)
            .into_iter()
            .chain(raw_env_endpoint.filter(|_| !settings.hosts_read))
            .map(str::to_owned)
            .collect();
        if let Some(endpoint) = added_endpoint {
            settings.hosts.push(Host {
                label: if endpoint == local || env_endpoint == Some(endpoint.as_str()) {
                    local_host_label()
                } else {
                    endpoint_label(&endpoint)
                },
                endpoint,
                remote_control: false,
                prompts: true,
                pause_retries: false,
                collapsed: false,
                shell: None,
                shared: None,
            });
        }
        // Nothing named at launch and nothing chosen yet: the setup view may show.
        let first_run = super::first_run::FirstRun::new(
            (settings.fresh_install || settings.only_builtin_local_host())
                && !explicit_launch
                && env_endpoint.is_none()
                && options.session_link.is_none(),
        );
        let wanted = explicit_endpoint.or(settings.last_host.as_deref());
        let active = link_index
            .or_else(|| wanted.and_then(|e| settings.hosts.iter().position(|h| h.endpoint == e)))
            .unwrap_or(0);
        if let Some(size) = options.font_size {
            settings.font_size = size;
        }
        // The sidebar opens as it was left, at its saved width.
        let sidebar = rune_kit::PaneState::new(236.)
            .range(200., 360.)
            .with_width(settings.sidebar_width);
        let sidebar = if settings.sidebar_open {
            sidebar
        } else {
            sidebar.collapsed()
        };
        // Another window may share the file: a host fallen back to or a rounded width is not
        // a choice to write over its. A host named at launch is.
        if explicit_endpoint.is_none() {
            settings.last_host = settings.hosts.get(active).map(|h| h.endpoint.clone());
        }
        settings.sidebar_width = sidebar.width();
        settings.sidebar_open = sidebar.is_open();
        settings
            .rebase(&["last_host", "sidebar_width", "sidebar_open"])
            .ok();
        // A theme that can't be read leaves the setting alone: it applies again once its
        // file is back.
        let theme_dirs = ThemeDirs::from_env();
        let chrome = ChromeState::new(&settings, &path, &theme_dirs);
        set_palette(chrome.palette.clone());
        handle.set_color_scheme(native_scheme(
            chrome.native_follows(&settings),
            &chrome.palette,
        ));
        let (term_theme, theme_error) = if chrome.waiting_for_system(&settings)
            && settings.terminal_theme == TerminalThemeChoice::FollowChrome
        {
            // Don't declare a provisional dark theme before the first native frame.
            (None, None)
        } else {
            match theme_dirs.resolve(
                &settings.terminal_theme,
                &chrome.active_theme(&settings).terminal,
            ) {
                Ok(theme) => (theme, None),
                Err(error) => (None, Some(error)),
            }
        };
        let local_keymap = super::recorder::local_keymap(&settings);
        let mut this = Self {
            logo: None,
            images: None,
            options,
            settings,
            force_close_confirmation: false,
            launch_endpoint: None,
            settings_path: path,
            #[cfg(test)]
            test_folder: None,
            hosts: Vec::new(),
            active,
            terminals: HashMap::new(),
            panel: None,
            clipboard_read: Default::default(),
            ports_watch: None,
            program_resume_watch: None,
            pairing_watch: None,
            notices: Vec::new(),
            next_notice: 0,
            zoom_notice: None,
            drag: None,
            layer_drag: None,
            rearrange: Default::default(),
            copy_mode: None,
            forwarded: HashMap::new(),
            bindings: Default::default(),
            local_keymap,
            keymap_generation: 0,
            home: Default::default(),
            tailnet_relay: super::tailnet_relay::Relay::new(launch_only),
            shortcut_cache: Default::default(),
            navigation: Default::default(),
            pending_pin: None,
            focus_history: Default::default(),
            last_keypress: None,
            last_terminal_input: None,
            remote_off_notices: HashSet::new(),
            remote_navigation: None,
            remote_mutes: Vec::new(),
            next_fetch_id: 0,
            claimed: HashSet::new(),
            handle,
            // Rune reports an already focused window at creation, but a background
            // window can receive no focus event at all until it comes forward.
            window_focused: false,
            focus_generation: 0,
            own_frame: cfg!(test) || super::platform::chrome::OWN_FRAME,
            window_buttons: Default::default(),
            window_state: Default::default(),
            undo_until: HashMap::new(),
            window_composited: true,
            cursor_blink: Default::default(),
            blink_cycle_input: Default::default(),
            #[cfg(test)]
            window_presses: Vec::new(),
            unified_title: !cfg!(test) && super::platform::chrome::UNIFIED,
            option_choice: !cfg!(test) && super::platform::keys::OPTION_COMPOSES,
            us_layout: None,
            composed_option: None,
            held_option: OptionSides::NEITHER,
            title_inset: 0.,
            full_screen: false,
            window_full_screen: false,
            title_session: [0.; 4],
            drop_hover: None,
            slots: Default::default(),
            slot_drag: None,
            remote_dispatch: None,
            header_reveal: Default::default(),
            pane_follow: Default::default(),
            toolbar_reveal: Default::default(),
            area: [0.; 4],
            viewport: [1440., 900.],
            resized: None,
            sidebar,
            launch_background_opacity,
            fonts,
            title: "Rex".into(),
            #[cfg(test)]
            opened_links: Vec::new(),
            #[cfg(test)]
            url_opener_result: None,
            last_tab: (None, 0, false, 0, [0; 2]),
            reveal_tab_again: false,
            tab_strip: TabStrip::default(),
            sidebar_fx: ScrollFx::default(),
            switcher_fx: ScrollFx::default(),
            settings_fx: ScrollFx::default(),
            shortcut_filter: TextEdit::new(""),
            recorder: None,
            sidebar_drag_start: None,
            scratch: TextEdit::new(""),
            next_host: 0,
            settings_section: SettingsSection::default(),
            settings_nav: Default::default(),
            tab_states: HashMap::new(),
            activity_times: HashMap::new(),
            terminal_list: Default::default(),
            unseen_done: HashSet::new(),
            unseen_bells: HashSet::new(),
            activity_epochs: HashMap::new(),
            notifier: None,
            // Only native app startup joins the runtime directory. Headless windows
            // remain independent unless a test explicitly supplies a private one.
            notify_coord: rex_rune::notify_coord::Coordinator::isolated(),
            last_published_seen: Default::default(),
            sounds: Default::default(),
            sound_health: Default::default(),
            outbox: Vec::new(),
            notification_health: Default::default(),
            notified_tabs: Default::default(),
            #[cfg(test)]
            notification_outbox: Default::default(),
            integrations: Default::default(),
            shared_hosts: Default::default(),
            ssh_agent: Default::default(),
            ssh_setup: Default::default(),
            ssh_install: None,
            install_serial: 0,
            host_key: Default::default(),
            discovery: Default::default(),
            term_theme,
            chrome,
            theme_dirs,
            themes: Vec::new(),
            theme_swatches: HashMap::new(),
            updates: Default::default(),
            restart: Default::default(),
            downloads: Default::default(),
            prompts: Default::default(),
            links: Default::default(),
            first_run,
        };
        // A window that opens with its default buttons has no change of theirs to reveal a
        // tab for.
        this.last_tab.4 = super::window_controls::widths(&this);
        this.init_updates();
        if let Some(error) = theme_error {
            this.notify(format!("{error:#}; following the server's colours"));
        }
        if let Some(count) = this
            .settings
            .shortcut_file
            .imported
            .take()
            .filter(|&n| n > 0)
        {
            let from = this
                .settings_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let to = this
                .settings
                .shortcut_file
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            this.inform(format!(
                "Moved {count} custom shortcut(s) from {from} to {to}."
            ));
        }
        if let Some(problem) = this.settings.shortcut_file.notice.take() {
            this.notify(problem);
        }
        if this.unlink_orphaned_shared_hosts() {
            this.save();
        }
        if this.options.creates_launch_session() {
            this.launch_endpoint = this
                .settings
                .hosts
                .get(this.active)
                .map(|h| h.endpoint.clone());
        }
        this.links.launch = link_index.zip(link);
        for index in 0..this.settings.hosts.len() {
            connect(&mut this, index, explicit_launch);
        }
        this.arm_launch_link();
        if let Some(Err(why)) = link_host {
            this.warn(why);
        }
        if !explicit_launch {
            this.restore_last_workspace();
        }
        this
    }

    /// A launch connects every saved host, except that one with paused retries (#506) waits
    /// for Retry unless it is the host in front.
    pub(super) fn launch_host(&mut self, index: usize, explicit: bool) {
        let state = self.spawn_host_with(index, explicit, index != self.active);
        self.hosts.push(state);
    }

    pub(super) fn connect_host(&mut self, index: usize, explicit: bool) {
        let state = self.spawn_host(index, explicit);
        self.hosts.push(state);
    }

    pub(super) fn startup_session(&self, index: usize, explicit: bool) -> StartupSession {
        let host = &self.settings.hosts[index];
        if let Some((_, link)) = self.links.launch.as_ref().filter(|(i, _)| *i == index) {
            return StartupSession {
                preferred: Some(link.session.clone()),
                create: None,
            };
        }
        if explicit && index == self.active {
            StartupSession {
                preferred: self.options.session.clone(),
                create: self.options.new_session(host.shell.clone()),
            }
        } else {
            StartupSession {
                preferred: self.settings.sessions.get(&host.endpoint).cloned(),
                create: None,
            }
        }
    }

    /// A connection to saved host `index` under a fresh id, with its wake thread.
    pub(super) fn spawn_host(&mut self, index: usize, explicit: bool) -> HostState {
        self.spawn_host_with(index, explicit, false)
    }

    /// [`Self::spawn_host`]; `unasked` when no person asked for this connection, which a host
    /// with paused retries then leaves to Retry.
    pub(super) fn spawn_host_with(
        &mut self,
        index: usize,
        explicit: bool,
        unasked: bool,
    ) -> HostState {
        let host = &self.settings.hosts[index];
        let watch_shared = self.settings.sync_shared_hosts && self.is_shared_source(index);
        let cli = explicit && index == self.active;
        let startup = self.startup_session(index, explicit);
        let connection = HostConnection::spawn_with_prompts(
            host.endpoint.clone(),
            startup.preferred,
            startup.create,
            cli.then(|| self.options.block.clone()).flatten(),
            index == self.active,
            self.declared_theme(),
            self.settings.client_label(),
            self.ssh_agent_socket(),
            host.prompts,
            self.tailnet_relay.dial_for(&host.endpoint),
            match (host.pauses_retries(), unasked) {
                (false, _) => AutoRetry::On,
                (true, false) => AutoRetry::Paused,
                (true, true) => AutoRetry::PausedUntilAsked,
            },
        );
        connection.set_window_focus(self.window_focused, self.focus_generation);
        let _ = connection
            .commands
            .send(HostCommand::Keymap(Box::new(self.keymap_declaration())));
        // About and the copied reports name the server; reading it changes nothing there.
        let _ = connection.commands.send(HostCommand::Identify);
        if watch_shared {
            let _ = connection.commands.send(HostCommand::WatchSharedHosts);
        }
        let id = HostId(self.next_host);
        self.next_host += 1;
        let receiver = connection.wake.clone();
        let handle = self.handle.clone();
        std::thread::Builder::new()
            .name(format!("rex-host-{}", id.0))
            .spawn(move || {
                while receiver.recv().is_ok() {
                    handle.update(move |s, tx| s.sync_host(id, tx));
                }
            })
            .expect("host wake thread");
        let model = connection.model.lock().expect("host model").clone();
        model.rtt.enable(
            self.settings.terminal.local_echo != rex_rune::settings::terminal::LocalEcho::Off,
        );
        HostState {
            id,
            connection,
            worker_selected: model.selected.clone(),
            model,
            prefetch: HashSet::new(),
            keymap_notices: HashSet::new(),
            session_close_checks: HashSet::new(),
            url_opens: Default::default(),
        }
    }

    /// Forget a host's terminals and claims; dropping its `HostState` shuts its worker down.
    pub(super) fn forget_host(&mut self, state: HostState) {
        let id = state.id;
        self.tailnet_relay.forget(id);
        if self.downloads.dragging.is_some_and(|(host, _)| host == id) {
            self.downloads.dragging = None;
        }
        if self.copy_mode.as_ref().is_some_and(|s| s.key.0 == id) {
            self.copy_mode = None;
        }
        if self.focus_history.is_on_host(id) {
            self.clear_focus_history_walk();
        }
        self.terminals.retain(|(host, _), _| *host != id);
        self.claimed.retain(|(host, _)| *host != id);
        self.tab_states.retain(|(host, _), _| *host != id);
        self.unseen_done.retain(|(host, _)| *host != id);
        self.unseen_bells.retain(|(host, _)| *host != id);
        self.activity_epochs.remove(&id);
        self.shared_hosts.last_reconciled.remove(&id);
        self.shared_hosts.last_host_id.remove(&id);
        self.forget_host_prompts(id);
        self.forget_host_clipboard_read(id);
        self.sync_presence();
    }

    /// Stop connecting to saved host `index` and drop it from the workspace. Its server, its
    /// sessions and their programs are untouched. The last host can't be removed.
    pub fn remove_host(&mut self, index: usize, tx: &mut Tx) {
        if self.settings.hosts.len() <= 1 || index >= self.hosts.len() {
            return;
        }
        if self.is_shared_managed(index) {
            let reason = self.shared_write_blocked(index).unwrap_or_else(|| {
                "Confirm removal to remove it from Rex's shared host list".into()
            });
            self.inform(format!(
                "{} cannot be removed directly: {reason}.",
                self.settings.hosts[index].label
            ));
            return;
        }
        self.leave_install_dialog();
        self.clear_focus_history_walk();
        self.navigation.cancel();
        if self.session_inspector_open() {
            self.close_panel(tx);
        }
        let state = self.hosts.remove(index);
        let removed = state.id;
        self.forget_host(state);
        let host = self.settings.hosts.remove(index);
        self.settings.sessions.remove(&host.endpoint);
        self.settings.recent_paths.remove(&host.endpoint);
        self.settings
            .pinned_tabs
            .retain(|p| p.endpoint != host.endpoint);
        self.settings
            .sidebar_host_filter
            .prune(&self.settings.hosts);
        // Menus and drags name hosts by position, which just shifted.
        drop(self.take_panel());
        self.drag = None;
        self.layer_drag = None;
        if self.active == index {
            self.active = 0;
        } else if self.active > index {
            self.active -= 1;
        }
        self.host_removed(&host.endpoint, removed, tx);
        self.unlink_orphaned_shared_hosts();
        self.update_visibility();
        self.save();
        self.update_title(tx);
        self.inform(format!(
            "Removed {}. Its sessions keep running there.",
            host.label
        ));
    }

    /// Rename a host or change its default shell in place. A new endpoint is another server:
    /// the old connection is dropped and the host reconnects under a new id.
    pub fn edit_host(
        &mut self,
        index: usize,
        label: String,
        endpoint: String,
        shell: Option<String>,
    ) {
        if index >= self.settings.hosts.len() {
            return;
        }
        if self.is_shared_managed(index)
            && (self.settings.hosts[index].label != label
                || self.settings.hosts[index].endpoint != endpoint)
        {
            let reason = self.shared_write_blocked(index).unwrap_or_else(|| {
                "Shared host edits must go through Edit host to update Rex's shared host list"
                    .into()
            });
            self.inform(format!(
                "{} cannot be edited directly: {reason}.",
                self.settings.hosts[index].label
            ));
            return;
        }
        if self.settings.hosts[index].endpoint != endpoint {
            self.stop_install_for_host(index);
        }
        let host = &mut self.settings.hosts[index];
        host.label = label;
        host.shell = shell;
        if host.endpoint != endpoint {
            host.remote_control = false;
            let old = std::mem::replace(&mut host.endpoint, endpoint.clone());
            let new_endpoint = self.settings.hosts[index].endpoint.clone();
            self.settings.sessions.remove(&old);
            // An endpoint edit means another machine, not a history migration; saved
            // workspace slots, pins and sidebar filter follow the edited host entry.
            self.settings.recent_paths.remove(&old);
            self.settings.rename_pinned_endpoint(&old, &new_endpoint);
            // Follow this host row's new endpoint in the sidebar filter so editing a
            // selected host does not make it vanish from the sidebar.
            self.settings
                .sidebar_host_filter
                .replace_endpoint(&old, &new_endpoint);
            self.settings
                .sidebar_host_filter
                .prune(&self.settings.hosts);
            self.unlink_orphaned_shared_hosts();
            let state = self.spawn_host(index, false);
            let new = state.id;
            let old_state = std::mem::replace(&mut self.hosts[index], state);
            let removed = old_state.id;
            self.forget_host(old_state);
            self.host_moved(&old, &endpoint, removed, new, &mut Tx::default());
            if self.active == index {
                self.clear_focus_history_walk();
                self.drag = None;
                self.layer_drag = None;
            }
            self.update_visibility();
        }
        self.save();
    }

    /// Pause or resume automatic retries for a saved `ssh://` host. Local to this client.
    pub(super) fn set_pause_retries(&mut self, index: usize, pause: bool) {
        let Some(host) = self.settings.hosts.get_mut(index) else {
            return;
        };
        if host.pause_retries == pause {
            return;
        }
        host.pause_retries = pause;
        self.send(index, HostCommand::PauseRetries(pause));
        self.save();
    }

    pub fn host_index(&self, id: HostId) -> Option<usize> {
        self.hosts.iter().position(|h| h.id == id)
    }

    /// The key of `block`'s terminal on the active host.
    pub fn term_key(&self, block: &str) -> (HostId, String) {
        (self.hosts[self.active].id, block.to_owned())
    }

    /// A host worker's wake: nothing when its host has been removed since.
    pub fn sync_host(&mut self, id: HostId, tx: &mut Tx) {
        if let Some(index) = self.host_index(id) {
            self.sync(index, tx);
            self.settle_session_link(tx);
        }
    }

    pub fn sync(&mut self, index: usize, tx: &mut Tx) {
        let activity_selection = self.activity_selection();
        let id = self.hosts[index].id;
        let old_session = self.hosts[index].model.selected.clone();
        let config_reloads;
        let (
            mut model,
            notices,
            clipboard,
            bells,
            client_actions,
            performs,
            prompt_events,
            shared_writes,
            view_fetches,
            session_close_checks,
        ) = {
            let mut shared = self.hosts[index]
                .connection
                .model
                .lock()
                .expect("host model");
            let notices = std::mem::take(&mut shared.notices);
            let clipboard = shared.clipboard.take();
            let bells = std::mem::take(&mut shared.bells);
            let client_actions = std::mem::take(&mut shared.client_actions);
            let performs = std::mem::take(&mut shared.performs);
            // Bootstrap can publish current-epoch prompt events before `connected` flips to
            // `true`; keep them buffered until connected so an intervening wake cannot drop them.
            let prompt_events = if shared.connected {
                std::mem::take(&mut shared.prompt_events)
            } else {
                let epoch = shared.connection_epoch;
                shared.prompt_events.retain(|e| e.epoch == epoch);
                std::collections::VecDeque::new()
            };
            let shared_writes = std::mem::take(&mut shared.shared_writes);
            let view_fetches = std::mem::take(&mut shared.view_fetches);
            let session_close_checks = std::mem::take(&mut shared.session_close_checks);
            config_reloads = std::mem::take(&mut shared.config_reloads);
            let mut cloned = shared.clone();
            cloned.prompt_events.clear();
            (
                cloned,
                notices,
                clipboard,
                bells,
                client_actions,
                performs,
                prompt_events,
                shared_writes,
                view_fetches,
                session_close_checks,
            )
        };
        for outcome in config_reloads {
            self.config_reload_ended(index, outcome);
        }
        let (slot_changed, slot_focus) = self.sync_slot_model(index, &mut model);
        model.view_fetches = view_fetches;
        for (block, connection) in &model.terminals {
            let key = (id, block.clone());
            // An undo can restore the same ID before the UI sees the intervening removal.
            if self.terminals.get(&key).is_none_or(|term| {
                !std::sync::Arc::ptr_eq(&term.connection.model, &connection.model)
            }) {
                let receiver = connection.wake.clone();
                let handle = self.handle.clone();
                let wake_key = key.clone();
                std::thread::Builder::new()
                    .name("rex-terminal".into())
                    .spawn(move || {
                        while receiver.recv().is_ok() {
                            let key = wake_key.clone();
                            handle.update(move |s, tx| s.terminal_woke(&key, tx));
                        }
                    })
                    .expect("terminal wake thread");
                let mut term = Term::new(connection.clone());
                term.set_cursor_style(self.settings.terminal.cursor_style.shape());
                term.set_local_echo(self.settings.terminal.local_echo);
                term.cache_images(self.images.as_ref());
                self.terminals.insert(key, term);
            }
        }
        self.terminals
            .retain(|(host, block), _| *host != id || model.terminals.contains_key(block));
        let endpoint = &self.settings.hosts[index].endpoint;
        let remembers = self.launch_endpoint.as_ref() != Some(endpoint);
        let changed_session =
            remembers && self.settings.sessions.get(endpoint) != model.selected.as_ref();
        if remembers && let Some(selected) = &model.selected {
            self.settings
                .sessions
                .insert(endpoint.clone(), selected.clone());
        }
        if model.theme_declared {
            self.note_theme_declared();
        }
        if index == self.active
            && (self.hosts[index].model.keymap_revision != model.keymap_revision
                || self.hosts[index].model.connected != model.connected
                || old_session != model.selected)
        {
            self.bindings.sequence.clear();
        }
        if let Some(snapshot) = &mut model.keymap
            && snapshot
                .resolved
                .bindings
                .iter()
                .any(|row| super::compatibility::unsupported(&row.binding.action).is_some())
        {
            super::actions::diagnose_compatibility(
                &mut std::sync::Arc::make_mut(snapshot).resolved,
            );
        }
        for merged in model.merged.values_mut() {
            if merged
                .resolved
                .bindings
                .iter()
                .any(|row| super::compatibility::unsupported(&row.binding.action).is_some())
            {
                super::actions::diagnose_compatibility(
                    &mut std::sync::Arc::make_mut(merged).resolved,
                );
            }
        }
        if self.settings.terminal.local_echo != rex_rune::settings::terminal::LocalEcho::Off {
            let old = &self.hosts[index].model;
            let boundary = !model.connected
                || old.connection_epoch != model.connection_epoch
                || old.selected != model.selected
                || old.focused() != model.focused()
                || old.window().map(|w| &w.window_id) != model.window().map(|w| &w.window_id);
            for ((host, block), term) in &mut self.terminals {
                if *host == id
                    && (boundary
                        || old.programs.get(block) != model.programs.get(block)
                        || old.foreground.get(block) != model.foreground.get(block)
                        || old.titles.get(block) != model.titles.get(block)
                        || old.executables.get(block) != model.executables.get(block)
                        || old.scripts.get(block) != model.scripts.get(block))
                {
                    term.clear_local_echo();
                }
            }
        }
        if !model.connected || model.connection_epoch != self.hosts[index].model.connection_epoch {
            self.hosts[index].session_close_checks.clear();
            if self.slots.in_workspace() {
                self.claimed.retain(|(host, _)| *host != id);
            }
        }
        if self.slots.in_workspace()
            && index == self.active
            && (old_session != model.selected
                || self.hosts[index].model.foreground_window != model.foreground_window)
        {
            self.forwarded.clear();
            self.bindings.sequence.clear();
        }
        if model.connected {
            // Once connected, a later drop is a failure to show.
            self.end_first_run();
        }
        self.hosts[index].model = model;
        self.publish_tailnet_relay();
        // Any host's keymap can change the map in effect on screen: this computer's is
        // layered over the others'.
        self.sync_merged();
        if let Some(slot) = slot_focus {
            // A server focus result can land in a sibling slot. Preserve the walk
            // that requested it, while clearing ordinary slot-local input state.
            let walk = self.focus_history.walk.take();
            self.focus_slot(slot, tx);
            self.focus_history.walk = walk;
        } else if slot_changed {
            self.send_slot_visibility();
        }
        self.settle_slot_navigation(index, tx);
        self.sync_pin(index, tx);
        if self.session_inspector_out_of_context() {
            self.close_panel(tx);
        }
        self.refresh_session_inspector_watches();
        if index == self.active {
            // The session, keymap revision or connection above is what a mode belongs to.
            self.revalidate_key_modes();
        }
        self.reconcile_copy_mode();
        self.reconcile_focus_history(index, tx);
        self.reconcile_clipboard_read(tx);
        for reply in session_close_checks {
            self.finish_session_close_check(index, reply, tx);
        }
        self.process_prompt_events(index, prompt_events, tx);
        self.announce_keymap_problems(index);
        if self.home_index() == Some(index) {
            // A merge that just arrived is another host's keymap, and its problems.
            for other in (0..self.hosts.len()).filter(|other| *other != index) {
                self.announce_keymap_problems(other);
            }
        }
        let now = std::time::Instant::now();
        self.poll_remote_navigation(now);
        self.poll_remote_mutes(now);
        for pending in performs {
            self.remote_perform(index, pending, tx);
        }
        let action_context = (
            self.active,
            self.model().selected.clone(),
            self.keymap_generation,
        );
        for queued in client_actions {
            // These actions need this person's own key or click, whatever a host returns.
            if super::actions::find(&queued.action.action).is_some_and(|s| s.requires_person()) {
                self.inform(if queued.action.action == super::server_page::STOP {
                    "Returned client action skipped: only the person at this computer can stop a server."
                } else if queued.action.action == super::ports::ACTION {
                    "Returned client action skipped: only the person at this computer can show listening ports."
                } else if queued.action.action == super::program_resume::ACTION {
                    "Returned client action skipped: only the person at this computer can show program resume."
                } else if queued.action.action == super::actions::UNDO_CLOSE {
                    "Returned client action skipped: only the person at this computer can undo a close."
                } else if queued.action.action == super::actions::FOCUS_HISTORY_REVERSE {
                    "Returned client action skipped: only the person at this computer can step through focus history."
                } else if queued.action.action == super::commands::CLOSE_SESSION {
                    "Returned client action skipped: only the person at this computer can close a session."
                } else if matches!(queued.action.action.as_str(),
                    super::actions::MOVE_TAB_PREVIOUS | super::actions::MOVE_TAB_NEXT) {
                    "Returned client action skipped: only the person at this computer can move a tab between sessions."
                } else if matches!(queued.action.action.as_str(),
                    super::slots::SPLIT_RIGHT | super::slots::SPLIT_DOWN | super::slots::CLOSE_SPLIT
                        | super::slots::SWAP_SLOTS | super::slots::EQUALIZE_SPLITS) {
                    "Returned client action skipped: only the person at this computer can rearrange workspace splits."
                } else if matches!(queued.action.action.as_str(),
                    super::slots::workspaces::NEW | super::slots::workspaces::RENAME
                        | super::slots::workspaces::DELETE | super::slots::workspaces::LEAVE
                        | super::slots::workspaces::GOTO) {
                    "Returned client action skipped: only the person at this computer can change workspaces."
                } else if matches!(queued.action.action.as_str(), super::pinned_tabs::PIN | super::pinned_tabs::GOTO) {
                    "Returned client action skipped: only the person at this computer can use pinned tabs."
                } else {
                    "Returned client action skipped: a host cannot start a download or open the path browser."
                });
                continue;
            }
            // Focus events following the reply may legitimately move to another pane.
            // Keep host/session/generation guards, and never act behind a popup or dialog.
            if self.panel.is_some()
                || index != action_context.0
                || queued.generation != action_context.2
                || queued
                    .session
                    .as_ref()
                    .is_some_and(|id| action_context.1.as_ref() != Some(id))
            {
                self.inform(
                    "Returned client action skipped because its workspace context changed.",
                );
                continue;
            }
            let args = queued.action.args.clone().unwrap_or(Value::Null);
            // A host's returned action is held to what its remote actions may do: in a
            // workspace it stays in the focused slot, never another slot's tab, and never
            // leaves the workspace.
            if queued.action.action == super::actions::SELECT_SESSION
                && self.slots.in_workspace()
                && self
                    .session_visit(index, &args)
                    .is_ok_and(|visit| self.slot_collision(self.slots.focused, &visit).is_some())
            {
                self.inform("Returned client action skipped: that tab is shown in another slot.");
                continue;
            }
            let host_id = self.hosts[index].id;
            self.with_close_confirmation(|s| {
                s.remote_dispatch = Some(host_id);
                super::actions::run(s, &queued.action.action, &args, tx);
                s.remote_dispatch = None;
            });
        }
        if let Some(copy) = clipboard
            && self.window_focused
            && self.panel.is_none()
            && index == self.active
            && rex_rune::connection::clipboard::accepts(
                &self.hosts[index].model,
                &copy.session,
                &copy.block,
            )
        {
            tx.copy(copy.text);
        }
        self.observe_navigation();
        self.ring_bells(index, bells);
        self.track_activity(index);
        self.restore_activity_selection(activity_selection);
        self.restore_row_selection();
        self.seed_ports_selection();
        self.seed_program_resume_selection();
        self.deliver_program_notices(index, notices);
        self.sync_layer_menu(tx);
        self.sync_layer_drag();
        self.sync_rearrange();
        if self
            .panel
            .as_ref()
            .and_then(|p| p.target.as_ref())
            .is_some_and(|t| t.host == index && !self.target_exists(t))
        {
            self.close_panel(tx);
            self.warn("That pane is no longer available.");
        }
        self.sync_tabs(index, tx);
        self.process_downloads(index, tx);
        self.process_directory(index);
        self.apply_shared_writes(shared_writes, tx);
        let Some(index) = self.host_index(id) else {
            return;
        };
        self.sync_shared_hosts(index, tx);
        // A shared row linked to or unlinked from this computer's socket changes who offers it.
        self.publish_tailnet_relay();
        let Some(index) = self.host_index(id) else {
            return;
        };
        if index == self.active && old_session != self.hosts[index].model.selected {
            self.drag = None;
            self.layer_drag = None;
        }
        if changed_session && self.hosts[index].model.selected.is_some() {
            self.save();
        }
        self.claim_visible();
        let cell = self.metrics().cell;
        for ((host, _), term) in self.terminals.iter_mut() {
            if *host == id {
                term.resize_if_owner(cell);
            }
        }
        self.sync_prefetch();
        self.update_title(tx);
    }

    /// Take size ownership of the panes on screen, as the native Rex apps and multiplexers
    /// do: once per pane while this window has focus, and again each time it comes forward.
    /// Another client taking a pane back is left alone until then (or until input here).
    /// A block this client cannot draw has nothing to own, and one that is down is claimed
    /// once it is back.
    pub fn claim_visible(&mut self) {
        let claimable = |b: &rexrs::api::session::LayerBlock| b.is_terminal_ui() && b.takes_calls();
        if !self.window_focused {
            return;
        }
        if self.slots.in_workspace() {
            let mut requests = Vec::new();
            for slot in &self.slots.leaves {
                let Some(cx) = self.slot_ctx(Some(slot.id)).filter(|cx| cx.model.connected) else {
                    continue;
                };
                let (Some(session), Some(window)) = (cx.session, cx.window) else {
                    continue;
                };
                let blocks: Vec<_> = window
                    .layers
                    .iter()
                    .flat_map(|layer| {
                        layer.blocks.iter().filter_map(|block| {
                            let id = block.block_id.as_ref()?;
                            (block.owner.is_none()
                                && claimable(block)
                                && cx.model.terminals.contains_key(id)
                                && rex_rune::layout::block_visible(window, layer, id)
                                && !self.claimed.contains(&cx.key(id)))
                            .then(|| id.clone())
                        })
                    })
                    .collect();
                if !blocks.is_empty() {
                    requests.push((cx.host, cx.host_id, session.to_owned(), blocks));
                }
            }
            for (host, id, session, blocks) in requests {
                self.claimed
                    .extend(blocks.iter().map(|block| (id, block.clone())));
                self.send(
                    host,
                    HostCommand::Claim {
                        session,
                        blocks,
                        mode: OwnMode::Request,
                    },
                );
            }
            return;
        }
        let model = &self.hosts[self.active].model;
        let Some(session) = model.selected.clone() else {
            return;
        };
        let Some(window) = model.window() else { return };
        let id = self.hosts[self.active].id;
        let blocks: Vec<String> = window
            .layers
            .iter()
            .flat_map(|l| &l.blocks)
            .filter(|b| claimable(b))
            .filter_map(|b| b.block_id.clone())
            .filter(|b| !self.claimed.contains(&(id, b.clone())))
            .collect();
        if blocks.is_empty() {
            return;
        }
        for b in &blocks {
            self.claimed.insert((id, b.clone()));
        }
        self.send(
            self.active,
            HostCommand::Claim {
                session,
                blocks,
                mode: OwnMode::Take,
            },
        );
    }

    /// Whether the window is drawn with rounded corners while it floats: the setting, where
    /// Rex draws the frame on a desktop that can show the desktop behind the corners.
    pub fn rounds_window(&self) -> bool {
        super::platform::chrome::ROUND_WINDOW
            && self.own_frame
            && self.settings.interface.rounded_window_corners
            && self.window_composited
    }

    /// Whether the window is made able to show the desktop behind it: rounded corners or a
    /// background opacity below 100% asked for where Rex can draw either.
    pub fn window_transparent(&self) -> bool {
        transparent_window(&self.settings, self.launch_background_opacity)
    }

    /// Asks the desktop again whether the window can show what is behind it. A
    /// compositing manager can start or stop while Rex runs, so this is asked whenever the
    /// window comes forward, and only while the setting is on.
    pub fn check_compositing(&mut self) {
        if self.window_transparent() {
            self.window_composited = super::platform::chrome::composited();
        }
    }

    pub fn window_focus(&mut self, focused: bool) {
        self.window_focused = focused;
        self.focus_generation = self.focus_generation.wrapping_add(1);
        for host in &self.hosts {
            host.connection
                .set_window_focus(focused, self.focus_generation);
        }
        self.sync_presence();
        self.bindings.sequence.clear();
        if focused {
            self.links.registration.focused();
            self.reload_shortcuts();
            self.check_compositing();
        } else {
            self.bindings.consumed.clear();
            self.forwarded.clear();
            self.held_option = OptionSides::NEITHER;
            self.composed_option = None;
            self.toolbar_reveal.clear_hover();
            // Coming back with the pointer where it was focuses nothing.
            self.pane_follow.forget();
        }
        if !focused {
            self.revoke_in_flight_clipboard_replies();
            if self.panel.as_ref().is_some_and(Panel::is_context_menu) {
                self.cancel_panel_quiet();
            }
            if self.is_clipboard_read_open() {
                self.dismiss_clipboard_read(None);
            }
            self.cancel_layer_drag();
            self.cancel_slot_drag();
            self.cancel_rearrange();
            for term in self.terminals.values_mut() {
                term.end_selection();
                term.clear_local_echo();
            }
        }
        if focused {
            self.claimed.clear();
            self.claim_visible();
            // Seeing the tab on screen can take its row out of an open Activity list.
            let selection = self.activity_selection();
            if self.slots.in_workspace() {
                for index in 0..self.hosts.len() {
                    if self
                        .slots
                        .leaves
                        .iter()
                        .any(|slot| slot.host == self.hosts[index].id)
                    {
                        self.track_activity(index);
                    }
                }
            } else {
                self.track_activity(self.active);
            }
            self.restore_activity_selection(selection);
        }
    }

    pub(super) fn keymap_declaration(&self) -> rex_rune::connection::keymap::Declaration {
        let overrides = self.settings.shortcut_file.overrides.clone();
        rex_rune::connection::keymap::Declaration {
            generation: self.keymap_generation,
            request: rexrs::api::client::Keymap::new()
                .actions(super::actions::declarations())
                .server_actions("all")
                .defaults([rex_rune::keymap::defaults()])
                .overrides(super::recorder::layers(&self.settings)),
            overrides,
        }
    }

    /// The innermost active key mode, while it still belongs to the host, session and keymap on
    /// screen. `input.rs` ends modes when any of those changes, and `revalidate_key_modes` does
    /// the same where the change happens, so a mode left on another host or session never
    /// names itself again on this one.
    pub fn key_mode(&self) -> Option<&str> {
        if *self.bindings.owner.as_ref()? != self.mode_owner() {
            return None;
        }
        self.bindings.modes.last().map(|(name, _)| name.as_str())
    }

    /// What a mode entered now would belong to.
    pub(super) fn mode_owner(&self) -> super::bindings::Owner {
        let model = self.model();
        super::bindings::Owner {
            host: self.hosts[self.active].id,
            session: model.selected.clone(),
            generation: self.keymap_generation,
            server_revision: model.keymap_revision,
            connected: model.connected,
            layer: self.keymap_for(self.active).layer,
        }
    }

    /// Enter a mode from an action the client accepted, by key or from a host's reply: the
    /// stack belongs to the host, session, keymap and connection on screen from that moment,
    /// so the name is drawn before the next key and never outlives them.
    pub(super) fn enter_key_mode(&mut self, name: &str, once: bool) {
        let owner = self.mode_owner();
        self.bindings.adopt_modes(owner);
        self.bindings.enter_mode(name, once);
    }

    /// End modes where their host, session, keymap or connection changes, rather than at the
    /// next key: the declared ownership rule reaches the state change itself.
    pub(super) fn revalidate_key_modes(&mut self) {
        if self.bindings.modes.is_empty() {
            return;
        }
        let owner = self.mode_owner();
        self.bindings.adopt_modes(owner);
    }

    /// The keymap in effect for the host on screen, this computer's config layered in
    /// where it applies; see [`Workspace::keymap_for`].
    pub fn effective_keymap(&self) -> &rex_rune::keymap::Resolved {
        self.keymap_for(self.active).resolved
    }

    /// The host on screen's own keymap reply: its actions and its config file.
    pub fn keymap_snapshot(&self) -> Option<&rex_rune::connection::keymap::Snapshot> {
        self.model()
            .keymap
            .as_deref()
            .filter(|k| self.model().connected && k.generation == self.keymap_generation)
    }

    /// The effective bindings in try order. Production paths ask for the hint of one
    /// action instead; tests compare the cache against this whole list.
    #[cfg(test)]
    pub fn effective_bindings(&self) -> Vec<&rex_rune::keymap::ResolvedBinding> {
        let map = self.effective_keymap();
        let cache = self.shortcut_hints();
        cache
            .effective()
            .iter()
            .map(|&index| &map.bindings[index])
            .collect()
    }

    /// The shortcut hint cache for the effective keymap as it is now, rebuilt when the
    /// host, connection, keymap identity or server revision behind it changes.
    pub(super) fn shortcut_hints(&self) -> std::cell::Ref<'_, super::keycaps::Cache> {
        let model = self.model();
        let snapshot = model
            .keymap
            .clone()
            .filter(|snapshot| model.connected && snapshot.generation == self.keymap_generation);
        let effective = self.keymap_for(self.active);
        let key = super::keycaps::Key {
            host: self.hosts[self.active].id,
            connected: model.connected,
            generation: self.keymap_generation,
            revision: model.keymap_revision,
            resolved: effective.resolved.id(),
            layer: effective.layer,
            // Holding the snapshot below keeps this pointer unique for as long as the
            // cache lives, so a replaced snapshot can never land on the same address.
            snapshot: snapshot
                .as_ref()
                .map_or(0, |snapshot| Arc::as_ptr(snapshot) as usize),
        };
        let current = {
            let cached = self.shortcut_cache.borrow();
            cached.as_ref().is_some_and(|cache| cache.key() == &key)
        };
        if !current {
            let cache =
                super::keycaps::Cache::new(key, effective.resolved, effective.scope, snapshot);
            *self.shortcut_cache.borrow_mut() = Some(cache);
        }
        std::cell::Ref::map(self.shortcut_cache.borrow(), |cached| {
            cached.as_ref().expect("shortcut cache built")
        })
    }

    fn announce_keymap_problems(&mut self, index: usize) {
        let model = &self.hosts[index].model;
        if !model.connected
            || model
                .keymap
                .as_ref()
                .is_none_or(|snapshot| snapshot.generation != self.keymap_generation)
        {
            return;
        }
        // The host's own reply is about a keymap that is about to be replaced.
        if self.merge_pending(index) {
            return;
        }
        // What the server said of the keymap in effect for this host's sessions, which is
        // this computer's reply while its config is layered in.
        let Some(reply) = self.keymap_for(index).reply else {
            return;
        };
        // Local parse diagnostics already produced one file notice, not one per host.
        let mut problems: Vec<_> = reply
            .diagnostics
            .iter()
            .filter(|d| d.source.as_deref() == Some("settings"))
            .map(|d| serde_json::to_string(d).expect("diagnostic"))
            .collect();
        problems.sort();
        problems.dedup();
        if problems.is_empty() {
            return;
        }
        let count = problems.len();
        if self.hosts[index].keymap_notices.insert(problems.join("\n")) {
            self.notify(format!(
                "{count} shortcut problem(s) on {}; see Settings → Shortcuts.",
                self.settings.hosts[index].label
            ));
        }
    }

    pub fn reload_shortcuts(&mut self) {
        let previous = self.settings.shortcut_file.overrides.clone();
        if !self.settings.shortcut_file.reload(&self.settings_path) {
            return;
        }
        if previous == self.settings.shortcut_file.overrides {
            return;
        }
        self.keymap_changed();
        if let Some(notice) = self.settings.shortcut_file.notice.take() {
            self.notify(notice);
        }
    }

    pub fn refresh_terminal(&mut self, key: &(HostId, String)) {
        let cell = self.metrics().cell;
        let forced = self.settings.terminal.cursor_force;
        if let Some(term) = self.terminals.get_mut(key) {
            let cursor = term.cursor_mark();
            term.refresh();
            term.cache_images(self.images.as_ref());
            term.resize_if_owner(cell);
            // Activity at the cursor, or a cursor that no longer blinks, is drawn at once.
            if term.cursor_mark() != cursor || !term.cursor_may_blink(forced, cell) {
                self.cursor_touched(key);
            }
        }
        self.reconcile_copy_mode_wake(key);
        self.place_find(key);
    }

    pub fn update_title(&mut self, tx: &mut Tx) {
        let model = &self.hosts[self.active].model;
        let focused = window_title(
            model
                .window()
                .map(|tab| super::activity::tab_name(model, tab, self.generated_titles()))
                .as_deref(),
            model.view().and_then(|v| v.label.as_deref()),
            &self.settings.hosts[self.active].label,
        );
        // A workspace names itself first, then its focused slot, if it shows anything.
        let title = match self.open_workspace() {
            Some(ws) if self.slots.is_empty_canvas() || model.selected.is_none() => {
                format!("{} · Rex", ws.name)
            }
            // Offline or opening: the host alone, and Rex once.
            Some(ws) if model.view().is_none() => format!(
                "{} · {} · Rex",
                ws.name, self.settings.hosts[self.active].label
            ),
            Some(ws) => format!("{} · {focused} · Rex", ws.name),
            None => focused,
        };
        if title != self.title {
            tx.set_title(title.clone());
            self.title = title;
        }
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.push_notice(text.into(), NoticeTone::Error);
    }

    pub fn inform(&mut self, text: impl Into<String>) {
        self.push_notice(text.into(), NoticeTone::Info);
    }

    pub(super) fn warn(&mut self, text: impl Into<String>) {
        self.push_notice(text.into(), NoticeTone::Warning);
    }

    /// Hand `uri` to the desktop's handler (`platform::open`), off the UI thread. A failure
    /// becomes a notice.
    pub fn open_link(&mut self, uri: String) {
        #[cfg(test)]
        self.opened_links.push(uri.clone());
        #[cfg(not(test))]
        self.open_desktop_link(uri);
    }

    #[cfg(not(test))]
    fn open_desktop_link(&mut self, uri: String) {
        let handle = self.handle.clone();
        let _ = std::thread::Builder::new()
            .name("rex-open-link".into())
            .spawn(move || {
                use super::platform::open;
                let Err(error) = open::run(open::command(&uri)) else {
                    return;
                };
                handle.update(move |s, _| s.notify(format!("Couldn't open {uri}: {error}")));
            });
    }

    /// Preserve the 640×480 layout floor while retaining the user's preferred zoom.
    pub fn ui_scale(&self) -> f32 {
        self.settings.ui_scale.min(
            (self.viewport[0] / 640.)
                .min(self.viewport[1] / 480.)
                .max(1.),
        )
    }

    /// The background opacity asked for: this launch's `--background-opacity`, else the
    /// saved one (`0.0..=1.0`).
    pub fn background_opacity_setting(&self) -> f32 {
        opacity_setting(&self.settings, self.launch_background_opacity)
    }

    /// The background opacity asked for, in whole percent, as Settings shows it.
    pub fn background_opacity_percent(&self) -> i32 {
        (self.background_opacity_setting() * 100.).round() as i32
    }

    /// The opacity the window's background is drawn with: what was asked for where the
    /// desktop shows what is behind the window, and opaque everywhere else (X11 without a
    /// compositing manager, macOS and Windows), where a translucent fill would only darken.
    pub fn background_opacity(&self) -> f32 {
        if super::platform::chrome::TRANSLUCENT_WINDOW && self.window_composited {
            self.background_opacity_setting()
        } else {
            1.
        }
    }

    /// Steps Background opacity (`step` -1 or 1) to the next multiple of 5% below or above
    /// the value asked for, unrounded, or back to 100% (`step` 0), saves it and ends this
    /// launch's `--background-opacity`.
    pub fn change_background_opacity(&mut self, step: i32, tx: &mut Tx) {
        // In steps of 5%, with a little slack so a saved 0.85 counts as exactly 85%.
        let steps = self.background_opacity_setting() * 20.;
        let percent = match step.signum() {
            0 => 100,
            1 => ((steps + 1e-3).floor() as i32 + 1) * 5,
            _ => ((steps - 1e-3).ceil() as i32 - 1) * 5,
        }
        .clamp(0, 100);
        self.launch_background_opacity = None;
        self.settings.interface.background_opacity = percent as f32 / 100.;
        self.save();
        tx.set_window_transparent(self.window_transparent());
        self.check_compositing();
        tx.instant();
    }

    pub fn change_ui_scale(&mut self, step: i32, tx: &mut Tx) {
        let percent = if step == 0 {
            100
        } else {
            (self.settings.ui_scale * 100.).round() as i32 + step * 10
        }
        .clamp(70, 150);
        let scale = percent as f32 / 100.;
        if scale != self.settings.ui_scale {
            self.settings.ui_scale = scale;
            self.save();
        }
        let effective = (self.ui_scale() * 100.).round() as i32;
        let suffix = if effective < percent {
            format!(" · showing {effective}% to fit this window")
        } else if percent == 150 {
            " · maximum".into()
        } else if percent == 70 {
            " · minimum".into()
        } else {
            String::new()
        };
        self.size_notice(format!("Zoom {percent}%{suffix}"));
        tx.instant();
    }

    /// Say a size change (interface zoom or terminal font) in one notice, replacing the last.
    pub(super) fn size_notice(&mut self, text: String) {
        if let Some(id) = self.zoom_notice.take() {
            self.dismiss_notice(id);
        }
        self.inform(text);
        self.zoom_notice = Some(self.next_notice);
    }

    fn push_notice(&mut self, text: String, tone: NoticeTone) {
        if self.notices.iter().any(|n| n.text == text) {
            return;
        }
        self.next_notice += 1;
        self.notices.push(Notice {
            id: self.next_notice,
            text,
            tone,
            sticky: tone == NoticeTone::Error,
            at: std::time::Instant::now(),
        });
        if self.notices.len() > 3 {
            let oldest = self.notices.iter().position(|n| !n.sticky).unwrap_or(0);
            self.notices.remove(oldest);
        }
    }

    pub fn expire_notices(&mut self) -> bool {
        let before = self.notices.len();
        self.notices
            .retain(|n| n.sticky || n.at.elapsed() < std::time::Duration::from_secs(6));
        before != self.notices.len()
    }

    pub fn dismiss_notice(&mut self, id: u64) {
        self.notices.retain(|n| n.id != id);
    }

    pub fn dismiss_host_notice(&mut self, host: usize) {
        self.hosts[host]
            .connection
            .model
            .lock()
            .expect("host model")
            .notice = None;
        self.hosts[host].model.notice = None;
    }

    /// Keep window points, not zoomed content points. Maximizing or full screen leaves the
    /// saved normal size alone and cancels any pending save from the preceding resize.
    pub fn window_resized(&mut self, size: [f32; 2], maximized: bool, full_screen: bool) {
        self.viewport = size;
        self.window_full_screen = full_screen;
        if maximized
            || self.in_full_screen()
            || self.settings.window_size == Some(size.map(f32::round))
        {
            self.resized = None;
            return;
        }
        if self.resized.is_none() {
            self.handle.wake();
        }
        self.resized = Some(std::time::Instant::now());
    }

    /// Where the traffic lights end, `leading` window points in from the window's edge of a
    /// title bar `height` tall: none in full screen.
    pub fn traffic_lights(&mut self, leading: f32, height: f32) {
        self.title_inset = leading;
        self.full_screen = height > 0. && leading == 0.;
        if self.full_screen {
            // The resize into full screen can come a frame before the traffic lights go.
            self.resized = None;
        }
    }

    /// Whether the window is full screen, as the window or its traffic lights say.
    pub fn in_full_screen(&self) -> bool {
        self.full_screen || self.window_full_screen
    }

    /// Reads and watches the layout on the main thread for the Automatic setting.
    pub fn sync_option_layout(&mut self) {
        if !self.option_choice {
            return;
        }
        // Tests never read or watch the real layout; they set `us_layout`.
        if self.us_layout.is_none() && !cfg!(test) {
            let handle = self.handle.clone();
            super::platform::keys::watch_layout(move || {
                handle.update(|s, _| s.us_layout = Some(super::platform::keys::us_layout()));
            });
        }
        if self.us_layout.is_none() {
            self.us_layout = Some(cfg!(test) || super::platform::keys::us_layout());
        }
    }

    pub fn terminal_option_as_alt(&self) -> rune::OptionAsAlt {
        if !self.option_choice {
            return rune::OptionAsAlt::None;
        }
        match self
            .settings
            .terminal
            .option_key
            .alt_sides(self.us_layout != Some(false))
        {
            OptionSides::BOTH => rune::OptionAsAlt::Both,
            OptionSides::LEFT => rune::OptionAsAlt::Left,
            OptionSides::RIGHT => rune::OptionAsAlt::Right,
            _ => rune::OptionAsAlt::None,
        }
    }

    pub fn option_composes(&self) -> bool {
        self.option_choice
            && !self
                .settings
                .terminal
                .option_key
                .alt_sides(self.us_layout != Some(false))
                .alt_with(self.held_option)
    }

    /// A drag writes preferences once, after the window has kept its size for a second.
    pub fn save_window_size(&mut self) -> Option<std::time::Duration> {
        const SETTLE: std::time::Duration = std::time::Duration::from_secs(1);
        let left = SETTLE.saturating_sub(self.resized?.elapsed());
        if !left.is_zero() {
            return Some(left);
        }
        self.resized = None;
        self.settings.window_size = Some(self.viewport.map(f32::round));
        self.save();
        None
    }

    pub fn save(&mut self) {
        self.settings.last_host = self
            .settings
            .hosts
            .get(self.active)
            .map(|h| h.endpoint.clone());
        self.settings.sidebar_width = self.sidebar.width();
        self.settings.sidebar_open = self.sidebar.is_open();
        if !self.settings.only_builtin_local_host() {
            // A host was added, edited or removed, or something was chosen for it.
            self.end_first_run();
        }
        if let Err(error) = self.settings.save_merged(&self.settings_path) {
            self.notify(format!("Preferences not saved: {error:#}"));
        }
        self.sync_prefetch();
    }

    /// Ask each host for the views of the sessions whose tabs the sidebar lists: those of
    /// expanded hosts, while the sidebar is open with Sidebar tab position.
    pub fn sync_prefetch(&mut self) {
        // By state projects the status sweep as it arrives. Only the session
        // tree asks the worker to prefetch particular layouts.
        let listing = self.sidebar_tabs() && !self.by_state();
        for index in 0..self.hosts.len() {
            let wanted: HashSet<String> = if listing
                && !self.settings.hosts[index].collapsed
                && self.host_visible_in_sidebar(index)
            {
                let sessions = &self.hosts[index].model.sessions;
                sessions.iter().map(|s| s.session_id.clone()).collect()
            } else {
                HashSet::new()
            };
            if wanted != self.hosts[index].prefetch {
                self.hosts[index].prefetch = wanted.clone();
                self.send(index, HostCommand::PrefetchViews(wanted));
            }
        }
    }

    pub fn model(&self) -> &HostModel {
        &self.hosts[self.active].model
    }

    pub fn focused_block(&self) -> Option<String> {
        self.model().focused().map(str::to_owned)
    }

    pub fn focused_key(&self) -> Option<(HostId, String)> {
        Some(self.term_key(self.model().focused()?))
    }

    pub fn active_terminal(&self) -> Option<&Term> {
        self.terminals.get(&self.term_key(&self.focused_block()?))
    }

    pub fn active_terminal_mut(&mut self) -> Option<&mut Term> {
        let key = self.term_key(&self.focused_block()?);
        self.terminals.get_mut(&key)
    }

    /// Opens the focused terminal's search field, or gives it back the keyboard.
    pub fn open_search(&mut self) {
        self.cancel_slot_drag();
        self.clear_focus_history_walk();
        self.cancel_layer_drag();
        self.cancel_rearrange();
        if self.in_copy_mode() {
            self.open_copy_mode_search(super::copy_mode::SearchDirection::Forward);
            return;
        }
        if let Some(term) = self.active_terminal_mut() {
            term.clear_local_echo();
            term.search.get_or_insert_with(|| TextEdit::new("")).focused = true;
        }
    }

    /// A terminal's search field. Rune may write back to a field its own key just closed
    /// (Escape), so a closed field's writes land in a scratch edit.
    pub fn search_input(&mut self, key: &(HostId, String)) -> &mut TextEdit {
        match self.terminals.get_mut(key).and_then(|t| t.search.as_mut()) {
            Some(edit) => edit,
            None => &mut self.scratch,
        }
    }

    pub fn search_changed(&mut self, key: &(HostId, String)) {
        if let Some(term) = self.terminals.get_mut(key)
            && let Some(needle) = term.search.as_ref().map(|edit| edit.text.clone())
        {
            term.send(Command::Search(needle));
        }
    }

    /// Closes a terminal's search field and its highlights; the keyboard goes back to the
    /// focused terminal.
    pub fn close_search(&mut self, key: &(HostId, String), tx: &mut Tx) {
        if let Some(term) = self.terminals.get_mut(key)
            && let Some(edit) = term.search.take()
        {
            // Find next and Find previous bring the bar back on this text, in its home corner.
            term.find.corner = Default::default();
            if !edit.text.is_empty() {
                term.find.last = edit.text.clone();
            }
            term.send(Command::Search(String::new()));
        }
        tx.blur();
    }

    pub fn send(&mut self, index: usize, command: HostCommand) {
        if matches!(
            &command,
            HostCommand::Navigate { .. }
                | HostCommand::Select(_)
                | HostCommand::RestoreSelected(_)
                | HostCommand::ReverseFocusHistory { .. }
                | HostCommand::Close { .. }
                | HostCommand::Reconnect
                | HostCommand::NewTerminal { .. }
                | HostCommand::CreateSession { .. }
        ) || matches!(
            &command,
            HostCommand::Request { method, .. }
                if method.starts_with("session.focus")
                    || matches!(
                        method.as_str(),
                        "session.new_window"
                            | "session.new_split"
                            | "session.new_layer"
                            | "session.zoom_block"
                            | "session.move_block"
                    )
        ) {
            self.revoke_in_flight_clipboard_replies();
        }
        if matches!(command, HostCommand::Reconnect) {
            // Asked to connect: from now on a failure says so.
            self.end_first_run();
        }
        if self.hosts[index].connection.commands.send(command).is_err() {
            self.notify("Host worker stopped. Restart Rex to reconnect.");
        }
    }

    /// Focuses `key` on its host and revokes any in-flight clipboard replies first.
    pub(super) fn focus_terminal(&mut self, key: &(HostId, String)) -> bool {
        self.revoke_in_flight_clipboard_replies();
        self.terminals
            .get(key)
            .is_some_and(|t| t.connection.commands.focus().is_ok())
    }

    pub fn request(&mut self, method: &str, mut payload: Value) {
        self.clear_focus_history_walk();
        if method.starts_with("session.focus") {
            self.cancel_rearrange();
            self.exit_copy_mode();
            self.bindings.sequence.clear();
        }
        let Some(session) = self.model().selected.clone() else {
            return;
        };
        payload["session_id"] = json!(session);
        self.send(
            self.active,
            HostCommand::Request {
                method: method.into(),
                payload,
            },
        );
    }

    /// The shell new terminals on `host` start, if the user chose one.
    pub fn shell(&self, host: usize) -> Option<&str> {
        self.settings.hosts[host].shell.as_deref()
    }

    /// Keep the source host/session/block captured by the action, including pane-menu targets.
    pub(super) fn open_terminal(
        &mut self,
        host: usize,
        method: &str,
        mut payload: Value,
        session: &str,
        cwd_from: Option<&str>,
    ) {
        payload["session_id"] = json!(session);
        let method = method.into();
        let command = match cwd_from {
            Some(block) => HostCommand::NewTerminal {
                method,
                payload,
                cwd_from: block.into(),
            },
            None => HostCommand::Request { method, payload },
        };
        self.send(host, command);
    }

    /// One new terminal for `host`: its default shell, with the declared theme unless the
    /// host refused themes.
    pub fn new_terminal(&mut self, host: usize) -> Value {
        let theme = self
            .term_theme
            .as_ref()
            .filter(|_| !self.hosts[host].model.themes_unsupported)
            .map(TerminalTheme::args);
        if theme.is_some() {
            self.note_theme_declared();
        }
        shell_layout(self.shell(host), theme.as_ref())
    }

    pub fn term_colors(&self) -> TermColors {
        TermColors::of(self.term_theme.as_ref(), &self.chrome.palette)
            .with_selection(super::term::SelectionLook::of(&self.settings.terminal))
            .with_program_background(self.settings.terminal.keep_program_background)
            .with_transparent_cell_bg(
                self.background_opacity() < 1.0 && self.settings.interface.background_opacity_cells,
            )
            .with_translucent_window(self.background_opacity() < 1.0)
    }

    /// Declare the theme the user chose, `choice`, from now on, on every host, and remember
    /// it; chrome palettes leave it alone from then on. Nothing changes when the theme can't
    /// be read.
    pub fn apply_theme(&mut self, choice: TerminalThemeChoice) -> anyhow::Result<()> {
        self.term_theme = self
            .theme_dirs
            .resolve(&choice, &self.chrome.active_theme(&self.settings).terminal)?;
        self.settings.terminal_theme = choice;
        self.settings.terminal_theme_chosen = true;
        self.save();
        self.declare_theme();
        Ok(())
    }

    /// What every host declares to the blocks this client may theme: the chosen theme, or
    /// without one, Rex's own colours once this client has ever declared a theme, since Rex
    /// keeps a client's last declaration per block across launches.
    pub fn declared_theme(&self) -> Option<SetTheme> {
        if self.settings.terminal_theme == TerminalThemeChoice::FollowChrome
            && self.chrome.waiting_for_system(&self.settings)
        {
            return None;
        }
        match &self.term_theme {
            Some(theme) => Some(theme.args()),
            None => self.settings.terminal_theme_declared.then(SetTheme::new),
        }
    }

    pub(super) fn declare_theme(&mut self) {
        let args = self.declared_theme();
        for index in 0..self.hosts.len() {
            self.send(index, HostCommand::Theme(args.clone()));
        }
    }

    /// Remember for good that a theme reached a server, so Follow server resets from now on.
    fn note_theme_declared(&mut self) {
        if !self.settings.terminal_theme_declared {
            self.settings.terminal_theme_declared = true;
            self.save();
            if self.term_theme.is_none() {
                self.declare_theme();
            }
        }
    }

    /// The Theme setting's name for `choice`.
    pub fn theme_label(choice: &TerminalThemeChoice) -> &str {
        match choice {
            TerminalThemeChoice::FollowServer => "Follow server",
            TerminalThemeChoice::RexDefault => "Rex default colours",
            TerminalThemeChoice::FollowChrome => "Follow chrome",
            TerminalThemeChoice::Named(id) => {
                rex_rune::terminal_theme::builtin(id).map_or(id, |b| b.name)
            }
        }
    }

    /// A live terminal just took typing from this window: a key press or repeat sent as
    /// `client.key`, a `pane.send_key` key's press, composed text, or a paste (the clipboard, the
    /// primary selection, Insert path and Go to directory). Call it only once the terminal
    /// accepted the input. It starts the pause remote navigation waits for.
    ///
    /// Not typing, and never recorded here: a key a shortcut, popup or field took; a key's
    /// release, which follows a press that was recorded; Caps Lock and Num Lock, pressed or
    /// sent by `pane.send_key`, which switch a lock; pointer input (mouse reports and wheel turns, including the arrow
    /// keys a wheel turn becomes on the alternate screen); and dropped or pasted files,
    /// whose paths Rex types itself into the pane the upload named.
    pub(super) fn typed_into_terminal(&mut self) {
        self.last_terminal_input = Some(std::time::Instant::now());
        self.cursor_blink.typed();
    }

    pub fn terminal_command(&mut self, key: &(HostId, String), command: Command) {
        // A pane's Retry has no stream to resume while its host waits to be asked.
        if matches!(command, Command::Reconnect)
            && let Some(host) = self.host_index(key.0)
            && self.hosts[host].model.awaits_retry()
        {
            self.send(host, HostCommand::Reconnect);
            return;
        }
        if let Some(term) = self.terminals.get_mut(key) {
            term.send(command);
        }
    }

    pub fn select(&mut self, host: usize, id: String, tx: &mut Tx) {
        self.select_visit(host, id, tx);
    }

    pub fn activate_host(&mut self, host: usize, tx: &mut Tx) {
        self.revoke_in_flight_clipboard_replies();
        self.leave_for_server(tx);
        self.clear_focus_history_walk();
        self.exit_copy_mode();
        self.bindings.sequence.clear();
        self.observe_navigation();
        self.navigation.cancel();
        self.settings.hosts[host].collapsed = false;
        self.leave_pairing_host(host);
        self.active = host;
        self.drag = None;
        self.layer_drag = None;
        self.update_visibility();
        self.observe_navigation();
        self.save();
        self.update_title(tx);
    }

    /// Every active-host transition calls this. A key mode belongs to the host it was entered
    /// on, so it ends here rather than at the next key: switching away and back must not bring
    /// back a mode nobody entered again.
    pub fn update_visibility(&mut self) {
        self.reconcile_in_flight_clipboard_replies();
        self.sync_presence();
        self.cancel_rearrange();
        self.revalidate_key_modes();
        self.sync_merged();
        if self.session_inspector_out_of_context() {
            self.cancel_panel_quiet();
        }
        for term in self.terminals.values_mut() {
            term.clear_local_echo();
            term.end_selection();
        }
        if self.slots.in_workspace() {
            self.send_slot_visibility();
            return;
        }
        for index in 0..self.hosts.len() {
            self.send(index, HostCommand::Visibility(index == self.active));
        }
    }

    pub fn select_window(&mut self, host: usize, session: String, window: String, tx: &mut Tx) {
        self.observe_navigation();
        self.navigate_to(
            super::navigation::Visit {
                host: self.hosts[host].id,
                session,
                window: Some(window),
            },
            tx,
        );
    }

    /// Both sidebar positions return tabs to the toolbar when the sidebar closes.
    pub fn sidebar_tabs(&self) -> bool {
        self.settings.vertical_tabs && self.sidebar.is_open()
    }

    pub fn by_state(&self) -> bool {
        self.sidebar.is_open() && self.settings.tab_position() == TabPosition::ByState
    }

    /// Whether the sidebar lists saved host `index` under the current host filter. The active
    /// host is always listed, so the sidebar never hides where the person is; a hidden host
    /// keeps reconnecting in the background and comes back as soon as it is online.
    pub fn host_visible_in_sidebar(&self, index: usize) -> bool {
        if index == self.active {
            return true;
        }
        match &self.settings.sidebar_host_filter {
            HostFilter::All => true,
            HostFilter::Online => self.hosts[index].model.connected,
            HostFilter::Selected(_) => self
                .settings
                .sidebar_host_filter
                .includes(&self.settings.hosts[index].endpoint),
        }
    }

    /// Open the sidebar's host filter list against its button.
    pub fn open_host_filter(&mut self, tx: &mut Tx) {
        self.open_panel(PanelKind::HostFilter, "Filter hosts", &[]);
        let entries = self.entries();
        let current = entries.iter().position(|entry| entry.current);
        if let Some(panel) = self.panel.as_mut().filter(|p| p.is_list()) {
            panel.anchor_to = Some("sidebar-host-filter".to_owned());
            if let Some(current) = current {
                panel.selected = current;
                panel.reveal = current != 0;
                panel.row = entries[current]
                    .id
                    .as_deref()
                    .map(|id| (current, id.to_owned()));
            }
        }
        tx.instant();
    }

    /// Apply a host filter, save it, and leave the list. The sidebar updates on this frame.
    pub fn set_host_filter(&mut self, filter: HostFilter, tx: &mut Tx) {
        if self.settings.sidebar_host_filter != filter {
            self.settings.sidebar_host_filter = filter;
            self.sync_prefetch();
            self.save();
        }
        if self.panel.is_some() {
            self.close_panel(tx);
        } else {
            tx.instant();
        }
    }

    /// Check or uncheck one saved host in an open filter list, keeping the list open. From
    /// All or Online, the first check starts a selection of that host alone.
    pub fn toggle_host_filter(&mut self, host: usize) {
        if host >= self.settings.hosts.len() {
            return;
        }
        let endpoint = self.settings.hosts[host].endpoint.clone();
        let mut set = match &self.settings.sidebar_host_filter {
            HostFilter::Selected(set) => set.clone(),
            HostFilter::All | HostFilter::Online => BTreeSet::new(),
        };
        if set
            .iter()
            .any(|saved| rex_rune::hosts::same_endpoint(saved, &endpoint))
        {
            set.retain(|saved| !rex_rune::hosts::same_endpoint(saved, &endpoint));
        } else {
            set.insert(endpoint);
        }
        let filter = if set.is_empty() {
            HostFilter::All
        } else {
            HostFilter::Selected(set)
        };
        if self.settings.sidebar_host_filter != filter {
            self.settings.sidebar_host_filter = filter;
            self.sync_prefetch();
            self.save();
        }
    }

    #[cfg(test)]
    pub fn set_vertical_tabs(&mut self, vertical: bool) {
        self.set_tab_position(if vertical {
            TabPosition::Sidebar
        } else {
            TabPosition::Top
        });
    }

    pub fn set_tab_position(&mut self, position: TabPosition) {
        self.cancel_rearrange();
        self.settings.set_tab_position(position);
        if position != TabPosition::Top {
            self.sidebar.set_open(true);
        }
        self.save();
    }

    pub fn toggle_sidebar(&mut self) {
        self.clear_focus_history_walk();
        self.cancel_rearrange();
        self.sidebar.toggle();
        self.save();
    }

    pub fn perform(&mut self, action: Intent, tx: &mut Tx) {
        // Refused while Settings → Experimental is off, before anything else moves: the panel,
        // the focus history walk and a pending pin stay as they were.
        let experimental = match &action {
            Intent::SlotPicker(_)
            | Intent::SlotTarget(..)
            | Intent::SlotAction(..)
            | Intent::CloseSlot(_)
            | Intent::OpenInSplit(..)
            | Intent::GoPinned(..)
            | Intent::Unpin(_)
            | Intent::GotoWorkspace(..)
            | Intent::WorkspaceRow(..)
            | Intent::NewWorkspaceFromView
            | Intent::AddToWorkspace(..)
            | Intent::AddToWorkspaceMenu(_)
            | Intent::Window(
                _,
                super::tabs::TabAction::Pin
                | super::tabs::TabAction::OpenInSplitRight
                | super::tabs::TabAction::OpenInSplitDown,
            ) => true,
            // By name alone: arguments are checked later, after panels close.
            Intent::ClientAction(name, _) => {
                super::actions::find(name).is_some_and(|spec| spec.is_experimental())
            }
            _ => false,
        };
        if experimental && !self.require_multi_server() {
            return;
        }
        if !matches!(
            action,
            Intent::ClientAction(super::actions::FOCUS_HISTORY_REVERSE, _)
        ) {
            self.clear_focus_history_walk();
        }
        // Applying a theme goes back to Settings itself; copying a port keeps the list open.
        if !action.opens_followup()
            && !matches!(
                action,
                Intent::Port(_)
                    | Intent::InspectProgramResume
                    | Intent::Theme(_)
                    | Intent::Chrome(_)
                    | Intent::SshAgent(_)
                    | Intent::Choose(_)
                    | Intent::Shortcuts(_)
                    | Intent::Font(_)
                    | Intent::HostFilterToggle(_)
            )
            && self.panel.is_some()
        {
            self.close_panel(tx);
        }
        // Only pane actions carry a captured pane, and session actions a captured session,
        // into the panel they open.
        if let Some(panel) = &mut self.panel {
            if !matches!(
                action,
                Intent::Pane(..)
                    | Intent::LayerMenu(_)
                    | Intent::MovePaneTo(_)
                    | Intent::InsertPath(_)
            ) {
                panel.target = None;
            }
            if !matches!(action, Intent::Session(..)) {
                panel.session = None;
            }
        }
        match action {
            Intent::SlotPicker(id) => self.open_slot_picker(id),
            Intent::SlotAction(menu, action) => self.slot_action(&menu, action, tx),
            Intent::SlotTarget(id, visit) => self.choose_slot(id, visit, tx),
            Intent::CloseSlot(id) => self.close_workspace_split(id, tx),
            Intent::OpenInSplit(visit, axis) => self.open_in_split(visit, axis, tx),
            Intent::GoPinned(_, pin) => self.goto_pin(&pin, tx),
            Intent::Unpin(pin) => self.unpin(&pin),
            Intent::GotoWorkspace(_, id) => self.enter_workspace(&id, tx),
            Intent::WorkspaceRow(id, action) => self.workspace_action(&id, action, tx),
            Intent::NewWorkspaceFromView => self.new_workspace_from_view(tx),
            Intent::AddToWorkspace(visit, to) => self.add_to_workspace(visit, to, tx),
            Intent::AddToWorkspaceMenu(visit) => self.open_add_to_workspace(visit),
            // The switcher's Enter and a session menu's Switch to session: one server's view.
            Intent::Select(host, id) => {
                self.leave_for_server(tx);
                self.select(host, id, tx)
            }
            Intent::ActivityTab(target) => self.choose_activity(target, tx),
            Intent::Port(key) => self.use_port(&key, super::ports::PortAction::Copy, tx),
            Intent::InspectProgramResume => {}
            Intent::Tab(id) => {
                if let Some(session) = self.model().selected.clone() {
                    self.select_window(self.active, session, id, tx);
                }
            }
            Intent::ClientAction(name, args) => {
                super::actions::run(self, name, &args, tx);
            }
            Intent::Switcher => self.picker(true),
            Intent::InsertPath(index) => self.insert_path(index, tx),
            Intent::NewSession => self.create_session(self.active, None, tx),
            Intent::CreateOn(host, name) => self.create_session(host, name, tx),
            Intent::SwitchHost(host) => {
                self.close_panel(tx);
                self.activate_host(host, tx);
            }
            Intent::MovePaneTo(id) => self.move_pane_to_tab(&id, tx),
            Intent::ChooseHost(query) => {
                let title = if query.is_empty() {
                    "Create session on…".to_owned()
                } else {
                    format!("Create \"{query}\" on…")
                };
                self.open_panel(PanelKind::Hosts(query), &title, &[])
            }
            Intent::RetryHost(host) => self.send(host, HostCommand::Reconnect),
            Intent::PauseRetries(id, pause) => {
                if let Some(host) = self.host_index(id) {
                    self.set_pause_retries(host, pause);
                }
            }
            Intent::OpenHostFilter => self.open_host_filter(tx),
            Intent::HostFilterAll => self.set_host_filter(HostFilter::All, tx),
            Intent::HostFilterOnline => self.set_host_filter(HostFilter::Online, tx),
            Intent::HostFilterSolo(host) => {
                if let Some(host) = self.settings.hosts.get(host) {
                    let filter = HostFilter::Selected(BTreeSet::from([host.endpoint.clone()]));
                    self.set_host_filter(filter, tx);
                }
            }
            Intent::HostFilterToggle(host) => {
                self.toggle_host_filter(host);
                tx.instant();
            }
            Intent::ChooseTheme => {
                // Read each file once on open. Filtering and repainting just look up colours.
                (self.themes, self.theme_swatches) = self
                    .theme_dirs
                    .read_all()
                    .into_iter()
                    .map(|(info, term)| {
                        let palette = rex_rune::chrome_theme::derive::derive_from_terminal(
                            &term,
                            &Default::default(),
                        );
                        let swatch = (info.name.clone(), [palette.ground, palette.accent]);
                        (info, swatch)
                    })
                    .unzip();
                self.open_panel(
                    PanelKind::Themes,
                    "Terminal theme",
                    &[("", "Filter themes…", "")],
                );
                if let Some(current) = self.entries().iter().position(|e| e.current) {
                    let panel = self.panel.as_mut().unwrap();
                    panel.selected = current;
                    panel.reveal = true;
                }
            }
            Intent::ChooseChrome => self.open_chromes(self.current_chrome_slot(), tx),
            Intent::ChooseChromeSlot(slot) => self.open_chromes(slot, tx),
            Intent::ChooseSshAgent => self.open_ssh_agents(),
            Intent::SshAgent(agent) => {
                self.select_ssh_agent(agent);
                match self.settings_back() {
                    Some(back) => self.panel = Some(back),
                    None => self.close_panel(tx),
                }
            }
            Intent::SshAgentCustom => self.open_ssh_agent_custom(),
            Intent::Choose(index) => self.choose(index, tx),
            Intent::Chrome(chrome) => {
                self.set_chrome(chrome, tx);
                match self.settings_back() {
                    Some(back) => self.panel = Some(back),
                    None => self.close_panel(tx),
                }
            }
            Intent::Theme(choice) => match self.apply_theme(choice) {
                Ok(()) => match self.settings_back() {
                    Some(back) => self.panel = Some(back),
                    None => self.close_panel(tx),
                },
                Err(error) => self.notify(format!("{error:#}")),
            },
            Intent::Fonts => self.open_fonts(super::font_picker::FontPurpose::Terminal),
            Intent::AddFallback => self.open_fonts(super::font_picker::FontPurpose::Fallback),
            Intent::Font(family) => self.pick_font(family, tx),
            Intent::RemoteControl(host) => self.toggle_remote_control(host),
            Intent::ClientLabel => {
                let label = self.settings.client_label();
                self.open_panel(
                    PanelKind::Form(Form::ClientLabel),
                    "Client label",
                    &[("Label", "Name this computer in Rex client lists", &label)],
                );
            }
            Intent::HostShell(host) => {
                let title = format!("Default shell on {}", self.settings.hosts[host].label);
                let shell = self.shell(host).unwrap_or_default().to_owned();
                self.open_panel(
                    PanelKind::Form(Form::HostShell(host)),
                    &title,
                    &[("Shell", "Server default, e.g. zsh or /bin/zsh", &shell)],
                );
            }
            Intent::DownloadFolder => {
                let text = self.download_folder_text();
                self.open_panel(
                    PanelKind::Form(Form::DownloadFolder),
                    "Download folder",
                    &[("Folder", "/path/to/folder or ~/folder", &text)],
                );
            }
            Intent::Pane(target, action) => self.pane_action(target, action, tx),
            Intent::Layer(target, action) => self.layer_action(target, action),
            Intent::LayerMenu(target) => self.layer_menu(target),
            Intent::Session(target, action) => self.session_action(target, action, tx),
            Intent::AddHost => self.open_add_host(),
            Intent::StartSsh(host) => self.preview_ssh_start(host),
            Intent::InstallSsh(host) => self.preview_ssh_install(host),
            Intent::HostKey(host) => self.preview_host_key(host),
            Intent::AddMachine(index) => self.add_machine(index, tx),
            Intent::MachineForm(index) => self.machine_form(index),
            Intent::AddHostManually => {
                let save_shared = self.can_save_shared_host();
                self.open_panel(
                    PanelKind::Form(Form::AddHost),
                    "Add host by endpoint",
                    &[
                        ("Host name", "my-host", ""),
                        (
                            "Endpoint",
                            "https://host.example.ts.net, ssh://user@host[/socket] or unix:///path",
                            "",
                        ),
                    ],
                );
                if let Some(panel) = &mut self.panel {
                    panel.save_shared = save_shared;
                }
            }
            Intent::NewWindow => {
                self.exit_copy_mode();
                if let Some(session) = self.model().selected.clone() {
                    let from = self.focused_block();
                    let layout = self.new_terminal(self.active);
                    // No `window_label`: a label sent here reads as a chosen name to other
                    // Rex clients, which would then show it instead of the tab's directory
                    // or program (#523).
                    let payload = json!({"layout":layout,"focus":true});
                    self.open_terminal(
                        self.active,
                        "session.new_window",
                        payload,
                        &session,
                        from.as_deref(),
                    );
                }
            }
            Intent::Split(direction) => {
                self.exit_copy_mode();
                if let (Some(session), Some(block)) =
                    (self.model().selected.clone(), self.focused_block())
                {
                    let layout = self.new_terminal(self.active);
                    let payload = self.split_payload(self.active, &block, direction, layout);
                    self.open_terminal(
                        self.active,
                        "session.new_split",
                        payload,
                        &session,
                        Some(&block),
                    );
                }
            }
            Intent::RenameSession => {
                let label = self
                    .model()
                    .view()
                    .and_then(|v| v.label.clone())
                    .unwrap_or_default();
                self.open_panel(
                    PanelKind::Form(Form::RenameSession(None)),
                    "Rename session",
                    &[("Session name", "", &label)],
                );
            }
            Intent::RenameWindow(id) => {
                if let Some(target) = self.current_tab(&id) {
                    self.tab_action(target, super::tabs::TabAction::Rename, tx);
                }
            }
            // A tab of the session on screen is named in its confirmation (`tabs.rs`).
            Intent::CloseWindow(id) => match self.current_tab(&id) {
                Some(target) => self.tab_action(target, super::tabs::TabAction::Close, tx),
                None => self.confirm(
                    "Close this tab?",
                    "session.close_window",
                    json!({"window_id":id}),
                    "Ends every program in this tab on the server. Closing the app itself leaves \
                     programs running.",
                ),
            },
            Intent::Window(target, action) => self.tab_action(target, action, tx),
            Intent::Zoom => {
                if let Some(block) = self.focused_block() {
                    self.request("session.zoom_block", json!({"block_id":block}));
                }
            }
            Intent::Sidebar => self.toggle_sidebar(),
            Intent::Settings => {
                self.revoke_in_flight_clipboard_replies();
                self.cancel_slot_drag();
                self.exit_copy_mode();
                self.cancel_layer_drag();
                self.cancel_rearrange();
                self.leave_install_dialog();
                self.bindings.sequence.clear();
                self.reload_shortcuts();
                self.shortcut_filter = TextEdit::new("");
                self.settings_nav.opened();
                self.recorder = None;
                let back = self.take_panel();
                self.panel = Some(Panel::new(PanelKind::Settings, "Settings", &[]));
                self.panel.as_mut().unwrap().target = back.and_then(|p| p.target);
                self.refresh_session_inspector_watches();
                if self.settings_section == SettingsSection::Notifications {
                    self.notification_command(super::notify::Command::Check);
                    self.sound_request(super::sounds::Request::Check);
                }
                if self.settings_section == SettingsSection::Hosts {
                    self.refresh_ssh_agents(false);
                }
                self.reconcile_prompts();
            }
            Intent::Updates => self.open_updates_settings(),
            Intent::About => {
                self.perform(Intent::Settings, tx);
                self.open_section(SettingsSection::About);
            }
            Intent::CheckUpdates => self.check_updates_now(),
            Intent::Downloads => self.open_panel(PanelKind::Downloads, "Downloads", &[]),
            Intent::EditHost(host) => {
                if host >= self.settings.hosts.len() {
                    return;
                }
                if let Some(reason) = self.shared_write_blocked(host) {
                    self.inform(format!(
                        "{} cannot be edited: {reason}. Edit its default shell locally, or turn \
                         off shared host sync in Settings → Remote Hosts.",
                        self.settings.hosts[host].label
                    ));
                    return;
                }
                if let Some(link) = &self.settings.hosts[host].shared
                    && self.is_shared_managed(host)
                    && self.has_pending_shared_write_for(&link.id)
                {
                    self.inform(format!(
                        "A shared host change for {} is already in progress.",
                        self.settings.hosts[host].label
                    ));
                    return;
                }
                let h = self.settings.hosts[host].clone();
                let opened_shared_id = self
                    .is_shared_managed(host)
                    .then(|| h.shared.as_ref().map(|l| l.id.clone()))
                    .flatten();
                self.open_panel(
                    PanelKind::Form(Form::EditHost(host)),
                    &format!("Edit {}", h.label),
                    &[
                        ("Host name", "my-host", &h.label),
                        (
                            "Endpoint",
                            "https://host.example.ts.net, ssh://user@host or unix:///path",
                            &h.endpoint,
                        ),
                        (
                            "Default shell",
                            "Server default, e.g. zsh or /bin/zsh",
                            h.shell.as_deref().unwrap_or(""),
                        ),
                    ],
                );
                if let Some(panel) = &mut self.panel {
                    panel.opened_shared_id = opened_shared_id;
                    panel.pause_retries = h.pause_retries;
                }
            }
            Intent::RemoveHost(host) => {
                if self.settings.hosts.len() <= 1 || host >= self.settings.hosts.len() {
                    return;
                }
                if let Some(reason) = self.shared_write_blocked(host) {
                    self.inform(format!(
                        "{} cannot be removed: {reason}. Turn off shared host sync in Settings → \
                         Remote Hosts to manage it locally.",
                        self.settings.hosts[host].label
                    ));
                    return;
                }
                if let Some(link) = &self.settings.hosts[host].shared
                    && self.is_shared_managed(host)
                    && self.has_pending_shared_write_for(&link.id)
                {
                    self.inform(format!(
                        "A shared host change for {} is already in progress.",
                        self.settings.hosts[host].label
                    ));
                    return;
                }
                let label = self.settings.hosts[host].label.clone();
                let opened_shared_id = self
                    .is_shared_managed(host)
                    .then(|| {
                        self.settings.hosts[host]
                            .shared
                            .as_ref()
                            .map(|l| l.id.clone())
                    })
                    .flatten();
                self.open_panel(
                    PanelKind::RemoveHost(host),
                    &format!("Remove {label}?"),
                    &[],
                );
                if let Some(panel) = &mut self.panel {
                    panel.opened_shared_id = opened_shared_id;
                }
            }
            Intent::Retry => self.send(self.active, HostCommand::Reconnect),
            Intent::Command(command) => command.run(self, tx),
            Intent::OpenPrompt(key) => {
                self.open_prompt(key, std::time::Instant::now());
            }
            Intent::Shortcuts(item) => self.shortcut_menu(item, tx),
        }
    }

    /// The one way to create a session: at once, on `host`, named only when a name was
    /// typed (else the server picks a unique one), starting the host's default shell.
    pub fn create_session(&mut self, host: usize, label: Option<String>, tx: &mut Tx) {
        if !self.hosts[host].model.connected {
            return;
        }
        self.clear_focus_history_walk();
        self.exit_copy_mode();
        self.navigation.cancel();
        if self.panel.is_some() {
            self.close_panel(tx);
        }
        self.settings.hosts[host].collapsed = false;
        self.leave_for_server(tx);
        self.leave_pairing_host(host);
        self.active = host;
        self.drag = None;
        self.layer_drag = None;
        self.update_visibility();
        self.save();
        self.update_title(tx);
        let shell = self.settings.hosts[host].shell.clone();
        self.send(host, HostCommand::CreateSession { label, shell });
    }

    /// A sidebar host header's right-click menu, at the pointer (window points).
    pub fn host_menu(&mut self, host: usize, anchor: (f32, f32)) {
        let mut title = self.settings.hosts[host].label.clone();
        if !self.hosts[host].model.connected {
            title.push_str(" · ");
            title.push_str(super::widgets::offline_word(
                &self.hosts[host].model,
                "Offline",
            ));
        }
        let scale = self.ui_scale();
        self.open_panel(PanelKind::Host(host), &title, &[]);
        let panel = self.panel.as_mut().unwrap();
        panel.target = None;
        panel.anchor = Some((anchor.0 / scale, anchor.1 / scale));
    }

    /// Whether closing `closing` on `host` goes ahead without its question: always under
    /// Never, and under If a program is running only when every pane it ends looks like an
    /// idle shell. Some says how to send it: a close that skipped its question only because
    /// nothing looked to be running stays on the connection it was checked on and is held
    /// for as long as Rex allows.
    pub(super) fn unasked_close(&self, host: usize, closing: Closing) -> Option<Hold> {
        if self.force_close_confirmation {
            return None;
        }
        match self.settings.interface.close_confirm {
            CloseConfirm::Always => None,
            CloseConfirm::Never => Some(Hold::default()),
            CloseConfirm::IfProgram => quiet_close::quiet(&self.hosts[host].model, closing)
                .then_some(Hold {
                    epoch: Some(self.hosts[host].model.connection_epoch),
                    undo_for_secs: Some(rex_rune::connection::MAX_UNDO_CLOSE_SECS),
                }),
        }
    }

    /// Sends a person's close. Rex holds it for Undo close as long as the Undo Close time
    /// limit says, or as long as `hold` asks when a close skipped its question (#223): that
    /// close keeps its 10 minutes whatever the limit, because Undo close is its safety net.
    /// With the limit Off nothing is held and the programs end at once.
    pub(super) fn send_close(&mut self, host: usize, kind: HumanClose, payload: Value, hold: Hold) {
        use rex_rune::connection::{
            DEFAULT_UNDO_CLOSE_SECS, UNDO_CLOSE_MIN_API_REVISION, UNDO_CLOSE_SECS_MIN_API_REVISION,
        };
        let secs = hold
            .undo_for_secs
            .unwrap_or(self.settings.interface.undo_close.secs());
        let protocol = &self.hosts[host].model.protocol;
        // What the server holds it for: its own minute before it took a number of seconds.
        let held = if secs == 0 || !protocol.api_revision_at_least(UNDO_CLOSE_MIN_API_REVISION) {
            0
        } else if protocol.api_revision_at_least(UNDO_CLOSE_SECS_MIN_API_REVISION) {
            secs
        } else {
            DEFAULT_UNDO_CLOSE_SECS
        };
        if held > 0 {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(held.into());
            // A new hold never shortens an earlier, longer one.
            let known = self.undo_until.entry(self.hosts[host].id).or_insert(until);
            *known = (*known).max(until);
        }
        self.send(
            host,
            HostCommand::Close {
                kind,
                payload,
                epoch: hold.epoch,
                // None is the default hold, as every close asked for before the limit.
                undo_for_secs: (secs != DEFAULT_UNDO_CLOSE_SECS).then_some(secs),
            },
        );
    }

    /// Closing a floating layer cannot be undone, so only Never skips its question.
    pub(super) fn unasked_layer_close(&self) -> bool {
        !self.force_close_confirmation
            && self.settings.interface.close_confirm == CloseConfirm::Never
    }

    /// Whether any close might skip its question, before its target is settled.
    fn close_may_skip(&self) -> bool {
        !self.force_close_confirmation
            && self.settings.interface.close_confirm != CloseConfirm::Always
    }

    /// Returned actions and ambiguous keyboard targets keep the existing prompt.
    fn with_close_confirmation(&mut self, run: impl FnOnce(&mut Self)) {
        let previous = std::mem::replace(&mut self.force_close_confirmation, true);
        run(self);
        self.force_close_confirmation = previous;
    }

    /// Ctrl Shift W: closes the focused pane of a split tab, or the tab when it has one pane.
    pub fn close_focused(&mut self, tx: &mut Tx) {
        let Some(window) = self.model().window() else {
            return;
        };
        let panes = window.layers.iter().flat_map(|l| &l.blocks).count();
        let id = window.window_id.clone();
        // Only bypass confirmation when the focused block belongs to this tab.
        if panes > 1
            && let Some(target) = self.focused_block().and_then(|b| self.target(&b))
            && (!self.close_may_skip()
                || rex_rune::layers::layer_of(window, &target.block).is_some())
        {
            self.perform(Intent::Pane(target, PaneAction::Close), tx);
        } else if let Some(id) = id {
            if panes > 1 {
                self.with_close_confirmation(|s| s.perform(Intent::CloseWindow(id), tx));
            } else {
                self.perform(Intent::CloseWindow(id), tx);
            }
        }
    }

    pub fn target(&self, block: &str) -> Option<PaneTarget> {
        let model = self.model();
        Some(PaneTarget {
            host: self.active,
            session: model.selected.clone()?,
            block: block.into(),
            label: self.block_label(block),
            name: self.pane_name(block),
            tab: super::activity::tab_name(model, model.window()?, self.generated_titles()),
        })
    }

    pub fn target_exists(&self, target: &PaneTarget) -> bool {
        self.hosts[target.host]
            .model
            .views
            .get(&target.session)
            .is_some_and(|v| {
                v.windows
                    .iter()
                    .flat_map(|w| &w.layers)
                    .flat_map(|l| &l.blocks)
                    .any(|b| b.block_id.as_deref() == Some(&target.block))
            })
    }

    /// The floating-layer verbs for a captured pane, anchored where the pane menu was: the
    /// second page behind the pane menu's one layer row.
    fn layer_menu(&mut self, layer: LayerTarget) {
        let Some(root) = self
            .panel
            .as_ref()
            .filter(|p| matches!(p.kind, PanelKind::Pane))
        else {
            return;
        };
        if let Some(reason) = self.layer_root_blocked(root, &layer) {
            self.inform(reason.sentence());
            return;
        }
        let title = format!("{} · {}", layer.tab, layer.pane);
        let anchor = root.anchor;
        let target = root.target.clone();
        self.open_panel(PanelKind::Layer, &title, &[]);
        let panel = self.panel.as_mut().expect("the layer menu");
        panel.target = target;
        panel.layer = Some(layer);
        panel.anchor = anchor;
        if let Some(first) = self.entries().iter().position(|e| e.enabled) {
            self.panel.as_mut().unwrap().selected = first;
        }
        self.reconcile_prompts();
    }

    pub fn pane_menu(&mut self, block: String, anchor: Option<(f32, f32)>) {
        let anchor = anchor.map(|(x, y)| (x / self.ui_scale(), y / self.ui_scale()));
        let Some(target) = self.target(&block) else {
            return;
        };
        let layer = if self.layer_gate().is_none() {
            self.capture_pane_layer(&target)
        } else {
            None
        };
        let title = match &layer {
            Some(layer) => format!("{} · {}", layer.tab, layer.pane),
            None => format!("{} · {}", target.tab, target.name),
        };
        self.open_panel(PanelKind::Pane, &title, &[]);
        let resume_row = self.program_resume_menu_detail(&target).is_some();
        let panel = self.panel.as_mut().unwrap();
        panel.resume_row = resume_row;
        panel.target = Some(target);
        panel.layer = layer;
        panel.anchor = anchor;
        // The rows' availability is the target's (Copy needs its selection), known only now.
        if let Some(first) = self.entries().iter().position(|e| e.enabled) {
            self.panel.as_mut().unwrap().selected = first;
        }
        self.reconcile_prompts();
    }

    /// A sidebar session row's right-click menu, at the pointer (window points).
    pub fn session_menu(&mut self, host: usize, session: String, anchor: (f32, f32)) {
        let Some(label) = self.hosts[host]
            .model
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .map(|s| s.label.clone())
        else {
            return;
        };
        let mut title = format!("{} · {label}", self.settings.hosts[host].label);
        if !self.hosts[host].model.connected {
            title.push_str(" · Offline");
        }
        let scale = self.ui_scale();
        self.open_panel(PanelKind::Session, &title, &[]);
        let panel = self.panel.as_mut().unwrap();
        panel.target = None;
        panel.session = Some(SessionTarget {
            host,
            session,
            label,
        });
        panel.anchor = Some((anchor.0 / scale, anchor.1 / scale));
        if let Some(first) = self.entries().iter().position(|e| e.enabled) {
            self.panel.as_mut().unwrap().selected = first;
        }
        self.reconcile_prompts();
    }

    /// Every session action names its own host and session, never the selected one.
    fn session_request(&mut self, target: &SessionTarget, method: &str, mut payload: Value) {
        payload["session_id"] = json!(target.session);
        self.send(
            target.host,
            HostCommand::Request {
                method: method.into(),
                payload,
            },
        );
    }

    fn session_action(&mut self, target: SessionTarget, action: SessionAction, tx: &mut Tx) {
        let sessions = &self.hosts[target.host].model.sessions;
        let Some(position) = sessions.iter().position(|s| s.session_id == target.session) else {
            self.close_panel(tx);
            self.warn("That session is no longer available.");
            return;
        };
        match action {
            SessionAction::Rename => {
                let label = target.label.clone();
                self.open_panel(
                    PanelKind::Form(Form::RenameSession(Some(target.clone()))),
                    "Rename session",
                    &[("Session name", "", &label)],
                );
                self.panel.as_mut().unwrap().session = Some(target);
            }
            SessionAction::MoveUp | SessionAction::MoveDown => {
                let before = match action {
                    SessionAction::MoveUp => position.checked_sub(1),
                    _ => Some(position + 2),
                };
                let mut payload = json!({});
                match before.map(|i| sessions.get(i)) {
                    Some(Some(next)) => payload["before_session_id"] = json!(next.session_id),
                    // Down from the next-to-last row: to the end.
                    Some(None) if position + 1 < sessions.len() => {}
                    _ => return,
                }
                self.session_request(&target, "session.move", payload);
            }
            SessionAction::CopyLink => self.copy_session_link(&target, tx),
            SessionAction::Close => {
                self.close_session(target, tx);
            }
        }
    }

    fn close_session(&mut self, target: SessionTarget, tx: &mut Tx) {
        if self.hosts[target.host]
            .session_close_checks
            .contains(&target.session)
        {
            return;
        }
        if let Some(hold) = self.unasked_close(target.host, Closing::Session(&target.session)) {
            let epoch = self.hosts[target.host].model.connection_epoch;
            self.close_panel(tx);
            self.send_close(
                target.host,
                HumanClose::Session,
                json!({"session_id": target.session}),
                Hold {
                    epoch: Some(epoch),
                    ..hold
                },
            );
            return;
        }
        let host = &mut self.hosts[target.host];
        if host.model.connected
            && host
                .model
                .views
                .get(&target.session)
                .is_some_and(|view| view.windows.is_empty())
            && host
                .connection
                .commands
                .send(HostCommand::CheckEmptySession {
                    epoch: host.model.connection_epoch,
                    session: target.session.clone(),
                    deadline: std::time::Instant::now() + session_close::TIMEOUT,
                })
                .is_ok()
        {
            host.session_close_checks.insert(target.session.clone());
            // Keep the switcher so cancelling a later confirmation can return to it.
            if let Some(panel) = &mut self.panel
                && matches!(panel.kind, PanelKind::Picker(true))
            {
                panel.session = Some(target);
            } else if self.panel.is_some() {
                self.close_panel(tx);
            }
        } else {
            self.confirm_session_close(target, Blocks::Unknown);
        }
    }

    fn finish_session_close_check(
        &mut self,
        index: usize,
        reply: session_close::Reply,
        tx: &mut Tx,
    ) {
        let host = &mut self.hosts[index];
        if !host.model.connected
            || host.model.connection_epoch != reply.epoch
            || !host.session_close_checks.remove(&reply.session)
            || reply.blocks == Blocks::SessionGone
        {
            return;
        }
        let Some(label) = host
            .model
            .sessions
            .iter()
            .find(|s| s.session_id == reply.session)
            .map(|s| s.label.clone())
        else {
            return;
        };
        let still_empty = host
            .model
            .views
            .get(&reply.session)
            .is_some_and(|view| view.windows.is_empty());
        if still_empty && reply.blocks == Blocks::Empty {
            if self.panel.as_ref().is_some_and(|panel| {
                matches!(panel.kind, PanelKind::Picker(true))
                    && panel.session.as_ref().is_some_and(|target| {
                        target.host == index && target.session == reply.session
                    })
            }) {
                self.close_panel(tx);
            }
            self.send_close(
                index,
                HumanClose::Session,
                json!({"session_id": reply.session}),
                Hold {
                    epoch: Some(reply.epoch),
                    undo_for_secs: None,
                },
            );
        } else {
            self.confirm_session_close(
                SessionTarget {
                    host: index,
                    session: reply.session,
                    label,
                },
                reply.blocks,
            );
        }
    }

    fn confirm_session_close(&mut self, target: SessionTarget, blocks: Blocks) {
        let host = &self.settings.hosts[target.host].label;
        let tab_count = self.hosts[target.host]
            .model
            .views
            .get(&target.session)
            .map(|v| v.windows.len())
            .filter(|&n| n > 0);
        let consequence = match tab_count {
            Some(n) => format!(
                "Ends every program in its {n} tab{} on {host}.",
                if n == 1 { "" } else { "s" }
            ),
            None if blocks == Blocks::Present => format!(
                "This session still has background programs on {host}. Closing it ends them."
            ),
            None => format!("Ends every program in this session on {host}."),
        };
        self.confirm(
            &format!("Close {}?", target.label),
            "session.destroy",
            json!({"session_id": target.session}),
            &format!("{consequence} Closing the app itself leaves programs running."),
        );
        self.panel.as_mut().unwrap().session = Some(target);
    }

    fn pane_action(&mut self, target: PaneTarget, action: PaneAction, tx: &mut Tx) {
        if !self.target_exists(&target) {
            self.close_panel(tx);
            self.warn("That pane is no longer available.");
            return;
        }
        let request = |this: &mut Self, method: &str, mut payload: Value| {
            payload["session_id"] = target.session.clone().into();
            this.send(
                target.host,
                HostCommand::Request {
                    method: method.into(),
                    payload,
                },
            );
        };
        let needs_terminal = matches!(
            action,
            PaneAction::Download
                | PaneAction::InsertPath
                | PaneAction::GoToDirectory
                | PaneAction::ProgramResume
        );
        if needs_terminal && !self.is_terminal_pane(&target) {
            self.close_panel(tx);
            self.inform("That works only in a terminal pane.");
            return;
        }
        match action {
            PaneAction::Split(direction) => {
                let layout = self.new_terminal(target.host);
                let payload = self.split_payload(target.host, &target.block, direction, layout);
                self.open_terminal(
                    target.host,
                    "session.new_split",
                    payload,
                    &target.session,
                    Some(&target.block),
                )
            }
            PaneAction::Zoom => {
                request(
                    self,
                    "session.focus_block",
                    json!({"block_id":target.block}),
                );
                request(self, "session.zoom_block", json!({"block_id":target.block}));
            }
            PaneAction::Rename => {
                let label = target.label.clone();
                self.open_panel(
                    PanelKind::Form(Form::RenamePane(target.block.clone())),
                    "Rename pane",
                    &[("Pane name", "", &label)],
                );
                self.panel.as_mut().unwrap().target = Some(target);
            }
            PaneAction::Close => {
                let payload = json!({"session_id":target.session,"block_id":target.block});
                let closing = Closing::Panes {
                    session: &target.session,
                    blocks: std::slice::from_ref(&target.block),
                };
                if let Some(hold) = self.unasked_close(target.host, closing) {
                    self.close_panel(tx);
                    self.send_close(target.host, HumanClose::Pane, payload, hold);
                    return;
                }
                let title = format!("Close {} in {}?", target.name, target.tab);
                let description = format!(
                    "Ends the program in this pane on {}. Closing the app itself keeps programs \
                     running.",
                    self.settings.hosts[target.host].label
                );
                self.confirm(&title, "block.close", payload, &description);
                self.panel.as_mut().unwrap().target = Some(target);
            }
            PaneAction::Reconnect => {
                let key = (self.hosts[target.host].id, target.block);
                self.terminal_command(&key, Command::Reconnect);
            }
            PaneAction::Download => self.download_dialog(target),
            PaneAction::InsertPath => self.insert_path_dialog(target),
            PaneAction::GoToDirectory => self.go_to_directory_dialog(target),
            PaneAction::Copy
            | PaneAction::Paste
            | PaneAction::SelectAll
            | PaneAction::CopyId
            | PaneAction::Ports
            | PaneAction::ProgramResume
            | PaneAction::Clear
            | PaneAction::Reset => self.pane_verb(target, action, tx),
        }
    }

    pub fn block_label(&self, id: &str) -> String {
        self.model()
            .window()
            .into_iter()
            .flat_map(|w| &w.layers)
            .flat_map(|l| &l.blocks)
            .find(|b| b.block_id.as_deref() == Some(id))
            .and_then(|b| b.label.clone())
            .unwrap_or_else(|| "Terminal".into())
    }

    /// What pane `id` of the active tab is called on screen (`activity::pane_name`).
    pub fn pane_name(&self, id: &str) -> String {
        let model = self.model();
        model
            .window()
            .into_iter()
            .flat_map(|w| &w.layers)
            .flat_map(|l| &l.blocks)
            .find(|b| b.block_id.as_deref() == Some(id))
            .map_or_else(
                || "Terminal".into(),
                |b| super::activity::pane_name(model, b, self.generated_titles()),
            )
    }

    pub(super) fn confirm(&mut self, title: &str, method: &str, payload: Value, description: &str) {
        self.cancel_slot_drag();
        self.clear_focus_history_walk();
        self.revoke_in_flight_clipboard_replies();
        self.exit_copy_mode();
        self.cancel_layer_drag();
        self.cancel_rearrange();
        let target = self.panel.as_ref().and_then(|p| p.target.clone());
        let mut panel = Panel::new(
            PanelKind::Confirm {
                method: method.into(),
                payload,
                description: description.into(),
            },
            title,
            &[],
        );
        panel.target = target;
        // Asked from the switcher: cancelling goes back to it.
        panel.back = self
            .take_panel()
            .filter(|p| {
                matches!(p.kind, PanelKind::Picker(true))
                    || matches!(
                        method,
                        "server.stop"
                            | super::server_pairing::REMOVE
                            | super::server_tailscale::DISABLE
                            | super::server_tailscale::LOGOUT
                    ) && matches!(p.kind, PanelKind::Settings)
            })
            .map(|mut p| {
                p.rename = None;
                Box::new(p)
            });
        self.panel = Some(panel);
        self.refresh_session_inspector_watches();
        self.reconcile_prompts();
    }

    pub fn picker(&mut self, sessions: bool) {
        self.open_panel(
            PanelKind::Picker(sessions),
            if sessions {
                "Switch session"
            } else {
                "Commands"
            },
            &[(
                "",
                if sessions {
                    "Filter sessions or hosts…"
                } else {
                    "Search commands, sessions, and tabs…"
                },
                "",
            )],
        );
        if sessions {
            let selected = self.entries().iter().position(|e| e.current).unwrap_or(0);
            // By its identity, as the keyboard leaves it: the highlight opens on the session
            // on screen and stays on it if Rex reorders the list before a key is pressed.
            self.select_row(selected);
            self.panel.as_mut().unwrap().reveal = true;
        }
    }

    pub fn open_panel(&mut self, kind: PanelKind, title: &str, fields: &[(&str, &str, &str)]) {
        self.revoke_in_flight_clipboard_replies();
        self.cancel_slot_drag();
        self.clear_focus_history_walk();
        self.exit_copy_mode();
        self.cancel_layer_drag();
        self.cancel_rearrange();
        self.leave_install_dialog();
        self.bindings.sequence.clear();
        for term in self.terminals.values_mut() {
            term.clear_local_echo();
            term.end_selection();
        }
        let previous = self.take_panel();
        let target = previous.as_ref().and_then(|p| p.target.clone());
        // Forms and confirmations opened from Settings go back to it; the Add host list
        // does too, and its own forms go back to the list.
        let keep_back = matches!(kind, PanelKind::Hosts(_))
            || (matches!(
                kind,
                PanelKind::Form(_)
                    | PanelKind::RemoveHost(_)
                    | PanelKind::AgentChange { .. }
                    | PanelKind::StartSsh { .. }
                    | PanelKind::InstallSsh { .. }
                    | PanelKind::PairDevice(_)
                    | PanelKind::PairingSheet(_)
                    | PanelKind::Prompt(_)
                    | PanelKind::Themes
                    | PanelKind::Fonts(_)
                    | PanelKind::Chromes(_)
                    | PanelKind::SshAgents
                    | PanelKind::Choice(_)
                    | PanelKind::Discover
                    | PanelKind::ShortcutMenu
                    | PanelKind::ResetShortcuts
            ) && previous
                .as_ref()
                .is_some_and(|p| matches!(p.kind, PanelKind::Settings)))
            || (matches!(kind, PanelKind::Form(Form::SshAgentSocket))
                && previous
                    .as_ref()
                    .is_some_and(|p| matches!(p.kind, PanelKind::SshAgents)))
            || (matches!(
                kind,
                PanelKind::Form(Form::AddSsh(_) | Form::AddHost | Form::Discovered(_))
            ) && previous
                .as_ref()
                .is_some_and(|p| matches!(p.kind, PanelKind::Discover)));
        let mut panel = Panel::new(kind, title, fields);
        panel.target = target;
        panel.back = if keep_back {
            previous.map(Box::new)
        } else {
            None
        };
        let finder = matches!(panel.kind, PanelKind::Terminals);
        self.panel = Some(panel);
        let entries = self.entries();
        let current = finder
            .then(|| entries.iter().position(|e| e.current))
            .flatten();
        if let Some(first) = current.or_else(|| entries.iter().position(|e| e.enabled)) {
            if self.session_inspector_open() {
                self.select_row(first);
            } else {
                // The row it opens on is the keyboard's: a wake before the first key keeps
                // Enter on it (`restore_row_selection`).
                let row = entries[first]
                    .id
                    .as_deref()
                    .map(|id| (first, id.to_owned()));
                let panel = self.panel.as_mut().unwrap();
                panel.selected = first;
                panel.row = row;
                panel.reveal |= finder;
            }
        }
        self.refresh_session_inspector_watches();
        self.reconcile_prompts();
    }

    /// The Settings panel a form or confirmation was opened from, to return to after it,
    /// also through the Add host list.
    pub(super) fn settings_back(&mut self) -> Option<Panel> {
        let mut back = self.panel.as_mut().and_then(|p| p.back.take());
        while let Some(panel) = back {
            if matches!(panel.kind, PanelKind::Settings) {
                return Some(*panel);
            }
            back = panel.back;
        }
        None
    }

    /// Show a Settings section; Integrations reads the agents' state when first shown.
    pub fn open_section(&mut self, section: SettingsSection) {
        self.settings_nav.sub = None;
        self.settings_section = section;
        self.recorder = None;
        if section == SettingsSection::Notifications {
            self.notification_command(super::notify::Command::Check);
            self.sound_request(super::sounds::Request::Check);
        }
        if section == SettingsSection::Shortcuts {
            self.reload_shortcuts();
        }
        if section == SettingsSection::Hosts {
            self.refresh_ssh_agents(false);
        }
        if section == SettingsSection::Integrations
            && self.integrations.status == super::integrations::AgentStatus::Unknown
        {
            self.refresh_integrations();
        }
    }

    pub fn set_notice_position(&mut self, position: NoticePosition) {
        if self.settings.notice_position != position {
            self.settings.notice_position = position;
            self.save();
        }
    }

    pub(super) fn take_panel(&mut self) -> Option<Panel> {
        let panel = self.panel.take();
        if let Some(Panel {
            kind: PanelKind::ClipboardRead(pending),
            ..
        }) = &panel
            && !self.clipboard_read.take_suppress_cooldown()
        {
            let now = self.clipboard_read_now(std::time::Instant::now());
            self.clipboard_read.record_cooldown(
                (pending.capture.host_id, pending.capture.block.clone()),
                now,
            );
        }
        if let Some(PanelKind::PairingSheet(sheet)) = panel.as_ref().map(|p| &p.kind) {
            self.forget_pairing_link(sheet.host, sheet.epoch);
        }
        // Rune can no longer deliver DragEnd to a row once its popover unmounts.
        if matches!(panel.as_ref().map(|p| &p.kind), Some(PanelKind::Downloads)) {
            self.downloads.dragging = None;
        }
        // Nor the release of a switcher row's drag, whose rows leave with the switcher.
        if self.rearrange.in_switcher() {
            self.cancel_rearrange();
        }
        panel
    }

    pub fn close_panel(&mut self, tx: &mut Tx) {
        self.leave_install_dialog();
        self.recorder = None;
        self.leave_download_dialog();
        self.bindings.sequence.clear();
        drop(self.take_panel());
        self.refresh_session_inspector_watches();
        self.reconcile_prompts();
        tx.blur();
    }

    /// Escape on a modal: back to the panel it came from, or closed.
    pub fn cancel_panel_quiet(&mut self) {
        if self.is_prompt_open() {
            self.cancel_open_prompt(None);
            return;
        }
        if self.is_clipboard_read_open() {
            self.deny_clipboard_read(None);
            return;
        }
        if self.leave_folder_field() {
            return;
        }
        self.leave_download_dialog();
        self.leave_install_dialog();
        if let Some(mut back) = self.take_panel().and_then(|p| p.back) {
            if let Some(input) = back.inputs.first_mut() {
                input.focused = true;
            }
            self.panel = Some(*back);
        }
        self.refresh_session_inspector_watches();
        self.reconcile_prompts();
    }

    pub fn cancel_panel(&mut self, tx: &mut Tx) {
        if self.is_prompt_open() {
            self.cancel_open_prompt(Some(tx));
            return;
        }
        if self.is_clipboard_read_open() {
            self.deny_clipboard_read(Some(tx));
            return;
        }
        if self.leave_folder_field() {
            return;
        }
        self.leave_download_dialog();
        self.leave_install_dialog();
        if let Some(mut back) = self.take_panel().and_then(|p| p.back) {
            if let Some(input) = back.inputs.first_mut() {
                input.focused = true;
            }
            self.panel = Some(*back);
            self.refresh_session_inspector_watches();
            self.reconcile_prompts();
        } else {
            self.close_panel(tx);
        }
    }

    pub fn navigate_panel(&mut self, delta: isize) {
        let entries = self.entries();
        if (self.session_inspector_open()
            || self
                .panel
                .as_ref()
                .is_some_and(|p| matches!(p.kind, PanelKind::Terminals | PanelKind::SlotTarget(_))))
            && let Some((_, id)) = self.panel.as_ref().and_then(|p| p.row.as_ref())
            && !entries.iter().any(|e| e.id.as_deref() == Some(id))
        {
            self.select_row(0);
            return;
        }
        let Some(mut selected) = self.panel.as_ref().map(|p| p.selected as isize + delta) else {
            return;
        };
        while selected >= 0 && (selected as usize) < entries.len() {
            if entries[selected as usize].enabled {
                self.select_row(selected as usize);
                break;
            }
            selected += delta.signum();
        }
    }

    /// Point the keyboard at entry `index` and remember which row that is: a host wake that
    /// reorders the list keeps the highlight on this row instead of on whatever moved into its
    /// place (`restore_row_selection`), and Enter runs it (`submit`). Only the paths that move
    /// the keyboard record it; a row chosen some other way is acted on where it is.
    pub fn select_row(&mut self, index: usize) {
        let row = self
            .entries()
            .get(index)
            .and_then(|entry| entry.id.as_deref().map(str::to_owned));
        if let Some(panel) = self.panel.as_mut() {
            panel.reveal |= index != panel.selected;
            panel.row = row.map(|row| (index, row));
            panel.selected = index;
        }
    }

    /// Keep the keyboard's row while a host wake rebuilds the list it points at: the row the
    /// keyboard left its highlight on is followed to its new position, and one that is gone
    /// leaves the highlight alone and runs nothing (`submit`). A selection made some other way
    /// — a pointer hover, a row with no identity — is left exactly as it was.
    pub fn restore_row_selection(&mut self) {
        let Some(panel) = self.panel.as_ref() else {
            return;
        };
        let selected = panel.selected;
        let Some((index, row)) = panel.row.clone() else {
            // The finder can open or receive a query before the first matching
            // tab arrives. Remember it before a later wake can replace it.
            if matches!(panel.kind, PanelKind::Terminals | PanelKind::SlotTarget(_)) {
                self.select_row(0);
            }
            return;
        };
        if index != selected {
            return;
        }
        let entries = self.entries();
        // Found: follow the row. Gone: the highlight stays where it is and this row is never
        // retargeted, so `submit` refuses it until the keyboard picks another row.
        if let Some(found) = entries
            .iter()
            .position(|entry| entry.id.as_deref() == Some(row.as_str()))
        {
            let panel = self.panel.as_mut().unwrap();
            panel.reveal |= found != panel.selected;
            panel.selected = found;
            panel.row = Some((found, row));
        }
    }

    pub fn query(&self) -> String {
        self.panel
            .as_ref()
            .and_then(|p| p.inputs.first())
            .map(|i| i.text.trim().to_owned())
            .unwrap_or_default()
    }

    pub fn query_changed(&mut self) {
        if self
            .panel
            .as_ref()
            .is_some_and(|p| matches!(p.kind, PanelKind::Directory(_)))
        {
            self.directory_field_changed();
            return;
        }
        let first = self.entries().iter().position(|e| e.enabled).unwrap_or(0);
        if let Some(panel) = &mut self.panel {
            panel.error = None;
        }
        self.select_row(first);
        if let Some(panel) = &mut self.panel {
            panel.reveal = true;
        }
    }

    /// The index in `entries` of the open list's highlighted row. A row with an identity is
    /// found by it: a list the server reordered under the keyboard must not hand Enter the
    /// row that took its place. None when that row is no longer listed, or no list is open.
    pub(super) fn highlighted_row(&self, entries: &[Entry]) -> Option<usize> {
        let panel = self.panel.as_ref()?;
        match &panel.row {
            Some((index, row)) if *index == panel.selected => entries
                .iter()
                .position(|entry| entry.id.as_deref() == Some(row.as_str())),
            _ if matches!(panel.kind, PanelKind::Terminals | PanelKind::SlotTarget(_)) => None,
            _ => Some(panel.selected),
        }
    }

    pub fn submit(&mut self, tx: &mut Tx) {
        if self.program_resume_target().is_some() {
            return;
        }
        if self.ports_target().is_some() {
            self.submit_port(super::ports::PortAction::Copy, tx);
            return;
        }
        let Some(panel) = &self.panel else { return };
        let kind = panel.kind.clone();
        let values: Vec<String> = panel
            .inputs
            .iter()
            .map(|v| v.text.trim().to_owned())
            .collect();
        if panel.is_list() {
            let entries = self.entries();
            // A Reload or Copy row runs only as the row chosen, never by its place alone.
            let by_identity = matches!(&panel.row, Some((at, _)) if *at == panel.selected);
            let by_place = |index: &usize| {
                !by_identity
                    && entries.get(*index).is_some_and(|entry| {
                        matches!(
                            entry.action,
                            Intent::Command(super::commands::Run::Config(_))
                        )
                    })
            };
            let Some(index) = self
                .highlighted_row(&entries)
                .filter(|index| !by_place(index))
            else {
                self.inform("That row is no longer in the list. Nothing was changed.");
                return;
            };
            if let Some(entry) = entries.get(index).filter(|e| e.enabled) {
                let action = entry.action.clone();
                self.perform(action, tx);
            }
            return;
        }
        match kind {
            PanelKind::Form(form) => {
                let error = if let Form::HostShell(_) = form {
                    // Empty clears it; the server takes one program name, never arguments.
                    values[0]
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control())
                        .then(|| "Enter one shell name or path, without arguments.".to_owned())
                } else if let Form::DownloadFolder = form {
                    // Empty goes back to the system's Downloads folder.
                    super::downloads::folder_error(&values[0]).map(str::to_owned)
                } else if let Form::SshAgentSocket = form {
                    super::ssh_agent::validate_socket_form(&values[0]).err()
                } else if let Form::RenameWorkspace(_) = form {
                    values
                        .first()
                        .is_none_or(|s| s.trim().is_empty())
                        .then(|| super::slots::workspaces::BLANK_NAME.to_owned())
                } else if values.first().is_none_or(|s| s.is_empty()) {
                    Some("Enter a name".to_owned())
                } else if let Form::AddSsh(index) = form {
                    self.machine_form_error(index, &values)
                } else if let Form::AddHost | Form::Discovered(_) | Form::EditHost(_) = form {
                    let editing = match form {
                        Form::EditHost(i) => Some(i),
                        _ => None,
                    };
                    let editing_shared_id = editing.and_then(|i| {
                        self.settings
                            .hosts
                            .get(i)
                            .and_then(|h| h.shared.as_ref().map(|l| l.id.as_str()))
                    });
                    validate_host(&values[0], &values[1])
                        .err()
                        .map(|e| e.to_string())
                        .or_else(|| {
                            self.settings
                                .hosts
                                .iter()
                                .enumerate()
                                .any(|(i, h)| {
                                    Some(i) != editing
                                        && rex_rune::hosts::same_endpoint(&h.endpoint, &values[1])
                                })
                                .then(|| "This endpoint is already in the workspace".to_owned())
                        })
                        .or_else(|| {
                            self.has_pending_shared_write_endpoint(&values[1], editing_shared_id)
                                .then(|| {
                                    "A shared host change for this endpoint is already in progress."
                                        .to_owned()
                                })
                        })
                        .or_else(|| {
                            values
                                .get(2)
                                .is_some_and(|v| {
                                    v.chars().any(|c| c.is_whitespace() || c.is_control())
                                })
                                .then(|| {
                                    "Enter one shell name or path, without arguments.".to_owned()
                                })
                        })
                        .or_else(|| {
                            let panel = self.panel.as_ref()?;
                            match form {
                                Form::AddHost
                                    if panel.save_shared && !self.can_save_shared_host() =>
                                {
                                    Some(
                                        "Local Rex server is not ready to save shared hosts. Turn \
                                         off \"Save to shared Rex host list\" to add locally, or \
                                         reconnect first."
                                            .to_owned(),
                                    )
                                }
                                Form::EditHost(host) => {
                                    let saved = self.settings.hosts.get(host)?;
                                    let label_or_ep_changed =
                                        saved.label != values[0] || saved.endpoint != values[1];
                                    if !label_or_ep_changed {
                                        return None;
                                    }
                                    let current_shared_id = self
                                        .is_shared_managed(host)
                                        .then(|| saved.shared.as_ref().map(|l| l.id.clone()))
                                        .flatten();
                                    if panel.opened_shared_id != current_shared_id {
                                        return Some(
                                            "This host's shared status changed while Edit host was \
                                             open. Reopen Edit host to edit it."
                                                .to_owned(),
                                        );
                                    }
                                    if let Some(reason) = self.shared_write_blocked(host) {
                                        return Some(reason);
                                    }
                                    if let Some(id) = current_shared_id.as_deref()
                                        && self.has_pending_shared_write_for(id)
                                    {
                                        return Some(
                                            "A shared host change for this host is already in \
                                             progress."
                                                .to_owned(),
                                        );
                                    }
                                    None
                                }
                                _ => None,
                            }
                        })
                } else {
                    None
                };
                if let Some(error) = error {
                    self.panel.as_mut().unwrap().error = Some(error);
                    return;
                }
                let save_shared = self.panel.as_ref().is_some_and(|p| p.save_shared);
                // Hidden for other endpoints, so a choice made before the endpoint changed
                // away from SSH is not saved.
                let pause_retries = self
                    .panel
                    .as_ref()
                    .is_some_and(|p| p.pause_retries && p.edits_ssh_host());
                let target = self.panel.as_ref().and_then(|p| p.target.clone());
                let tab = self.panel.as_ref().and_then(|p| p.tab.clone());
                let back = self.settings_back();
                self.close_panel(tx);
                match form {
                    Form::ClientLabel => {
                        self.settings.client_label = Some(values[0].clone());
                        self.save();
                        self.inform(
                            "Client label saved. Reopen the client to use it on every host.",
                        );
                    }
                    Form::HostShell(host) => {
                        self.settings.hosts[host].shell =
                            (!values[0].is_empty()).then(|| values[0].clone());
                        self.save();
                    }
                    Form::DownloadFolder => self.set_download_folder(&values[0]),
                    Form::SshAgentSocket => {
                        if let Ok(socket) = super::ssh_agent::validate_socket_form(&values[0]) {
                            self.select_ssh_agent(rex_rune::settings::ssh::SshAgent::Socket(
                                socket,
                            ));
                        }
                    }
                    Form::RenameSession(None) => {
                        self.request("session.set_label", json!({"label":values[0]}))
                    }
                    Form::RenameSession(Some(session)) => self.session_request(
                        &session,
                        "session.set_label",
                        json!({"label":values[0]}),
                    ),
                    Form::RenameWorkspace(id) => {
                        self.rename_workspace(&id, &values[0]);
                    }
                    Form::RenameWindow(id) => match tab {
                        Some(tab) => self.set_tab_label(&tab, &values[0]),
                        None => self.request(
                            "session.set_window_label",
                            json!({"window_id":id,"label":values[0]}),
                        ),
                    },
                    Form::RenamePane(id) => match target {
                        Some(target) => self.send(
                            target.host,
                            HostCommand::Request {
                                method: "session.set_block_label".into(),
                                payload: json!({
                                    "session_id": target.session,
                                    "block_id": id,
                                    "label": values[0],
                                }),
                            },
                        ),
                        None => self.request(
                            "session.set_block_label",
                            json!({"block_id":id,"label":values[0]}),
                        ),
                    },
                    Form::AddHost if save_shared => {
                        if let Err(reason) = self.start_shared_add(
                            values[0].clone(),
                            values[1].clone(),
                            pause_retries,
                        ) {
                            self.notify(reason);
                        }
                    }
                    Form::AddHost | Form::Discovered(_) => self.add_host(
                        Host {
                            label: values[0].clone(),
                            endpoint: values[1].clone(),
                            remote_control: false,
                            prompts: true,
                            pause_retries,
                            collapsed: false,
                            shell: None,
                            shared: None,
                        },
                        tx,
                    ),
                    Form::AddSsh(index) => {
                        let socket = values.get(2).map(String::as_str).unwrap_or_default();
                        let endpoint = self.discovery.candidates[index]
                            .machine
                            .ssh_endpoint(&values[1], socket);
                        self.add_host(
                            Host {
                                label: values[0].clone(),
                                endpoint,
                                remote_control: false,
                                prompts: true,
                                pause_retries,
                                collapsed: false,
                                shell: None,
                                shared: None,
                            },
                            tx,
                        );
                    }
                    Form::EditHost(host) => {
                        let shell = values.get(2).filter(|v| !v.is_empty()).cloned();
                        let shared_label_or_ep_changed = self.is_shared_managed(host)
                            && self.settings.hosts.get(host).is_some_and(|saved| {
                                saved.label != values[0] || saved.endpoint != values[1]
                            });
                        if shared_label_or_ep_changed {
                            if let Err(reason) = self.start_shared_edit(
                                host,
                                values[0].clone(),
                                values[1].clone(),
                                Some(super::shared_hosts::LocalEdit {
                                    shell,
                                    pause_retries,
                                }),
                                None,
                            ) {
                                self.notify(reason);
                            }
                        } else {
                            // A new endpoint gets a new connection, which starts with the
                            // choice; otherwise the running one is told.
                            if let Some(saved) = self.settings.hosts.get_mut(host)
                                && saved.endpoint != values[1]
                            {
                                saved.pause_retries = pause_retries;
                            }
                            self.edit_host(host, values[0].clone(), values[1].clone(), shell);
                            self.set_pause_retries(host, pause_retries);
                        }
                    }
                }
                self.update_title(tx);
                self.panel = back.or(self.panel.take());
            }
            PanelKind::RemoveHost(host) => {
                let opened_shared_id = self.panel.as_ref().and_then(|p| p.opened_shared_id.clone());
                let back = self.settings_back();
                self.close_panel(tx);
                if let Some(saved) = self.settings.hosts.get(host).cloned() {
                    let current_shared_id = self
                        .is_shared_managed(host)
                        .then(|| saved.shared.as_ref().map(|l| l.id.clone()))
                        .flatten();
                    if opened_shared_id != current_shared_id {
                        self.inform(format!(
                            "{} changed while the confirmation was open. Nothing was removed.",
                            saved.label
                        ));
                    } else if current_shared_id.is_some() {
                        if let Err(reason) = self.start_shared_remove(host) {
                            self.notify(format!("Could not remove {}: {reason}.", saved.label));
                        }
                    } else {
                        self.remove_host(host, tx);
                    }
                }
                self.panel = back;
            }
            PanelKind::DeleteWorkspace(id) => {
                self.close_panel(tx);
                self.remove_workspace(&id, tx);
            }
            PanelKind::ResetShortcuts => {
                let back = self.settings_back();
                self.reset_recorded();
                self.panel = back;
            }
            PanelKind::StartSsh { endpoint } => self.start_ssh(endpoint),
            PanelKind::Download(_) => self.start_download(),
            PanelKind::AgentChange { change, .. } => {
                let back = self.settings_back();
                self.apply_agents(change);
                self.panel = back;
            }
            PanelKind::Confirm {
                method, payload, ..
            } => {
                if method == "server.stop" {
                    let target = self.panel.as_ref().and_then(|p| p.stop_server.clone());
                    self.cancel_panel(tx);
                    if let Some(target) = target {
                        self.confirm_stop_server(target);
                    }
                    return;
                }
                if method == super::server_pairing::REMOVE {
                    let target = self.panel.as_ref().and_then(|p| p.pairing_remove.clone());
                    self.cancel_panel(tx);
                    if let Some(target) = target {
                        self.confirm_remove_pairing(target);
                    }
                    return;
                }
                if method == super::server_tailscale::DISABLE
                    || method == super::server_tailscale::LOGOUT
                {
                    let target = self.panel.as_ref().and_then(|p| p.tailscale.clone());
                    self.cancel_panel(tx);
                    if let Some(target) = target {
                        self.confirmed_tailscale(target);
                    }
                    return;
                }
                let target = self.panel.as_ref().and_then(|p| p.target.clone());
                let session = self.panel.as_ref().and_then(|p| p.session.clone());
                let layer = self.panel.as_ref().and_then(|p| p.layer.clone());
                let tab = self.panel.as_ref().and_then(|p| p.tab.clone());
                self.close_panel(tx);
                // A layer close names its own session and layer: it never falls back to the
                // session on screen, and a changed layer closes nothing.
                if let Some(layer) = layer {
                    self.confirmed_layer_close(&layer);
                    return;
                }
                if let Some(tab) = tab {
                    self.confirmed_tab_close(&tab, payload, Hold::default());
                    return;
                }
                if let Some(session) = session {
                    let mut payload = payload;
                    payload["session_id"] = json!(session.session);
                    self.send_close(session.host, HumanClose::Session, payload, Hold::default());
                    return;
                }
                match target.filter(|_| method == "block.close") {
                    Some(target) if payload.get("block_ids").is_some() => {
                        self.confirmed_pane_close(&target, &payload, Hold::default());
                    }
                    Some(target) => {
                        self.send_close(target.host, HumanClose::Pane, payload, Hold::default());
                    }
                    None if method == "session.close_window" || method == "block.close" => {
                        if let Some(session) = &self.model().selected {
                            let mut payload = payload;
                            payload["session_id"] = json!(session);
                            let kind = if method == "block.close" {
                                HumanClose::Pane
                            } else {
                                HumanClose::Tab
                            };
                            self.send_close(self.active, kind, payload, Hold::default());
                        }
                    }
                    None => self.request(&method, payload),
                }
            }
            _ => {}
        }
    }

    pub fn change_font(&mut self, delta: f32) {
        self.settings.font_size = (self.settings.font_size + delta).clamp(8., 48.);
        self.resize_terminals();
        self.save();
    }

    pub fn finish_drag(&mut self) {
        if let Some(drag) = self.drag.take()
            && drag.ratio != drag.start
        {
            self.resize_divider(drag.host, &drag.session, &drag.divider, drag.ratio);
        }
    }

    pub(super) fn resize_divider(
        &mut self,
        host: usize,
        session: &str,
        divider: &Divider,
        ratio: f64,
    ) {
        self.send(
            host,
            HostCommand::Request {
                method: "session.resize_pane".into(),
                payload: json!({
                    "session_id": session,
                    "direction": if divider.horizontal { "horizontal" } else { "vertical" },
                    "before_block_id": divider.before,
                    "after_block_id": divider.after,
                    "ratio": ratio,
                }),
            },
        );
    }

    /// A field's model. Rune may write back to a field that its own key just removed (Escape
    /// closing the popup), so a closed panel's writes land in a scratch edit.
    /// Turn a switcher row into a field holding its session's name, selected.
    pub fn start_rename(&mut self, host: usize, session: String) {
        let Some(label) = self.hosts[host]
            .model
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .map(|s| s.label.clone())
        else {
            return;
        };
        let Some(panel) = &mut self.panel else { return };
        let mut edit = TextEdit::new(&label);
        edit.anchor = 0;
        edit.focus = label.len();
        edit.focused = true;
        if let Some(search) = panel.inputs.first_mut() {
            search.focused = false;
        }
        panel.rename = Some((
            SessionTarget {
                host,
                session,
                label,
            },
            edit,
        ));
    }

    /// Leave the row being renamed, saving its new name when `save`; the search field gets
    /// the keyboard back.
    pub fn finish_rename(&mut self, save: bool) {
        let Some(panel) = &mut self.panel else { return };
        let Some((target, edit)) = panel.rename.take() else {
            return;
        };
        if let Some(search) = panel.inputs.first_mut() {
            search.focused = true;
        }
        let label = edit.text.trim();
        if save && !label.is_empty() && label != target.label {
            self.session_request(&target, "session.set_label", json!({"label": label}));
        }
    }

    /// Ask to close a switcher row's session; cancelling returns to the switcher.
    pub fn close_from_switcher(&mut self, host: usize, session: &str, tx: &mut Tx) {
        let Some(label) = self.hosts[host]
            .model
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .map(|s| s.label.clone())
        else {
            return;
        };
        let target = SessionTarget {
            host,
            session: session.to_owned(),
            label,
        };
        self.perform(Intent::Session(target, SessionAction::Close), tx);
    }

    pub fn rename_input(&mut self) -> &mut TextEdit {
        match self.panel.as_mut().and_then(|p| p.rename.as_mut()) {
            Some((_, edit)) => edit,
            None => &mut self.scratch,
        }
    }

    pub fn edit_input(&mut self, index: usize) -> &mut TextEdit {
        match self.panel.as_mut().and_then(|p| p.inputs.get_mut(index)) {
            Some(edit) => edit,
            None => &mut self.scratch,
        }
    }
}

/// The window's title, for task switchers: the tab on screen, then its session and host.
/// Until a session is chosen it is the app's name and the host.
/// The background opacity asked for: `launch` (`--background-opacity`) while it lasts, else
/// the saved one.
pub(super) fn opacity_setting(settings: &Settings, launch: Option<f32>) -> f32 {
    rex_rune::settings::interface::normalize_background_opacity(
        launch.unwrap_or(settings.interface.background_opacity),
    )
}

/// Whether the window should be able to show the desktop behind it: rounded corners or a
/// background opacity below 100%, where Rex can draw them. Read at launch to create the window
/// and after either setting changes.
pub(super) fn transparent_window(settings: &Settings, launch: Option<f32>) -> bool {
    let chrome = super::platform::chrome::ROUND_WINDOW && settings.interface.rounded_window_corners;
    let see_through =
        super::platform::chrome::TRANSLUCENT_WINDOW && opacity_setting(settings, launch) < 1.;
    chrome || see_through
}

fn window_title(tab: Option<&str>, session: Option<&str>, host: &str) -> String {
    match (tab, session) {
        (Some(tab), Some(session)) => format!("{tab} - {session} · {host}"),
        (Some(name), None) | (None, Some(name)) => format!("{name} · {host}"),
        (None, None) => format!("Rex · {host}"),
    }
}

#[cfg(test)]
#[test]
fn window_title_leads_with_the_tab_then_names_session_and_host() {
    assert_eq!(
        window_title(Some("vim"), Some("lunar-basin"), "shuvdev"),
        "vim - lunar-basin · shuvdev"
    );
    assert_eq!(
        window_title(None, Some("lunar-basin"), "shuvdev"),
        "lunar-basin · shuvdev"
    );
    assert_eq!(window_title(None, None, "shuvdev"), "Rex · shuvdev");
}
