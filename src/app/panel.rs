//! Popup and dialog state, and the action lists the switcher, Commands and menus show.
use super::matching;
use super::splits::SplitWay;
use super::tabs::{TabAction, TabTarget};
use super::theme::{MONITOR, SERVER};
use super::workspace::{HostId, Workspace};
use rex_rune::{
    fuzzy, layers,
    settings::{ChromeTheme, TerminalThemeChoice},
    terminal_theme::{BUILTIN_PREFIX, BUILTINS},
};
use rune::TextEdit;
use serde_json::Value;

#[derive(Clone, Debug)]
pub enum Intent {
    InspectProgramResume,
    Select(usize, String),
    Tab(String),
    SlotPicker(rex_rune::slots::SlotId),
    SlotAction(Box<super::slots::SlotMenu>, super::slots::SlotAction),
    SlotTarget(rex_rune::slots::SlotId, super::navigation::Visit),
    CloseSlot(rex_rune::slots::SlotId),
    /// A new workspace slot beside the focused one, showing this session or tab.
    OpenInSplit(super::navigation::Visit, rex_rune::slots::SplitAxis),
    GoPinned(usize, rex_rune::settings::PinnedTab),
    Unpin(rex_rune::settings::PinnedTab),
    /// Go to workspace `n` (from 1), the one with this ID when the row was listed.
    GotoWorkspace(usize, String),
    WorkspaceRow(String, super::slots::WorkspaceAction),
    NewWorkspaceFromView,
    /// `None`: a new workspace with just this tab.
    AddToWorkspace(super::navigation::Visit, Option<String>),
    /// Add to workspace…: the list of workspaces it can go to.
    AddToWorkspaceMenu(super::navigation::Visit),
    ActivityTab(super::notify::NoteTarget),
    Port(super::ports::PortKey),
    /// A named client action shared with the shortcut dispatcher.
    ClientAction(&'static str, Value),
    Switcher,
    /// Create a session on a host at once, named when a switcher query gave a name.
    CreateOn(usize, Option<String>),
    ChooseHost(String),
    SwitchHost(usize),
    MovePaneTo(String),
    RetryHost(usize),
    /// Pause or resume an `ssh://` host's automatic retries.
    PauseRetries(HostId, bool),
    /// Open the sidebar host filter list.
    OpenHostFilter,
    /// Show every saved host in the sidebar, and close the filter list.
    HostFilterAll,
    /// Show only connected hosts in the sidebar, and close the filter list.
    HostFilterOnline,
    /// Show only this saved host in the sidebar (besides the active one), and close the list.
    HostFilterSolo(usize),
    /// Check or uncheck this saved host without closing the filter list.
    HostFilterToggle(usize),
    /// Review an opt-in, one-time personal server start.
    StartSsh(usize),
    InstallSsh(usize),
    HostKey(usize),
    /// The default shell form for a host.
    HostShell(usize),
    /// The download folder form (Settings).
    DownloadFolder,
    InsertPath(usize),
    Pane(PaneTarget, PaneAction),
    /// A floating-layer verb on the layer its target captured.
    Layer(LayerTarget, LayerAction),
    /// The floating-layer verbs for a captured pane: the row marked with a chevron in the
    /// pane menu.
    LayerMenu(LayerTarget),
    Session(SessionTarget, SessionAction),
    /// A tab action on a named tab of any host and session.
    Window(TabTarget, TabAction),
    NewSession,
    NewWindow,
    Split(SplitWay),
    RenameSession,
    RenameWindow(String),
    CloseWindow(String),
    Zoom,
    Sidebar,
    Settings,
    Fonts,
    AddFallback,
    Font(String),
    ClientLabel,
    RemoteControl(usize),
    /// The Add host list: the tailnet's machines, or an endpoint by hand.
    AddHost,
    /// Attach to the Rex server with built-in Tailscale on a listed machine at once.
    AddMachine(usize),
    /// The SSH form for a listed machine.
    MachineForm(usize),
    /// The endpoint form, from the Add host list.
    AddHostManually,
    EditHost(usize),
    RemoveHost(usize),
    Retry,
    /// The terminal theme picker, from Settings.
    ChooseTheme,
    /// Declare this terminal theme from now on, then return to Settings.
    Theme(TerminalThemeChoice),
    /// The chrome palette picker, from Settings.
    ChooseChrome,
    ChooseChromeSlot(super::appearance::ChromeSlot),
    /// Draw the chrome in this palette from now on, then return to Settings.
    Chrome(ChromeTheme),
    /// The SSH agent picker, from Settings → Remote Hosts.
    ChooseSshAgent,
    /// Use this SSH agent for `ssh://` hosts, then return to Settings.
    SshAgent(rex_rune::settings::ssh::SshAgent),
    /// Open the custom SSH agent socket form from the SSH agent picker.
    SshAgentCustom,
    /// Open Settings → Updates.
    Updates,
    /// Trigger an immediate release metadata check.
    CheckUpdates,
    /// The Downloads popover.
    Downloads,
    /// Open Settings → About.
    About,
    /// Take this option of the open `Choice` list (a Settings `select_row`).
    Choose(usize),
    /// A Commands row that is not a named action.
    Command(super::commands::Run),
    /// Open a waiting `rex.ui` prompt modal (Commands row; never a registered remote action).
    OpenPrompt(super::prompts::PromptKey),
    /// A row of Settings → Shortcuts' Configuration menu.
    Shortcuts(super::recorder::Menu),
}
impl Intent {
    pub(super) fn shortcut(&self) -> Option<(&'static str, Value)> {
        use serde_json::json;
        Some(match self {
            Self::ClientAction(name, args) => (*name, args.clone()),
            Self::GoPinned(index, _) => (super::pinned_tabs::GOTO, json!({"index":index})),
            Self::GotoWorkspace(index, _) => (
                super::slots::workspaces::GOTO,
                super::slots::workspaces::goto_args(*index),
            ),
            Self::AddHost => ("client.host.add", Value::Null),
            Self::RemoveHost(_) => ("client.host.remove", Value::Null),
            Self::NewSession => ("session.new", Value::Null),
            Self::NewWindow => ("client.tab.new", Value::Null),
            Self::SlotAction(menu, action) => {
                use super::slots::{self, SlotAction};
                use rex_rune::slots::SplitAxis;
                if menu.slot != menu.foreground {
                    // The shortcut acts on the keyboard slot.
                    return None;
                }
                match action {
                    SlotAction::NewTab => ("client.tab.new", Value::Null),
                    SlotAction::SplitPane(way) => ("pane.split", json!({"direction":way.arg()})),
                    SlotAction::ClosePane => ("pane.close", Value::Null),
                    SlotAction::SplitWorkspace(SplitAxis::Horizontal) => {
                        (slots::SPLIT_RIGHT, Value::Null)
                    }
                    SlotAction::SplitWorkspace(SplitAxis::Vertical) => {
                        (slots::SPLIT_DOWN, Value::Null)
                    }
                    SlotAction::Swap => (slots::SWAP_SLOTS, Value::Null),
                }
            }
            Self::RenameSession => ("session.rename", Value::Null),
            Self::RenameWindow(_) => ("client.tab.rename", Value::Null),
            Self::CloseWindow(_) => ("client.tab.close", Value::Null),
            Self::Window(_, tab) => match tab {
                TabAction::Rename => ("client.tab.rename", Value::Null),
                TabAction::Mute => ("client.tab.mute", Value::Null),
                // A menu row only: no action copies a link.
                TabAction::CopyLink => return None,
                TabAction::Pin => (super::pinned_tabs::PIN, Value::Null),
                // The target's tab, which the focused slot's may not be.
                TabAction::OpenInSplitRight | TabAction::OpenInSplitDown => return None,
                TabAction::MoveLeft => ("client.tab.move", json!({"direction":"left"})),
                TabAction::MoveRight => ("client.tab.move", json!({"direction":"right"})),
                // A new tab in the target's session, which the shortcut's may not be.
                TabAction::New => return None,
                TabAction::CloseOthers => ("client.tab.close_others", Value::Null),
                TabAction::Close => ("client.tab.close", Value::Null),
            },
            Self::Sidebar => ("client.sidebar.toggle", Value::Null),
            Self::Settings => ("client.settings", Value::Null),
            Self::Pane(_, pane) => match pane {
                PaneAction::Split(way) => ("pane.split", json!({"direction":way.arg()})),
                PaneAction::Zoom => ("pane.zoom", Value::Null),
                PaneAction::Reconnect => ("pane.reconnect", Value::Null),
                PaneAction::Download => (super::actions::DOWNLOAD, Value::Null),
                PaneAction::Ports => (super::ports::ACTION, Value::Null),
                PaneAction::ProgramResume => (super::program_resume::ACTION, Value::Null),
                PaneAction::InsertPath => (super::directory::ACTION, Value::Null),
                PaneAction::GoToDirectory => (super::directory::GO, Value::Null),
                PaneAction::Close => ("pane.close", Value::Null),
                PaneAction::Copy => ("pane.copy", Value::Null),
                PaneAction::Paste => ("pane.paste", Value::Null),
                PaneAction::SelectAll => ("pane.select_all", Value::Null),
                PaneAction::CopyId => ("pane.copy_id", Value::Null),
                PaneAction::Clear => ("pane.clear", Value::Null),
                PaneAction::Reset => ("pane.reset", Value::Null),
                PaneAction::Rename => ("pane.rename", Value::Null),
            },
            Self::Layer(_, action) => (action.name(), Value::Null),
            // The host on screen's Reload and Copy run its actions; this computer's have none.
            Self::Command(super::commands::Run::Config(row)) if !row.home => {
                (row.verb.action(), Value::Null)
            }
            _ => return None,
        })
    }

    /// Actions that open another panel instead of closing the current one, or close it
    /// themselves.
    pub fn opens_followup(&self) -> bool {
        matches!(
            self,
            Intent::InsertPath(_)
                | Intent::Switcher
                | Intent::OpenHostFilter
                | Intent::ClientAction(
                    "client.settings" | "session.switch" | super::activity_list::ACTION | super::ports::ACTION | super::program_resume::ACTION | super::about::ABOUT | super::recorder::EDIT,
                    _
                )
                | Intent::Shortcuts(super::recorder::Menu::ResetAll)
                // Each asks or lists before anything happens.
                | Intent::ClientAction(
                    "client.close"
                        | "client.host.switch"
                        | "pane.move_to_tab"
                        | "pane.close_others"
                        | super::commands::CLOSE_SESSION
                        | super::commands::CHOOSE_THEME
                        | super::server_page::STOP,
                    _
                )
                | Intent::MovePaneTo(_)
                | Intent::LayerMenu(_)
                | Intent::AddToWorkspaceMenu(_)
                | Intent::ChooseHost(_)
                | Intent::HostShell(_)
                | Intent::DownloadFolder
                | Intent::StartSsh(_)
                | Intent::InstallSsh(_)
                | Intent::HostKey(_)
                | Intent::OpenPrompt(_)
                | Intent::RenameSession
                | Intent::RenameWindow(_)
                | Intent::CloseWindow(_)
                | Intent::Window(
                    _,
                    TabAction::Rename | TabAction::CloseOthers | TabAction::Close
                )
                | Intent::Settings
                | Intent::Updates
                | Intent::Downloads
                | Intent::About
                | Intent::Fonts
                | Intent::AddFallback
                | Intent::ClientLabel
                | Intent::ChooseTheme
                | Intent::ChooseChrome
                | Intent::ChooseChromeSlot(_)
                | Intent::ChooseSshAgent
                | Intent::SshAgentCustom
                | Intent::AddHost
                | Intent::AddMachine(_)
                | Intent::MachineForm(_)
                | Intent::AddHostManually
                | Intent::EditHost(_)
                | Intent::RemoveHost(_)
                | Intent::SlotAction(_, super::slots::SlotAction::ClosePane)
                | Intent::Pane(
                    _,
                    PaneAction::Rename | PaneAction::Close | PaneAction::Download | PaneAction::Ports | PaneAction::ProgramResume | PaneAction::InsertPath | PaneAction::GoToDirectory
                )
                | Intent::Session(_, SessionAction::Rename | SessionAction::Close)
        )
    }
}

/// The sidebar session a session menu, its rename form or its close confirm acts on: any
/// host's, not only the selected one, so every request names it explicitly.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionTarget {
    pub host: usize,
    pub session: String,
    pub label: String,
}

#[derive(Clone, Copy, Debug)]
pub enum SessionAction {
    Rename,
    MoveUp,
    MoveDown,
    /// Copy its `rex://session` link; nothing is sent to the server.
    CopyLink,
    Close,
}

#[derive(Clone, Debug)]
pub struct PaneTarget {
    pub host: usize,
    pub session: String,
    pub block: String,
    /// The server's label for the pane, which Rename starts from.
    pub label: String,
    /// What the pane is called on screen (`activity::pane_name`).
    pub name: String,
    pub tab: String,
}

/// A floating layer captured from the server's view: the host, connection, session, tab and
/// layer it belonged to, the pane the action names, and every pane in it. A request re-checks
/// all of them, so a layer that changed is reported rather than retargeted.
#[derive(Clone, Debug, PartialEq)]
pub struct LayerTarget {
    pub host: usize,
    pub host_id: HostId,
    pub epoch: u64,
    pub session: String,
    pub window: String,
    pub layer: String,
    /// The pane an action names: the focused pane, the menu's pane, or the layer's first block.
    pub block: String,
    /// Block IDs and screen names in opening order.
    pub panes: Vec<(String, String)>,
    pub host_name: String,
    pub tab: String,
    pub pane: String,
    /// What the layer is called on screen: its first pane, and `+N` for the rest.
    pub name: String,
    /// Whether the view says this layer floats (an unknown kind floats too).
    pub floating: bool,
    pub minimized: bool,
}

/// What a layer row or verb does to the layer its target names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerAction {
    /// `session.float_block`: this pane into a new floating layer of its own window.
    Float,
    /// `session.new_layer`: one new pane in a new floating layer of the tab on screen.
    NewFloating,
    /// `session.set_layer_state` with `minimized`.
    Minimize,
    /// `session.set_layer_state` with `normal` and `focus`: restore and raise in one revision.
    Focus,
    /// `session.raise_layer`: bring to front, leaving focus and bounds alone.
    Raise,
    /// `session.move_block`: this pane beside the tab's first tiled pane.
    ReturnToTiles,
    /// `session.close_layer`: every pane in the layer, after confirmation.
    Close,
}

impl LayerAction {
    /// The registered client action that runs this verb, for the row's shortcut hint.
    pub fn name(self) -> &'static str {
        match self {
            Self::Float => "pane.float",
            Self::NewFloating => "pane.new_floating",
            Self::Minimize => "pane.minimize_layer",
            Self::Focus => "pane.restore_layer",
            Self::Raise => "pane.raise_layer",
            Self::ReturnToTiles => "pane.return_to_tiles",
            Self::Close => "pane.close_layer",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum PaneAction {
    Split(SplitWay),
    Zoom,
    Rename,
    Close,
    Reconnect,
    /// Open the Download from <host> dialog for this pane.
    Download,
    InsertPath,
    /// The same browser over folders only; it types `cd <folder>` without Enter.
    GoToDirectory,
    Ports,
    ProgramResume,
    /// The pane's selected text to the clipboard.
    Copy,
    /// The clipboard into the pane, as Ctrl Shift V does for the focused one.
    Paste,
    /// Select the pane's screen and scrollback.
    SelectAll,
    /// The pane's block ID to the clipboard, for `rex` commands that name a block.
    CopyId,
    /// `terminal.clear`: screen and scrollback, keeping the current line.
    Clear,
    /// `terminal.reset`: the terminal's starting state; the program keeps running.
    Reset,
}

#[derive(Clone, Debug)]
pub enum Form {
    ClientLabel,
    /// A host's default shell for new terminals.
    HostShell(usize),
    /// Where downloads are saved: `downloads.directory`.
    DownloadFolder,
    /// Custom SSH agent Unix socket path: `ssh.agent`.
    SshAgentSocket,
    /// `None`: the selected session (Commands); `Some`: a sidebar row's session.
    RenameSession(Option<SessionTarget>),
    RenameWindow(String),
    RenamePane(String),
    AddHost,
    /// A reachable endpoint and the server's listener facts.
    Discovered(String),
    /// A listed machine's name and SSH user, from the Add host list.
    AddSsh(usize),
    /// A host's name, endpoint and default shell, from Settings.
    EditHost(usize),
    /// A saved workspace's name, by ID.
    RenameWorkspace(String),
}

/// The options a Settings `select_row` lists in its popup, and what choosing one does.
#[derive(Clone, Debug)]
pub struct Choice {
    pub options: Vec<String>,
    pub current: Option<usize>,
    /// Optional supporting text under the corresponding value.
    pub notes: &'static [Option<&'static str>],
    /// Called with the chosen index after the list has closed.
    pub apply: fn(&mut Workspace, usize, &mut rune::Tx),
}

/// The sections of Settings, in the order its sidebar lists them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsSection {
    Server,
    #[default]
    Interface,
    Terminal,
    Notifications,
    Integrations,
    Hosts,
    Shortcuts,
    Updates,
    About,
    Experimental,
}
impl SettingsSection {
    pub const ALL: [SettingsSection; 10] = [
        SettingsSection::Server,
        SettingsSection::Interface,
        SettingsSection::Terminal,
        SettingsSection::Shortcuts,
        SettingsSection::Integrations,
        SettingsSection::Notifications,
        SettingsSection::Hosts,
        SettingsSection::Updates,
        SettingsSection::About,
        SettingsSection::Experimental,
    ];
    pub fn title(self) -> &'static str {
        match self {
            SettingsSection::Server => "Server",
            SettingsSection::Interface => "Interface",
            SettingsSection::Terminal => "Terminal",
            SettingsSection::Notifications => "Notifications",
            SettingsSection::Integrations => "Integrations",
            SettingsSection::Hosts => "Remote Hosts",
            SettingsSection::Shortcuts => "Shortcuts",
            SettingsSection::Updates => "Updates",
            SettingsSection::About => "About",
            SettingsSection::Experimental => "Experimental",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            SettingsSection::Server => "server",
            SettingsSection::Interface => "interface",
            SettingsSection::Terminal => "terminal",
            SettingsSection::Notifications => "notifications",
            SettingsSection::Integrations => "integrations",
            SettingsSection::Hosts => "hosts",
            SettingsSection::Shortcuts => "shortcuts",
            SettingsSection::Updates => "updates",
            SettingsSection::About => "about",
            SettingsSection::Experimental => "experimental",
        }
    }
}

#[derive(Clone, Debug)]
pub enum PanelKind {
    /// `true`: the session switcher; `false`: Commands.
    Picker(bool),
    SlotTarget(rex_rune::slots::SlotId),
    Pinned(rex_rune::settings::PinnedTab),
    /// The toolbar's workspace menu, under its button: the workspaces in one server's view,
    /// the layout in a workspace.
    WorkspaceSplitMenu,
    SlotMenu(super::slots::SlotMenu),
    /// A sidebar workspace row's menu, by ID.
    WorkspaceRow(String),
    /// Confirm deleting a workspace with slots; its sessions and tabs keep running.
    DeleteWorkspace(String),
    /// Add to workspace…: a new one or a saved one for this session or tab.
    AddToWorkspace(super::navigation::Visit),
    Activity,
    Terminals,
    Ports(super::ports::Target),
    ProgramResume(super::program_resume::Target),
    Hosts(String),
    /// The sidebar's host filter: All Hosts, Online Hosts, then a checkbox for each host.
    HostFilter,
    SwitchHost,
    MovePane,
    Pane,
    /// The floating-layer verbs for the layer the panel captured, opened from the
    /// pane menu's one Floating layer row.
    Layer,
    Session,
    /// A sidebar host header's right-click menu.
    Host(usize),
    /// A tab's right-click menu; the tab is the panel's `tab`.
    Window,
    Form(Form),
    Settings,
    /// The terminal themes, filtered by the search field.
    Themes,
    Fonts(super::font_picker::FontPick),
    /// The chrome palettes.
    Chromes(super::appearance::ChromeSlot),
    /// The SSH agent choices (System default, detected agents, Custom socket…).
    SshAgents,
    /// The values of one setting, from a Settings `select_row`.
    Choice(Choice),
    /// The Add host list of the tailnet's machines, filtered by the search field.
    Discover,
    /// Confirm forgetting a saved host; its server and programs are untouched.
    RemoveHost(usize),
    /// Ask before answering a live OSC 52 clipboard read query from the focused owned pane.
    ClipboardRead(super::clipboard_read::PendingClipboardRead),
    Confirm {
        method: String,
        payload: Value,
        description: String,
    },
    /// Captures the endpoint, not a mutable host index.
    StartSsh {
        endpoint: String,
    },
    InstallSsh {
        endpoint: String,
    },
    HostKey {
        endpoint: String,
    },
    /// Configuration menu anchored beside the Shortcuts filter.
    ShortcutMenu,
    /// Confirmation for forgetting the app-owned shortcut layer.
    ResetShortcuts,
    /// The preview of a `rex skill` change, waiting for Keep or Apply.
    AgentChange {
        change: super::integrations::AgentChange,
        steps: Vec<super::integrations::Step>,
    },
    /// Download a file from the captured pane's machine; see `downloads.rs`.
    Download(super::downloads::Dialog),
    PairDevice(super::pair_device::Dialog),
    PairingSheet(super::server_pairing::Sheet),
    Prompt(super::prompts::PromptKey),
    Directory(super::directory::Browser),
    /// The Downloads popover: this launch's transfers.
    Downloads,
}

pub struct Panel {
    pub kind: PanelKind,
    pub title: String,
    pub inputs: Vec<TextEdit>,
    /// (label, placeholder) for each input.
    pub fields: Vec<(String, String)>,
    pub selected: usize,
    /// The row the keyboard points at, while it has an identity of its own (`Entry::id`) and
    /// `selected` is still where the keyboard left it: a rebuilt list keeps the selection on
    /// that row, and Enter runs it, whatever position it now has.
    pub row: Option<(usize, String)>,
    /// Scroll the keyboard selection into view on the next commit.
    pub reveal: bool,
    /// Activity-only local redraw deadline, discarded with the popup.
    pub activity_refresh: Option<std::time::Instant>,
    pub server_refresh: Option<std::time::Instant>,
    pub stop_server: Option<super::server_page::StopTarget>,
    pub pairing_remove: Option<super::server_pairing::RemoveTarget>,
    /// The built-in Tailscale change a confirmation was opened for.
    pub tailscale: Option<super::server_tailscale::TailscaleTarget>,
    pub error: Option<String>,
    pub target: Option<PaneTarget>,
    pub session: Option<SessionTarget>,
    /// Opening intent shared by the pane menu, layer submenu and close confirmation.
    pub layer: Option<LayerTarget>,
    pub layer_invalid: bool,
    /// Keep the pane menu's rows in place across connection changes.
    pub resume_row: bool,
    /// The tab a tab menu, its rename form or its close confirmations act on.
    pub tab: Option<TabTarget>,
    pub back: Option<Box<Panel>>,
    pub anchor: Option<(f32, f32)>,
    /// The trigger to return focus to. A list also uses it as the anchor
    /// for positioning the popup over its parent in `back`.
    pub anchor_to: Option<String>,
    /// A switcher row being renamed in place, and its field.
    pub rename: Option<(SessionTarget, TextEdit)>,
    /// For `Form::AddHost`: whether to save the new host to Rex's shared host list (`hosts.put`).
    pub save_shared: bool,
    /// For the host forms: **Pause automatic retries**, shown while the endpoint is `ssh://`.
    pub pause_retries: bool,
    /// For `Form::EditHost` / `PanelKind::RemoveHost`: the host's `shared.id` when the panel
    /// opened, so a stale dialog cannot mutate a host whose shared link changed meanwhile.
    pub opened_shared_id: Option<String>,
}

impl Panel {
    /// Whether this is a host form for a host reached over SSH, as its endpoint reads now.
    pub fn edits_ssh_host(&self) -> bool {
        match &self.kind {
            PanelKind::Form(Form::AddSsh(_)) => true,
            PanelKind::Form(Form::AddHost | Form::Discovered(_) | Form::EditHost(_)) => self
                .inputs
                .get(1)
                .is_some_and(|endpoint| rex_rune::ssh::is_endpoint(endpoint.text.trim())),
            _ => false,
        }
    }

    /// A finder row can move between pointer down and release. Give it a
    /// stable key distinct from the same terminal in the rail.
    pub fn entry_key(&self, index: usize, id: Option<&str>) -> String {
        if matches!(self.kind, PanelKind::Terminals | PanelKind::SlotTarget(_))
            && let Some(id) = id
        {
            return format!("entry:{id}");
        }
        format!("entry:{index}")
    }

    pub fn new(kind: PanelKind, title: &str, fields: &[(&str, &str, &str)]) -> Self {
        let mut inputs: Vec<TextEdit> = fields
            .iter()
            .map(|(_, _, text)| TextEdit::new(*text))
            .collect();
        if let Some(first) = inputs.first_mut() {
            first.focused = true;
        }
        Self {
            kind,
            title: title.into(),
            inputs,
            fields: fields
                .iter()
                .map(|(l, p, _)| ((*l).into(), (*p).into()))
                .collect(),
            selected: 0,
            row: None,
            reveal: false,
            activity_refresh: None,
            server_refresh: None,
            stop_server: None,
            pairing_remove: None,
            tailscale: None,
            error: None,
            target: None,
            session: None,
            layer: None,
            layer_invalid: false,
            resume_row: false,
            tab: None,
            back: None,
            anchor: None,
            anchor_to: None,
            rename: None,
            save_shared: false,
            pause_retries: false,
            opened_shared_id: None,
        }
    }

    /// Temporary menus and their submenus share a layout and close on window focus loss.
    /// Every kind is named, so a new one has to be put on one side or the other.
    pub fn is_context_menu(&self) -> bool {
        match self.kind {
            PanelKind::Pane
            | PanelKind::Layer
            | PanelKind::Session
            | PanelKind::Host(_)
            | PanelKind::Window
            | PanelKind::Pinned(_)
            | PanelKind::SlotMenu(_)
            | PanelKind::WorkspaceSplitMenu
            | PanelKind::WorkspaceRow(_)
            | PanelKind::AddToWorkspace(_) => true,
            PanelKind::Picker(_)
            | PanelKind::SlotTarget(_)
            | PanelKind::DeleteWorkspace(_)
            | PanelKind::Activity
            | PanelKind::Terminals
            | PanelKind::Ports(_)
            | PanelKind::ProgramResume(_)
            | PanelKind::Hosts(_)
            | PanelKind::HostFilter
            | PanelKind::SwitchHost
            | PanelKind::MovePane
            | PanelKind::Form(_)
            | PanelKind::Settings
            | PanelKind::Themes
            | PanelKind::Fonts(_)
            | PanelKind::Chromes(_)
            | PanelKind::SshAgents
            | PanelKind::Choice(_)
            | PanelKind::Discover
            | PanelKind::ClipboardRead(_)
            | PanelKind::RemoveHost(_)
            | PanelKind::Confirm { .. }
            | PanelKind::StartSsh { .. }
            | PanelKind::InstallSsh { .. }
            | PanelKind::HostKey { .. }
            | PanelKind::ShortcutMenu
            | PanelKind::ResetShortcuts
            | PanelKind::AgentChange { .. }
            | PanelKind::Download(_)
            | PanelKind::PairDevice(_)
            | PanelKind::PairingSheet(_)
            | PanelKind::Prompt(_)
            | PanelKind::Directory(_)
            | PanelKind::Downloads => false,
        }
    }

    pub fn is_list(&self) -> bool {
        matches!(
            self.kind,
            PanelKind::SwitchHost
                | PanelKind::MovePane
                | PanelKind::Picker(_)
                | PanelKind::SlotTarget(_)
                | PanelKind::Activity
                | PanelKind::Terminals
                | PanelKind::Ports(_)
                | PanelKind::ProgramResume(_)
                | PanelKind::Hosts(_)
                | PanelKind::HostFilter
                | PanelKind::Themes
                | PanelKind::Fonts(_)
                | PanelKind::Chromes(_)
                | PanelKind::SshAgents
                | PanelKind::Choice(_)
                | PanelKind::Discover
                | PanelKind::ShortcutMenu
                | PanelKind::Directory(_)
        ) || self.is_context_menu()
    }
}

pub struct Entry {
    pub activity: Option<super::activity_list::Presentation>,
    pub port: Option<super::ports::Presentation>,
    pub program_resume: Option<super::program_resume::Presentation>,
    /// The row's own identity across a rebuild, where the list has one (`Command.id`): a
    /// host wake that reorders the list finds the same row by this, not by its position.
    pub id: Option<std::borrow::Cow<'static, str>>,
    pub label: String,
    /// The bytes of `label` a search matched, sorted and apart; empty without a search.
    pub highlights: Vec<std::ops::Range<usize>>,
    pub detail: String,
    pub action: Intent,
    pub group: String,
    /// Optional identity when different groups can have the same displayed name.
    pub group_key: Option<String>,
    pub current: bool,
    pub followup: bool,
    pub enabled: bool,
    pub footer: bool,
    /// The group of a menu the row belongs to. A hairline separates one group from the next;
    /// it is drawn by the popup, so a group that is filtered away leaves no stray line.
    pub section: u8,
    /// A destructive row (Close…, Remove…): drawn in `DANGER`, last, after a separator.
    pub danger: bool,
    /// The shortcut `detail` spells, as keycaps (`shortcut_details` fills both).
    pub keys: super::keycaps::Chords,
    /// The part of `group` that is a name someone chose (a host, a session, a tab, a pane):
    /// the heading draws it in its own case, and the words around it in small capitals.
    pub group_name: Option<String>,
    /// Drawn before the group header: the host's kind in the switcher.
    pub group_icon: Option<&'static rune::Icon>,
    /// A create button at the right of the group header, with its help text.
    pub group_create: Option<(Intent, String)>,
    /// The colour `detail` is drawn in when it is an activity word and not a plain hint.
    pub tone: Option<u32>,
    /// A session's program, drawn as its tile before the label.
    pub program: Option<&'static super::program_icons::ProgramIcon>,
}
impl Entry {
    pub fn new(
        label: impl Into<String>,
        detail: impl Into<String>,
        group: impl Into<String>,
        action: Intent,
    ) -> Self {
        Self {
            activity: None,
            port: None,
            program_resume: None,
            id: None,
            label: label.into(),
            highlights: Vec::new(),
            detail: detail.into(),
            group: group.into(),
            group_key: None,
            followup: action.opens_followup(),
            action,
            current: false,
            enabled: true,
            footer: false,
            section: 0,
            danger: false,
            keys: Vec::new(),
            group_name: None,
            group_icon: None,
            group_create: None,
            tone: None,
            program: None,
        }
    }

    /// Names the part of the group's heading that keeps its case.
    pub fn group_named(mut self, name: impl Into<String>) -> Self {
        self.group_name = Some(name.into());
        self
    }

    /// Puts the row in a menu's group `section`.
    pub fn in_section(mut self, section: u8) -> Self {
        self.section = section;
        self
    }

    /// Marks the row destructive.
    pub fn destructive(mut self) -> Self {
        self.danger = true;
        self
    }
}

impl Workspace {
    /// A sidebar session's menu, in groups: Switch (unless current); Rename, Move up and down
    /// within its host, and Copy session link; Close, last and destructive. An offline host keeps Switch and offers
    /// Retry and Edit host… before Close, with the rest unavailable.
    fn session_entries(&self, target: &SessionTarget) -> Vec<Entry> {
        let host = &self.hosts[target.host].model;
        // In a workspace, Switch to session goes back to one server's view.
        let current = !self.slots.in_workspace()
            && self.active == target.host
            && host.selected.as_ref() == Some(&target.session);
        let position = host
            .sessions
            .iter()
            .position(|s| s.session_id == target.session);
        let mut entries = Vec::new();
        if !current {
            entries.push(Entry::new(
                "Switch to session",
                "",
                "",
                Intent::Select(target.host, target.session.clone()),
            ));
        }
        // With multi-server workspaces on: where else it can show.
        let multi = u8::from(self.multi_server_enabled());
        if multi > 0 {
            let visit = super::navigation::Visit {
                host: self.hosts[target.host].id,
                session: target.session.clone(),
                window: None,
            };
            let full = self.slots.in_workspace()
                && !self.slots.can_split()
                && !self.slots.is_empty_canvas();
            for (label, intent, blocked) in [
                (
                    "Open in split right",
                    Intent::OpenInSplit(visit.clone(), rex_rune::slots::SplitAxis::Horizontal),
                    full,
                ),
                (
                    "Open in split down",
                    Intent::OpenInSplit(visit.clone(), rex_rune::slots::SplitAxis::Vertical),
                    full,
                ),
                (
                    "Add to workspace…",
                    Intent::AddToWorkspaceMenu(visit),
                    false,
                ),
            ] {
                let detail = if !host.connected {
                    "Offline"
                } else if blocked {
                    "Workspace is full"
                } else {
                    ""
                };
                let mut entry = Entry::new(label, detail, "", intent).in_section(1);
                entry.enabled = detail.is_empty();
                entries.push(entry);
            }
        }
        for (label, action, enabled) in [
            ("Rename session…", SessionAction::Rename, true),
            (
                "Move up",
                SessionAction::MoveUp,
                position.is_some_and(|p| p > 0),
            ),
            (
                "Move down",
                SessionAction::MoveDown,
                position.is_some_and(|p| p + 1 < host.sessions.len()),
            ),
        ] {
            let mut entry = Entry::new(label, "", "", Intent::Session(target.clone(), action))
                .in_section(1 + multi);
            entry.enabled = enabled && host.connected;
            entries.push(entry);
        }
        // A link names the saved host and the session: offline too, as Mute tab is.
        entries.push(
            Entry::new(
                "Copy session link",
                "",
                "",
                Intent::Session(target.clone(), SessionAction::CopyLink),
            )
            .in_section(1 + multi),
        );
        if !host.connected {
            entries.push(
                Entry::new("Retry connection", "", "", Intent::RetryHost(target.host))
                    .in_section(2 + multi),
            );
            let blocked = self.shared_write_blocked(target.host);
            let mut edit = Entry::new(
                "Edit host…",
                blocked.as_deref().unwrap_or(""),
                "",
                Intent::EditHost(target.host),
            )
            .in_section(2 + multi);
            edit.enabled = blocked.is_none();
            entries.push(edit);
        }
        let mut close = Entry::new(
            "Close session…",
            "",
            "",
            Intent::Session(target.clone(), SessionAction::Close),
        )
        .in_section(3 + multi)
        .destructive();
        close.enabled = host.connected;
        entries.push(close);
        entries
    }

    /// The sidebar's host filter list: whether every host, only online hosts, or chosen hosts
    /// are listed, then one checkbox row per saved host. A host row's body selects that host
    /// alone; its checkbox toggles the host without closing the list.
    fn host_filter_entries(&self) -> Vec<Entry> {
        use rex_rune::settings::HostFilter;
        let filter = &self.settings.sidebar_host_filter;
        let online = self
            .hosts
            .iter()
            .filter(|host| host.model.connected)
            .count();
        let mut all = Entry::new("All Hosts", "", "", Intent::HostFilterAll);
        all.current = matches!(filter, HostFilter::All);
        all.id = Some("host-filter:all".into());
        let mut online_row = Entry::new(
            "Online Hosts",
            format!("{online} online"),
            "",
            Intent::HostFilterOnline,
        );
        online_row.current = matches!(filter, HostFilter::Online);
        online_row.tone = Some(super::theme::muted());
        online_row.id = Some("host-filter:online".into());
        let mut entries = vec![all, online_row];
        for (index, host) in self.settings.hosts.iter().enumerate() {
            let connected = self.hosts[index].model.connected;
            let checked =
                matches!(filter, HostFilter::Selected(_)) && filter.includes(&host.endpoint);
            let mut entry = Entry::new(
                host.label.clone(),
                if connected {
                    String::new()
                } else {
                    "Offline".into()
                },
                "",
                Intent::HostFilterSolo(index),
            )
            .in_section(1);
            // Checking a box starts a manual selection. All and Online are
            // modes of their own, so unchecked boxes do not mean hidden hosts.
            entry.group = match filter {
                HostFilter::Selected(set) => format!("Selected · {}", set.len()),
                _ => "Select hosts".to_owned(),
            };
            entry.current = checked;
            // The saved host's identity, so a wake that removes or reorders hosts never
            // toggles a different one.
            entry.id = Some(format!("host-filter:{}", self.hosts[index].id.0).into());
            if !connected {
                entry.tone = Some(super::theme::muted());
            }
            entries.push(entry);
        }
        entries
    }

    /// A sidebar host header's menu, in groups: New session; Retry while offline, Pause or
    /// Resume automatic retries for an SSH host and Start personal server… when it applies;
    /// Default shell… and Edit host…; Remove host…, last and destructive (not for the only host).
    fn host_entries(&self, host: usize) -> Vec<Entry> {
        let connected = self.hosts[host].model.connected;
        let mut create = Entry::new("New session", "", "", Intent::CreateOn(host, None));
        create.enabled = connected;
        let mut entries = vec![create];
        if !connected {
            entries.push(
                Entry::new("Retry connection", "", "", Intent::RetryHost(host)).in_section(1),
            );
        }
        let saved = &self.settings.hosts[host];
        if rex_rune::ssh::is_endpoint(&saved.endpoint) {
            let pause = !saved.pause_retries;
            let label = if pause {
                "Pause automatic retries"
            } else {
                "Resume automatic retries"
            };
            let intent = Intent::PauseRetries(self.hosts[host].id, pause);
            entries.push(Entry::new(label, "", "", intent).in_section(1));
        }
        if self.can_start_ssh(host) {
            entries.push(
                Entry::new(
                    "Start personal server…",
                    "Review first",
                    "",
                    Intent::StartSsh(host),
                )
                .in_section(1),
            );
        }
        if self.can_check_key(host).is_some() {
            entries.push(
                Entry::new("Check host key…", "Review first", "", Intent::HostKey(host))
                    .in_section(1),
            );
        }
        if self.can_install_ssh(host) {
            entries.push(
                Entry::new(
                    "Install Rex on this host…",
                    "Review first",
                    "",
                    Intent::InstallSsh(host),
                )
                .in_section(1),
            );
        }
        entries.push(
            Entry::new(
                "Default shell…",
                self.shell(host).unwrap_or_default(),
                "",
                Intent::HostShell(host),
            )
            .in_section(2),
        );
        let blocked = self.shared_write_blocked(host);
        let mut edit = Entry::new(
            "Edit host…",
            blocked.as_deref().unwrap_or(""),
            "",
            Intent::EditHost(host),
        )
        .in_section(2);
        edit.enabled = blocked.is_none();
        entries.push(edit);
        let mut remove = Entry::new(
            "Remove host…",
            blocked.as_deref().unwrap_or(""),
            "",
            Intent::RemoveHost(host),
        )
        .in_section(3)
        .destructive();
        remove.enabled = self.settings.hosts.len() > 1 && blocked.is_none();
        entries.push(remove);
        entries
    }

    fn host_picker_detail(&self, host: usize) -> String {
        if self.hosts[host].model.connected {
            super::server_page::address(&self.settings.hosts[host].endpoint)
                .unwrap_or_else(|| "Endpoint format not shown".into())
        } else {
            "Offline".into()
        }
    }

    /// This machine (a Unix socket) or a remote server.
    pub fn host_icon(&self, index: usize) -> &'static rune::Icon {
        if self.settings.hosts[index].endpoint.starts_with("unix://") {
            &MONITOR
        } else {
            &SERVER
        }
    }

    /// The server's own colours, the built-in themes, then the dark and the light Ghostty
    /// themes, each kept when its name matches `query`, best match first in its group.
    fn theme_entries(&self, query: &str) -> Vec<Entry> {
        let current = &self.settings.terminal_theme;
        let mut entries = Vec::new();
        let mut add = |label: &str, detail: &str, group: &str, choice: TerminalThemeChoice| {
            let mut e = Entry::new(label, detail, group, Intent::Theme(choice.clone()));
            if let Some(key) = matching::label(query, &mut e) {
                e.current = *current == choice;
                entries.push((e, key));
            }
        };
        add(
            "Follow server",
            if self.settings.terminal_theme_declared {
                "Resets to Rex's colours"
            } else {
                "Declares nothing"
            },
            "Server",
            TerminalThemeChoice::FollowServer,
        );
        add(
            "Rex default colours",
            "",
            "Server",
            TerminalThemeChoice::RexDefault,
        );
        add(
            "Follow chrome",
            &self.chrome.active_theme(&self.settings).name,
            "Built in",
            TerminalThemeChoice::FollowChrome,
        );
        for builtin in BUILTINS {
            let id = format!("{BUILTIN_PREFIX}{}", builtin.id);
            add(builtin.name, "", "Built in", TerminalThemeChoice::Named(id));
        }
        for (group, light) in [("Dark", false), ("Light", true)] {
            for theme in self.themes.iter().filter(|t| t.light == light) {
                add(
                    &theme.name,
                    if theme.custom { "Custom" } else { "" },
                    group,
                    TerminalThemeChoice::Named(theme.name.clone()),
                );
            }
        }
        matching::rank_in_groups(entries)
    }

    pub fn entries(&self) -> Vec<Entry> {
        let Some(panel) = &self.panel else {
            return vec![];
        };
        if let PanelKind::Directory(browser) = &panel.kind {
            return self.directory_entries(browser);
        }
        let query = self.query();
        let lower = query.to_lowercase();
        if let PanelKind::SlotTarget(id) = panel.kind {
            return self.slot_entries(id, &lower);
        }
        if let PanelKind::Pinned(pin) = &panel.kind {
            return self.pin_menu_entries(pin);
        }
        if let PanelKind::SlotMenu(menu) = &panel.kind {
            return self.slot_menu_entries(menu);
        }
        if matches!(panel.kind, PanelKind::WorkspaceSplitMenu) {
            return self.workspace_split_menu_entries();
        }
        if let PanelKind::WorkspaceRow(id) = &panel.kind {
            return self.workspace_row_entries(id);
        }
        if let PanelKind::AddToWorkspace(visit) = &panel.kind {
            return self.add_to_workspace_entries(visit);
        }
        if let PanelKind::Ports(target) = &panel.kind {
            return self.ports_entries(target, &lower);
        }
        if let PanelKind::ProgramResume(target) = &panel.kind {
            return self.program_resume_entries(target, &lower);
        }
        if matches!(panel.kind, PanelKind::HostFilter) {
            return self.host_filter_entries();
        }
        if let PanelKind::Fonts(pick) = panel.kind {
            return self.font_entries(pick);
        }
        if matches!(panel.kind, PanelKind::Themes) {
            return self.theme_entries(&query);
        }
        if matches!(panel.kind, PanelKind::Discover) {
            return self.discovery_entries(&query);
        }
        if let PanelKind::Chromes(slot) = panel.kind {
            let (current, _) = self.chrome_choice(slot);
            // By name, or with every word in its ID, name, group or scheme ("rose_pine",
            // "light").
            let rows = self
                .chrome
                .library
                .entries()
                .filter_map(|(group, id, theme)| {
                    let mut entry = Entry::new(&theme.name, "", group, Intent::Chrome(id.clone()));
                    entry.current = id == current;
                    let fields = format!("{} {group} {}", id.id(), theme.palette.scheme());
                    let key = matching::label_or_fields(&query, &mut entry, &fields)?;
                    Some((entry, key))
                })
                .collect();
            return matching::rank_in_groups(rows);
        }
        if matches!(panel.kind, PanelKind::SshAgents) {
            return self.ssh_agent_entries();
        }
        if let PanelKind::Choice(choice) = &panel.kind {
            return choice
                .options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let mut e = Entry::new(option.clone(), "", "", Intent::Choose(index));
                    e.current = choice.current == Some(index);
                    e
                })
                .collect();
        }
        if matches!(panel.kind, PanelKind::Activity) {
            return self.activity_entries(&lower);
        }
        if matches!(panel.kind, PanelKind::Terminals) {
            return self.terminal_entries(&query);
        }
        if matches!(panel.kind, PanelKind::SwitchHost) {
            let rows = (0..self.hosts.len())
                .filter_map(|i| {
                    let mut entry = Entry::new(
                        self.settings.hosts[i].label.clone(),
                        "",
                        "",
                        Intent::SwitchHost(i),
                    );
                    entry.current = i == self.active;
                    entry.detail = self.host_picker_detail(i);
                    // The host's identity: a wake that renames or removes hosts never hands
                    // Enter another one.
                    entry.id = Some(format!("host:{}", self.hosts[i].id.0).into());
                    let key = matching::label(&query, &mut entry)?;
                    Some((entry, key))
                })
                .collect();
            return matching::rank_in_groups(rows);
        }
        if matches!(panel.kind, PanelKind::MovePane) {
            let Some(target) = &panel.target else {
                return Vec::new();
            };
            let rows = self.hosts[target.host]
                .model
                .views
                .get(&target.session)
                .into_iter()
                .flat_map(|v| &v.windows)
                .filter(|w| {
                    !w.layers
                        .iter()
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id.as_deref() == Some(&target.block))
                })
                .filter_map(|w| {
                    let id = w.window_id.clone()?;
                    let title = super::activity::tab_name(
                        &self.hosts[target.host].model,
                        w,
                        self.generated_titles(),
                    );
                    // The tab's identity: a wake that renames, reorders or closes tabs never
                    // moves the pane into a tab the keyboard did not pick.
                    let row = format!("move-to:{id}");
                    let mut entry = Entry::new(title, "", "", Intent::MovePaneTo(id));
                    entry.followup = false;
                    entry.id = Some(row.into());
                    let key = matching::label(&query, &mut entry)?;
                    Some((entry, key))
                })
                .collect();
            return matching::rank_in_groups(rows);
        }
        if matches!(panel.kind, PanelKind::ShortcutMenu) {
            return self.shortcut_menu_entries();
        }
        if let PanelKind::Hosts(name) = &panel.kind {
            return self
                .hosts
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    let mut e = Entry::new(
                        self.settings.hosts[i].label.clone(),
                        self.host_picker_detail(i),
                        "",
                        Intent::CreateOn(i, (!name.is_empty()).then(|| name.clone())),
                    );
                    e.enabled = h.model.connected;
                    e
                })
                .collect();
        }
        if let (PanelKind::Session, Some(target)) = (&panel.kind, &panel.session) {
            return self.session_entries(target);
        }
        if let PanelKind::Host(host) = panel.kind {
            return self.host_entries(host);
        }
        if let (PanelKind::Window, Some(target)) = (&panel.kind, &panel.tab) {
            let mut entries = self.tab_entries(target);
            // The shortcuts act on the session on screen; another session's tab shows none.
            if self.tab_on_screen(target) {
                self.shortcut_details(&mut entries);
            }
            return entries;
        }
        // The floating-layer menu: one verb per row, for the layer the root menu captured.
        // Rebuilding the list and Enter both validate that same snapshot, so a pane another
        // client moved to another tab, or a new connection, is refused rather than retargeted.
        // A verb that cannot run now says why in its hint column.
        if matches!(panel.kind, PanelKind::Layer) {
            let Some(layer) = panel.layer.clone() else {
                return Vec::new();
            };
            let mut entries = Vec::new();
            let mut rows: Vec<(&str, u8, LayerAction)> = Vec::new();
            let live = self.current_layer(&layer);
            let floating = live.map(layers::floating).unwrap_or(layer.floating);
            let minimized = live.map(layers::minimized).unwrap_or(layer.minimized);
            if !floating {
                rows.push(("Float pane", 0, LayerAction::Float));
            }
            rows.push(("New floating pane", 0, LayerAction::NewFloating));
            if floating {
                rows.extend([
                    ("Minimize layer", 1, LayerAction::Minimize),
                    (
                        if minimized {
                            "Restore layer"
                        } else {
                            "Focus layer"
                        },
                        1,
                        LayerAction::Focus,
                    ),
                    ("Bring layer to front", 1, LayerAction::Raise),
                    ("Return pane to tiles", 2, LayerAction::ReturnToTiles),
                    ("Close floating layer…", 3, LayerAction::Close),
                ]);
            }
            for (label, section, action) in rows {
                let blocked = self.layer_blocked(Some(&layer), action);
                let mut entry = Entry::new(label, "", "", Intent::Layer(layer.clone(), action))
                    .in_section(section);
                entry.danger = matches!(action, LayerAction::Close);
                entry.enabled = blocked.is_none();
                entry.detail = blocked.map(layers::Blocked::hint).unwrap_or_default();
                entries.push(entry);
            }
            // The same effective-keymap hints Commands shows, through the one formatter: a row
            // with no binding keeps the words it already has.
            self.shortcut_details(&mut entries);
            return entries;
        }
        let sessions_only = matches!(panel.kind, PanelKind::Picker(true));
        let pane_only = matches!(panel.kind, PanelKind::Pane);
        if !matches!(panel.kind, PanelKind::Picker(_) | PanelKind::Pane) {
            return vec![];
        }
        let mut entries = Vec::new();
        let model = self.model();
        let host_name = &self.settings.hosts[self.active].label;
        // A pane's own menu, in groups: clipboard, layout (the four sides and Zoom), the pane
        // itself, its terminal, then Close, last and destructive. Commands lists the same
        // actions and more in its Pane group (`commands.rs`).
        if pane_only
            && let Some(target) = panel
                .target
                .clone()
                .or_else(|| self.focused_block().and_then(|b| self.target(&b)))
        {
            let zoomed = model
                .window()
                .is_some_and(|w| rex_rune::layout::is_zoomed(w, &target.block));
            let mut rows = vec![
                ("Copy", 0, PaneAction::Copy),
                ("Paste", 0, PaneAction::Paste),
                ("Select all", 0, PaneAction::SelectAll),
            ];
            // The split that picks a side is in Commands only.
            rows.extend(
                SplitWay::ALL
                    .into_iter()
                    .filter(|way| *way != SplitWay::BestFit)
                    .map(|way| (way.label(), 1, PaneAction::Split(way))),
            );
            rows.extend([
                (
                    if zoomed { "Restore pane" } else { "Zoom pane" },
                    1,
                    PaneAction::Zoom,
                ),
                ("Rename pane…", 2, PaneAction::Rename),
                ("Copy pane ID", 2, PaneAction::CopyId),
                ("Download file…", 2, PaneAction::Download),
                ("Listening ports…", 2, PaneAction::Ports),
                ("Program resume…", 2, PaneAction::ProgramResume),
                ("Clear terminal", 3, PaneAction::Clear),
                ("Reset terminal", 3, PaneAction::Reset),
                ("Reconnect terminal", 3, PaneAction::Reconnect),
                ("Close pane…", 4, PaneAction::Close),
            ]);
            for (label, section, action) in rows {
                let detail = if matches!(action, PaneAction::ProgramResume) {
                    if !panel.resume_row {
                        continue;
                    }
                    self.program_resume_menu_detail(&target).unwrap_or_default()
                } else {
                    ""
                };
                let mut entry = Entry::new(label, detail, "", Intent::Pane(target.clone(), action))
                    .in_section(section);
                entry.danger = matches!(action, PaneAction::Close);
                // On a short screen keep Close in the footer outside the scroller.
                entry.footer = entry.danger && self.viewport[1] / self.ui_scale() <= 520.;
                entry.enabled = self.pane_verb_available(&target, action);
                entries.push(entry);
            }
            // Keep the captured layer beside Zoom, disabled in place on a host wake.
            let at = entries.partition_point(|e| e.section <= 1);
            if matches!(
                self.settings.pane_header,
                rex_rune::settings::PaneHeader::OnHover | rex_rune::settings::PaneHeader::Hidden
            ) {
                let label = if self.header_reveal.pinned {
                    "Hide revealed pane headers"
                } else {
                    "Reveal pane headers"
                };
                entries.insert(
                    at,
                    Entry::new(
                        label,
                        "",
                        "",
                        Intent::ClientAction(super::pane_header::TOGGLE, Value::Null),
                    )
                    .in_section(1),
                );
            }
            if let Some(layer) = &panel.layer {
                let blocked = self.layer_root_blocked(panel, layer);
                let mut entry = Entry::new(
                    "Floating layer…",
                    blocked.map(layers::Blocked::hint).unwrap_or_default(),
                    "",
                    Intent::LayerMenu(layer.clone()),
                )
                .in_section(1);
                entry.enabled = blocked.is_none();
                entry.followup = true;
                entries.insert(at, entry);
            }
        }
        // A typed switcher query names a new session wherever it is created.
        let named = (!query.is_empty()).then(|| query.clone());
        // The sessions and tabs a search found, best first within each group.
        let mut found = Vec::new();
        if !pane_only && (sessions_only || !query.is_empty()) {
            for (index, host) in self.hosts.iter().enumerate() {
                let label = &self.settings.hosts[index].label;
                let create = (sessions_only && host.model.connected).then(|| {
                    (
                        Intent::CreateOn(index, named.clone()),
                        format!("New session on {label}"),
                    )
                });
                let group = if !sessions_only {
                    "Sessions · all hosts".into()
                } else if host.model.connected {
                    label.clone()
                } else {
                    format!("{label} · Offline")
                };
                for session in &host.model.sessions {
                    let detail = if sessions_only {
                        String::new()
                    } else {
                        format!("{label} · Session")
                    };
                    let mut e = Entry::new(
                        &session.label,
                        detail,
                        &group,
                        Intent::Select(index, session.session_id.clone()),
                    );
                    if sessions_only {
                        e.group_name = Some(label.clone());
                        e.group_icon = Some(self.host_icon(index));
                        e.group_create = create.clone();
                    }
                    // The session's own identity, so a keyboard selection follows it when
                    // Rex reorders the list and Enter never runs the row that took its place.
                    e.id = Some(format!("session:{}:{}", host.id.0, session.session_id).into());
                    e.current = self.active == index
                        && host.model.selected.as_ref() == Some(&session.session_id);
                    e.program = Some(self.session_icon(index, &session.session_id));
                    // As in the sidebar: the session on screen speaks through its tabs; any
                    // other says the most pressing thing one of its tabs would.
                    if sessions_only
                        && !e.current
                        && let Some((word, tone, _)) = self.session_word(index, &session.session_id)
                    {
                        e.detail = word.into_owned();
                        e.tone = Some(tone);
                    }
                    // By its name, or every session of a host by the host's.
                    if let Some(key) = matching::label_or_fields(&query, &mut e, label) {
                        found.push((e, key));
                    }
                }
                if sessions_only
                    && (query.is_empty() || fuzzy::fold(label).contains(&fuzzy::fold(&query)))
                    && (!host.model.connected || host.model.sessions.is_empty())
                {
                    let mut e = if host.model.connected {
                        Entry::new(
                            match &named {
                                Some(name) => format!("New session \"{name}\""),
                                None => "New session".into(),
                            },
                            "",
                            group,
                            Intent::CreateOn(index, named.clone()),
                        )
                    } else {
                        Entry::new("Retry connection", "", group, Intent::RetryHost(index))
                    };
                    e.group_name = Some(label.clone());
                    e.group_icon = Some(self.host_icon(index));
                    e.group_create = create;
                    let kind = if host.model.connected { "new" } else { "retry" };
                    e.id = Some(format!("{kind}:{}", host.id.0).into());
                    found.push((e, matching::UNLIT));
                }
            }
        }
        if !sessions_only
            && !pane_only
            && !query.is_empty()
            && let Some(view) = model.view()
        {
            for tab in &view.windows {
                if let Some(id) = &tab.window_id {
                    let place = format!(
                        "{host_name} / {}",
                        view.label.as_deref().unwrap_or("Session")
                    );
                    let mut e = Entry::new(
                        super::activity::tab_name(model, tab, self.generated_titles()),
                        "Tab",
                        format!("Tabs · {place}"),
                        Intent::Tab(id.clone()),
                    )
                    .group_named(place);
                    e.current = model
                        .selected
                        .as_deref()
                        .is_some_and(|session| model.is_active_window(session, id));
                    e.id = Some(format!("tab:{}:{id}", self.hosts[self.active].id.0).into());
                    // By its name, or every tab by "tab" or the place they are in.
                    let place = format!("{} {}", e.detail, e.group);
                    if let Some(key) = matching::label_or_fields(&query, &mut e, &place) {
                        found.push((e, key));
                    }
                }
            }
        }
        entries.extend(matching::rank_in_groups(found));
        self.shortcut_details(&mut entries);
        // Commands: its rows first, then the sessions and tabs a search found.
        if !sessions_only && !pane_only {
            let mut commands = self.command_entries(&query);
            commands.append(&mut entries);
            entries = commands;
        }
        if sessions_only {
            let (create, elsewhere, key) = match &named {
                Some(name) => (
                    format!("New session \"{name}\" on {host_name}"),
                    format!("Create \"{name}\" on another host…"),
                    "",
                ),
                None => (
                    format!("New session on {host_name}"),
                    "Create on another host…".into(),
                    "",
                ),
            };
            for (label, key, action) in [
                (create, key, Intent::CreateOn(self.active, named)),
                (elsewhere, "", Intent::ChooseHost(query.clone())),
                ("Add host…".into(), "", Intent::AddHost),
            ] {
                let mut e = Entry::new(label, key, "", action);
                e.footer = true;
                if matches!(e.action, Intent::CreateOn(..)) {
                    e.enabled = model.connected;
                }
                entries.push(e);
            }
        }
        self.shortcut_details(&mut entries);
        entries
    }

    pub(super) fn shortcut_details(&self, entries: &mut [Entry]) {
        for entry in entries {
            let shortcut = match &entry.action {
                Intent::CreateOn(host, None) if *host == self.active => {
                    Some(("session.new", Value::Null))
                }
                action => action.shortcut(),
            };
            if let Some((name, args)) = shortcut {
                let keys = self.shortcut_chords(name, &args);
                // An unbound action leaves the row's own words alone: a pointer hint (Mouse
                // Back) or the reason the row cannot run now.
                if keys.is_empty()
                    || (matches!(entry.action, Intent::Pane(_, PaneAction::ProgramResume))
                        && !entry.detail.is_empty())
                {
                    continue;
                }
                entry.detail = super::keycaps::spell(&keys);
                entry.keys = keys;
            }
        }
    }
}
