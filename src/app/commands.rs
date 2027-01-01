//! Commands: every row the command list offers, in one table.
//!
//! The rows are grouped by what they act on (the session, tab, pane and host on screen, then
//! the view and the app) and listed under those headings until something is typed; a search
//! shows the matches as one list, best match first. A row's keyboard hint is the effective
//! binding of its action, so it follows `shortcuts.json` and the host's keymap.
//!
//! To add a command, add its row to its group's function below and its id to the pinned list
//! in `command_tests.rs`. A row that runs a registered action uses `Command::action`; one
//! that has no action of its own adds a `Run` variant. Every action in `actions::SPECS` needs
//! a row here or an entry in `NOT_LISTED`: a test fails otherwise.
//!
//! The host on screen adds its own: the actions its Rex configuration defines and the titled
//! actions of its block types, under Server actions. One that a command above already offers
//! by the same name is not listed twice.
use super::{
    about::{self, REPOSITORY},
    actions, find, help, keycaps, pane_header,
    panel::{Entry, Intent, LayerAction, PaneAction, SessionAction, SessionTarget},
    splits::SplitWay,
    workspace::Workspace,
};
use rex_rune::{
    connection::{
        HostCommand, UNDO_CLOSE_DISCONNECTED, UNDO_CLOSE_MIN_API_REVISION, UNDO_CLOSE_REQUIRES_API,
    },
    fuzzy, layers,
    settings::{PaneDensity, TabPosition, interface::UndoClose, workspaces::MAX_WORKSPACES},
};
use rune::Tx;
use serde_json::{Value, json};
use std::{borrow::Cow, cmp::Reverse, ops::Range};

pub const CLOSE_SESSION: &str = "session.close";
pub const NEXT_SESSION: &str = "session.next";
pub const PREVIOUS_SESSION: &str = "session.previous";
pub const REFRESH_SESSIONS: &str = "session.refresh";
pub const COLLAPSE_OTHER_HOSTS: &str = "client.sidebar.collapse_others";
pub const CHOOSE_THEME: &str = "client.theme.choose";
pub const COPY_VERSION: &str = "client.version.copy";
pub const REPORT_ISSUE: &str = "client.issue.report";

/// Registered actions with no row: each needs an argument Commands cannot ask for, or is
/// the list itself.
#[cfg(test)]
pub const NOT_LISTED: [(&str, &str); 31] = [
    (
        "pane.prompt_previous",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.prompt_next",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.move.left",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.move.right",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.move.up",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.move.down",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.move_to_new_tab",
        "recognized but the supported server API cannot move an existing pane to a new window",
    ),
    (
        "pane.focus.left",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.focus.right",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.focus.up",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.focus.down",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.split.left",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.split.right",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.split.up",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.split.down",
        "compatibility alias of an existing Commands row",
    ),
    (
        "pane.split.auto",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.find.open",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.find.next",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.find.previous",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.tab.move.backward",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.tab.move.forward",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.theme.change",
        "compatibility alias of an existing Commands row",
    ),
    (
        "client.mode.enter",
        "needs a mode name defined by the active host",
    ),
    ("client.palette.toggle", "opens this list"),
    (
        actions::SELECT_SESSION,
        "needs a session; a search lists them",
    ),
    ("client.tab.goto", "needs a tab number; a search lists tabs"),
    (
        super::pinned_tabs::GOTO,
        "needs a pin number; Commands lists existing pins",
    ),
    (
        super::slots::workspaces::GOTO,
        "needs a workspace number; Commands lists saved workspaces",
    ),
    ("pane.scroll", "needs a line count"),
    ("pane.send_key", "needs a key"),
    ("pane.actions", "opens the pane menu, whose rows are here"),
];

/// The section of a group's destructive rows, after every other.
const LAST: u8 = u8::MAX;

/// Where a new issue is written.
pub fn issue_url() -> String {
    format!("{REPOSITORY}/issues/new")
}

/// What a command acts on, in the order the list shows the groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Session,
    Tab,
    Pane,
    Host,
    /// Actions the host's Rex server offers, not this client.
    Server,
    /// Actions of this computer's Rex config, for a session on another host (#379).
    Home,
    View,
    App,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Session => "Session",
            Group::Tab => "Tab",
            Group::Pane => "Pane",
            Group::Host => "Host",
            Group::Server => "Server actions",
            Group::Home => "This computer",
            Group::View => "View",
            Group::App => "App",
        }
    }
}

/// What a command without a registered client action does: a saved preference, the window
/// itself, or an action of the host's server.
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    TabPosition(TabPosition),
    PaneDensity(PaneDensity),
    CloseApp,
    /// A named action of the host on screen, run there for the session and pane on screen.
    ServerAction(String),
    /// A named action of this computer's Rex config, run on this computer's server for the
    /// session and pane on screen, which are on another host.
    HomeAction(String),
    /// Reload config or Copy config file path, on the server the row names.
    Config(super::rex_config::ConfigRow),
}

impl Run {
    pub fn run(self, s: &mut Workspace, tx: &mut Tx) {
        match self {
            Run::TabPosition(position) => s.set_tab_position(position),
            Run::PaneDensity(density) => {
                s.settings.pane_density = density;
                s.save();
                tx.instant();
            }
            Run::CloseApp => tx.close_window(),
            Run::ServerAction(name) => {
                // Asked once, as a bound key asks: a failure is a notice, never a retry.
                let mut request = rexrs::api::client::Action::new(name).origin("palette");
                request.session_id = s.model().selected.clone();
                if request.session_id.is_some() {
                    request.block_id = s.focused_block();
                }
                let window = s.focused_action_window();
                s.send(
                    s.active,
                    HostCommand::Action {
                        generation: s.keymap_generation,
                        request: Box::new(request),
                        window,
                    },
                );
            }
            Run::HomeAction(name) => s.run_home_action(name, None, "palette"),
            Run::Config(row) => s.run_config_row(row, tx),
        }
    }
}

pub struct Command {
    /// Stable across releases, unlike the label; a test pins the list of them.
    #[cfg_attr(not(test), allow(dead_code))]
    pub id: Cow<'static, str>,
    pub group: Group,
    /// More words a search finds the row by, in lower case.
    pub keywords: Cow<'static, str>,
    /// A disabled row's explanation is displayed, not searched as a shortcut.
    blocked_reason: Option<Cow<'static, str>>,
    /// The server and connection a row that names one acts on: part of its identity in
    /// the list, so a highlight never moves to another server's row of the same id.
    owner: Option<(super::workspace::HostId, u64)>,
    pub entry: Entry,
}

/// Whether a server action cannot run without arguments, which Commands has no way to ask
/// for.
fn needs_arguments(schema: Option<&Value>) -> bool {
    schema
        .and_then(|schema| schema["required"].as_array())
        .is_some_and(|required| !required.is_empty())
}

/// A label without its case or the ellipsis of a command that asks first.
fn plain(label: &str) -> String {
    fuzzy::fold(label.trim_end_matches('…').trim())
}

impl Command {
    fn new(
        id: impl Into<Cow<'static, str>>,
        group: Group,
        label: impl Into<String>,
        action: Intent,
    ) -> Self {
        Self::row(id, group, Entry::new(label, "", "", action))
    }

    /// A row that runs a registered action without arguments.
    fn action(
        id: impl Into<Cow<'static, str>>,
        group: Group,
        label: impl Into<String>,
        name: &'static str,
    ) -> Self {
        Self::new(id, group, label, Intent::ClientAction(name, Value::Null))
    }

    fn row(id: impl Into<Cow<'static, str>>, group: Group, entry: Entry) -> Self {
        Self {
            id: id.into(),
            group,
            keywords: Cow::Borrowed(""),
            blocked_reason: None,
            owner: None,
            entry,
        }
    }

    fn enabled(mut self, enabled: bool) -> Self {
        self.entry.enabled = enabled;
        self
    }

    fn blocked_by(self, reason: Option<&'static str>) -> Self {
        self.blocked_with(reason.map(Cow::Borrowed))
    }

    fn blocked_with(mut self, reason: Option<Cow<'static, str>>) -> Self {
        self.entry.enabled = reason.is_none();
        self.blocked_reason = reason;
        self
    }

    /// Puts the row in its group's section `section`; a hairline separates one from the next.
    fn section(mut self, section: u8) -> Self {
        self.entry.section = section;
        self
    }

    /// A row that ends something (Close…, Remove…): in `DANGER`, and in the group's last
    /// section, after a hairline.
    fn destructive(mut self) -> Self {
        self.entry.danger = true;
        self.entry.section = LAST;
        self
    }

    /// The row acts on `row`'s server, on the connection it names.
    fn owned_by(mut self, row: &super::rex_config::ConfigRow) -> Self {
        self.owner = Some((row.host, row.epoch));
        self
    }

    /// The row's identity in the list: its id, and the server it acts on if it names one.
    fn entry_id(&self) -> Cow<'static, str> {
        match self.owner {
            Some((host, epoch)) => Cow::Owned(format!("{}@{}:{epoch}", self.id, host.0)),
            None => self.id.clone(),
        }
    }

    fn keywords(mut self, keywords: &'static str) -> Self {
        self.keywords = Cow::Borrowed(keywords);
        self
    }

    /// Words in the hint column for a row that has no shortcut to show there.
    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.entry.detail = detail.into();
        self
    }

    /// How well the row answers a search (`query`, folded by `fuzzy::fold`), lower first, and the
    /// bytes of its label to highlight; none when it does not match. In order: the label
    /// itself, a label that starts with the query, one where every word starts a word, the
    /// label's letters in order as an abbreviation ("splr" for Split right), and last a row
    /// whose words are found in its label, group or keywords, or whose hint holds the query
    /// as typed ("ctrl shift d"). Only the label is matched fuzzily: the group and keywords
    /// are not on screen, so they must hold a word as typed, and a row they or the hint find
    /// lights only the label's own words.
    fn rank(&self, query: &str) -> Option<(Rank, Vec<Range<usize>>)> {
        let shown = &self.entry.label;
        let label = fuzzy::fold(shown);
        let words: Vec<&str> = query.split_whitespace().collect();
        let whole = || {
            fuzzy::match_str(query, shown)
                .map(|found| found.ranges(shown))
                .unwrap_or_default()
        };
        let in_order = |tier| (tier, Reverse(0), 0, 0);
        if plain(&label) == query || label.starts_with(query) {
            let tier = if plain(&label) == query { 0 } else { 1 };
            return Some((in_order(tier), whole()));
        }
        // A query of more words than a query has characters to match is not matched word by
        // word, so no query rescans a label without bound.
        let per_word = words.len() <= fuzzy::MAX_QUERY_CHARS;
        let starts: Option<Vec<Range<usize>>> = per_word
            .then(|| words.iter().map(|word| word_start(shown, word)).collect())
            .flatten();
        if let Some(starts) = starts {
            return Some((in_order(2), fuzzy::merge_ranges(starts)));
        }
        let chars = shown.chars().count();
        if let Some(found) = fuzzy::match_crisp(query, shown) {
            let (score, span, _) = fuzzy::rank_key(&found, chars);
            return Some(((3, score, span, chars), found.ranges(shown)));
        }
        let found: Vec<Option<fuzzy::Match>> = if per_word {
            words
                .iter()
                .map(|word| fuzzy::match_crisp(word, shown))
                .collect()
        } else {
            vec![None; words.len()]
        };
        if found.iter().all(Option::is_some) {
            let found: Vec<fuzzy::Match> = found.into_iter().flatten().collect();
            let score = found
                .iter()
                .fold(0i32, |sum, f| sum.saturating_add(f.score));
            let span = found
                .iter()
                .fold(0usize, |sum, f| sum.saturating_add(f.span));
            let lit = found.iter().flat_map(|f| f.ranges(shown)).collect();
            return Some(((3, Reverse(score), span, chars), fuzzy::merge_ranges(lit)));
        }
        let group = fuzzy::fold(self.group.title());
        let keywords = fuzzy::fold(&self.keywords);
        let named = words.iter().zip(&found).all(|(word, found)| {
            found.is_some() || group.contains(word) || keywords.contains(word)
        });
        if !named {
            // Found by its shortcut alone: a key's letter in the label is not what was typed.
            let hinted =
                self.blocked_reason.is_none() && fuzzy::fold(&self.entry.detail).contains(query);
            return hinted.then(|| ((4, Reverse(0), 0, 0), Vec::new()));
        }
        // Rows whose label holds more of the words first; only those words are lit.
        let found: Vec<&fuzzy::Match> = found.iter().flatten().collect();
        let lit = found.iter().flat_map(|f| f.ranges(shown)).collect();
        Some((
            (
                4,
                Reverse(i32::try_from(found.len()).unwrap_or(i32::MAX)),
                0,
                0,
            ),
            fuzzy::merge_ranges(lit),
        ))
    }
}

/// Where a command's rows sort in a search: the tier, then a better match, a tighter one and
/// a shorter label. Ties keep the order of the groups.
type Rank = (u8, Reverse<i32>, usize, usize);

/// The bytes of the first word of `label` (split at spaces) that starts with `word`.
fn word_start(label: &str, word: &str) -> Option<Range<usize>> {
    let mut at = 0;
    for part in label.split(' ') {
        if fuzzy::fold(part).starts_with(word) {
            let found = fuzzy::match_str(word, part)?;
            let ranges = found.ranges(part);
            let (first, last) = (ranges.first()?, ranges.last()?);
            return Some(at + first.start..at + last.end);
        }
        at += part.len() + 1;
    }
    None
}

fn split_id(way: SplitWay) -> &'static str {
    match way {
        SplitWay::Right => "pane.split.right",
        SplitWay::Left => "pane.split.left",
        SplitWay::Down => "pane.split.down",
        SplitWay::Up => "pane.split.up",
        SplitWay::BestFit => "pane.split.best_fit",
    }
}

/// Why Undo close is unavailable while the Undo Close time limit is Off.
pub(super) const UNDO_CLOSE_OFF: &str = "Undo close is off in Settings → Interface";

impl Workspace {
    fn undo_close_blocked(&self) -> Option<&'static str> {
        let model = self.model();
        if !model.connected {
            Some(UNDO_CLOSE_DISCONNECTED)
        } else if !model
            .protocol
            .api_revision_at_least(UNDO_CLOSE_MIN_API_REVISION)
        {
            Some(UNDO_CLOSE_REQUIRES_API)
        } else if self.settings.interface.undo_close == UndoClose::Off
            && !self
                .undo_until
                .get(&self.hosts[self.active].id)
                .is_some_and(|until| *until > std::time::Instant::now())
        {
            // Nothing this client closed can still be held. A close sent before the limit
            // was turned off, or one that skipped its question for an idle shell, keeps the
            // command until its hold runs out, even after an undo: pressing it then shows
            // Rex's "Nothing to reopen", which is better than hiding a close Rex still holds.
            Some(UNDO_CLOSE_OFF)
        } else {
            None
        }
    }

    pub(super) fn undo_close(&mut self) {
        if let Some(reason) = self.undo_close_blocked() {
            self.inform(reason);
        } else {
            let epoch = self.model().connection_epoch;
            self.send(self.active, HostCommand::UndoClose { epoch });
        }
    }

    /// The session on screen, as the target of a session action.
    fn session_on_screen(&self) -> Option<SessionTarget> {
        let model = self.model();
        let id = model.selected.as_ref()?;
        let session = model.sessions.iter().find(|s| &s.session_id == id)?;
        Some(SessionTarget {
            host: self.active,
            session: session.session_id.clone(),
            label: session.label.clone(),
        })
    }

    /// Close the session on screen through the same checks as its sidebar menu.
    pub fn close_session_on_screen(&mut self, tx: &mut Tx) {
        if !self.model().connected {
            return;
        }
        if let Some(target) = self.session_on_screen() {
            self.perform(Intent::Session(target, SessionAction::Close), tx);
        }
    }

    /// Read every connected host's session list again, and the layout of the session each
    /// shows. Sessions follow the server's events without this; it is for when they seem not
    /// to have. Nothing is attached, created or closed.
    pub fn refresh_sessions(&mut self) {
        let connected: Vec<usize> = (0..self.hosts.len())
            .filter(|index| self.hosts[*index].model.connected)
            .collect();
        for index in &connected {
            self.send(*index, HostCommand::RefreshSessions);
        }
        match connected.as_slice() {
            [] => self.inform("No host is connected, so there are no sessions to read."),
            [index] => self.inform(format!(
                "Reading sessions again from {}",
                self.settings.hosts[*index].label
            )),
            hosts => self.inform(format!("Reading sessions again from {} hosts", hosts.len())),
        }
    }

    /// Another host's sessions are listed in the sidebar and could be folded away.
    fn other_hosts_expanded(&self) -> bool {
        self.settings.hosts.iter().enumerate().any(|(index, host)| {
            index != self.active && !host.collapsed && self.host_visible_in_sidebar(index)
        })
    }

    /// Fold every host in the sidebar but the one on screen. Each opens again from its
    /// header, or when one of its sessions is shown.
    pub fn collapse_other_hosts(&mut self) {
        if !self.other_hosts_expanded() {
            return;
        }
        let active = self.active;
        for (index, host) in self.settings.hosts.iter_mut().enumerate() {
            host.collapsed |= index != active;
        }
        self.save();
    }

    fn session_commands(&self) -> Vec<Command> {
        use Group::Session as G;
        let model = self.model();
        let host = &self.settings.hosts[self.active].label;
        let elsewhere = self.session_stop_count() > 1;
        let mut rows = vec![
            Command::action(
                "session.switch",
                G,
                if self.by_state() {
                    "Find a terminal…"
                } else {
                    "Switch session…"
                },
                "session.switch",
            )
            .keywords("change find go to"),
            Command::action(
                super::activity_list::ACTION,
                G,
                "Show activity…",
                super::activity_list::ACTION,
            )
            .keywords("working needs you error done"),
            Command::new(
                "client.activity.priority",
                G,
                "Show activity by priority…",
                Intent::ClientAction(super::activity_list::ACTION, json!({"view":"priority"})),
            ),
            Command::new(
                "client.activity.session",
                G,
                "Show activity by session…",
                Intent::ClientAction(super::activity_list::ACTION, json!({"view":"session"})),
            ),
            Command::action(
                super::ports::ACTION,
                G,
                "Show listening ports…",
                super::ports::ACTION,
            )
            .keywords("port server localhost forward tcp dev"),
            Command::action(
                super::program_resume::ACTION,
                G,
                "Show program resume…",
                super::program_resume::ACTION,
            )
            .keywords("resume restart restore osc 7577 trust agent claude codex")
            .blocked_with(self.program_resume_blocked()),
            Command::action(
                "session.new",
                G,
                format!("New session on {host}"),
                "session.new",
            )
            .enabled(model.connected)
            .keywords("create"),
            Command::new(
                "session.rename",
                G,
                "Rename session…",
                Intent::RenameSession,
            )
            .enabled(model.connected && model.view().is_some()),
            Command::action("session.next", G, "Next session", NEXT_SESSION).enabled(elsewhere),
            Command::action("session.previous", G, "Previous session", PREVIOUS_SESSION)
                .enabled(elsewhere),
            Command::action("history.back", G, "Back in history", actions::HISTORY_BACK)
                .detail("Mouse Back")
                .keywords("navigate"),
            Command::action(
                "history.forward",
                G,
                "Forward in history",
                actions::HISTORY_FORWARD,
            )
            .detail("Mouse Forward")
            .keywords("navigate"),
            Command::action(
                "focus_history.reverse",
                G,
                "Previous focus",
                actions::FOCUS_HISTORY_REVERSE,
            )
            .blocked_by(self.focus_history_blocked())
            .keywords("focus history recent last pane tab session back toggle"),
            {
                let blocked = self.focus_history_blocked();
                let row = Command::new(
                    "focus_history.session",
                    G,
                    "Previous focused session",
                    Intent::ClientAction(
                        actions::FOCUS_HISTORY_REVERSE,
                        json!({"scope": "session"}),
                    ),
                )
                .keywords("focus history recent last back");
                if blocked.is_some() {
                    row.blocked_by(blocked)
                } else {
                    row.enabled(model.sessions.len() > 1)
                }
            },
            Command::action("session.refresh", G, "Refresh sessions", REFRESH_SESSIONS)
                .enabled(self.hosts.iter().any(|h| h.model.connected))
                .keywords("reload read list"),
            Command::action("session.close", G, "Close session…", CLOSE_SESSION)
                .enabled(model.connected && self.session_on_screen().is_some())
                .keywords("kill end")
                .destructive(),
        ];
        if self.by_state() {
            rows.insert(
                1,
                Command::new("session.switcher", G, "Switch session…", Intent::Switcher)
                    .keywords("change find go to"),
            );
        }
        rows
    }

    fn tab_commands_group(&self) -> Vec<Command> {
        use Group::Tab as G;
        let model = self.model();
        let in_session = model.connected && model.view().is_some();
        let several = in_session && model.view().is_some_and(|v| v.windows.len() > 1);
        let id = model.window().and_then(|w| w.window_id.clone());
        let mut rows = vec![
            Command::action("tab.new", G, "New tab", "client.tab.new")
                .enabled(in_session)
                .keywords("create"),
        ];
        if let Some(id) = &id {
            rows.push(Command::new(
                "tab.rename",
                G,
                "Rename tab…",
                Intent::RenameWindow(id.clone()),
            ));
            if self.multi_server_enabled() {
                rows.push(Command::action(
                    "tab.pin",
                    G,
                    "Pin or unpin tab",
                    super::pinned_tabs::PIN,
                ));
            }
        }
        rows.extend(self.shown_pins().iter().enumerate().map(|(i, pin)| {
            let n = i + 1;
            let (label, state, _) = self.pin_presentation(pin);
            Command::new(
                format!("pinned.goto.{n}"),
                G,
                format!("Go to pinned tab {n}: {label}"),
                Intent::GoPinned(n, pin.clone()),
            )
            .detail(state.unwrap_or_default())
        }));
        rows.extend([
            Command::action("tab.next", G, "Next tab", "client.tab.next").enabled(several),
            Command::action("tab.previous", G, "Previous tab", "client.tab.previous")
                .enabled(several),
            Command::action(
                "tab.next_global",
                G,
                "Next tab across hosts",
                actions::NEXT_GLOBAL,
            ),
            Command::action(
                "tab.previous_global",
                G,
                "Previous tab across hosts",
                actions::PREVIOUS_GLOBAL,
            ),
            {
                let blocked = self.focus_history_blocked();
                let row = Command::new(
                    "focus_history.tab",
                    G,
                    "Previous focused tab",
                    Intent::ClientAction(actions::FOCUS_HISTORY_REVERSE, json!({"scope": "tab"})),
                )
                .keywords("focus history recent last back window");
                if blocked.is_some() {
                    row.blocked_by(blocked)
                } else {
                    row.enabled(in_session && several)
                }
            },
            Command::action(
                "tab.move_to_previous_session",
                G,
                "Move tab to previous session",
                actions::MOVE_TAB_PREVIOUS,
            )
            .blocked_by(self.tab_transfer(-1).err()),
            Command::action(
                "tab.move_to_next_session",
                G,
                "Move tab to next session",
                actions::MOVE_TAB_NEXT,
            )
            .blocked_by(self.tab_transfer(1).err()),
        ]);
        if let Some(entries) = self.tab_commands() {
            rows.extend(
                [
                    "tab.mute",
                    "tab.move_left",
                    "tab.move_right",
                    "tab.close_others",
                ]
                .into_iter()
                .zip(entries)
                .map(|(id, entry)| {
                    let ends = entry.danger;
                    let row = Command::row(id, G, entry);
                    if ends { row.destructive() } else { row }
                }),
            );
        }
        if let Some(id) = id {
            rows.push(
                Command::new("tab.close", G, "Close tab…", Intent::CloseWindow(id)).destructive(),
            );
        }
        rows
    }

    /// The pane the list was opened for, else the focused one; none without a pane.
    fn pane_commands(&self) -> Vec<Command> {
        use Group::Pane as G;
        let Some(target) = self
            .panel
            .as_ref()
            .and_then(|p| p.target.clone())
            .or_else(|| self.focused_block().and_then(|b| self.target(&b)))
        else {
            return Vec::new();
        };
        let model = self.model();
        let zoomed = model
            .window()
            .is_some_and(|w| rex_rune::layout::is_zoomed(w, &target.block));
        // A row of the pane menu: it acts on `target`, and is available as it is there.
        let pane = |id, label: &'static str, action| {
            Command::new(id, G, label, Intent::Pane(target.clone(), action))
                .enabled(self.pane_verb_available(&target, action))
        };
        // A plugin block drawn as a terminal has no shell behind it.
        let shell_only =
            (!self.is_terminal_pane(&target)).then_some("Works only in a terminal pane");
        // The pane menu's groups in its order, with search and focus, which act on the
        // focused pane, beside the clipboard and the layout.
        let mut rows = vec![
            pane("pane.copy", "Copy selection", PaneAction::Copy).keywords("clipboard"),
            pane("pane.paste", "Paste", PaneAction::Paste).keywords("clipboard"),
            pane("pane.select_all", "Select all", PaneAction::SelectAll)
                .keywords("screen scrollback text"),
            Command::action("pane.copy_mode", G, "Copy mode", super::copy_mode::ACTION)
                .enabled(self.can_enter_copy_mode())
                .keywords("vim scrollback select yank visual")
                .section(1),
            Command::action("pane.search", G, "Search terminal…", actions::SEARCH)
                .keywords("find")
                .section(1),
            Command::action("pane.find_next", G, "Find next", find::NEXT)
                .enabled(self.can_find())
                .keywords("search match older")
                .section(1),
            Command::action("pane.find_previous", G, "Find previous", find::PREVIOUS)
                .enabled(self.can_find())
                .keywords("search match newer")
                .section(1),
        ];
        rows.extend(SplitWay::ALL.into_iter().map(|way| {
            pane(split_id(way), way.label(), PaneAction::Split(way))
                .keywords("new")
                .section(2)
        }));
        rows.push(
            pane(
                "pane.zoom",
                if zoomed { "Restore pane" } else { "Zoom pane" },
                PaneAction::Zoom,
            )
            .keywords("maximize unzoom")
            .section(2),
        );
        // Floating layers: each row changes one thing on the pane's or tab's layer, and its hint
        // column says why when it can't. A minimized layer is listed by name here, so it can be
        // restored without its hidden pane's menu. Every verb is unbound by default; the pane
        // menu offers the same ones for the pane it names.
        let focused_layer = self.focused_layer();
        let layer_row = |id: &'static str, label: &'static str, action: LayerAction| {
            let blocked = self.layer_blocked(focused_layer.as_ref(), action);
            Command::action(id, G, label, action.name())
                .detail(blocked.map(layers::Blocked::hint).unwrap_or_default())
                .enabled(blocked.is_none())
                .section(2)
        };
        rows.extend([
            layer_row("pane.float", "Float pane", LayerAction::Float)
                .keywords("detach window front"),
            layer_row(
                "pane.new_floating",
                "New floating pane",
                LayerAction::NewFloating,
            )
            .keywords("create new"),
            layer_row(
                "pane.minimize_layer",
                "Minimize floating layer",
                LayerAction::Minimize,
            )
            .keywords("hide"),
            layer_row(
                "pane.restore_layer",
                "Restore and focus floating layer",
                LayerAction::Focus,
            )
            .keywords("show raise"),
            layer_row(
                "pane.raise_layer",
                "Bring floating layer to front",
                LayerAction::Raise,
            )
            .keywords("stack order"),
            layer_row(
                "pane.return_to_tiles",
                "Return pane to tiles",
                LayerAction::ReturnToTiles,
            )
            .keywords("dock tile tiled anchor"),
        ]);
        for target in self.floating_layer_targets() {
            let blocked = self.layer_blocked(Some(&target), LayerAction::Focus);
            let label = if target.minimized {
                format!("Restore {}", target.name)
            } else {
                format!("Show {}", target.name)
            };
            let detail = match blocked {
                Some(blocked) => blocked.hint(),
                None if target.minimized => "Minimized, still running".into(),
                None if target.panes.len() > 1 => format!("{} panes", target.panes.len()),
                None => String::new(),
            };
            rows.push(
                Command::row(
                    format!("pane.layer.{}", target.layer),
                    G,
                    Entry::new(label, "", "", Intent::Layer(target, LayerAction::Focus)),
                )
                .detail(detail)
                .enabled(blocked.is_none())
                .section(2),
            );
        }
        let mut focus_rows = self.focus_commands().into_iter();
        for id in ["pane.focus.next", "pane.focus.previous"] {
            if let Some(entry) = focus_rows.next() {
                rows.push(Command::row(id, G, entry).section(3));
            }
        }
        let several_panes = model
            .window()
            .is_some_and(|w| w.layers.iter().flat_map(|l| &l.blocks).count() > 1);
        let focus_blocked = self.focus_history_blocked();
        let pane_history = Command::new(
            "focus_history.pane",
            G,
            "Previous focused pane in tab",
            Intent::ClientAction(actions::FOCUS_HISTORY_REVERSE, json!({"scope": "pane"})),
        )
        .keywords("focus history recent last back")
        .section(3);
        rows.push(if focus_blocked.is_some() {
            pane_history.blocked_by(focus_blocked)
        } else {
            pane_history.enabled(several_panes)
        });
        rows.extend(
            [
                "pane.focus.left",
                "pane.focus.right",
                "pane.focus.up",
                "pane.focus.down",
            ]
            .into_iter()
            .zip(focus_rows)
            .map(|(id, entry)| Command::row(id, G, entry).section(3)),
        );
        for action in ["pane.move", "pane.resize"] {
            for side in rex_rune::layout::Side::ALL {
                rows.push(
                    Command::new(
                        format!("{action}.{}", side.arg()),
                        G,
                        format!("{} {}", actions::find(action).unwrap().title(), side.arg()),
                        Intent::ClientAction(action, serde_json::json!({"direction":side.arg()})),
                    )
                    .section(3),
                );
            }
        }
        rows.extend([
            Command::action("pane.balance", G, "Balance splits", "pane.balance").section(3),
            Command::action(
                "pane.move_to_tab",
                G,
                "Move pane to tab…",
                "pane.move_to_tab",
            )
            .section(3),
            Command::action(
                "pane.prompt_previous",
                G,
                "Previous prompt",
                "client.prompt.previous",
            )
            .enabled(self.active_terminal().is_some())
            .section(3),
            Command::action("pane.prompt_next", G, "Next prompt", "client.prompt.next")
                .enabled(self.active_terminal().is_some())
                .section(3),
            Command::action("pane.page_up", G, "Scroll page up", "client.scroll.page_up")
                .section(3),
            Command::action(
                "pane.page_down",
                G,
                "Scroll page down",
                "client.scroll.page_down",
            )
            .section(3),
            pane("pane.rename", "Rename pane…", PaneAction::Rename).section(4),
            pane("pane.copy_id", "Copy pane ID", PaneAction::CopyId)
                .keywords("block clipboard")
                .section(4),
            pane("pane.download", "Download file…", PaneAction::Download)
                .keywords("save fetch get file transfer")
                .blocked_by(shell_only)
                .section(4),
            pane("pane.insert_path", "Insert path…", PaneAction::InsertPath)
                .keywords("file folder directory paste")
                .blocked_by(shell_only)
                .section(4),
            pane(
                "pane.go_to_directory",
                "Go to directory…",
                PaneAction::GoToDirectory,
            )
            .keywords("cd change folder")
            .blocked_by(shell_only)
            .section(4),
            pane("pane.clear", "Clear terminal", PaneAction::Clear)
                .keywords("screen scrollback")
                .section(5),
            pane("pane.reset", "Reset terminal", PaneAction::Reset)
                .keywords("screen scrollback")
                .section(5),
            pane(
                "pane.reconnect",
                "Reconnect terminal",
                PaneAction::Reconnect,
            )
            .section(5),
            Command::action(
                "pane.close_focused",
                G,
                "Close pane or tab…",
                "client.close",
            )
            .keywords("focused")
            .destructive(),
            Command::action(
                "pane.close_others",
                G,
                "Close other panes…",
                "pane.close_others",
            )
            .destructive(),
            pane("pane.close", "Close pane…", PaneAction::Close).destructive(),
            {
                let blocked = self.layer_blocked(focused_layer.as_ref(), LayerAction::Close);
                Command::action(
                    "pane.close_layer",
                    G,
                    "Close floating layer…",
                    "pane.close_layer",
                )
                .keywords("remove end")
                .detail(blocked.map(layers::Blocked::hint).unwrap_or_default())
                .enabled(blocked.is_none())
                .destructive()
            },
        ]);
        rows
    }

    fn host_commands(&self) -> Vec<Command> {
        use Group::Host as G;
        let host = self.active;
        let saved = &self.settings.hosts[host];
        let blocked = self.shared_write_blocked(host);
        let name = &saved.label;
        let mut edit = Command::new(
            "host.edit",
            G,
            format!("Edit host {name}…"),
            Intent::EditHost(host),
        )
        .enabled(blocked.is_none())
        .keywords("endpoint name");
        if let Some(reason) = &blocked {
            edit = edit.detail(reason.clone());
        }
        let mut rows = vec![
            Command::action("host.switch", G, "Switch host…", "client.host.switch"),
            Command::new("host.add", G, "Add host…", Intent::AddHost)
                .keywords("remote connect server"),
            edit,
            Command::new(
                "host.shell",
                G,
                format!("Default shell for {name}…"),
                Intent::HostShell(host),
            )
            .detail(self.shell(host).unwrap_or_default()),
            Command::new(
                "host.remote_control",
                G,
                format!(
                    "Turn {} remote control for {name}",
                    if saved.remote_control { "off" } else { "on" }
                ),
                Intent::RemoteControl(host),
            ),
            Command::action(
                "host.pair_device",
                G,
                "Pair device…",
                super::pair_device::ACTION,
            )
            .enabled(self.pair_address().is_some())
            .keywords("tailscale qr phone"),
            Command::action(
                "host.pairing.open",
                G,
                "Pair new device…",
                super::server_pairing::ACTION,
            )
            .enabled(
                super::server_pairing::available(&self.hosts[host].model, &saved.endpoint).is_ok(),
            )
            .keywords("pair qr phone device"),
            Command::new("host.reconnect", G, "Reconnect host", Intent::Retry)
                .keywords("retry connection"),
            Command::action(actions::UNDO_CLOSE, G, "Undo close", actions::UNDO_CLOSE)
                .blocked_by(self.undo_close_blocked())
                .keywords("reopen restore pane tab window session"),
        ];
        if self.can_start_ssh(host) {
            rows.push(
                Command::new(
                    "host.start_server",
                    G,
                    "Start personal server…",
                    Intent::StartSsh(host),
                )
                .detail(name.clone()),
            );
        }
        if self.can_check_key(host).is_some() {
            rows.push(
                Command::new(
                    "host.check_key",
                    G,
                    "Check host key…",
                    Intent::HostKey(host),
                )
                .detail(name.clone()),
            );
        }
        if self.can_install_ssh(host) {
            rows.push(
                Command::new(
                    "host.install_rex",
                    G,
                    "Install Rex on this host…",
                    Intent::InstallSsh(host),
                )
                .detail(name.clone()),
            );
        }
        for waiting in self.waiting_prompts() {
            let label = self
                .host_index(waiting.host)
                .map(|i| self.settings.hosts[i].label.clone())
                .unwrap_or_else(|| "host".into());
            rows.push(
                Command::new(
                    format!("host.answer_prompt.{}", waiting.host.0),
                    G,
                    format!("Answer question from {label}…"),
                    Intent::OpenPrompt(waiting.key()),
                )
                .keywords("prompt question script rex.ui")
                .detail(waiting.prompt.title.clone()),
            );
        }
        rows.extend([
            Command::new(
                "host.filter",
                G,
                "Filter sidebar hosts…",
                Intent::OpenHostFilter,
            )
            .enabled(self.hosts.len() > 1)
            .keywords("online hosts hide show sidebar"),
            Command::action(
                "host.collapse_others",
                G,
                "Collapse other hosts",
                COLLAPSE_OTHER_HOSTS,
            )
            // It folds the sidebar's list, so there is nothing to see with the sidebar closed.
            .enabled(self.sidebar.is_open() && self.other_hosts_expanded())
            .keywords("sessions sidebar fold"),
            Command::action(
                "host.stop_server",
                G,
                "Stop server…",
                super::server_page::STOP,
            )
            .enabled(self.can_stop_server())
            .destructive(),
            {
                let mut remove = Command::new(
                    "host.remove",
                    G,
                    format!("Remove host {name}…"),
                    Intent::RemoveHost(host),
                )
                .enabled(self.settings.hosts.len() > 1 && blocked.is_none())
                .keywords("forget delete")
                .destructive();
                if let Some(reason) = &blocked {
                    remove = remove.detail(reason.clone());
                }
                remove
            },
        ]);
        rows
    }

    fn view_commands(&self) -> Vec<Command> {
        use Group::View as G;
        let position = self.settings.tab_position();
        let compact = self.settings.pane_density == PaneDensity::Compact;
        let zoom = (self.settings.ui_scale * 100.).round() as i32;
        let mut rows = vec![
            Command::action(
                "view.sidebar",
                G,
                if self.sidebar.is_open() {
                    "Hide sidebar"
                } else {
                    "Show sidebar"
                },
                "client.sidebar.toggle",
            )
            .keywords("toggle sessions"),
            Command::new(
                "view.tab_position",
                G,
                if position != TabPosition::Top {
                    "Show tabs in toolbar"
                } else {
                    "Show tabs in sidebar"
                },
                Intent::Command(Run::TabPosition(if position == TabPosition::Top {
                    TabPosition::Sidebar
                } else {
                    TabPosition::Top
                })),
            )
            .keywords("position vertical top"),
            Command::new(
                "view.tabs_by_state",
                G,
                if position == TabPosition::ByState {
                    "List tabs by session"
                } else {
                    "List tabs by state"
                },
                Intent::Command(Run::TabPosition(if position == TabPosition::ByState {
                    TabPosition::Sidebar
                } else {
                    TabPosition::ByState
                })),
            )
            .keywords("position sidebar terminals sort needs you running done idle"),
            Command::new(
                "view.pane_density",
                G,
                if compact {
                    "Use comfortable panes"
                } else {
                    "Use compact panes"
                },
                Intent::Command(Run::PaneDensity(if compact {
                    PaneDensity::Comfortable
                } else {
                    PaneDensity::Compact
                })),
            )
            .keywords("density style headers"),
            Command::action(
                "view.toolbar",
                G,
                if self.toolbar_reveal.pinned {
                    "Hide toolbar"
                } else {
                    "Reveal toolbar"
                },
                super::toolbar_reveal::TOGGLE,
            )
            .enabled(super::toolbar_reveal::can_reveal(self))
            .keywords("show hidden hover window"),
        ];
        if self.multi_server_enabled() {
            rows.extend([
                Command::action(
                    "view.workspace.split_right",
                    G,
                    "Split workspace right",
                    super::slots::SPLIT_RIGHT,
                )
                .enabled(self.slots.can_split()),
                Command::action(
                    "view.workspace.split_down",
                    G,
                    "Split workspace down",
                    super::slots::SPLIT_DOWN,
                )
                .enabled(self.slots.can_split()),
                Command::action(
                    "view.workspace.swap_slots",
                    G,
                    "Swap workspace slots",
                    super::slots::SWAP_SLOTS,
                )
                .enabled(self.slots.has_siblings()),
                Command::action(
                    "view.workspace.equalize_splits",
                    G,
                    "Equalize workspace splits",
                    super::slots::EQUALIZE_SPLITS,
                )
                .enabled(self.slots.has_siblings())
                .keywords("balance even 50"),
                Command::action(
                    "view.workspace.close_split",
                    G,
                    "Close workspace split",
                    super::slots::CLOSE_SPLIT,
                )
                .enabled(self.slots.in_workspace() && !self.slots.is_empty_canvas()),
            ]);
            use super::slots::workspaces as ws;
            let open = self.slots.in_workspace();
            rows.extend([
                Command::action("view.workspace.new", G, "New workspace", ws::NEW)
                    .enabled(self.settings.workspaces.len() < MAX_WORKSPACES)
                    .keywords("named multi server"),
                Command::action("view.workspace.rename", G, "Rename workspace…", ws::RENAME)
                    .enabled(open),
                Command::action("view.workspace.leave", G, "Leave workspace", ws::LEAVE)
                    .enabled(open)
                    .keywords("exit close single server"),
                Command::action("view.workspace.delete", G, "Delete workspace…", ws::DELETE)
                    .enabled(open),
                Command::new(
                    "view.workspace.choose_slot",
                    G,
                    "Choose session for this slot…",
                    Intent::SlotPicker(self.slots.focused),
                )
                .enabled(open),
            ]);
            rows.extend(self.workspace_goto_rows().into_iter().map(|(n, name, id)| {
                let here = self.slots.workspace_id() == Some(id.as_str());
                Command::new(
                    format!("view.workspace.goto.{n}"),
                    G,
                    format!("Go to workspace {n}: {name}"),
                    Intent::GotoWorkspace(n, id),
                )
                .detail(if here { "Open" } else { "" })
            }));
        }
        rows.extend([
            Command::action(
                "view.full_screen",
                G,
                if self.in_full_screen() {
                    "Exit full screen"
                } else {
                    "Enter full screen"
                },
                super::actions::FULL_SCREEN,
            )
            .keywords("fullscreen maximize window"),
            Command::action(
                "view.pane_headers",
                G,
                if self.header_reveal.pinned {
                    "Hide pane headers"
                } else {
                    "Reveal pane headers"
                },
                pane_header::TOGGLE,
            )
            .enabled(self.header_reveal.pinned || pane_header::can_reveal(self))
            .keywords("show title buttons"),
            Command::action(
                "view.terminal_theme",
                G,
                "Change terminal theme…",
                CHOOSE_THEME,
            )
            .keywords("colors colours appearance"),
            Command::new(
                "view.interface_theme",
                G,
                "Change interface theme…",
                Intent::ChooseChrome,
            )
            .keywords("window colors colours chrome appearance"),
            Command::action(
                "view.zoom.in",
                G,
                "Increase interface zoom",
                "client.zoom.in",
            )
            .enabled(zoom < 150)
            .keywords("enlarge bigger scale size"),
            Command::action(
                "view.zoom.out",
                G,
                "Decrease interface zoom",
                "client.zoom.out",
            )
            .enabled(zoom > 70)
            .keywords("shrink smaller scale size"),
            Command::action(
                "view.zoom.reset",
                G,
                "Reset interface zoom",
                "client.zoom.reset",
            )
            .enabled(zoom != 100)
            .keywords("scale size"),
        ]);
        rows.extend(
            [
                "view.font.increase",
                "view.font.decrease",
                "view.font.reset",
            ]
            .into_iter()
            .zip(self.font_commands())
            .map(|(id, entry)| Command::row(id, G, entry).keywords("text")),
        );
        rows
    }

    fn app_commands(&self) -> Vec<Command> {
        use Group::App as G;
        let mut rows = vec![
            Command::action(
                "app.shortcuts",
                G,
                "Change shortcuts…",
                super::recorder::EDIT,
            )
            .keywords("keys keyboard bindings keymap rebind record"),
            Command::action("app.settings", G, "Settings…", "client.settings")
                .keywords("preferences options"),
            Command::new("app.downloads", G, "Downloads", Intent::Downloads)
                .keywords("files transfers progress saved"),
            Command::new(
                "app.check_updates",
                G,
                "Check for updates",
                Intent::CheckUpdates,
            )
            .keywords("upgrade version release"),
        ];
        if let Some(update) = self.updates.available() {
            rows.push(
                Command::new(
                    "app.update",
                    G,
                    format!(
                        "Update Rex Rune ({})…",
                        rex_rune::format_version(&update.version)
                    ),
                    Intent::Updates,
                )
                .detail(self.updates.channel.id())
                .keywords("upgrade"),
            );
        }
        rows.extend([
            Command::action("app.about", G, "About Rex Rune", about::ABOUT)
                .keywords("version build license credits"),
            Command::row("app.help", G, help::command()).keywords("guide docs documentation"),
            Command::action("app.report_issue", G, "Report an issue", REPORT_ISSUE)
                .keywords("bug feedback problem"),
            Command::action("app.copy_version", G, "Copy version info", COPY_VERSION)
                .keywords("about build clipboard"),
            Command::action("app.copy_debug", G, "Copy debug info", about::COPY_DEBUG)
                .keywords("about diagnostics support clipboard"),
        ]);
        rows.extend(self.config_commands());
        rows.extend([
            Command::action("app.mode_exit", G, "Exit key mode", "client.mode.exit"),
            Command::action(
                "app.mode_exit_all",
                G,
                "Exit all key modes",
                "client.mode.exit_all",
            ),
            Command::new("app.close", G, "Close app", Intent::Command(Run::CloseApp))
                .detail("Programs keep running")
                .keywords("quit exit window"),
        ]);
        rows
    }

    /// Reload config and Copy config file path, each naming whose config it acts on: the
    /// host on screen's, and this computer's while its config is to be layered here (#379).
    fn config_commands(&self) -> Vec<Command> {
        use super::rex_config::Verb;
        use Group::App as G;
        let row = |id: &'static str, label: String, verb, index, home| {
            let row = self.config_row(verb, index, home);
            Command::new(id, G, label, Intent::Command(Run::Config(row.clone()))).owned_by(&row)
        };
        let owner = self.config_owner(self.active);
        let mut rows = vec![
            row(
                "app.config_reload",
                format!("Reload {owner} Rex config"),
                Verb::Reload,
                self.active,
                false,
            )
            .keywords("reload config init.lua lua"),
            row(
                "app.config_path",
                format!("Copy {owner} config file path"),
                Verb::CopyPath,
                self.active,
                false,
            )
            .keywords("copy config path init.lua clipboard"),
        ];
        let Some(home) = self.home_config_index() else {
            return rows;
        };
        let running = self.hosts[home].model.connected;
        let not_running = "This computer's Rex server is not running";
        rows.extend([
            row(
                "app.config_reload_home",
                "Reload this computer's Rex config".into(),
                Verb::Reload,
                home,
                true,
            )
            .blocked_by((!running).then_some(not_running))
            .keywords("reload config init.lua lua local"),
            row(
                "app.config_path_home",
                "Copy this computer's config file path".into(),
                Verb::CopyPath,
                home,
                true,
            )
            .blocked_by(match self.reported_config_path(home) {
                Some(_) => None,
                None if running => Some("Its keymap has not arrived"),
                None => Some(not_running),
            })
            .keywords("copy config path init.lua clipboard local"),
        ]);
        rows
    }

    /// What the host on screen offers to run by name: the actions its Rex configuration
    /// defines and its block types' titled actions (their untitled methods are an API, not
    /// commands). One that needs arguments is left out, as is one `local` already offers by
    /// the same name. A block action needs a pane to act on.
    fn server_commands(&self, local: &[Command]) -> Vec<Command> {
        let Some(keymap) = self.keymap_snapshot() else {
            return Vec::new();
        };
        let in_pane = self.model().selected.is_some() && self.focused_block().is_some();
        keymap
            .reply
            .actions
            .iter()
            .filter_map(|action| {
                let block = match action.kind.as_deref()? {
                    "lua" => false,
                    "block" => true,
                    _ => return None,
                };
                let label = action.title.clone().filter(|t| !t.trim().is_empty())?;
                if needs_arguments(action.args.as_ref())
                    || local
                        .iter()
                        .any(|command| plain(&command.entry.label) == plain(&label))
                {
                    return None;
                }
                let mut command = Command::new(
                    format!("server:{}", action.name),
                    Group::Server,
                    label,
                    Intent::Command(Run::ServerAction(action.name.clone())),
                )
                .enabled(!block || in_pane);
                command.entry.keys = self.server_action_chords(&action.name, false);
                command.entry.detail = keycaps::spell(&command.entry.keys);
                command.keywords = Cow::Owned(
                    [
                        Some(&action.name),
                        action.category.as_ref(),
                        action.keywords.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|words| fuzzy::fold(words))
                    .collect::<Vec<_>>()
                    .join(" "),
                );
                Some(command)
            })
            .collect()
    }

    /// The actions of this computer's Rex config that need no arguments, while it is layered
    /// over the host on screen: run on this computer's server for the session there. One
    /// that a command above already offers by the same title is left out.
    fn home_commands(&self, local: &[Command]) -> Vec<Command> {
        let Some(home) = self.keymap_for(self.active).scope.home else {
            return Vec::new();
        };
        // As the key path: the host connected, and a pane to act on, since Rex does not
        // fill one in for an action run for another server.
        let blocked = if !self.model().connected {
            Some("Host not connected")
        } else if self.home_action_target().is_none() {
            Some("Needs a pane on screen")
        } else {
            None
        };
        home.iter()
            .filter(|action| action.kind.as_deref() == Some("lua"))
            .filter_map(|action| {
                let label = action.title.clone().filter(|t| !t.trim().is_empty())?;
                if needs_arguments(action.args.as_ref())
                    || local
                        .iter()
                        .any(|command| plain(&command.entry.label) == plain(&label))
                {
                    return None;
                }
                let mut command = Command::new(
                    format!("local:{}", action.name),
                    Group::Home,
                    label,
                    Intent::Command(Run::HomeAction(action.name.clone())),
                )
                .blocked_by(blocked);
                command.entry.keys = self.server_action_chords(&action.name, true);
                command.entry.detail = keycaps::spell(&command.entry.keys);
                if let Some(reason) = blocked {
                    command.entry.keys.clear();
                    command.entry.detail = reason.into();
                }
                command.keywords = Cow::Owned(
                    [
                        Some(&action.name),
                        action.category.as_ref(),
                        action.keywords.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|words| fuzzy::fold(words))
                    .chain(["this computer local".to_owned()])
                    .collect::<Vec<_>>()
                    .join(" "),
                );
                Some(command)
            })
            .collect()
    }

    /// Every command for the workspace as it is now, group by group, with each row's
    /// keyboard hint from the effective keymap.
    pub fn commands(&self) -> Vec<Command> {
        let mut commands = self.session_commands();
        commands.extend(self.tab_commands_group());
        commands.extend(self.pane_commands());
        commands.extend(self.host_commands());
        let after_host = commands.len();
        commands.extend(self.view_commands());
        commands.extend(self.app_commands());
        for command in &mut commands {
            self.shortcut_details(std::slice::from_mut(&mut command.entry));
            if let Some(reason) = &command.blocked_reason {
                command.entry.detail = reason.to_string();
                command.entry.keys.clear();
            }
        }
        // This computer's actions are listed over the host's own of the same title.
        let home = self.home_commands(&commands);
        let mut server = self.server_commands(&commands);
        server.retain(|row| {
            !home
                .iter()
                .any(|mine| plain(&mine.entry.label) == plain(&row.entry.label))
        });
        server.extend(home);
        commands.splice(after_host..after_host, server);
        commands
    }

    /// A group's heading, its name and, where it acts on one, what is on screen; then that
    /// subject alone, which the heading draws in its own case.
    fn group_heading(&self, group: Group) -> (String, Option<String>) {
        let model = self.model();
        let subject = match group {
            Group::Session => self.session_on_screen().map(|s| s.label),
            Group::Tab => model
                .window()
                .map(|w| super::activity::tab_name(model, w, self.generated_titles())),
            Group::Pane => self
                .panel
                .as_ref()
                .and_then(|p| p.target.as_ref().map(|t| t.name.clone()))
                .or_else(|| self.focused_block().map(|b| self.pane_name(&b))),
            Group::Host | Group::Server => Some(self.settings.hosts[self.active].label.clone()),
            Group::Home | Group::View | Group::App => None,
        };
        match subject.filter(|s| !s.is_empty()) {
            Some(subject) => (format!("{} · {subject}", group.title()), Some(subject)),
            None => (group.title().to_owned(), None),
        }
    }

    /// The command rows of the list: under their group headings, or the matches of `query`
    /// as one list with the best first.
    pub(super) fn command_entries(&self, query: &str) -> Vec<Entry> {
        let commands = self.commands();
        let query = fuzzy::fold(query);
        if query.is_empty() {
            return commands
                .into_iter()
                .map(|mut command| {
                    (command.entry.group, command.entry.group_name) =
                        self.group_heading(command.group);
                    command.entry.id = Some(command.entry_id());
                    command.entry
                })
                .collect();
        }
        let mut matches: Vec<(Rank, Entry)> = commands
            .into_iter()
            .filter_map(|mut command| {
                let (rank, highlights) = command.rank(&query)?;
                command.entry.group = "Commands".into();
                command.entry.id = Some(command.entry_id());
                command.entry.highlights = highlights;
                Some((rank, command.entry))
            })
            .collect();
        // Stable: equal matches keep the order of the groups.
        matches.sort_by_key(|(rank, _)| *rank);
        matches.into_iter().map(|(_, entry)| entry).collect()
    }
}
