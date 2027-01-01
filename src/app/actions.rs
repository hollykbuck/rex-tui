//! Named workspace actions and actions offered to other Rex clients.
//! The registry structure follows Andrea Zito (nivox), commit 8037d78.
use super::{panel::Intent, splits::SplitWay, workspace::Workspace};
use rex_rune::connection::{Command, HostCommand};
use rune::Tx;
use serde_json::{Value, json};

pub const SEARCH: &str = "client.search";
pub const SELECT_SESSION: &str = "session.select";
pub const MUTE_TAB: &str = "client.tab.mute";
pub const MOVE_TAB_PREVIOUS: &str = "client.tab.move_to_previous_session";
pub const MOVE_TAB_NEXT: &str = "client.tab.move_to_next_session";
pub const OPEN_URL: &str = "client.url.open";
pub const NEXT_GLOBAL: &str = "client.tab.next_global";
pub const PREVIOUS_GLOBAL: &str = "client.tab.previous_global";
pub const HISTORY_BACK: &str = "client.history.back";
pub const HISTORY_FORWARD: &str = "client.history.forward";
pub const FOCUS_HISTORY_REVERSE: &str = "client.focus_history.reverse";
pub const DOWNLOAD: &str = "pane.download";
pub const FULL_SCREEN: &str = "client.full_screen.toggle";
pub const UNDO_CLOSE: &str = "client.undo_close";

#[derive(Clone, Copy)]
enum Handler {
    Compatibility,
    Palette,
    Settings,
    Shortcuts,
    Sidebar,
    FullScreen,
    Close,
    UndoClose,
    WorkspaceSplitRight,
    WorkspaceSplitDown,
    WorkspaceCloseSplit,
    WorkspaceSwapSlots,
    WorkspaceEqualizeSplits,
    PinTab,
    GotoPinned,
    WorkspaceNew,
    WorkspaceRename,
    WorkspaceDelete,
    WorkspaceLeave,
    WorkspaceGoto,
    Search,
    NewTab,
    NextTab,
    PreviousTab,
    NextGlobal,
    PreviousGlobal,
    Back,
    Forward,
    FocusHistoryReverse,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    SwitchSession,
    Activity,
    Ports,
    ProgramResume,
    PairDevice,
    PairingOpen,
    StopServer,
    SelectSession,
    OpenUrl,
    NewSession,
    Split,
    ZoomPane,
    FocusPane,
    PaneActions,
    FloatPane,
    NewFloatingPane,
    MinimizeLayer,
    RestoreLayer,
    RaiseLayer,
    ReturnToTiles,
    CloseLayer,
    CopyMode,
    Copy,
    Paste,
    Reconnect,
    Scroll,
    GotoTab,
    CloseTab,
    RenameTab,
    RenameSession,
    ClosePane,
    SendKey,
    Download,
    InsertPath,
    GoToDirectory,
    SelectAll,
    CopyPaneId,
    ClearTerminal,
    ResetTerminal,
    PaneHeaders,
    Toolbar,
    FindNext,
    FindPrevious,
    MoveTab,
    MoveTabPrevious,
    MoveTabNext,
    MuteTab,
    CloseOtherTabs,
    FocusNextPane,
    FocusPreviousPane,
    FontIncrease,
    FontDecrease,
    FontReset,
    Help,
    CloseSession,
    NextSession,
    PreviousSession,
    RefreshSessions,
    CollapseOtherHosts,
    ChooseTheme,
    CopyVersion,
    ReportIssue,
    About,
    CopyDebug,
}

pub struct Spec {
    pub name: &'static str,
    handler: Handler,
}

macro_rules! specs {
    ($($name:expr => $handler:ident),* $(,)?) => {
        pub static SPECS: &[Spec] = &[$(Spec {name: $name, handler: Handler::$handler}),*];
    };
}

specs! {
    "client.palette.toggle" => Palette,
    "client.settings" => Settings,
    super::recorder::EDIT => Shortcuts,
    "client.sidebar.toggle" => Sidebar,
    FULL_SCREEN => FullScreen,
    "client.close" => Close,
    SEARCH => Search,
    "client.tab.new" => NewTab,
    "client.tab.next" => NextTab,
    "client.tab.previous" => PreviousTab,
    NEXT_GLOBAL => NextGlobal,
    PREVIOUS_GLOBAL => PreviousGlobal,
    HISTORY_BACK => Back,
    HISTORY_FORWARD => Forward,
    FOCUS_HISTORY_REVERSE => FocusHistoryReverse,
    "client.zoom.in" => ZoomIn,
    "client.zoom.out" => ZoomOut,
    "client.zoom.reset" => ZoomReset,
    "session.switch" => SwitchSession,
    super::activity_list::ACTION => Activity,
    super::ports::ACTION => Ports,
    super::program_resume::ACTION => ProgramResume,
    super::pair_device::ACTION => PairDevice,
    super::server_pairing::ACTION => PairingOpen,
    super::server_page::STOP => StopServer,
    SELECT_SESSION => SelectSession,
    "session.new" => NewSession,
    "pane.split" => Split,
    "pane.zoom" => ZoomPane,
    "pane.focus" => FocusPane,
    "pane.actions" => PaneActions,
    "pane.float" => FloatPane,
    "pane.new_floating" => NewFloatingPane,
    "pane.minimize_layer" => MinimizeLayer,
    "pane.restore_layer" => RestoreLayer,
    "pane.raise_layer" => RaiseLayer,
    "pane.return_to_tiles" => ReturnToTiles,
    "pane.close_layer" => CloseLayer,
    super::copy_mode::ACTION => CopyMode,
    "pane.copy" => Copy,
    "pane.paste" => Paste,
    "pane.reconnect" => Reconnect,
    "pane.scroll" => Scroll,
    "client.tab.goto" => GotoTab,
    "client.tab.close" => CloseTab,
    "client.tab.rename" => RenameTab,
    "session.rename" => RenameSession,
    "pane.close" => ClosePane,
    UNDO_CLOSE => UndoClose,
    super::slots::SPLIT_RIGHT => WorkspaceSplitRight,
    super::slots::SPLIT_DOWN => WorkspaceSplitDown,
    super::slots::CLOSE_SPLIT => WorkspaceCloseSplit,
    super::slots::SWAP_SLOTS => WorkspaceSwapSlots,
    super::slots::EQUALIZE_SPLITS => WorkspaceEqualizeSplits,
    super::pinned_tabs::PIN => PinTab,
    super::pinned_tabs::GOTO => GotoPinned,
    super::slots::workspaces::NEW => WorkspaceNew,
    super::slots::workspaces::RENAME => WorkspaceRename,
    super::slots::workspaces::DELETE => WorkspaceDelete,
    super::slots::workspaces::LEAVE => WorkspaceLeave,
    super::slots::workspaces::GOTO => WorkspaceGoto,
    "pane.send_key" => SendKey,
    DOWNLOAD => Download,
    super::directory::ACTION => InsertPath,
    super::directory::GO => GoToDirectory,
    "pane.select_all" => SelectAll,
    "pane.copy_id" => CopyPaneId,
    "pane.clear" => ClearTerminal,
    "pane.reset" => ResetTerminal,
    super::pane_header::TOGGLE => PaneHeaders,
    super::toolbar_reveal::TOGGLE => Toolbar,
    super::find::NEXT => FindNext,
    super::find::PREVIOUS => FindPrevious,
    "client.tab.move" => MoveTab,
    MOVE_TAB_PREVIOUS => MoveTabPrevious,
    MOVE_TAB_NEXT => MoveTabNext,
    MUTE_TAB => MuteTab,
    "client.tab.close_others" => CloseOtherTabs,
    super::splits::FOCUS_NEXT => FocusNextPane,
    super::splits::FOCUS_PREVIOUS => FocusPreviousPane,
    super::font_size::INCREASE => FontIncrease,
    super::font_size::DECREASE => FontDecrease,
    super::font_size::RESET => FontReset,
    super::help::ACTION => Help,
    super::commands::CLOSE_SESSION => CloseSession,
    super::commands::NEXT_SESSION => NextSession,
    super::commands::PREVIOUS_SESSION => PreviousSession,
    super::commands::REFRESH_SESSIONS => RefreshSessions,
    super::commands::COLLAPSE_OTHER_HOSTS => CollapseOtherHosts,
    super::commands::CHOOSE_THEME => ChooseTheme,
    super::commands::COPY_VERSION => CopyVersion,
    super::commands::REPORT_ISSUE => ReportIssue,
    super::about::ABOUT => About,
    super::about::COPY_DEBUG => CopyDebug,
    "client.config.reload" => Compatibility,
    "client.config.copy_path" => Compatibility,
    "client.prompt.previous" => Compatibility,
    "client.prompt.next" => Compatibility,
    "pane.prompt_previous" => Compatibility,
    "pane.prompt_next" => Compatibility,
    "pane.resize" => Compatibility,
    "pane.balance" => Compatibility,
    "pane.rename" => Compatibility,
    "pane.close_others" => Compatibility,
    "pane.move" => Compatibility,
    "pane.move.left" => Compatibility,
    "pane.move.right" => Compatibility,
    "pane.move.up" => Compatibility,
    "pane.move.down" => Compatibility,
    "pane.move_to_tab" => Compatibility,
    "pane.move_to_new_tab" => Compatibility,
    "pane.focus.left" => Compatibility,
    "pane.focus.right" => Compatibility,
    "pane.focus.up" => Compatibility,
    "pane.focus.down" => Compatibility,
    "pane.split.left" => Compatibility,
    "pane.split.right" => Compatibility,
    "pane.split.up" => Compatibility,
    "pane.split.down" => Compatibility,
    "pane.split.auto" => Compatibility,
    "client.find.open" => Compatibility,
    "client.find.next" => Compatibility,
    "client.find.previous" => Compatibility,
    "client.tab.move.backward" => Compatibility,
    "client.tab.move.forward" => Compatibility,
    "client.host.switch" => Compatibility,
    "client.host.add" => Compatibility,
    "client.host.remove" => Compatibility,
    "client.theme.change" => Compatibility,
    "client.mode.enter" => Compatibility,
    "client.mode.exit" => Compatibility,
    "client.mode.exit_all" => Compatibility,
    "client.scroll.page_up" => Compatibility,
    "client.scroll.page_down" => Compatibility,
}

pub fn find(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|spec| spec.name == name)
}

// This action has no local shortcut or Commands entry. Only client.perform may open it.
static OPEN_URL_SPEC: Spec = Spec {
    name: OPEN_URL,
    handler: Handler::OpenUrl,
};

pub(super) fn offered_specs() -> impl Iterator<Item = &'static Spec> {
    SPECS.iter().chain([&OPEN_URL_SPEC])
}

/// Exhaustive by handler: new actions require an explicit remote decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remote {
    View {
        navigation: bool,
    },
    /// Local per-tab presentation/notification state, explicitly targeted and idempotent.
    TabState,
    /// Hand a validated HTTP(S) URL to the desktop.
    OpenUrl,
    Never(&'static str),
}

impl Spec {
    pub fn remote(&self) -> Remote {
        use Handler::*;
        match self.handler {
            Compatibility => Remote::Never(
                "Compatibility actions are available only to the person at this computer.",
            ),
            NextTab | PreviousTab | GotoTab | FocusPane | SelectSession => {
                Remote::View { navigation: true }
            }
            Sidebar | ZoomPane | Scroll => Remote::View { navigation: false },
            OpenUrl => Remote::OpenUrl,
            Paste => Remote::Never(
                "Use rex send instead; remote actions cannot read this computer's clipboard.",
            ),
            Copy => Remote::Never(
                "Use rex capture instead; remote actions cannot change this computer's clipboard.",
            ),
            CopyMode => Remote::Never("Only the person at this computer can enter copy mode."),
            SendKey => Remote::Never("Use rex send-key instead."),
            NewSession => Remote::Never("Use rex new instead."),
            NewTab => Remote::Never("Use rex window new instead."),
            Split => Remote::Never("Use rex split instead."),
            Close | ClosePane => Remote::Never("Use rex block close instead."),
            UndoClose => Remote::Never("Only the person at this computer can undo a close."),
            WorkspaceSplitRight
            | WorkspaceSplitDown
            | WorkspaceCloseSplit
            | WorkspaceSwapSlots
            | WorkspaceEqualizeSplits => {
                Remote::Never("Only the person at this computer can rearrange workspace splits.")
            }
            PinTab | GotoPinned => {
                Remote::Never("Only the person at this computer can use pinned tabs.")
            }
            WorkspaceNew | WorkspaceRename | WorkspaceDelete | WorkspaceLeave | WorkspaceGoto => {
                Remote::Never("Only the person at this computer can change workspaces.")
            }
            FloatPane => Remote::Never("Use rex api call session.float_block instead."),
            NewFloatingPane => Remote::Never("Use rex api call session.new_layer instead."),
            MinimizeLayer | RestoreLayer => {
                Remote::Never("Use rex api call session.set_layer_state instead.")
            }
            RaiseLayer => Remote::Never("Use rex api call session.raise_layer instead."),
            ReturnToTiles => Remote::Never("Use rex api call session.move_block instead."),
            CloseLayer => Remote::Never("Use rex api call session.close_layer instead."),
            CloseTab | CloseOtherTabs => Remote::Never("Use rex window close instead."),
            MoveTab => Remote::Never("Use rex window move instead."),
            MoveTabPrevious | MoveTabNext => {
                Remote::Never("Only a person here can move a tab between sessions.")
            }
            MuteTab => Remote::TabState,
            RenameTab => Remote::Never("Use rex window rename instead."),
            RenameSession => Remote::Never("Use rex session rename instead."),
            InsertPath | GoToDirectory => Remote::Never(
                "Only the person at this computer can browse paths and paste into a terminal.",
            ),
            Download => Remote::Never(
                "Only the person at this computer can choose a file to download; nothing a host sends can start one.",
            ),
            Palette | Settings | Search | SwitchSession | Activity | PairDevice | PairingOpen
            | StopServer | PaneActions | Shortcuts | Ports | ProgramResume => {
                Remote::Never("Only the person at this computer can open dialogs and popups.")
            }
            ZoomIn | ZoomOut | ZoomReset => Remote::Never(
                "Only the person at this computer can change saved interface preferences.",
            ),
            NextGlobal | PreviousGlobal | Back | Forward => {
                Remote::Never("Use rex do session.select on the target host instead.")
            }
            FocusHistoryReverse => {
                Remote::Never("Only the person at this computer can step through focus history.")
            }
            Reconnect => Remote::Never("Only the person at this computer can reconnect terminals."),
            SelectAll => {
                Remote::Never("Only the person at this computer can select terminal text.")
            }
            CopyPaneId => Remote::Never("Remote actions cannot change this computer's clipboard."),
            ClearTerminal | ResetTerminal => Remote::Never(
                "Only the person at this computer can clear or reset terminals from here.",
            ),
            Toolbar => Remote::Never("Only the person at this computer can reveal the toolbar."),
            FullScreen => {
                Remote::Never("Only the person at this computer can make the window full screen.")
            }
            PaneHeaders => {
                Remote::Never("Only the person at this computer can show or hide pane headers.")
            }
            FindNext | FindPrevious => {
                Remote::Never("Only the person at this computer can search a terminal.")
            }
            FocusNextPane | FocusPreviousPane => {
                Remote::Never("Use pane.focus with a direction instead.")
            }
            FontIncrease | FontDecrease | FontReset => Remote::Never(
                "Only the person at this computer can change saved terminal preferences.",
            ),
            Help | ReportIssue => {
                Remote::Never("Only the person at this computer can open its browser.")
            }
            CloseSession => Remote::Never("Use rex session kill instead."),
            NextSession | PreviousSession => {
                Remote::Never("Use rex do session.select on the target host instead.")
            }
            RefreshSessions => Remote::Never("Use rex session ls instead."),
            CollapseOtherHosts => Remote::Never(
                "Only the person at this computer can change saved interface preferences.",
            ),
            ChooseTheme => {
                Remote::Never("Only the person at this computer can open dialogs and popups.")
            }
            CopyVersion | CopyDebug => {
                Remote::Never("Remote actions cannot change this computer's clipboard.")
            }
            About => Remote::Never("Only the person at this computer can open dialogs and popups."),
        }
    }
    /// An action only this person's own key or click may run: a returned client action must
    /// not start it.
    pub fn requires_person(&self) -> bool {
        matches!(
            self.handler,
            Handler::Download
                | Handler::Ports
                | Handler::ProgramResume
                | Handler::InsertPath
                | Handler::GoToDirectory
                | Handler::PairDevice
                | Handler::PairingOpen
                | Handler::StopServer
                | Handler::CloseSession
                | Handler::MoveTabPrevious
                | Handler::MoveTabNext
                | Handler::UndoClose
                | Handler::FocusHistoryReverse
                | Handler::WorkspaceSplitRight
                | Handler::WorkspaceSplitDown
                | Handler::WorkspaceCloseSplit
                | Handler::WorkspaceSwapSlots
                | Handler::WorkspaceEqualizeSplits
                | Handler::PinTab
                | Handler::GotoPinned
                | Handler::WorkspaceNew
                | Handler::WorkspaceRename
                | Handler::WorkspaceDelete
                | Handler::WorkspaceLeave
                | Handler::WorkspaceGoto
        )
    }
    /// Part of Settings → Experimental's multi-server workspaces: hidden and refused while
    /// that is off.
    pub fn is_experimental(&self) -> bool {
        matches!(
            self.handler,
            Handler::WorkspaceSplitRight
                | Handler::WorkspaceSplitDown
                | Handler::WorkspaceCloseSplit
                | Handler::WorkspaceSwapSlots
                | Handler::WorkspaceEqualizeSplits
                | Handler::PinTab
                | Handler::GotoPinned
                | Handler::WorkspaceNew
                | Handler::WorkspaceRename
                | Handler::WorkspaceDelete
                | Handler::WorkspaceLeave
                | Handler::WorkspaceGoto
        )
    }
    pub fn global(&self) -> bool {
        matches!(
            self.handler,
            Handler::ZoomIn | Handler::ZoomOut | Handler::ZoomReset
        )
    }

    /// Actions that write to the PTY or replace terminal selection and must be swallowed
    /// while copy mode is active.
    pub fn blocked_in_copy_mode(&self) -> bool {
        matches!(
            self.handler,
            Handler::Paste
                | Handler::SendKey
                | Handler::ClearTerminal
                | Handler::ResetTerminal
                | Handler::InsertPath
                | Handler::GoToDirectory
                | Handler::SelectAll
        )
    }
    pub fn repeats(&self) -> bool {
        matches!(
            self.name,
            "pane.resize"
                | "client.scroll.page_up"
                | "client.scroll.page_down"
                | "client.prompt.previous"
                | "client.prompt.next"
                | "pane.prompt_previous"
                | "pane.prompt_next"
                | "client.find.next"
                | "client.find.previous"
                | "pane.focus.left"
                | "pane.focus.right"
                | "pane.focus.up"
                | "pane.focus.down"
        ) || self.global()
            || matches!(
                self.handler,
                Handler::FocusPane
                    | Handler::NextTab
                    | Handler::PreviousTab
                    | Handler::Scroll
                    | Handler::NextGlobal
                    | Handler::PreviousGlobal
                    | Handler::FindNext
                    | Handler::FindPrevious
                    | Handler::FocusNextPane
                    | Handler::FocusPreviousPane
                    | Handler::FontIncrease
                    | Handler::FontDecrease
            )
    }

    pub fn title(&self) -> &'static str {
        match self.handler {
            Handler::Compatibility => super::compatibility::title(self.name),
            Handler::Palette => "Commands",
            Handler::Settings => "Settings",
            Handler::Shortcuts => "Change shortcuts",
            Handler::Sidebar => "Toggle sidebar",
            Handler::FullScreen => "Toggle full screen",
            Handler::Close => "Close pane or tab",
            Handler::Search => "Search terminal",
            Handler::NewTab => "New tab",
            Handler::NextTab => "Next tab",
            Handler::PreviousTab => "Previous tab",
            Handler::NextGlobal => "Next tab across hosts",
            Handler::PreviousGlobal => "Previous tab across hosts",
            Handler::Back => "Back in history",
            Handler::Forward => "Forward in history",
            Handler::FocusHistoryReverse => "Previous focus",
            Handler::ZoomIn => "Increase interface zoom",
            Handler::ZoomOut => "Decrease interface zoom",
            Handler::ZoomReset => "Reset interface zoom",
            Handler::SwitchSession => "Switch session",
            Handler::Activity => "Show activity",
            Handler::Ports => "Show listening ports",
            Handler::ProgramResume => "Show program resume",
            Handler::PairDevice => "Pair device…",
            Handler::PairingOpen => "Pair new device…",
            Handler::StopServer => "Stop server…",
            Handler::SelectSession => "Show session",
            Handler::OpenUrl => "Open URL",
            Handler::NewSession => "New session",
            Handler::Split => "Split pane",
            Handler::ZoomPane => "Zoom pane",
            Handler::FocusPane => "Focus pane",
            Handler::PaneActions => "Pane actions",
            Handler::FloatPane => "Float pane",
            Handler::NewFloatingPane => "New floating pane",
            Handler::MinimizeLayer => "Minimize floating layer",
            Handler::RestoreLayer => "Restore and focus floating layer",
            Handler::RaiseLayer => "Bring floating layer to front",
            Handler::ReturnToTiles => "Return pane to tiles",
            Handler::CloseLayer => "Close floating layer",
            Handler::CopyMode => "Copy mode",
            Handler::Copy => "Copy selection",
            Handler::Paste => "Paste",
            Handler::Reconnect => "Reconnect terminal",
            Handler::Scroll => "Scroll terminal",
            Handler::GotoTab => "Go to tab",
            Handler::CloseTab => "Close tab",
            Handler::RenameTab => "Rename tab",
            Handler::RenameSession => "Rename session",
            Handler::ClosePane => "Close pane",
            Handler::UndoClose => "Undo close",
            Handler::WorkspaceSplitRight => "Split workspace right",
            Handler::WorkspaceSplitDown => "Split workspace down",
            Handler::WorkspaceCloseSplit => "Close workspace split",
            Handler::WorkspaceSwapSlots => "Swap workspace slots",
            Handler::WorkspaceEqualizeSplits => "Equalize workspace splits",
            Handler::PinTab => "Pin or unpin tab",
            Handler::GotoPinned => "Go to pinned tab",
            Handler::WorkspaceNew => "New workspace",
            Handler::WorkspaceRename => "Rename workspace",
            Handler::WorkspaceDelete => "Delete workspace",
            Handler::WorkspaceLeave => "Leave workspace",
            Handler::WorkspaceGoto => "Go to workspace",
            Handler::SendKey => "Send key",
            Handler::Download => "Download file",
            Handler::InsertPath => "Insert path",
            Handler::GoToDirectory => "Go to directory",
            Handler::SelectAll => "Select all",
            Handler::CopyPaneId => "Copy pane ID",
            Handler::ClearTerminal => "Clear terminal",
            Handler::ResetTerminal => "Reset terminal",
            Handler::PaneHeaders => "Reveal pane headers",
            Handler::Toolbar => "Reveal toolbar",
            Handler::FindNext => "Find next",
            Handler::FindPrevious => "Find previous",
            Handler::MoveTab => "Move tab",
            Handler::MoveTabPrevious => "Move tab to previous session",
            Handler::MoveTabNext => "Move tab to next session",
            Handler::MuteTab => "Mute or unmute tab",
            Handler::CloseOtherTabs => "Close other tabs",
            Handler::FocusNextPane => "Focus next pane",
            Handler::FocusPreviousPane => "Focus previous pane",
            Handler::FontIncrease => "Increase terminal font size",
            Handler::FontDecrease => "Decrease terminal font size",
            Handler::FontReset => "Reset terminal font size",
            Handler::Help => "Rex help",
            Handler::CloseSession => "Close session",
            Handler::NextSession => "Next session",
            Handler::PreviousSession => "Previous session",
            Handler::RefreshSessions => "Refresh sessions",
            Handler::CollapseOtherHosts => "Collapse other hosts",
            Handler::ChooseTheme => "Change terminal theme",
            Handler::CopyVersion => "Copy version info",
            Handler::ReportIssue => "Report an issue",
            Handler::About => "About Rex Rune",
            Handler::CopyDebug => "Copy debug info",
        }
    }
    pub fn category(&self) -> &'static str {
        match self.handler {
            Handler::Compatibility => super::compatibility::category(self.name),
            Handler::Palette
            | Handler::Settings
            | Handler::PairDevice
            | Handler::PairingOpen
            | Handler::StopServer
            | Handler::Sidebar
            | Handler::FullScreen
            | Handler::ZoomIn
            | Handler::ZoomOut
            | Handler::ZoomReset
            | Handler::PaneHeaders
            | Handler::WorkspaceSplitRight
            | Handler::WorkspaceSplitDown
            | Handler::WorkspaceCloseSplit
            | Handler::WorkspaceSwapSlots
            | Handler::WorkspaceEqualizeSplits
            | Handler::PinTab
            | Handler::WorkspaceNew
            | Handler::WorkspaceRename
            | Handler::WorkspaceDelete
            | Handler::WorkspaceLeave
            | Handler::Toolbar
            | Handler::OpenUrl
            | Handler::Help
            | Handler::CollapseOtherHosts
            | Handler::ChooseTheme
            | Handler::CopyVersion
            | Handler::ReportIssue
            | Handler::About
            | Handler::CopyDebug
            | Handler::Shortcuts => "Interface",
            Handler::NextTab
            | Handler::PreviousTab
            | Handler::NextGlobal
            | Handler::PreviousGlobal
            | Handler::Back
            | Handler::Forward
            | Handler::FocusHistoryReverse
            | Handler::SwitchSession
            | Handler::Activity
            | Handler::Ports
            | Handler::ProgramResume
            | Handler::SelectSession
            | Handler::GotoTab
            | Handler::GotoPinned
            | Handler::WorkspaceGoto
            | Handler::NextSession
            | Handler::PreviousSession
            | Handler::RefreshSessions => "Navigate",
            Handler::NewTab
            | Handler::NewSession
            | Handler::Close
            | Handler::CloseTab
            | Handler::RenameTab
            | Handler::RenameSession
            | Handler::ClosePane
            | Handler::UndoClose
            | Handler::MoveTab
            | Handler::MoveTabPrevious
            | Handler::MoveTabNext
            | Handler::MuteTab
            | Handler::CloseOtherTabs
            | Handler::CloseSession => "Create and close",
            Handler::Split
            | Handler::ZoomPane
            | Handler::FocusPane
            | Handler::PaneActions
            | Handler::Download
            | Handler::InsertPath
            | Handler::GoToDirectory
            | Handler::Reconnect
            | Handler::CopyPaneId
            | Handler::ClearTerminal
            | Handler::ResetTerminal
            | Handler::FocusNextPane
            | Handler::FocusPreviousPane
            | Handler::FloatPane
            | Handler::NewFloatingPane
            | Handler::MinimizeLayer
            | Handler::RestoreLayer
            | Handler::RaiseLayer
            | Handler::ReturnToTiles
            | Handler::CloseLayer => "Panes",
            Handler::CopyMode
            | Handler::Copy
            | Handler::Paste
            | Handler::SelectAll
            | Handler::Scroll
            | Handler::SendKey
            | Handler::Search
            | Handler::FindNext
            | Handler::FindPrevious
            | Handler::FontIncrease
            | Handler::FontDecrease
            | Handler::FontReset => "Text and view",
        }
    }
    pub(super) fn schema(&self) -> Option<Value> {
        if matches!(self.handler, Handler::Compatibility) {
            return super::compatibility::schema(self.name);
        }
        if matches!(self.handler, Handler::Activity) {
            return Some(
                json!({"type":"object","properties":{"view":{"type":"string","enum":["priority","session"]}},"additionalProperties":false}),
            );
        }
        if matches!(self.handler, Handler::FocusHistoryReverse) {
            return Some(json!({
                "type": "object",
                "properties": {
                    "scope": {
                        "type": "string",
                        "enum": rex_rune::connection::FocusHistoryScope::ALL_ARGS
                    }
                },
                "additionalProperties": false
            }));
        }
        if matches!(self.handler, Handler::SelectSession) {
            return Some(
                json!({"type":"object","properties":{"session_id":{"type":"string","minLength":1},"window_id":{"type":"string","minLength":1}},"required":["session_id"],"additionalProperties":false}),
            );
        }
        if matches!(self.handler, Handler::MuteTab) {
            return Some(json!({
                "type": "object",
                "properties": {
                    "window_id": {"type": "string", "minLength": 1, "maxLength": 128},
                    "session_id": {"type": "string", "minLength": 1, "maxLength": 128},
                    "muted": {"type": "boolean"}
                },
                "additionalProperties": false
            }));
        }
        let (key, schema) = match self.handler {
            Handler::Split => (
                "direction",
                json!({"type":"string","enum":SplitWay::ALL.map(SplitWay::arg)}),
            ),
            Handler::FocusPane => (
                "direction",
                json!({"type":"string","enum":["left","right","up","down"]}),
            ),
            Handler::Scroll => (
                "lines",
                json!({"type":"integer","minimum":i32::MIN,"maximum":i32::MAX}),
            ),
            Handler::GotoTab => ("index", json!({"type":"integer","minimum":-1})),
            Handler::GotoPinned | Handler::WorkspaceGoto => {
                ("index", json!({"type":"integer","minimum":1,"maximum":9}))
            }
            Handler::SendKey => ("key", json!({"type":"string"})),
            Handler::OpenUrl => ("url", json!({"type":"string"})),
            Handler::MoveTab => (
                "direction",
                json!({"type":"string","enum":["left","right","backward","forward"]}),
            ),
            _ => return None,
        };
        Some(
            json!({"type":"object","properties":{key:schema},"required":[key],"additionalProperties":false}),
        )
    }

    /// Validate before dispatch: invalid arguments must not partially perform an action.
    pub fn accepts(&self, args: &Value) -> bool {
        if matches!(self.handler, Handler::Compatibility) {
            return super::compatibility::accepts(self.name, args);
        }
        let Some(object) = args.as_object() else {
            return args.is_null()
                && !matches!(
                    self.handler,
                    Handler::SelectSession
                        | Handler::OpenUrl
                        | Handler::Split
                        | Handler::FocusPane
                        | Handler::Scroll
                        | Handler::GotoTab
                        | Handler::GotoPinned
                        | Handler::WorkspaceGoto
                        | Handler::SendKey
                        | Handler::MoveTab
                );
        };
        match self.handler {
            Handler::SelectSession => {
                object.keys().all(|k| k == "session_id" || k == "window_id")
                    && args["session_id"].as_str().is_some_and(|id| !id.is_empty())
                    && object
                        .get("window_id")
                        .is_none_or(|id| id.as_str().is_some_and(|id| !id.is_empty()))
            }
            Handler::Activity => {
                object.is_empty()
                    || object.len() == 1
                        && matches!(args["view"].as_str(), Some("priority" | "session"))
            }
            Handler::FocusHistoryReverse => {
                object.is_empty()
                    || object.len() == 1
                        && args["scope"].as_str().is_some_and(|s| {
                            rex_rune::connection::FocusHistoryScope::parse(s).is_some()
                        })
            }
            Handler::Split => object.len() == 1 && split_way(args).is_some(),
            Handler::OpenUrl => object.len() == 1 && args["url"].is_string(),
            Handler::FocusPane => {
                object.len() == 1
                    && matches!(
                        args["direction"].as_str(),
                        Some("left" | "right" | "up" | "down")
                    )
            }
            Handler::Scroll => {
                object.len() == 1
                    && args["lines"]
                        .as_i64()
                        .is_some_and(|n| i32::try_from(n).is_ok())
            }
            Handler::GotoTab => {
                object.len() == 1
                    && args["index"]
                        .as_i64()
                        .is_some_and(|n| n == -1 || n > 0 && usize::try_from(n).is_ok())
            }
            Handler::GotoPinned | Handler::WorkspaceGoto => {
                object.len() == 1 && args["index"].as_u64().is_some_and(|n| (1..=9).contains(&n))
            }
            Handler::MoveTab => {
                object.len() == 1
                    && matches!(
                        args["direction"].as_str(),
                        Some("left" | "right" | "backward" | "forward")
                    )
            }
            Handler::MuteTab => {
                let valid_id = |v: &Value| {
                    v.as_str().is_some_and(|id| {
                        !id.trim().is_empty() && id.chars().count() <= 128 && id.len() <= 512
                    })
                };
                object
                    .keys()
                    .all(|k| matches!(k.as_str(), "window_id" | "session_id" | "muted"))
                    && object.get("window_id").is_none_or(valid_id)
                    && object
                        .get("session_id")
                        .is_none_or(|id| object.contains_key("window_id") && valid_id(id))
                    && object.get("muted").is_none_or(Value::is_boolean)
            }
            Handler::SendKey => {
                object.len() == 1
                    && args["key"]
                        .as_str()
                        .is_some_and(|key| super::keys::synthesize(key).is_some())
            }
            _ => object.is_empty(),
        }
    }
}

/// False means unknown action or invalid args, not that an offline action failed.
pub fn run(s: &mut Workspace, name: &str, args: &Value, tx: &mut Tx) -> bool {
    // A preview action is refused by name while the preview is off, whatever its arguments.
    if find(name).is_some_and(|spec| spec.is_experimental()) && !s.require_multi_server() {
        return true;
    }
    let Some(spec) = find(name).filter(|spec| spec.accepts(args)) else {
        return false;
    };
    if s.in_copy_mode() && spec.blocked_in_copy_mode() {
        return true;
    }
    if !matches!(spec.handler, Handler::FocusHistoryReverse) {
        s.clear_focus_history_walk();
    }
    match spec.handler {
        Handler::OpenUrl => unreachable!("remote-only actions are not in the local registry"),
        Handler::Compatibility => super::compatibility::run(s, name, args, tx),
        Handler::Palette => s.picker(false),
        Handler::Settings => s.perform(Intent::Settings, tx),
        Handler::Shortcuts => s.open_shortcuts(tx),
        Handler::Sidebar => s.perform(Intent::Sidebar, tx),
        Handler::PaneHeaders => s.toggle_pane_headers(),
        Handler::Toolbar => s.toggle_toolbar(),
        Handler::FullScreen => tx.toggle_full_screen(),
        Handler::Close => s.close_focused(tx),
        Handler::UndoClose => s.undo_close(),
        Handler::WorkspaceSplitRight => {
            s.split_workspace(rex_rune::slots::SplitAxis::Horizontal, tx)
        }
        Handler::WorkspaceSplitDown => s.split_workspace(rex_rune::slots::SplitAxis::Vertical, tx),
        Handler::WorkspaceCloseSplit => s.close_workspace_split(s.slots.focused, tx),
        Handler::WorkspaceSwapSlots => s.swap_workspace_slots(s.slots.focused, tx),
        Handler::WorkspaceEqualizeSplits => s.equalize_workspace_splits(tx),
        Handler::PinTab => {
            if let Some(target) = s.active_tab() {
                s.toggle_pin(&target);
            }
        }
        Handler::GotoPinned => s.goto_pin_index(args["index"].as_u64().unwrap() as usize, tx),
        Handler::WorkspaceNew => s.new_workspace(tx),
        Handler::WorkspaceRename => {
            if let Some(id) = s.slots.workspace_id().map(str::to_owned) {
                s.rename_workspace_form(&id);
            }
        }
        Handler::WorkspaceDelete => {
            if let Some(id) = s.slots.workspace_id().map(str::to_owned) {
                s.delete_workspace(&id, tx);
            }
        }
        Handler::WorkspaceLeave => s.leave_workspace(tx),
        Handler::WorkspaceGoto => {
            s.goto_workspace_index(args["index"].as_u64().unwrap() as usize, tx)
        }
        Handler::Search => s.open_search(),
        Handler::FindNext => s.find_step(true),
        Handler::FindPrevious => s.find_step(false),
        Handler::NewTab => s.perform(Intent::NewWindow, tx),
        Handler::NextTab => s.step_slot_tab(1, tx),
        Handler::PreviousTab => s.step_slot_tab(-1, tx),
        Handler::NextGlobal => s.cycle_tab(1, tx),
        Handler::PreviousGlobal => s.cycle_tab(-1, tx),
        Handler::Back => s.navigate_history(-1, tx),
        Handler::Forward => s.navigate_history(1, tx),
        Handler::FocusHistoryReverse => {
            let scope = args["scope"]
                .as_str()
                .and_then(rex_rune::connection::FocusHistoryScope::parse)
                .unwrap_or_default();
            s.reverse_focus_history(scope, tx);
        }
        Handler::ZoomIn => s.change_ui_scale(1, tx),
        Handler::ZoomOut => s.change_ui_scale(-1, tx),
        Handler::ZoomReset => s.change_ui_scale(0, tx),
        Handler::SwitchSession => s.switch_or_find(),
        Handler::Activity => {
            if let Some(view) = args["view"].as_str() {
                s.set_activity_view(if view == "session" {
                    rex_rune::settings::ActivityView::Session
                } else {
                    rex_rune::settings::ActivityView::Priority
                });
            }
            s.show_activity();
        }
        Handler::Ports => s.show_ports(s.focused_block()),
        Handler::ProgramResume => s.show_program_resume(None),
        Handler::PairDevice => s.pair_device(),
        Handler::PairingOpen => s.open_server_pairing(),
        Handler::StopServer => s.stop_server(),
        Handler::SelectSession => {
            let visit = s.session_visit(s.active, args);
            match visit {
                Ok(visit) => s.navigate_to(visit, tx),
                Err(error) => s.inform(format!("Session selection failed: {error:?}")),
            }
        }
        Handler::NewSession => s.perform(Intent::NewSession, tx),
        Handler::Split => {
            if let Some(way) = split_way(args) {
                s.perform(Intent::Split(way), tx);
            }
        }
        Handler::ZoomPane => s.perform(Intent::Zoom, tx),
        Handler::FocusPane => s.focus_direction(args, tx),
        Handler::PaneActions => {
            if let Some(block) = s.focused_block() {
                s.pane_menu(block, None);
            }
        }
        Handler::FloatPane
        | Handler::NewFloatingPane
        | Handler::MinimizeLayer
        | Handler::RestoreLayer
        | Handler::RaiseLayer
        | Handler::ReturnToTiles
        | Handler::CloseLayer => {
            use super::panel::LayerAction;
            let verb = match spec.handler {
                Handler::FloatPane => LayerAction::Float,
                Handler::NewFloatingPane => LayerAction::NewFloating,
                Handler::MinimizeLayer => LayerAction::Minimize,
                Handler::RestoreLayer => LayerAction::Focus,
                Handler::RaiseLayer => LayerAction::Raise,
                Handler::ReturnToTiles => LayerAction::ReturnToTiles,
                _ => LayerAction::Close,
            };
            s.focused_layer_action(verb);
        }
        Handler::CopyMode => s.enter_copy_mode(tx),
        Handler::Copy => {
            if s.yank_copy_mode_selection() {
                return true;
            }
            if let Some(text) = s
                .active_terminal()
                .and_then(|t| t.copy_text())
                .filter(|t| !t.is_empty())
            {
                tx.copy(text);
            }
        }
        Handler::Paste => s.paste_clipboard(tx),
        Handler::Reconnect if s.model().awaits_retry() => {
            s.send(s.active, HostCommand::Reconnect);
        }
        Handler::Reconnect => {
            if let Some(term) = s.active_terminal_mut() {
                term.send(Command::Reconnect);
            }
        }
        Handler::Scroll => {
            if let Some(term) = s.active_terminal_mut() {
                term.send(Command::Scroll(args["lines"].as_i64().unwrap() as isize));
            }
        }
        Handler::GotoTab => {
            let index = tab_index(args, s.model().view().map_or(0, |v| v.windows.len()));
            if let Some(id) = s
                .model()
                .view()
                .and_then(|v| v.windows.get(index?))
                .and_then(|w| w.window_id.clone())
            {
                s.perform(Intent::Tab(id), tx);
            }
        }
        Handler::CloseTab | Handler::RenameTab => {
            if let Some(id) = s.model().window().and_then(|w| w.window_id.clone()) {
                s.perform(
                    if matches!(spec.handler, Handler::CloseTab) {
                        Intent::CloseWindow(id)
                    } else {
                        Intent::RenameWindow(id)
                    },
                    tx,
                );
            }
        }
        Handler::RenameSession => s.perform(Intent::RenameSession, tx),
        Handler::ClosePane => {
            if let Some(target) = s.focused_block().and_then(|b| s.target(&b)) {
                s.perform(Intent::Pane(target, super::panel::PaneAction::Close), tx);
            }
        }
        Handler::InsertPath => {
            if let Some(target) = s.focused_block().and_then(|b| s.target(&b)) {
                s.perform(
                    Intent::Pane(target, super::panel::PaneAction::InsertPath),
                    tx,
                );
            }
        }
        Handler::GoToDirectory => {
            if let Some(target) = s.focused_block().and_then(|b| s.target(&b)) {
                s.perform(
                    Intent::Pane(target, super::panel::PaneAction::GoToDirectory),
                    tx,
                );
            }
        }
        Handler::Download => {
            if let Some(target) = s.focused_block().and_then(|b| s.target(&b)) {
                s.perform(Intent::Pane(target, super::panel::PaneAction::Download), tx);
            }
        }
        Handler::SelectAll
        | Handler::CopyPaneId
        | Handler::ClearTerminal
        | Handler::ResetTerminal => {
            use super::panel::PaneAction;
            let verb = match spec.handler {
                Handler::SelectAll => PaneAction::SelectAll,
                Handler::CopyPaneId => PaneAction::CopyId,
                Handler::ClearTerminal => PaneAction::Clear,
                _ => PaneAction::Reset,
            };
            if let Some(target) = s.focused_block().and_then(|b| s.target(&b)) {
                s.perform(Intent::Pane(target, verb), tx);
            }
        }
        Handler::MuteTab => {
            let target = if let Some(window_id) = args["window_id"].as_str() {
                s.find_tab(s.active, window_id, args["session_id"].as_str())
            } else {
                s.active_tab()
            };
            if let Some(target) = target {
                let muted = args["muted"]
                    .as_bool()
                    .unwrap_or_else(|| !s.tab_muted(target.host, &target.window));
                s.set_tab_muted(&target, muted);
            }
        }
        Handler::MoveTabPrevious => s.transfer_tab(-1),
        Handler::MoveTabNext => s.transfer_tab(1),
        Handler::MoveTab | Handler::CloseOtherTabs => {
            use super::tabs::TabAction;
            let action = match spec.handler {
                Handler::CloseOtherTabs => TabAction::CloseOthers,
                _ if matches!(args["direction"].as_str(), Some("left" | "backward")) => {
                    TabAction::MoveLeft
                }
                _ => TabAction::MoveRight,
            };
            if let Some(target) = s.active_tab() {
                s.perform(Intent::Window(target, action), tx);
            }
        }
        Handler::FocusNextPane => s.cycle_pane(true),
        Handler::FocusPreviousPane => s.cycle_pane(false),
        Handler::FontIncrease => s.step_font_size(1),
        Handler::FontDecrease => s.step_font_size(-1),
        Handler::FontReset => s.step_font_size(0),
        Handler::Help => s.open_link(super::help::url()),
        Handler::CloseSession => s.close_session_on_screen(tx),
        Handler::NextSession => s.cycle_session(1, tx),
        Handler::PreviousSession => s.cycle_session(-1, tx),
        Handler::RefreshSessions => s.refresh_sessions(),
        Handler::CollapseOtherHosts => s.collapse_other_hosts(),
        Handler::ChooseTheme => s.perform(Intent::ChooseTheme, tx),
        Handler::CopyVersion => s.copy_version_info(tx),
        Handler::CopyDebug => s.copy_debug_info(tx),
        Handler::About => s.perform(Intent::About, tx),
        Handler::ReportIssue => s.open_link(super::commands::issue_url()),
        Handler::SendKey => {
            if let Some(payloads) = args["key"].as_str().and_then(super::keys::synthesize)
                && let Some(term) = s.active_terminal_mut()
            {
                let live = term.status().live;
                let mut typed = false;
                for payload in payloads {
                    // As with the keyboard's own keys: a lock key is not typing, and a
                    // release only follows its press. Both edges are sent either way.
                    let types = payload["action"] == "press" && !super::keys::is_lock(&payload);
                    typed |= term.try_send(Command::SendKey(payload)) && types;
                }
                if live && typed {
                    s.typed_into_terminal();
                }
            }
        }
    }
    true
}

fn split_way(args: &Value) -> Option<SplitWay> {
    args["direction"].as_str().and_then(SplitWay::parse)
}

pub fn tab_index(args: &Value, count: usize) -> Option<usize> {
    match args["index"].as_i64()? {
        -1 => count.checked_sub(1),
        n if n > 0 => usize::try_from(n - 1).ok().filter(|n| *n < count),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Local(&'static Spec),
    Forward,
    Server {
        repeats: bool,
    },
    /// A custom action of this computer's config, for a session on another host: run on
    /// this computer's server for that session (#379).
    Home {
        repeats: bool,
    },
    Skip,
}
/// Whose named actions a binding can mean, for the session on screen.
#[derive(Clone, Copy)]
pub struct Scope<'a> {
    /// What the server that owns the session can run.
    pub host: &'a [rexrs::api::client::InspectResponseAction],
    /// What this computer's server can run, while its config is layered over a session on
    /// another host (#379). None while the keymap is the session's host's own.
    pub home: Option<&'a [rexrs::api::client::InspectResponseAction]>,
}

impl<'a> Scope<'a> {
    /// The session's host's own keymap: every name is that host's.
    pub fn own(host: &'a [rexrs::api::client::InspectResponseAction]) -> Self {
        Self { host, home: None }
    }
}

/// Why a binding of this computer's config does nothing for a session on another host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreachable {
    /// A Lua function: `client.key` reaches only the server that owns the session.
    Function,
}

/// The server action `name` in `actions`, when a key can run it.
fn server_action<'a>(
    actions: &'a [rexrs::api::client::InspectResponseAction],
    name: &str,
) -> Option<&'a rexrs::api::client::InspectResponseAction> {
    actions
        .iter()
        .find(|a| a.name == name && matches!(a.kind.as_deref(), Some("lua" | "block")))
}

/// Whether `binding` is one this computer's config defines but cannot run for a session on
/// another host. Such a binding is skipped, so the next binding on its key or the terminal
/// gets the key, and it is never sent to the wrong server.
pub fn unreachable(binding: &rexrs::api::client::Binding, scope: Scope<'_>) -> Option<Unreachable> {
    use rex_rune::keymap::chain::{Origin, origin};
    scope.home?;
    (binding.action == "client.key.forward" && origin(binding.source.as_deref()) == Origin::Home)
        .then_some(Unreachable::Function)
}

/// This computer's custom action `binding` names, while its config is layered over a
/// session on another host. A name the client itself bound means this computer's action
/// first. The host's own bindings never do, even when this computer defines an action of
/// the same name.
pub fn home_action<'a>(
    binding: &rexrs::api::client::Binding,
    scope: Scope<'a>,
) -> Option<&'a rexrs::api::client::InspectResponseAction> {
    use rex_rune::keymap::chain::{Origin, origin};
    let home = scope.home?;
    if origin(binding.source.as_deref()) == Origin::Host || find(&binding.action).is_some() {
        return None;
    }
    server_action(home, &binding.action).filter(|action| action.kind.as_deref() == Some("lua"))
}

/// What a binding runs, for the keymap in effect, which may layer this computer's config
/// over the session's host's. A block action belongs to the block's server whoever bound
/// it; a custom action of this computer's config runs on this computer's server for the
/// session on screen, and every other server action on the session's host.
pub fn classify_in(binding: &rexrs::api::client::Binding, scope: Scope<'_>) -> Kind {
    if unreachable(binding, scope).is_some() {
        return Kind::Skip;
    }
    if let Some(action) = home_action(binding, scope) {
        return Kind::Home {
            repeats: action.repeats.unwrap_or(false),
        };
    }
    if binding.action == "client.key.forward" {
        return Kind::Forward;
    }
    if let Some(spec) = find(&binding.action) {
        return if spec.accepts(binding.args.as_ref().unwrap_or(&Value::Null)) {
            Kind::Local(spec)
        } else {
            Kind::Skip
        };
    }
    let home_origin = scope.home.is_some()
        && rex_rune::keymap::chain::origin(binding.source.as_deref())
            == rex_rune::keymap::chain::Origin::Home;
    match server_action(scope.host, &binding.action) {
        // Of this computer's bindings, only a block action is the session's host's to run.
        Some(action) if !home_origin || action.kind.as_deref() == Some("block") => Kind::Server {
            repeats: action.repeats.unwrap_or(false),
        },
        _ => Kind::Skip,
    }
}

/// Whether a higher binding applies everywhere a lower one does. A find-only binding
/// cannot hide an ordinary binding that still runs while the find bar is closed.
pub(super) fn covers_context(
    higher: &rexrs::api::client::Binding,
    lower: &rexrs::api::client::Binding,
) -> bool {
    let searching = |binding: &rexrs::api::client::Binding| {
        binding
            .args
            .as_ref()
            .is_some_and(|args| args["when"] == "searching")
    };
    higher.mode == lower.mode && (!searching(higher) || searching(lower))
}

/// Bindings that can actually win, including prefix-vs-key conflicts. Parsed chords,
/// not display strings, decide equality. Mode bindings compete only within their mode.
/// Indices into `map.bindings`, for a consumer that caches the answer by index.
pub fn effective_indices_in(map: &rex_rune::keymap::Resolved, scope: Scope<'_>) -> Vec<usize> {
    let mut result: Vec<usize> = Vec::new();
    for (index, candidate) in map.bindings.iter().enumerate() {
        let Some(chords) = candidate.chords.as_ref() else {
            continue;
        };
        if matches!(classify_in(&candidate.binding, scope), Kind::Skip) {
            continue;
        }
        if result.iter().any(|&higher| {
            let higher = &map.bindings[higher];
            if !covers_context(&higher.binding, &candidate.binding) {
                return false;
            }
            let keys = higher.chords.as_ref().unwrap();
            keys.starts_with(chords) || chords.starts_with(keys)
        }) {
            continue;
        }
        result.push(index);
    }
    result
}

/// [`effective_indices_in`] for a host's own keymap, as borrows. Tests compare a cached answer against it.
#[cfg(test)]
pub fn effective<'a>(
    map: &'a rex_rune::keymap::Resolved,
    server: &[rexrs::api::client::InspectResponseAction],
) -> Vec<&'a rex_rune::keymap::ResolvedBinding> {
    effective_indices_in(map, Scope::own(server))
        .into_iter()
        .map(|index| &map.bindings[index])
        .collect()
}

/// What a binding runs, as Commands and the menus name it: an action that takes a direction
/// or a place reads as their row for it (`Split down`, `Focus pane left`, `Move tab right`).
pub fn binding_title(binding: &rexrs::api::client::Binding) -> String {
    let title = find(&binding.action)
        .map(|s| s.title())
        .unwrap_or(&binding.action);
    let Some(args) = &binding.args else {
        return title.into();
    };
    // `best_fit` reads as two words.
    let direction = || {
        args["direction"]
            .as_str()
            .unwrap_or_default()
            .replace('_', " ")
    };
    match binding.action.as_str() {
        "client.activity" if matches!(args["view"].as_str(), Some("priority" | "session")) => {
            format!(
                "Show activity by {}",
                args["view"].as_str().unwrap_or_default()
            )
        }
        FOCUS_HISTORY_REVERSE => match args["scope"].as_str() {
            Some("pane") => "Previous focused pane in tab".into(),
            Some("tab") => "Previous focused tab".into(),
            Some("tab_any_session") => "Previous focused tab (any session)".into(),
            Some("session") => "Previous focused session".into(),
            _ => title.into(),
        },
        "pane.split" => format!("Split {}", direction()),
        "pane.focus" => format!("Focus pane {}", direction()),
        "client.tab.move" => format!("Move tab {}", direction()),
        "client.tab.mute" if args.as_object().is_some_and(|o| o.len() == 1) => {
            match args["muted"].as_bool() {
                Some(true) => "Mute tab".into(),
                Some(false) => "Unmute tab".into(),
                None => title.into(),
            }
        }
        "pane.scroll" => {
            let lines = args["lines"].as_i64().unwrap_or_default();
            let direction = if lines < 0 { "up" } else { "down" };
            format!("Scroll {direction} · {} lines", lines.unsigned_abs())
        }
        "client.tab.goto" => format!("Go to tab {}", args["index"]),
        "pane.send_key" => format!("{title} · {}", args["key"].as_str().unwrap_or_default()),
        _ => title.into(),
    }
}

pub fn declarations() -> Vec<rexrs::api::client::InspectResponseAction> {
    offered_specs()
        .filter(|s| s.name != OPEN_URL || super::platform::open::URL_SUPPORTED)
        .map(|s| {
            let mut action = rexrs::api::client::InspectResponseAction::new(s.name)
                .kind("client")
                .title(s.title())
                .category(s.category())
                .keywords(s.title())
                .repeats(s.repeats());
            action.args = s.schema();
            match s.remote() {
                Remote::Never(message) => {
                    action.description = Some(format!(
                        "{}Not available remotely. {message}",
                        super::compatibility::unsupported(s.name)
                            .map(|reason| format!("{reason} "))
                            .unwrap_or_default()
                    ));
                }
                Remote::TabState => {
                    action.description = Some(
                        "Mute or unmute a tab on this client. Remote calls require Remote control for this host and explicit window_id and muted arguments (session_id is optional)."
                            .into(),
                    );
                }
                Remote::OpenUrl => {
                    action.description = Some(
                        "Open an HTTP or HTTPS URL in this computer's default browser. Requires Remote control for the requesting host."
                            .into(),
                    );
                }
                Remote::View { .. } => {}
            }
            action
        })
        .collect()
}

/// Resolve once per file generation, including argument diagnostics. Invalid bindings
/// are skipped at match time, so a lower valid action can still be selected.
#[cfg(test)]
pub fn resolve(overrides: &rex_rune::keymap::Overrides) -> rex_rune::keymap::Resolved {
    resolve_all(&[overrides])
}

/// [`resolve`] with every override layer, lowest first: the user's file, then what was
/// recorded in Settings.
pub fn resolve_all(overrides: &[&rex_rune::keymap::Overrides]) -> rex_rune::keymap::Resolved {
    let actions = declarations();
    let mut map =
        rex_rune::keymap::resolve_all(&[rex_rune::keymap::defaults()], overrides, &actions);
    diagnose_compatibility(&mut map);
    for binding in &map.bindings {
        let binding = &binding.binding;
        if find(&binding.action)
            .is_some_and(|spec| !spec.accepts(binding.args.as_ref().unwrap_or(&Value::Null)))
        {
            map.diagnostics.push(rexrs::api::client::Diagnostic {
                severity: "warning".into(),
                source: binding.source.clone(),
                message: format!("invalid arguments for {:?}", binding.action),
                action: Some(binding.action.clone()),
                key: Some(binding.keys.join(" ")),
                mode: None,
            });
        }
    }
    map
}

/// Client-specific limitations must also appear for bindings returned by a server.
pub fn diagnose_compatibility(map: &mut rex_rune::keymap::Resolved) {
    for row in &map.bindings {
        if let Some(message) = super::compatibility::unsupported(&row.binding.action)
            && !map.diagnostics.iter().any(|d| {
                d.message == message
                    && d.action.as_ref() == Some(&row.binding.action)
                    && d.source == row.binding.source
                    && d.key.as_deref() == Some(&row.binding.keys.join(" "))
            })
        {
            map.diagnostics.push(rexrs::api::client::Diagnostic {
                severity: "warning".into(),
                source: row.binding.source.clone(),
                message: message.into(),
                action: Some(row.binding.action.clone()),
                key: Some(row.binding.keys.join(" ")),
                mode: row.binding.mode.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_unique_and_covers_every_default() {
        let names: std::collections::HashSet<_> = SPECS.iter().map(|s| s.name).collect();
        assert_eq!(names.len(), SPECS.len());
        for binding in rex_rune::keymap::defaults().bindings {
            let spec = find(&binding.action).expect("default action is registered");
            assert!(
                spec.accepts(binding.args.as_ref().unwrap_or(&Value::Null)),
                "{}",
                binding.action
            );
        }
    }

    #[test]
    fn arguments_are_checked_before_dispatch() {
        for name in ["pane.split", "pane.focus", "pane.scroll"] {
            let spec = find(name).unwrap();
            assert!(!spec.accepts(&Value::Null));
            assert!(!spec.accepts(&json!({})));
        }
        assert!(
            !find("pane.split")
                .unwrap()
                .accepts(&json!({"direction":"sideways"}))
        );
        assert!(!find("pane.scroll").unwrap().accepts(&json!({"lines":1.5})));
        assert!(
            !find("pane.scroll")
                .unwrap()
                .accepts(&json!({"lines":i64::MAX}))
        );
        assert!(!find(SEARCH).unwrap().accepts(&json!({"typo":true})));
        assert!(find(SEARCH).unwrap().accepts(&Value::Null));
        assert!(find(SEARCH).unwrap().accepts(&json!({})));
        assert!(find("client.nothing").is_none());
    }
}
