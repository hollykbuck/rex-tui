//! One control connection per host; stable, independently streamed terminals by block ID.
use crate::{
    terminal::{Frame, Renderer, TerminalStream},
    transport::{self, Client},
    wire,
};
use activity::{BlockEvent, DesktopNotice, StatusRecord, TerminalProgress};
use anyhow::{Context, Result};
use rexrs::api::{BlockMethod, Method, session, terminal::SetTheme};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

mod active_tab;
pub mod activity;
mod batch;
pub mod block_ui;
use batch::{declare_themes, query_activity};
use block_ui::{BlockUiExt, terminal_request};
pub mod clipboard;
pub mod directory;
pub mod downloads;
pub mod focus_history;
mod forwards;
pub mod hosts;
mod input;
pub mod pairing;
pub mod ports;
mod prefetch;
mod program_resume;
pub mod quiet_close;
mod report_seq;
pub mod server_info;
pub mod session_close;
mod status_sweep;
pub mod tailscale;
mod title_wake;
pub mod titles;
pub mod tunnels;
mod view_fetch;

pub use active_tab::LocalTab;
pub use focus_history::{
    FOCUS_HISTORY_DISCONNECTED, FOCUS_HISTORY_DISCONNECTED_NOTICE, FOCUS_HISTORY_EMPTY_NOTICE,
    FOCUS_HISTORY_EXPIRED_NOTICE, FOCUS_HISTORY_MIN_API_REVISION, FOCUS_HISTORY_REQUIRES_API,
    FOCUS_HISTORY_SYNC_TIMEOUT_NOTICE, FOCUS_HISTORY_UNSUPPORTED_NOTICE, FocusHistoryResult,
    FocusHistoryScope,
};
pub use view_fetch::ViewFetchOutcome;

/// What an untitled tab is called on this client until its program sets a terminal title.
/// New tabs are created without a label, so the server gives them its own default and other
/// Rex clients derive their titles too (#523). Versions through 0.24 sent this as the tab's
/// label, so a tab that still carries it counts as untitled as well.
pub const DEFAULT_TAB_LABEL: &str = "Shell";

/// A session to create, with one tab holding one terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewSession {
    /// The session's label; with none the server picks a unique one.
    pub label: Option<String>,
    /// The tab's label; with none the server picks it.
    pub tab_label: Option<String>,
    /// The shell the terminal starts, else the server user's login shell.
    pub shell: Option<String>,
    /// A program and its arguments to run instead of an interactive shell; empty for none.
    pub command: Vec<String>,
    /// The terminal's starting directory on the server's machine.
    pub cwd: Option<String>,
    /// Keep the terminal open after `command` exits.
    pub hold: bool,
}

impl NewSession {
    /// The `session.create` parameters, declaring `theme` for the new terminal.
    pub fn params(&self, theme: Option<&SetTheme>) -> Value {
        let layout = crate::layout::terminal_layout(
            self.shell.as_deref(),
            theme,
            &self.command,
            self.cwd.as_deref(),
            self.hold,
        );
        let mut window = json!({"layout": layout});
        if let Some(tab) = &self.tab_label {
            window["window_label"] = json!(tab);
        }
        let mut params = json!({"initial_windows": [window]});
        if let Some(label) = &self.label {
            params["label"] = json!(label);
        }
        params
    }
}

#[derive(Clone, Debug, clap::Parser)]
#[command(
    version,
    about = "Native multi-host workspace for existing Rex servers"
)]
pub struct Options {
    /// Override the active host endpoint. Otherwise use REX_SERVER if set, the last active
    /// saved host, or the default local server socket on first run.
    #[arg(long)]
    pub endpoint: Option<String>,
    /// Initially select a session by ID or exact label.
    #[arg(long)]
    pub session: Option<String>,
    /// Initially focus this terminal block.
    #[arg(long)]
    pub block: Option<String>,
    /// Explicitly create a persistent session.
    #[arg(long, conflicts_with = "session")]
    pub new: Option<String>,
    /// Create a session whose terminal runs COMMAND with ARGS instead of a shell. Must come
    /// last: every argument after it belongs to the command, as given.
    #[arg(
        short = 'e',
        long,
        value_name = "COMMAND",
        num_args = 1..,
        allow_hyphen_values = true,
        value_parser = clap::builder::NonEmptyStringValueParser::new(),
        conflicts_with_all = ["session", "block"]
    )]
    pub exec: Vec<String>,
    /// Create a session whose terminal starts in DIR, a folder on the server's machine (a
    /// relative DIR is taken from this folder; Rex starts in home if it is missing there).
    #[arg(long, value_name = "DIR", value_parser = parse_dir, conflicts_with_all = ["session", "block"])]
    pub dir: Option<String>,
    /// Create a session named TITLE, with TITLE as its first tab's name (with --new, the
    /// tab's name only). Longer than 128 characters, it is cut short.
    #[arg(long, value_name = "TITLE", value_parser = parse_title, conflicts_with_all = ["session", "block"])]
    pub title: Option<String>,
    /// With --exec, keep the terminal open after the command exits.
    #[arg(long, conflicts_with_all = ["session", "block"])]
    pub hold: bool,
    /// The app id the window carries, which desktops match to launchers and window rules
    /// (Linux and BSD; other systems ignore it).
    #[arg(long, value_name = "APP")]
    pub app_id: Option<String>,
    /// Override the saved terminal family for this launch.
    #[arg(long, value_parser = crate::settings::parse_font_family)]
    pub font: Option<String>,
    /// Override saved fallback families, in order; repeat for more than one.
    #[arg(long, value_parser = crate::settings::parse_font_family)]
    pub font_fallback: Vec<String>,
    /// Override the saved terminal size (8–48 pt).
    #[arg(long, value_parser = parse_font_size)]
    pub font_size: Option<f32>,
    /// Override the saved background opacity for this launch (0.0–1.0; Linux).
    #[arg(long, value_parser = parse_background_opacity, allow_negative_numbers = true)]
    pub background_opacity: Option<f32>,
    /// Use a separate workspace preferences file.
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// Startup size, as WxH; else the size the window last had, else 1440x900.
    #[arg(long)]
    pub window_size: Option<String>,
    /// Check signed release metadata for updates and exit (0 = up to date, 10 = update available, 1 = error).
    #[arg(long)]
    pub check_update: bool,
    /// Open a `rex://session` link: a session, or one of its tabs, on a saved host. A Rex
    /// Rune window already open on this display takes it instead of a new one (Linux).
    #[arg(
        value_name = "URL",
        conflicts_with_all = [
            "endpoint", "session", "block", "new", "exec", "dir", "title", "hold", "check_update"
        ]
    )]
    pub link: Option<String>,
    /// The link, read (`Options::try_from_arguments`).
    #[arg(skip)]
    pub session_link: Option<crate::session_link::SessionLink>,
    /// Rune's own flags (`--snap out.png`, `--tree`, `--script steps.json`), after `--`.
    #[arg(last = true, hide = true)]
    pub rune: Vec<String>,
}

impl Options {
    /// The command line of this process. Started through the old `rex-linux` name, it names
    /// itself that way: the 0.7.x updater and older scripts check that `--version` prints
    /// exactly `rex-linux X.Y.Z` before they install or accept the binary.
    pub fn from_command_line() -> Self {
        Self::from_arguments(std::env::args_os(), crate::legacy::invoked_as_legacy())
    }

    fn from_arguments(
        arguments: impl IntoIterator<Item = std::ffi::OsString>,
        legacy_name: bool,
    ) -> Self {
        Self::try_from_arguments(arguments, legacy_name).unwrap_or_else(|error| error.exit())
    }

    /// A command line (program name first) as this process reads it. Everything after the
    /// first `-e` or `--exec` is the command, word for word, so clap never parses it: an
    /// argument such as `--`, `-x` or `--help` there is the command's. Rune's own flags are
    /// only those after a `--` that comes before it.
    pub fn try_from_arguments(
        arguments: impl IntoIterator<Item = impl Into<std::ffi::OsString>>,
        legacy_name: bool,
    ) -> std::result::Result<Self, clap::Error> {
        use clap::{CommandFactory as _, FromArgMatches as _};
        let mut command = Self::command();
        if legacy_name {
            command = command.name(crate::legacy::NAME);
        }
        let mut arguments: Vec<std::ffi::OsString> =
            arguments.into_iter().map(Into::into).collect();
        let exec = split_exec(&mut arguments);
        let matches = command.try_get_matches_from_mut(arguments)?;
        let mut options = Self::from_arg_matches(&matches).map_err(|e| e.with_cmd(&command))?;
        if let Some(exec) = exec {
            options.exec = exec
                .into_iter()
                .map(|argument| {
                    argument.into_string().map_err(|_| {
                        clap::Error::raw(
                            clap::error::ErrorKind::InvalidUtf8,
                            "every argument after '--exec' must be valid UTF-8\n",
                        )
                        .with_cmd(&command)
                    })
                })
                .collect::<std::result::Result<_, _>>()?;
        }
        if let Some(link) = &options.link {
            // Said without the link: a pairing link carries a secret, and none is repeated.
            let parsed = crate::session_link::parse(link).map_err(|refusal| {
                clap::Error::raw(
                    clap::error::ErrorKind::ValueValidation,
                    format!("{refusal}\n"),
                )
                .with_cmd(&command)
            })?;
            options.session_link = Some(parsed);
        }
        Ok(options)
    }

    /// What `--version` prints, under the current name or the old one.
    #[cfg(test)]
    fn version_line(legacy_name: bool) -> String {
        use clap::CommandFactory as _;
        let mut command = Self::command();
        if legacy_name {
            command = command.name(crate::legacy::NAME);
        }
        command.render_version()
    }
}

impl Options {
    /// Whether this launch creates a session: `--new`, `--exec`, `--dir` or `--title`.
    pub fn creates_session(&self) -> bool {
        self.new.is_some() || !self.exec.is_empty() || self.dir.is_some() || self.title.is_some()
    }

    /// Whether this launch creates a session only to run or place one terminal (`--exec`,
    /// `--dir` or `--title` without `--new`): a session the host should not reopen next time.
    pub fn creates_launch_session(&self) -> bool {
        self.new.is_none() && self.creates_session()
    }

    /// The session this launch creates on the active host, whose terminal starts `shell`.
    /// `--new` names the session, else `--title` does; `--title` names its tab, else the tab
    /// is left unlabelled, so the server gives it its default label and every client shows
    /// its program's terminal title.
    pub fn new_session(&self, shell: Option<String>) -> Option<NewSession> {
        if !self.creates_session() {
            return None;
        }
        let title = self.title.clone().filter(|t| !t.trim().is_empty());
        Some(NewSession {
            label: self.new.clone().or_else(|| title.clone()),
            tab_label: title,
            shell,
            command: self.exec.clone(),
            cwd: self.dir.clone(),
            hold: self.hold,
        })
    }

    pub fn startup_size(&self, settings: &crate::settings::Settings) -> (f32, f32) {
        self.window_size
            .as_deref()
            .and_then(|size| size.split_once('x'))
            .and_then(|(w, h)| Some([w.parse::<f32>().ok()?, h.parse::<f32>().ok()?]))
            .filter(|size| size.iter().all(|v| v.is_finite()))
            .or(settings.window_size)
            .filter(|size| size.iter().all(|v| v.is_finite()))
            .map_or((1440., 900.), |[w, h]| (w.max(640.), h.max(480.)))
    }

    pub fn fonts<'a>(&'a self, settings: &'a crate::settings::Settings) -> (&'a str, &'a [String]) {
        (
            self.font.as_deref().unwrap_or(&settings.font_family),
            if self.font_fallback.is_empty() {
                &settings.font_fallbacks
            } else {
                &self.font_fallback
            },
        )
    }
}

/// Whether a command-line argument is the `--exec` flag in any spelling clap accepts: `-e`,
/// `-ePROGRAM`, `-e=PROGRAM`, `--exec` or `--exec=PROGRAM`. Everything after it is the
/// command; [`Options::try_from_arguments`] and the restart after an update both decide with
/// this, so they never disagree about where the command starts.
pub fn is_exec_flag(argument: &std::ffi::OsStr) -> bool {
    let bytes = argument.as_encoded_bytes();
    bytes.starts_with(b"-e") || bytes == b"--exec" || bytes.starts_with(b"--exec=")
}

/// The program an [`is_exec_flag`] argument carries itself (`-eX`, `-e=X`, `--exec=X`), if
/// any. One that is not UTF-8 is returned whole, for clap to refuse.
fn attached_program(flag: &std::ffi::OsStr) -> Option<std::ffi::OsString> {
    let Some(text) = flag.to_str() else {
        return Some(flag.to_owned());
    };
    if text == "-e" || text == "--exec" {
        return None;
    }
    let program = text
        .strip_prefix("--exec=")
        .or_else(|| text.strip_prefix("-e="))
        .or_else(|| text.strip_prefix("-e"))?;
    Some(program.into())
}

/// Takes the command off a command line: everything after its first [`is_exec_flag`]
/// argument that comes before any `--`, starting with the program the flag carries, if any.
/// What is left ends with `--exec=PROGRAM` (or a bare `--exec` when no command follows), so
/// clap still checks the option's conflicts and that a command was given.
fn split_exec(arguments: &mut Vec<std::ffi::OsString>) -> Option<Vec<std::ffi::OsString>> {
    let at = arguments
        .iter()
        .skip(1)
        .take_while(|argument| *argument != "--")
        .position(|argument| is_exec_flag(argument))?
        + 1;
    let mut command = arguments.split_off(at + 1);
    let flag = arguments.pop().expect("the flag");
    if let Some(program) = attached_program(&flag) {
        command.insert(0, program);
    }
    let mut marker = std::ffi::OsString::from("--exec");
    if let Some(program) = command.first() {
        marker.push("=");
        marker.push(program);
    }
    arguments.push(marker);
    Some(command)
}

/// A starting directory, absolute: a relative one is taken from this process's folder. One
/// that starts with `/` is a path on the server's machine already, even where this client's
/// own paths start with a drive, and is sent as given.
fn parse_dir(value: &str) -> std::result::Result<String, String> {
    if value.is_empty() {
        return Err("Enter a directory.".into());
    }
    let path = std::path::Path::new(value);
    if value.starts_with('/') || path.is_absolute() {
        return Ok(value.to_owned());
    }
    let here = std::env::current_dir()
        .map_err(|error| format!("Could not read the current directory: {error}"))?;
    here.join(path)
        .into_os_string()
        .into_string()
        .map_err(|_| "The current directory's path is not valid UTF-8.".into())
}

/// The most a session or tab label may hold, in characters.
pub const MAX_LABEL_CHARS: usize = 128;

/// A title Rex accepts, so it never stops the launch: control characters (which Rex refuses
/// in a label) become spaces, the ends are trimmed and it is cut to [`MAX_LABEL_CHARS`]. A
/// title left blank names nothing.
fn parse_title(value: &str) -> std::result::Result<String, String> {
    let spaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cut: String = spaced.trim().chars().take(MAX_LABEL_CHARS).collect();
    Ok(cut.trim_end().to_owned())
}

fn parse_font_size(value: &str) -> std::result::Result<f32, String> {
    let size: f32 = value
        .parse()
        .map_err(|_| "Enter a font size in points.".to_owned())?;
    if !size.is_finite() {
        return Err("Font size must be finite.".into());
    }
    Ok(size.clamp(8., 48.))
}

fn parse_background_opacity(value: &str) -> std::result::Result<f32, String> {
    let opacity: f32 = value
        .parse()
        .map_err(|_| "Enter a background opacity between 0.0 and 1.0.".to_owned())?;
    if !opacity.is_finite() {
        return Err("Background opacity must be finite.".into());
    }
    Ok(opacity.clamp(0.0, 1.0))
}

pub mod actions;
pub mod keymap;
pub mod perform;
pub mod prompt;
pub mod relay;

/// Minimum chunk payload size required to send an OSC 52 clipboard reply.
/// Prevents tiny advertised `max_message_bytes` values from turning a 1 MiB reply
/// into hundreds of thousands of sequential writes that stall the host worker.
const MIN_CLIPBOARD_REPLY_CHUNK_BYTES: usize = 1024;
/// Maximum number of `com.superlogical.terminal.write` chunks permitted per reply.
const MAX_CLIPBOARD_REPLY_CHUNKS: usize = 256;

/// Authorization and pane-identity proof attached to [`Command::ClipboardReply`].
/// Re-verified on the host worker immediately before EVERY chunk write so a queued
/// or multi-chunk reply aborts cleanly on revocation, blur, reconnect, snapshot
/// restore, pane replacement, or ownership loss.
#[derive(Clone)]
pub struct ClipboardReplyAuth {
    pub control_epoch: u64,
    pub stream_epoch: u64,
    pub restore_generation: u64,
    /// Must match the worker's live pane `Arc<Mutex<Model>>` by pointer identity.
    pub terminal: std::sync::Weak<Mutex<Model>>,
    /// Must match `HostModel::window_focus` (focused + same focus generation).
    pub focus_generation: u64,
    /// Revoked immediately by the UI (`store(false, Release)`) on policy change to Deny,
    /// window blur, pane close, or host/session switch.
    pub authorized: Arc<std::sync::atomic::AtomicBool>,
}

/// Reply payload for an OSC 52 clipboard read query.
/// Do not derive `Debug`: clipboard contents may be sensitive.
#[derive(Clone, PartialEq, Eq)]
pub struct ClipboardPayload(String);

impl ClipboardPayload {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub enum Command {
    /// Local receipt carried beside a reset input, never serialized on the wire.
    EchoReset(Box<(Command, InputReceipt)>),
    Selection(crate::terminal::selection::Input),
    CopyMode(crate::terminal::copy_mode::CopyModeInput),
    Key(Value),
    KeyWithPrefix {
        key: Value,
        prefix: Vec<String>,
    },
    /// Explicit pane.send_key only; normal keys always use client.key.
    SendKey(Value),
    Paste(String),
    /// A `block.event` mouse payload: `action`, `button`, `x`, `y` (cells) and `mods`.
    Mouse(Value),
    /// A `block.event` wheel payload: `x`, `y`, `delta_x` and `delta_y`.
    Wheel(Value),
    Resize(u16, u16, u16, u16),
    Scroll(isize),
    /// Search the terminal's screen and scrollback for this text; empty stops searching.
    Search(String),
    /// Select the next older search match (`true`) or the next newer one.
    SearchStep(bool),
    /// Move this client viewport to the previous (true) or next OSC 133 prompt.
    PromptStep(bool),
    /// Local cursor default; never sent to the server or used to claim ownership.
    CursorStyle(crate::terminal::CursorShape),
    TakeControl,
    Reconnect,
    /// `terminal.reset`: the terminal back to its starting state, screen and scrollback
    /// cleared, the program left running. Sent once, to this block only.
    Reset,
    /// `terminal.clear`: the screen and scrollback cleared, the current line kept.
    Clear,
    /// Reply to a live OSC 52 clipboard read query via `com.superlogical.terminal.write`.
    /// Scoped to `auth`, never claims ownership, never retried, and never logged.
    ClipboardReply {
        auth: ClipboardReplyAuth,
        payload: ClipboardPayload,
    },
}

impl Command {
    fn untracked(&self) -> &Self {
        match self {
            Self::EchoReset(tracked) => &tracked.0,
            other => other,
        }
    }
}

/// Host-wide smoothed round trip. Zero encodes unknown; one encodes a measured zero.
#[derive(Default, Debug)]
pub struct Rtt {
    value: std::sync::atomic::AtomicU32,
    enabled: std::sync::atomic::AtomicBool,
}
impl Rtt {
    /// Local preference shared by this host's control and data workers.
    pub fn enable(&self, enabled: bool) {
        self.enabled
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }
    fn enabled(&self) -> bool {
        self.enabled.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn ms(&self) -> Option<u32> {
        self.value
            .load(std::sync::atomic::Ordering::Relaxed)
            .checked_sub(1)
    }
    fn record(&self, elapsed: Duration) {
        let sample = elapsed.as_millis().min(5000) as u32;
        let value = self
            .ms()
            .map_or(sample, |ms| (3 * ms.min(5000) + sample) / 4);
        self.value
            .store(value + 1, std::sync::atomic::Ordering::Relaxed);
    }
    fn clear(&self) {
        self.value.store(0, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Only opt-in panes allocate a counter shared by the control and data workers.
#[derive(Default)]
pub struct InputAcks {
    issued: AtomicU64,
    slot: OnceLock<Arc<AtomicU64>>,
}
pub struct InputReceipt {
    seq: u64,
    slot: Arc<AtomicU64>,
}
impl InputReceipt {
    fn complete(self) {
        self.slot.fetch_max(self.seq, Ordering::Release);
    }
}
impl InputAcks {
    fn slot(&self) -> Arc<AtomicU64> {
        self.slot.get_or_init(Default::default).clone()
    }
    fn disconnect(&self) {
        if let Some(slot) = self.slot.get() {
            slot.store(0, Ordering::Release);
        }
    }
    /// Only server-bound resets need a reply. View operations keep their ordinary frame barrier.
    pub fn track_reset(&self, command: Command) -> (Command, Option<u64>) {
        if !matches!(
            command,
            Command::Key(_)
                | Command::KeyWithPrefix { .. }
                | Command::SendKey(_)
                | Command::Paste(_)
                | Command::Mouse(_)
                | Command::Resize(..)
                | Command::Reset
                | Command::Clear
        ) {
            return (command, None);
        }
        let seq = self.issued.fetch_add(1, Ordering::Relaxed) + 1;
        (
            Command::EchoReset(Box::new((
                command,
                InputReceipt {
                    seq,
                    slot: self.slot(),
                },
            ))),
            Some(seq),
        )
    }
}

#[derive(Default)]
pub struct Model {
    pub input_acks: InputAcks,
    pub rtt: Arc<Rtt>,
    pub stream_epoch: u64,
    pub frame: Option<Arc<Frame>>,
    pub status: String,
    pub session: String,
    pub block: String,
    pub connected: bool,
    pub control_connected: bool,
    pub owner: bool,
    pub revision: u64,
    pub restore_generation: u64,
    pub input_events: u64,
    /// Words for the user from the pane's worker (a failed search), taken once shown.
    pub notice: Option<String>,
    /// Latest completed copy-mode yank (`Yank` / `YankLine`), taken once by the UI so a
    /// fast `Yank` followed by `End` never races with selection clearing.
    pub copy_yank: Option<crate::terminal::copy_mode::CopyYank>,
    /// Highest copy-mode epoch ended automatically by the pane worker (screen switch,
    /// lost tracked reference, or fresh snapshot/reconnect); monotonic so the UI
    /// reconciles once.
    pub copy_ended_epoch: u64,
    /// Latest live post-snapshot OSC 52 clipboard read query, taken once by the UI.
    pub clipboard_read: Option<crate::terminal::osc52::Osc52Query>,
    /// The host connection epoch this pane's control connection belongs to.
    pub control_epoch: u64,
    /// The server closed this terminal's stream permanently (WebSocket close code 4000).
    pub closed_on_server: bool,
    /// Made by Rex's own terminal creator, set once when the pane starts. False for a plugin
    /// block that presents a terminal: it never gets clipboard reads, uploads or local echo.
    pub terminal_creator: bool,
    /// The view says the block can't take calls or input right now. An open stream is kept
    /// and nothing is sent until the view says it is back.
    pub unavailable: bool,
    /// Told when `unavailable` clears, so a pane without a stream connects at once.
    pub available_again: Arc<tokio::sync::Notify>,
}

#[derive(Clone)]
pub struct TerminalSender {
    host: flume::Sender<HostCommand>,
    session: String,
    block: String,
}
impl TerminalSender {
    /// Commands for one block, sent through its host's worker.
    pub fn new(host: flume::Sender<HostCommand>, session: String, block: String) -> Self {
        Self {
            host,
            session,
            block,
        }
    }
    pub fn focus(&self) -> Result<()> {
        self.host
            .send(HostCommand::Request {
                method: "session.focus_block".into(),
                payload: json!({"session_id":self.session,"block_id":self.block}),
            })
            .map_err(|_| anyhow::anyhow!("host worker stopped"))
    }
    pub fn try_send(&self, command: Command) -> Result<()> {
        self.host
            .send(HostCommand::Terminal {
                session: self.session.clone(),
                block: self.block.clone(),
                command,
            })
            .map_err(|_| anyhow::anyhow!("host worker stopped"))
    }
}

#[derive(Clone)]
pub struct Connection {
    pub model: Arc<Mutex<Model>>,
    pub commands: TerminalSender,
    pub wake: flume::Receiver<()>,
}

#[derive(Clone, Default)]
pub struct ProtocolStats {
    /// The API revision negotiated on the current connection, or `None` while disconnected.
    pub api_revision: Option<u32>,
    pub bootstrap_requests: u64,
    pub attach_requests: u64,
    pub bundled_tickets_used: u64,
    pub data_connect_requests: u64,
}

impl ProtocolStats {
    /// Whether the current connection negotiated at least `min`.
    pub fn api_revision_at_least(&self, min: u32) -> bool {
        self.api_revision.is_some_and(|rev| rev >= min)
    }
}

/// A config action is not sent when the server cannot be shown the tab on screen.
/// Why an action of this computer's config was not sent for a session on this host.
pub const HOME_ACTION_STALE: &str = "This computer's action was not sent: the connection to this host changed. Nothing was retried.";
pub const HOME_ACTION_BUSY: &str =
    "This computer's action was not sent: another one is still running for this host.";
pub const HOME_ACTION_LOST: &str = "This computer's Rex server is no longer connected, so its action did not finish here. Nothing was retried.";
pub const HOME_ACTION_RECONNECTED: &str =
    "This computer's action was not sent: its Rex server reconnected. Nothing was retried.";
pub const HOME_ACTION_EXPIRED: &str = "This computer's action did not finish within 35 seconds, so typing here goes on. It was not retried.";
pub const ACTION_NOT_ALIGNED: &str =
    "Action not sent: Rex could not make the tab on screen active. Try it again.";

/// What the person is told when the server took a stop request.
const STOP_ACCEPTED: &str = "Server stop accepted. Rex Rune will not start it again.";

/// How a person's Reload config ([`HostCommand::ReloadConfig`]) ended. The worker does not
/// know whose server it is; the UI names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigReload {
    /// The server answered. Rex answers a config with mistakes this way too, with what it
    /// found: an error is a part it skipped, and a file that did not load at all leaves the
    /// last config that loaded in use. Each problem is "source: message", as shown to a
    /// person, at most [`MAX_RELOAD_PROBLEMS`] of each kind.
    Reloaded {
        errors: Vec<String>,
        warnings: Vec<String>,
        /// How many problems there were in all, kept or not.
        count: usize,
    },
    /// The server answered with an error, as shown to a person.
    Refused(String),
    /// Not sent: the connection it was asked on had ended.
    NotSent,
    /// Sent, but the connection dropped before the reply, so it may have run.
    Lost,
}

/// How many of a reload's problems of one kind are kept for the notice.
pub const MAX_RELOAD_PROBLEMS: usize = 4;

impl ConfigReload {
    /// What a `server.config_reload` reply says. A reply without `diagnostics` (or one this
    /// client cannot read) has none: the call itself succeeded.
    pub fn reloaded(reply: &Value) -> Self {
        let found: Vec<rexrs::api::server::Diagnostic> = reply
            .get("diagnostics")
            .and_then(|d| serde_json::from_value(d.clone()).ok())
            .unwrap_or_default();
        let (mut errors, mut warnings) = (Vec::new(), Vec::new());
        for problem in &found {
            let words = crate::download::display_text(&match &problem.source {
                Some(source) => format!("{source}: {}", problem.message),
                None => problem.message.clone(),
            });
            // Rex says to show a severity this client does not know as a warning.
            let kind = if problem.severity == "error" {
                &mut errors
            } else {
                &mut warnings
            };
            if kind.len() < MAX_RELOAD_PROBLEMS {
                kind.push(words);
            }
        }
        Self::Reloaded {
            errors,
            warnings,
            count: found.len(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VisibleWindow {
    pub session: String,
    /// None follows the session's active window.
    pub window: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Visible {
    Hidden,
    Selected,
    /// Exact windows in workspace slots, foreground first for this host.
    Windows(Vec<VisibleWindow>),
}

/// Lock-free window focus state shared between the UI thread and host workers.
/// Packs `(generation << 1) | u64::from(focused)` so a queued clipboard reply observes a
/// window blur immediately.
#[derive(Debug)]
pub struct WindowFocus(AtomicU64);

impl Default for WindowFocus {
    fn default() -> Self {
        Self(AtomicU64::new(1))
    }
}

impl WindowFocus {
    pub fn set(&self, focused: bool, generation: u64) {
        let packed = (generation << 1) | u64::from(focused);
        self.0.store(packed, Ordering::Release);
    }

    pub fn matches(&self, generation: u64) -> bool {
        let packed = self.0.load(Ordering::Acquire);
        (packed & 1) == 1 && (packed >> 1) == generation
    }
}

#[derive(Clone, Default)]
pub struct HostModel {
    /// Live window focus state, checked before every clipboard reply chunk.
    pub window_focus: Arc<WindowFocus>,
    pub rtt: Arc<Rtt>,
    /// Setup problems from the last read-only SSH lookup.
    pub ssh_problem: Option<crate::ssh::Problem>,
    pub visible: bool,
    pub visible_windows: Vec<VisibleWindow>,
    /// The selection from before workspace slots took over this host, which mirror the
    /// foreground slot into `selected`. Some while `visible_windows` is in use.
    pub pre_split_selected: Option<Option<String>>,
    pub foreground_window: Option<String>,
    pub connected: bool,
    pub status: String,
    /// The worker is not connected and stays that way until asked (`AutoRetry`). `status`
    /// keeps the last failure, and is empty when nothing was tried yet.
    pub retries_paused: bool,
    pub notice: Option<String>,
    pub client_id: String,
    pub keymap: Option<Arc<keymap::Snapshot>>,
    pub keymap_error: Option<String>,
    pub keymap_revision: u64,
    /// The server said its config changed, or may have, and the new keymap is not in yet.
    /// `keymap` is still the old one and still runs this host's own keys until then; it
    /// is only no longer layered with another host's (#379).
    pub keymap_refreshing: bool,
    /// On this computer's own server only: its config resolved above another host's, by the
    /// front end's name for that host. Cleared with the connection; see [`keymap::Merged`].
    pub merged: HashMap<u64, Arc<keymap::Merged>>,
    /// Why a host's merge failed on this connection, so that host keeps its own keymap.
    pub merged_errors: HashMap<u64, (keymap::MergeKey, String)>,
    /// Taken once before cloning the worker model into the UI.
    pub client_actions: Vec<actions::Queued>,
    pub performs: Vec<perform::Pending>,
    /// Epoch-scoped prompt transitions, oldest first; drain once in the consumer.
    pub prompt_events: VecDeque<prompt::PromptEvent>,
    /// Number of `client.action` calls currently awaiting a server response on this connection.
    pub actions_in_flight: usize,
    /// This launch's downloads from the host, oldest first; see [`crate::download`].
    pub downloads: Vec<crate::download::Transfer>,
    pub connection_epoch: u64,
    /// Last explicit stop outcome, kept on Server settings as well as in the host notice.
    pub server_stop_result: Option<String>,
    /// How each Reload config sent to this host ended, oldest first, until the UI takes
    /// them and names the server in its notices.
    pub config_reloads: Vec<ConfigReload>,
    /// A built-in Tailscale change is waiting for Rex on this connection; see [`tailscale`].
    pub tailscale_in_flight: bool,
    /// The last built-in Tailscale change's outcome on this connection, for Server settings.
    pub tailscale_result: Option<String>,
    pub pairing_in_flight: bool,
    pub pairing_result: Option<String>,
    pub pairing_link: Option<pairing::PairingLink>,
    pub pairing_symbol: Option<crate::qr::Symbol>,
    /// How long a Tailscale change waits for its reply, when a test shortens it.
    #[cfg(test)]
    pub tailscale_timeout: Option<Duration>,
    pub protocol: ProtocolStats,
    pub sessions: Vec<session::Session>,
    pub selected: Option<String>,
    /// The tab this client shows in each session it has opened, by session ID; written only by
    /// the host worker. Read it through [`HostModel::active_window_id`]; see [`active_tab`].
    pub local_tabs: HashMap<String, LocalTab>,
    /// Completion of the latest client navigation request (id, success), not a notice.
    pub navigation_result: Option<(u64, bool)>,
    /// Completion of the latest `focus_history.reverse` request on this connection epoch.
    pub focus_history_result: Option<FocusHistoryResult>,
    /// Completed on-demand read-only session view fetches, drained once by the UI.
    pub view_fetches: Vec<(u64, ViewFetchOutcome)>,
    /// Completed block inventory checks for a person's session close, drained once by the UI.
    pub session_close_checks: Vec<session_close::Reply>,
    /// Most recent read-only directory reply; only its browser/request may consume it.
    pub directory: Option<Arc<directory::Reply>>,
    pub views: HashMap<String, session::ViewResponse>,
    /// Sessions this control connection has attached (`session.bootstrap` or
    /// `session.attach`), as the worker tracks them. A cached view alone does not mean
    /// attached, and Rex holds closes for Undo close only for an attached client.
    pub attached: HashSet<String>,
    /// Sessions whose layout is held only for activity: read in the background and never
    /// selected on this connection. The app lists and steps through their tabs only where
    /// it lists them, so knowing a layout is not the same as having opened the session.
    pub background_views: HashSet<String>,
    pub terminals: HashMap<String, Connection>,
    /// Each terminal block's OSC 7501 records, by record id (empty for the root record).
    pub activity: HashMap<String, BTreeMap<String, StatusRecord>>,
    /// Each terminal block's foreground program, when the server named one.
    pub programs: HashMap<String, String>,
    /// The executable behind each block's foreground program (a script's interpreter), for
    /// its icon only.
    pub executables: HashMap<String, String>,
    /// The path of each block's foreground script, for its icon only.
    pub scripts: HashMap<String, String>,
    /// Each terminal block's foreground process and its ancestors, by pid.
    pub foreground: HashMap<String, Vec<u64>>,
    /// Each terminal block's title, as a program last set it, and the pid that set it.
    pub titles: HashMap<String, (String, Option<u64>)>,
    /// Each terminal's foreground directory, home and own shell, for display-only titles;
    /// Ask before closing's best-effort check ([`quiet_close`]) also reads the shell.
    pub places: HashMap<String, titles::Place>,
    /// Each terminal block's OSC 9;4 progress, until its program removes it.
    pub progress: HashMap<String, TerminalProgress>,
    /// Program notifications not yet taken by the UI.
    pub notices: Vec<DesktopNotice>,
    /// Bells not yet taken by the UI, as (session, block).
    pub bells: Vec<(String, String)>,
    /// Latest terminal-initiated copy, consumed once by the foreground UI.
    pub clipboard: Option<clipboard::ClipboardCopy>,
    #[doc(hidden)]
    pub clipboard_background: bool,
    /// Bumped whenever `activity` is dropped wholesale (on reconnect), so the UI starts its
    /// before-and-after comparison over instead of reading the gap as programs finishing.
    pub activity_epoch: u64,
    /// Panes whose program status was read on this connection: a first report from one of
    /// these is a state this client watched begin. Presentation only, except that Ask before
    /// closing's best-effort check ([`quiet_close`]) reads it as "status known".
    pub status_read: HashSet<String>,
    /// Initial activity coverage on this connection, not a read receipt.
    pub activity_reading: bool,
    pub activity_incomplete: bool,
    /// The server refused `set_theme` on this connection.
    pub themes_unsupported: bool,
    /// A theme was declared to this server, by `set_theme` or in a new block's layout.
    pub theme_declared: bool,
    /// What the server says about itself; see [`server_info`].
    pub server_info: server_info::ServerInfo,
    /// Shared host list from this server (`hosts.list` / `hosts_changed`).
    pub shared: hosts::SharedHostState,
    /// Bumped whenever `shared` updates from a `hosts.list` reply.
    pub shared_revision: u64,
    /// Completed shared-host write outcomes (`hosts.put` / `hosts.remove`), taken once by the UI.
    pub shared_writes: Vec<hosts::WriteResult>,
    /// Listening TCP ports last read or reported for each terminal block in a held view.
    pub ports: HashMap<String, crate::ports::PortSnapshot>,
    /// This client's SSH forwards, keyed by remote port. Survives control reconnects.
    pub port_forwards: crate::ports::PortForwardSnapshot,
    /// Terminal blocks with an on-demand `com.superlogical.terminal.ports` read in flight or queued.
    pub ports_reading: HashSet<String>,
    /// Monotonic count of completed `com.superlogical.terminal.ports` reads on this connection.
    pub ports_read_completions: u64,
    /// Latest metadata-only resume records for terminal blocks in held views.
    pub program_resume: HashMap<String, crate::program_resume::ResumeSnapshot>,
    /// Blocks with queued or in-flight on-demand resume reads.
    pub program_resume_reading: HashSet<String>,
    /// This API 24+ connection explicitly refused the read as unsupported.
    pub program_resume_unsupported: bool,
    /// Tunnel forwards (`com.superlogical.tunnel`) in the watched session or all sessions.
    pub tunnels: Vec<tunnels::TunnelView>,
    pub tunnels_loading: bool,
    pub tunnels_loaded: bool,
    /// Why the last tunnel listing or action failed.
    pub tunnels_error: Option<String>,
}
impl HostModel {
    /// Whether the host is offline and waits for a person's Retry (#506).
    pub fn awaits_retry(&self) -> bool {
        self.retries_paused && !self.connected
    }

    /// The connection status as a sentence: `status`, or that nothing happens until Retry,
    /// with the last failure if there was one.
    pub fn status_line(&self) -> String {
        if !self.awaits_retry() {
            return self.status.clone();
        }
        let hint = "Automatic retries paused. Press Retry to connect.";
        match self.status.strip_prefix("Disconnected · ") {
            Some(why) if !why.is_empty() => format!("{hint} Last error: {why}"),
            _ => hint.into(),
        }
    }

    /// Record a block's owner (none when nobody owns it), in its session's view and its pane.
    fn set_owner(&mut self, block: &str, owner: Option<&str>) {
        for view in self.views.values_mut() {
            for b in view
                .windows
                .iter_mut()
                .flat_map(|w| w.layers.iter_mut())
                .flat_map(|l| l.blocks.iter_mut())
                .filter(|b| b.block_id.as_deref() == Some(block))
            {
                b.owner = owner.map(str::to_owned);
            }
        }
        if let Some(pane) = self.terminals.get(block) {
            pane.model.lock().expect("terminal model").owner = owner == Some(&self.client_id);
        }
    }

    /// `block` as `session`'s current view describes it.
    pub fn view_block(&self, session: &str, block: &str) -> Option<&session::LayerBlock> {
        self.views
            .get(session)?
            .windows
            .iter()
            .flat_map(|w| &w.layers)
            .flat_map(|l| &l.blocks)
            .find(|b| b.block_id.as_deref() == Some(block))
    }

    /// Whether `block` was made by Rex's own terminal creator. False for a block the view
    /// does not have.
    pub fn is_terminal_creator(&self, session: &str, block: &str) -> bool {
        self.view_block(session, block)
            .is_some_and(BlockUiExt::is_terminal_creator)
    }

    /// Whether the view says `block` can't take calls right now.
    fn holds_calls(&self, session: &str, block: &str) -> bool {
        self.view_block(session, block)
            .is_some_and(|b| !b.takes_calls())
    }

    /// Whether this client owns `block` in `session`'s current view.
    fn owns(&self, session: &str, block: &str) -> bool {
        self.views.get(session).is_some_and(|view| {
            view.windows
                .iter()
                .flat_map(|w| &w.layers)
                .flat_map(|l| &l.blocks)
                .find(|b| b.block_id.as_deref() == Some(block))
                .is_some_and(|b| b.owner.as_deref() == Some(&self.client_id))
        })
    }

    /// Whether Rex applies this client's theme to `block` at once: it takes calls, and this
    /// client owns it or nobody does.
    fn themable(&self, session: &str, block: &str) -> bool {
        self.view_block(session, block).is_some_and(|b| {
            b.takes_calls() && b.owner.as_deref().is_none_or(|o| o == self.client_id)
        })
    }

    pub fn apply_block_event(&mut self, session: &str, block: String, event: BlockEvent) -> bool {
        match event {
            BlockEvent::StatusChanged { id, mut record } => {
                let read = self.status_read.contains(&block);
                let previous = self.activity.get(&block).and_then(|r| r.get(&id));
                record.observe_at(previous, read, std::time::Instant::now());
                if previous == Some(&record) {
                    return false;
                }
                self.activity.entry(block).or_default().insert(id, record);
                true
            }
            BlockEvent::StatusRemoved { ids } => {
                let mut changed = false;
                if let Some(records) = self.activity.get_mut(&block) {
                    for id in ids {
                        changed |= records.remove(&id).is_some();
                    }
                    if records.is_empty() {
                        self.activity.remove(&block);
                        changed = true;
                    }
                }
                changed
            }
            BlockEvent::Process {
                name,
                executable,
                script,
                pids,
                place,
            } => {
                let mut changed = self.set_place(&block, place);
                // A progress report belongs to the program in the foreground; one that ends
                // without clearing its report (a crash, a kill) must not leave it on the tab.
                // Another run of the same program has the same name, so its pid counts too;
                // a child taking the foreground leaves its parent's pid in the chain.
                let left = self
                    .foreground
                    .get(&block)
                    .and_then(|chain| chain.first())
                    .is_some_and(|pid| !pids.contains(pid));
                let program_changed = set_opt(&mut self.programs, &block, name);
                changed |= program_changed;
                changed |= set_opt(&mut self.executables, &block, executable);
                changed |= set_opt(&mut self.scripts, &block, script);
                if left || program_changed {
                    changed |= self.progress.remove(&block).is_some();
                }
                changed |= set_opt(
                    &mut self.foreground,
                    &block,
                    (!pids.is_empty()).then_some(pids),
                );
                changed
            }
            BlockEvent::Title { text, owner } => self.set_title(block, text, owner),
            BlockEvent::Notification { title, body } => {
                // A program spamming notifications can't grow this without bound.
                if self.notices.len() < 32 {
                    self.notices.push(DesktopNotice {
                        session: session.into(),
                        block,
                        title,
                        body,
                    });
                    true
                } else {
                    false
                }
            }
            BlockEvent::Progress(progress) => set_opt(&mut self.progress, &block, progress),
            BlockEvent::Bell => {
                // A program ringing in a loop can't grow this without bound.
                if self.bells.len() < 32 {
                    self.bells.push((session.into(), block));
                    true
                } else {
                    false
                }
            }
        }
    }
    fn set_title(&mut self, block: String, text: String, owner: Option<u64>) -> bool {
        if text.is_empty() {
            return self.titles.remove(&block).is_some();
        }
        let value = (text, owner);
        if self.titles.get(&block) == Some(&value) {
            return false;
        }
        self.titles.insert(block, value);
        true
    }

    fn forget_block(&mut self, block: &str) {
        self.activity.remove(block);
        self.status_read.remove(block);
        self.programs.remove(block);
        self.executables.remove(block);
        self.scripts.remove(block);
        self.foreground.remove(block);
        self.titles.remove(block);
        self.places.remove(block);
        self.progress.remove(block);
        self.ports.remove(block);
        self.ports_reading.remove(block);
        self.program_resume.remove(block);
        self.program_resume_reading.remove(block);
    }

    /// The block's terminal title while it's current. Shells rarely clear a title when the
    /// program that set it exits, so it counts only while that program, or one it runs under,
    /// is still in the foreground.
    pub fn title(&self, block: &str) -> Option<&str> {
        let (text, owner) = self.titles.get(block)?;
        match (owner, self.foreground.get(block)) {
            (Some(pid), Some(pids)) if !pids.contains(pid) => None,
            _ => Some(text),
        }
    }

    pub fn view(&self) -> Option<&session::ViewResponse> {
        self.views.get(self.selected.as_ref()?)
    }

    /// `window` in `session`, or with none the tab this client shows there.
    pub fn window_in(&self, session: &str, window: Option<&str>) -> Option<&session::Window> {
        let Some(id) = window else {
            return self.window_of(session);
        };
        self.views
            .get(session)?
            .windows
            .iter()
            .find(|w| w.window_id.as_deref() == Some(id))
    }

    /// What a worker does to its model on a `Visibility` or `VisibleWindows` command, for the
    /// app's tests to stand in for one.
    #[doc(hidden)]
    pub fn store_visibility(&mut self, visible: Visible) {
        store_visibility(self, visible);
    }

    fn visible_targets(&self) -> Vec<(&str, &session::Window)> {
        if !self.visible {
            return Vec::new();
        }
        if self.visible_windows.is_empty() {
            return self
                .selected
                .as_deref()
                .zip(self.window())
                .into_iter()
                .collect();
        }
        self.visible_windows
            .iter()
            .filter_map(|target| {
                let session = target.session.as_str();
                self.window_in(session, target.window.as_deref())
                    .map(|window| (session, window))
            })
            .collect()
    }

    pub fn block_on_screen(&self, session: &str, block: &str) -> bool {
        self.visible_targets().into_iter().any(|(id, window)| {
            id == session
                && window.layers.iter().any(|layer| {
                    layer
                        .blocks
                        .iter()
                        .any(|b| b.block_id.as_deref() == Some(block))
                        && crate::layout::block_visible(window, layer, block)
                })
        })
    }
    pub fn focused(&self) -> Option<&str> {
        self.window()?.focused_block_id.as_deref()
    }
}

const SPLIT_ANCHOR_ID_MIN_API_REVISION: u32 = 1;
pub const STOP_SERVER_MIN_API_REVISION: u32 = 4;
const BOOTSTRAP_DATA_TICKETS_MIN_API_REVISION: u32 = 8;
pub const UNDO_CLOSE_MIN_API_REVISION: u32 = 20;
/// API 33 replaces the boolean `undoable` with `undoable_for_secs` and ignores `undoable`.
pub const UNDO_CLOSE_SECS_MIN_API_REVISION: u32 = 33;
/// What revision 20 to 32 servers always held a close for.
pub const DEFAULT_UNDO_CLOSE_SECS: u32 = 60;
/// The longest a revision 33 server holds a close; a close that skipped its question for
/// [`quiet_close`] asks for all of it.
pub const MAX_UNDO_CLOSE_SECS: u32 = 600;
pub const UNDO_CLOSE_REQUIRES_API: &str = "Requires Rex Server API 20 or later";
pub const UNDO_CLOSE_DISCONNECTED: &str = "Connect to the host to undo a close";
pub const TRANSFER_WINDOW_MIN_API_REVISION: u32 = 22;
const IDEMPOTENT_CREATE_MIN_API_REVISION: u32 = 26;

/// Server-owned layout changes from a completed drop or a tab transfer command.
#[derive(Debug)]
pub enum LayoutDrop {
    MoveSession(session::Move),
    MoveWindow(session::MoveWindow),
    TransferWindow(session::TransferWindow),
    SwapBlocks(session::SwapBlocks),
}

impl LayoutDrop {
    pub fn wire(&self) -> (&'static str, Value) {
        use rexrs::api::Method;
        match self {
            Self::MoveSession(p) => (session::Move::NAME, json!(p)),
            Self::MoveWindow(p) => (session::MoveWindow::NAME, json!(p)),
            Self::TransferWindow(p) => (session::TransferWindow::NAME, json!(p)),
            Self::SwapBlocks(p) => (session::SwapBlocks::NAME, json!(p)),
        }
    }
}

/// Marks a human close as undoable in the form the negotiated revision reads, held for
/// `secs` (or [`DEFAULT_UNDO_CLOSE_SECS`]) where the revision lets the client say. Zero
/// seconds is the Undo Close time limit turned Off: neither field is sent on any revision, so the server
/// ends the programs at once.
fn mark_close_undoable(revision: u32, secs: Option<u32>, payload: &mut Value) {
    let Some(object) = payload.as_object_mut() else {
        return;
    };
    object.remove("undoable");
    object.remove("undoable_for_secs");
    let secs = secs.unwrap_or(DEFAULT_UNDO_CLOSE_SECS);
    if secs == 0 {
        return;
    }
    if revision >= UNDO_CLOSE_SECS_MIN_API_REVISION {
        object.insert(
            "undoable_for_secs".into(),
            json!(secs.min(MAX_UNDO_CLOSE_SECS)),
        );
    } else if revision >= UNDO_CLOSE_MIN_API_REVISION {
        object.insert("undoable".into(), json!(true));
    }
}

fn translate_request_for_revision(revision: u32, method: &str, payload: &mut Value) {
    if revision < SPLIT_ANCHOR_ID_MIN_API_REVISION
        && method == "session.new_split"
        && let Some(object) = payload.as_object_mut()
        && !object.contains_key("anchor_block_id")
        && let Some(anchor) = object.remove("anchor_id")
    {
        object.insert("anchor_block_id".into(), anchor);
    }
}

/// Only the close methods that accept `undoable` (API 20-32) or `undoable_for_secs` (API 33+). Probes and automated requests use `Request`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanClose {
    Pane,
    Tab,
    Session,
}

impl HumanClose {
    pub fn method(self) -> &'static str {
        match self {
            Self::Pane => "block.close",
            Self::Tab => "session.close_window",
            Self::Session => "session.destroy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnMode {
    Take,
    Request,
}

impl OwnMode {
    fn wire(self) -> &'static str {
        match self {
            Self::Take => "take",
            Self::Request => "request",
        }
    }
}

/// Which tab a configured server action targets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ActionWindow {
    /// One server's view: align to this client's `local_tabs` entry for the session.
    #[default]
    Session,
    /// A workspace slot showing a resolved tab ID: align to this tab or refuse.
    Tab(String),
    /// A workspace slot whose tab is not yet resolved (opening, vacant or missing): refuse
    /// rather than acting on a server tab the person has not seen.
    Unresolved,
}

pub enum HostCommand {
    Close {
        kind: HumanClose,
        payload: Value,
        /// Session closes without a prompt are only valid on the captured connection.
        epoch: Option<u64>,
        /// How long an API 33+ server holds the close for Undo close; None is
        /// [`DEFAULT_UNDO_CLOSE_SECS`], and 0 asks for no hold on any revision. API 20 to 32
        /// servers hold any other close for their own minute.
        undo_for_secs: Option<u32>,
    },
    /// Read all blocks of an apparently empty session once, including detached blocks.
    CheckEmptySession {
        epoch: u64,
        session: String,
        deadline: Instant,
    },
    /// Undo only on the connection the person asked on, with no replay.
    UndoClose {
        epoch: u64,
    },
    /// Step back through server-side focus history on this connection epoch only (API 19+).
    /// Never replayed across disconnect/reconnect or sent past `deadline`.
    ReverseFocusHistory {
        epoch: u64,
        id: u64,
        scope: FocusHistoryScope,
        cursor: Option<u64>,
        deadline: Instant,
    },
    /// A person's confirmed, single attempt on this connection only. Never replayed.
    StopServer {
        epoch: u64,
    },
    /// A person's Reload config for this host's server, on this connection only: the same
    /// `server.config_reload` as ever, sent once and never retried. Its outcome is
    /// [`HostModel::config_reload`].
    ReloadConfig {
        epoch: u64,
    },
    /// A person's built-in Tailscale change on this connection only: one at a time, never
    /// replayed; see [`tailscale`].
    Tailscale {
        epoch: u64,
        action: tailscale::TailscaleAction,
    },
    OpenPairing {
        epoch: u64,
    },
    ClosePairing {
        epoch: u64,
    },
    ConfirmPairing {
        epoch: u64,
        device_id: String,
    },
    RejectPairing {
        epoch: u64,
        device_id: String,
    },
    RemovePairedDevice {
        epoch: u64,
        device_id: String,
    },
    WatchPairing {
        epoch: u64,
        enabled: bool,
    },
    ForgetPairingLink {
        epoch: u64,
    },
    PerformReply {
        epoch: u64,
        call_id: String,
        outcome: perform::Outcome,
    },
    /// Opt in only while a prompt consumer is available. Off by default.
    Prompts(bool),
    /// Answer an offered prompt on the same connection, never replayed.
    PromptReply {
        epoch: u64,
        call_id: String,
        answer: prompt::PromptAnswer,
    },
    Keymap(Box<keymap::Declaration>),
    /// Resolve this server's config above another host's keymap, now and again whenever
    /// this server's config may have changed; see [`keymap::MergeDeclaration`]. One extra
    /// `client.keymap`, never retried, and a refusal changes nothing else.
    MergedKeymap(Box<keymap::MergeDeclaration>),
    /// Forget the merge for one host and its result.
    DropMergedKeymap {
        for_host: u64,
    },
    /// Read the server's version once on each connection from now on, and its status again
    /// when the server says it changed; see [`server_info`]. Read-only, and a refusal is quiet.
    Identify,
    /// Read `hosts.list` once per connection and re-read on `hosts_changed`; see [`hosts`].
    WatchSharedHosts,
    /// Open or close on-demand listening-port inspection for `session` on `epoch` only (API 15+).
    /// `Some(session)` starts reads for that session's terminal blocks and enables `event_dropped`
    /// re-reads for it; `None` clears the watched session and cancels in-flight port reads.
    WatchPorts {
        epoch: u64,
        session: Option<String>,
    },
    /// One-shot on-demand listening-port read for `session`'s terminal blocks on `epoch` only
    /// (API 15+), without changing the watched session.
    ReadPorts {
        epoch: u64,
        session: String,
    },
    /// Local operations only. None of these go on the Rex connection.
    StartPortForward {
        remote_port: u16,
    },
    StopPortForward {
        remote_port: u16,
    },
    StopAllPortForwards,
    /// Open or close on-demand Program Resume inspection on this epoch (API 24+).
    /// Only the selected foreground session is eligible for reads.
    WatchProgramResume {
        epoch: u64,
        session: Option<String>,
    },
    /// Create or update one host in this server's shared host list (`hosts.put`) on `epoch` only.
    /// Never auto-retried or queued across reconnects.
    PutSharedHost {
        id: u64,
        epoch: u64,
        host: Value,
    },
    /// Remove one host from this server's shared host list (`hosts.remove`) on `epoch` only.
    /// Never auto-retried or queued across reconnects.
    RemoveSharedHost {
        id: u64,
        epoch: u64,
        host_id: String,
    },
    /// Watch the forward list for `session` (or every session), and read it now.
    /// `session: None` stops watching.
    WatchTunnels {
        epoch: u64,
        session: Option<String>,
        all: bool,
    },
    /// Re-read the watched forward list on this connection.
    RefreshTunnels {
        epoch: u64,
    },
    /// Create a native `rex forward` tunnel block and carry its local side (API 14+).
    CreateTunnel {
        epoch: u64,
        request: tunnels::TunnelRequest,
    },
    /// Close a tunnel block on this connection only.
    CloseTunnel {
        epoch: u64,
        session: String,
        block: String,
    },
    /// Claim an away or orphaned tunnel block and carry its local side again.
    TakeoverTunnel {
        epoch: u64,
        session: String,
        block: String,
    },
    /// Internal: a relay task asks the control connection for one `data.connect` stream.
    TunnelTicket {
        epoch: u64,
        session: String,
        block: String,
        data_ref: String,
        reply: tokio::sync::oneshot::Sender<std::result::Result<String, String>>,
    },
    Action {
        generation: u64,
        request: Box<rexrs::api::client::Action>,
        /// Which tab the action targets: this client's session tab in one server's view, a
        /// resolved workspace slot's tab ID, or [`ActionWindow::Unresolved`] when a workspace
        /// slot has no resolved tab yet.
        window: ActionWindow,
    },
    /// This computer's action for a session on this host (#379): sent to this host's worker
    /// so it waits behind what was typed here, and run on this computer's server.
    HomeAction(Box<relay::HomeAction>),
    /// The same action, handed by the session's host to this computer's worker.
    RelayedAction(Box<relay::Relayed>),
    Visibility(bool),
    VisibleWindows(Visible),
    /// False for a visible host whose slot does not have workspace focus.
    ClipboardFocus(bool),
    /// Take size ownership of these blocks, as the native Rex clients do when they attach or
    /// come forward. Failures are silent: another client may have closed a block meanwhile.
    Claim {
        session: String,
        blocks: Vec<String>,
        mode: OwnMode,
    },
    Select(String),
    /// Restore `selected` passively when returning from a workspace to one server's view:
    /// attaches via `session.attach` only if needed, and never sends `session.focus_window`
    /// or `session.view`.
    RestoreSelected(String),
    /// Read the session list and the selected session's layout again, on request. Read-only:
    /// nothing is attached, created or closed.
    RefreshSessions,
    /// Select a session and optionally focus a window as one correlated navigation.
    Navigate {
        id: u64,
        /// The UI's deadline, including time spent queued behind other commands.
        deadline: Instant,
        session: String,
        window: Option<String>,
    },
    /// The sessions whose views to load in the background, for listing their tabs; empty
    /// stops loading.
    PrefetchViews(HashSet<String>),
    /// Read-only `session.view` fetch for a listed unloaded session, without attaching or
    /// selecting it.
    FetchView {
        id: u64,
        epoch: u64,
        deadline: Instant,
        session: String,
    },
    /// A new session: the server picks a unique label when `label` is none; `shell` starts
    /// its first terminal.
    CreateSession {
        label: Option<String>,
        shell: Option<String>,
    },
    Request {
        method: String,
        payload: Value,
    },
    /// A drop is never replayed on a different connection.
    LayoutDrop {
        epoch: u64,
        operation: LayoutDrop,
    },
    /// Move or resize a floating layer on this connection epoch only (API revision 13).
    /// Checked against the live epoch and negotiated API revision right before sending; never
    /// replayed across disconnect/reconnect.
    ResizeLayer {
        epoch: u64,
        session: String,
        layer: String,
        bounds: [f64; 4],
        raise_first: bool,
    },
    /// Explicit tab/split creation, inheriting the named source block's shell directory.
    /// A failed or slow read leaves the server's default starting directory unchanged.
    NewTerminal {
        method: String,
        payload: Value,
        cwd_from: String,
    },
    Terminal {
        session: String,
        block: String,
        command: Command,
    },
    /// Upload files to the block's machine; Rex types their paths into it once all arrive.
    Upload {
        session: String,
        block: String,
        files: Vec<crate::upload::File>,
    },
    /// Download a file from the block's machine into a folder here (API revision 13). The
    /// transfer appears in `HostModel::downloads` under the request's id.
    Download(Box<downloads::Request>),
    ListDir(Box<directory::Request>),
    /// Start the stream of a download that is `AwaitingConfirmation`.
    DownloadConfirm(u64),
    /// Stop a download at any point; its partial file is deleted.
    DownloadCancel(u64),
    /// Update `SSH_AUTH_SOCK` for future SSH runs on this host without dropping live
    /// connections. When `wake_auth_retry` is true and this is a disconnected `ssh://` host
    /// whose last error was `Problem::AuthFailed`, cut short backoff and retry immediately.
    SshAgent {
        socket: Option<PathBuf>,
        wake_auth_retry: bool,
    },
    Reconnect,
    /// Pause or resume automatic retries of an `ssh://` host (#506); other hosts ignore it.
    /// Pausing keeps a live connection. Resuming connects at once if the host is waiting.
    PauseRetries(bool),
    /// The terminal theme to declare from now on, also while disconnected; none declares
    /// nothing (Follow server).
    Theme(Option<SetTheme>),
    Shutdown,
    Ticket {
        session: String,
        block: String,
        reply: tokio::sync::oneshot::Sender<std::result::Result<TerminalTicket, String>>,
    },
}

// Tokens deliberately have no Debug implementation.
pub struct TerminalTicket {
    token: String,
    bundled: bool,
}

struct PendingTicket {
    token: String,
    expires: Instant,
}

#[derive(Default)]
struct ControlState {
    slot_attach_failed: HashSet<String>,
    /// Back to one view after slots on this connection: the selection restored from before
    /// the split may never have been attached (a reconnect while split attaches none), so
    /// it is attached once the host is visible. Cleared by that attempt or a Select.
    attach_restored_selection: bool,
    // Earliest possible arrival of events buffered during the preceding busy step.
    performs_since: Option<Instant>,
    prompts_enabled: bool,
    prompts: prompt::PromptState,
    actions: actions::Waits,
    /// This host's queue held for an action of this computer's config (#379).
    hold: relay::Hold,
    bootstrap_seq: u64,
    list_seq: u64,
    view_seq: HashMap<String, u64>,
    /// Rex reports a tab change before session_view_changed supplies the revision to read.
    /// Until the next view, even a matching pair of tab ids can be stale.
    pending_tab_changes: HashSet<String>,
    /// Sessions attached on this control connection (via `session.bootstrap` or `session.attach`).
    attached: HashSet<String>,
    /// Blocks whose title and initial process metadata were asked for.
    queried: HashSet<String>,
    status_queried: HashSet<String>,
    status_failed: HashSet<String>,
    /// The order of what each block reports besides its layout, by block.
    report_seqs: HashMap<String, report_seq::ReportSeqs>,
    /// Sessions whose initial background session.view was attempted (including failures).
    viewed: HashSet<String>,
    /// Unplaced sessions a live report arrived for: their layout is read next, ahead of
    /// the rest of the pass, so the report's tab (and its notification) does not wait.
    urgent_views: Vec<String>,
    /// The session whose background layout read is out, and whether its layout changed
    /// meanwhile: that change was ignored for want of a layout, so it is read once more.
    view_reading: Option<String>,
    view_stale: bool,
    /// Sessions with an in-flight on-demand `FetchView` whose layout changed meanwhile.
    fetch_reading: HashSet<String>,
    fetch_stale: HashSet<String>,
    /// Last attempted declaration per block, including inconclusive replies.
    themed: HashMap<String, SetTheme>,
    /// Whether Rex's own terminals take a theme. A plugin's answer says nothing about it.
    theme_set_supported: Option<bool>,
    /// Blocks the view says are back after they could not take calls. Their size and theme
    /// are sent again: the program behind them may be a new one.
    recovered: HashSet<String>,
    // This pool is scoped to the terminal data ref and subprotocol; other sources
    // are filtered out before insertion. It lives only as long as this control socket.
    tickets: HashMap<(String, String), PendingTicket>,
    /// Highest control `seq` applied to each block's listening-ports snapshot.
    ports_seq: HashMap<String, u64>,
    /// On-demand detached `com.superlogical.terminal.ports` reader for this connection.
    ports_reads: ports::Reader,
    resume_seq: HashMap<String, u64>,
    resume_reads: program_resume::Reader,
    /// Native tunnel forwards carried by this control connection.
    tunnels: tunnels::Manager,
}

impl ControlState {
    async fn prompt_event(
        &mut self,
        control: &mut Client,
        shared: &Shared,
        event: rexrs::Event,
    ) -> Result<()> {
        if let Some(deadline) = self
            .prompts
            .event(control, shared, self.prompts_enabled, event)
            .await?
        {
            self.actions.promote(deadline);
        }
        Ok(())
    }

    /// A call an action on this server makes on another host: handed to that host's
    /// worker, or answered at once with why not, so the action never waits on this client.
    async fn relay_event(&mut self, control: &mut Client, event: rexrs::Event) -> Result<()> {
        let Some(call) = relay::Requested::parse(&event.payload) else {
            return Ok(());
        };
        if let Some(reply) = self.actions.call(call) {
            send_reply(control, reply).await?;
        }
        Ok(())
    }

    fn add_tickets(&mut self, tickets: Vec<session::DataTicket>, started: Instant) {
        for ticket in tickets {
            if ticket.data_ref_id != "terminal"
                || ticket
                    .subprotocol
                    .as_deref()
                    .is_some_and(|p| p != wire::PROTOCOL)
            {
                continue;
            }
            if let Some(expires) = started.checked_add(Duration::from_millis(ticket.expires_in_ms))
            {
                self.tickets.insert(
                    (ticket.session_id, ticket.block_id),
                    PendingTicket {
                        token: ticket.ticket,
                        expires,
                    },
                );
            }
        }
    }

    fn take_ticket(&mut self, session: &str, block: &str) -> Option<TerminalTicket> {
        let ticket = self.tickets.remove(&(session.into(), block.into()))?;
        (Instant::now() < ticket.expires).then_some(TerminalTicket {
            token: ticket.token,
            bundled: true,
        })
    }

    fn prune(&mut self, model: &HostModel) {
        self.view_seq.retain(|id, _| model.views.contains_key(id));
        self.tickets.retain(|(id, block), ticket| {
            Instant::now() < ticket.expires
                && model.views.get(id).is_some_and(|view| {
                    view.windows
                        .iter()
                        .flat_map(|w| &w.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id.as_deref() == Some(block))
                })
        });
    }

    fn forget_block(&mut self, block: &str) {
        self.queried.remove(block);
        self.status_queried.remove(block);
        self.status_failed.remove(block);
        self.report_seqs.remove(block);
        self.themed.remove(block);
        self.recovered.remove(block);
        self.tickets.retain(|(_, b), _| b != block);
        self.ports_seq.remove(block);
        self.ports_reads.cancel_block(block);
        self.resume_seq.remove(block);
        self.resume_reads.cancel_block(block);
    }

    fn forget_session(&mut self, id: &str, blocks: impl IntoIterator<Item = String>) {
        self.view_seq.remove(id);
        self.pending_tab_changes.remove(id);
        self.attached.remove(id);
        self.viewed.remove(id);
        self.urgent_views.retain(|s| s != id);
        if self.view_reading.as_deref() == Some(id) {
            self.view_stale = true;
        }
        self.fetch_stale.remove(id);
        self.tickets.retain(|(s, _), _| s != id);
        self.ports_reads.cancel_session(id);
        self.resume_reads.cancel_session(id);
        for block in blocks {
            self.forget_block(&block);
        }
    }

    fn includes(&self, event: &rexrs::Event) -> bool {
        let mut floor = self.bootstrap_seq;
        let event_type = if event.name == "event_dropped" {
            event.payload["event_type"].as_str().unwrap_or("")
        } else {
            event.name.as_str()
        };
        let list_event = matches!(
            event_type,
            "session_created" | "session_moved" | "session_destroyed"
        );
        if list_event || event_type == "session_label_changed" {
            floor = floor.max(self.list_seq);
        }
        let session = event.session_id.as_deref().or_else(|| {
            (event.name == "event_dropped")
                .then(|| event.payload["session_id"].as_str())
                .flatten()
        });
        // A view carries layout, not anything a block reports: program status, title,
        // process, progress, ports, Program Resume or a copy. Those keep their own order, so
        // a newer `view_seq` supersedes only layout events and `session_view_changed` drops.
        let view_covered = if event.name == "event_dropped" {
            event_type == "session_view_changed"
        } else {
            event.name != "block_event"
        };
        if !list_event
            && view_covered
            && let Some(id) = session
        {
            floor = floor.max(self.view_seq.get(id).copied().unwrap_or(0));
        }
        event.seq > floor
    }
}

fn select_session(sessions: &[session::Session], wanted: Option<&str>) -> Option<String> {
    let Some(wanted) = wanted else {
        return sessions.first().map(|s| s.session_id.clone());
    };
    let mut matches = sessions
        .iter()
        .filter(|s| wanted == s.session_id || wanted == s.label);
    let first = matches.next()?;
    matches.next().is_none().then(|| first.session_id.clone())
}

fn session_id(value: &str) -> bool {
    let Some(uuid) = value.strip_prefix("session:") else {
        return false;
    };
    uuid.len() == 36
        && uuid.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn bootstrap_request(
    wanted: Option<&str>,
    creating: bool,
    retained: impl Iterator<Item = String>,
    bundle_tickets: bool,
) -> session::Bootstrap {
    let mut ids: Vec<_> = retained.collect();
    if let Some(id) = wanted.filter(|s| session_id(s)) {
        ids.push(id.into());
    }
    ids.sort();
    ids.dedup();
    let mut request = session::Bootstrap::new("all");
    if bundle_tickets {
        request = request.data_tickets([session::BootstrapDataTicket::new(
            "com.superlogical.terminal",
            "terminal",
        )
        .subprotocol(wire::PROTOCOL)]);
    }
    if wanted.is_some() || creating || !ids.is_empty() {
        request.attach_session_ids(ids)
    } else {
        request
    }
}

pub struct HostConnection {
    pub model: Arc<Mutex<HostModel>>,
    pub commands: flume::Sender<HostCommand>,
    pub wake: flume::Receiver<()>,
}
impl Drop for HostConnection {
    fn drop(&mut self) {
        let _ = self.commands.send(HostCommand::Shutdown);
    }
}

fn set_opt<T: PartialEq>(map: &mut HashMap<String, T>, key: &str, value: Option<T>) -> bool {
    match value {
        Some(value) => {
            if map.get(key) == Some(&value) {
                return false;
            }
            map.insert(key.to_owned(), value);
            true
        }
        None => map.remove(key).is_some(),
    }
}

#[derive(Clone)]
struct Shared {
    model: Arc<Mutex<HostModel>>,
    wake: Arc<title_wake::HostWake>,
    /// How this host's control, terminal, upload and download connections are dialed.
    dial: transport::DialContext,
}
impl Shared {
    fn update(&self, change: impl FnOnce(&mut HostModel)) {
        self.update_if(|m| {
            change(m);
            true
        });
    }
    fn update_if(&self, change: impl FnOnce(&mut HostModel) -> bool) {
        let changed = {
            let mut model = self.model.lock().expect("host model");
            let changed = change(&mut model);
            if changed {
                // Every change goes through here, so no path can leave a tab unsettled.
                model.settle_tabs();
            }
            changed
        };
        if changed {
            self.wake.notify();
        }
    }
    fn status(&self, status: impl Into<String>, connected: bool) {
        self.update(|m| {
            m.status = status.into();
            m.connected = connected;
            if !connected {
                m.protocol.api_revision = None;
                m.rtt.clear();
                self.wake.reset_titles();
                m.clipboard = None;
                m.prompt_events.clear();
                m.actions_in_flight = 0;
                m.keymap = None;
                m.keymap_revision += 1;
                m.keymap_refreshing = false;
                m.merged.clear();
                m.merged_errors.clear();
                m.ports.clear();
                m.ports_reading.clear();
                m.program_resume.clear();
                m.program_resume_reading.clear();
                m.program_resume_unsupported = false;
                m.focus_history_result = None;
                m.session_close_checks.clear();
                m.tunnels_loading = false;
                m.tunnels_loaded = false;
            }
            let epoch = m.connection_epoch;
            for terminal in m.terminals.values() {
                let mut pane = terminal.model.lock().expect("terminal model");
                if pane.control_connected != connected {
                    pane.stream_epoch += 1;
                    pane.input_acks.disconnect();
                }
                if !connected {
                    pane.clipboard_read = None;
                } else {
                    pane.control_epoch = epoch;
                }
                pane.control_connected = connected;
            }
        });
    }
}

struct PaneShared {
    model: Arc<Mutex<Model>>,
    wake: flume::Sender<()>,
    host_wake: Arc<title_wake::HostWake>,
    dial: transport::DialContext,
}
impl PaneShared {
    fn update(&self, change: impl FnOnce(&mut Model)) {
        let mut m = self.model.lock().expect("terminal model");
        change(&mut m);
        m.revision += 1;
        let _ = self.wake.try_send(());
    }
    fn status(&self, status: impl Into<String>, connected: bool) {
        self.update(|m| {
            m.status = status.into();
            if !connected || !m.connected {
                m.stream_epoch += 1;
                m.input_acks.disconnect();
            }
            if !connected {
                m.clipboard_read = None;
            }
            m.connected = connected;
        });
        self.host_wake.notify();
    }
}

enum DataCommand {
    CursorStyle(crate::terminal::CursorShape),
    Selection(crate::terminal::selection::Input),
    CopyMode(crate::terminal::copy_mode::CopyModeInput),
    Visible(bool),
    Scroll(isize),
    Search(String),
    SearchStep(bool),
    PromptStep(bool),
    Bottom,
    Reconnect,
    Stop,
}
struct PaneWorker {
    session: String,
    commands: flume::Sender<DataCommand>,
    task: tokio::task::JoinHandle<()>,
    size: Option<(u16, u16, u16, u16)>,
    /// Made by the terminal creator, so its standard methods use that creator's full names.
    /// Plugin terminal-UI blocks answer them through `block.method` instead.
    terminal_creator: bool,
}
impl Drop for PaneWorker {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The host worker threads that have started and not yet ended, named by their model's address.
static RUNNING_HOSTS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn running_hosts() -> std::sync::MutexGuard<'static, Vec<usize>> {
    RUNNING_HOSTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// How to reach each running host worker thread, by the same address, so the app can end them
/// all at exit without its workspace: a fast exit never drops it (`shut_down_hosts`).
struct HostExit {
    commands: flume::Sender<HostCommand>,
    // A command-free SSH forward has no remote cat to notice the client exiting.
    // Wake its owner even if a handshake or RPC is blocking the command queue.
    interrupt_ssh: Option<Arc<tokio::sync::Notify>>,
}

static HOST_COMMANDS: Mutex<Vec<(usize, HostExit)>> = Mutex::new(Vec::new());

fn host_commands() -> std::sync::MutexGuard<'static, Vec<(usize, HostExit)>> {
    HOST_COMMANDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Lists one host worker thread for as long as it lives, runtime and tasks included.
struct HostThread(usize);
impl Drop for HostThread {
    fn drop(&mut self) {
        host_commands().retain(|(host, _)| *host != self.0);
        running_hosts().retain(|host| *host != self.0);
    }
}

/// Tells every running host worker thread to shut down, as dropping its [`HostConnection`]
/// would. For the end of the process, where nothing is dropped: follow it with
/// [`wait_for_hosts`].
pub fn shut_down_hosts() {
    shut_down_hosts_where(|_| true);
}

fn shut_down_hosts_where(chosen: impl Fn(usize) -> bool) {
    for (host, exit) in host_commands().iter() {
        if chosen(*host) {
            let _ = exit.commands.send(HostCommand::Shutdown);
            if let Some(interrupt) = &exit.interrupt_ssh {
                interrupt.notify_one();
            }
        }
    }
}

fn wait_until(timeout: Duration, done: impl Fn(&[usize]) -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if done(&running_hosts()) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until every host worker thread has ended, or `timeout` has passed; returns whether they
/// all have. To exit cleanly: drop the [`HostConnection`]s (each sends `HostCommand::Shutdown`),
/// then call this. A host that ends drops its transfers, and a transfer's partial file is deleted
/// as it drops, so a download in flight leaves nothing behind. The threads are detached: a
/// process that exits without waiting ends them mid-transfer, and the partial files stay for
/// [`crate::download::Records::clean_up_leftovers`] at the next launch.
pub fn wait_for_hosts(timeout: Duration) -> bool {
    wait_until(timeout, |hosts| hosts.is_empty())
}

impl HostConnection {
    /// Update the live window focus state checked by clipboard replies.
    pub fn set_window_focus(&self, focused: bool, generation: u64) {
        self.model
            .lock()
            .expect("host model")
            .window_focus
            .set(focused, generation);
    }

    pub fn spawn(
        endpoint: String,
        preferred: Option<String>,
        // A session to create on first connect, never again on a reconnect.
        create: Option<NewSession>,
        block: Option<String>,
        visible: bool,
        // The terminal theme to declare; none declares nothing.
        theme: Option<SetTheme>,
    ) -> Self {
        Self::spawn_labeled(
            endpoint,
            preferred,
            create,
            block,
            visible,
            theme,
            crate::settings::hostname(),
        )
    }

    pub fn spawn_labeled(
        endpoint: String,
        preferred: Option<String>,
        create: Option<NewSession>,
        block: Option<String>,
        visible: bool,
        theme: Option<SetTheme>,
        label: String,
    ) -> Self {
        Self::spawn_with_ssh_agent(
            endpoint, preferred, create, block, visible, theme, label, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_ssh_agent(
        endpoint: String,
        preferred: Option<String>,
        create: Option<NewSession>,
        block: Option<String>,
        visible: bool,
        theme: Option<SetTheme>,
        label: String,
        ssh_auth_sock: Option<PathBuf>,
    ) -> Self {
        Self::spawn_with_prompts(
            endpoint,
            preferred,
            create,
            block,
            visible,
            theme,
            label,
            ssh_auth_sock,
            false,
            transport::DialContext::direct(),
            AutoRetry::On,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_with_prompts(
        endpoint: String,
        preferred: Option<String>,
        create: Option<NewSession>,
        block: Option<String>,
        visible: bool,
        theme: Option<SetTheme>,
        label: String,
        ssh_auth_sock: Option<PathBuf>,
        prompts_enabled: bool,
        // How the host's connections are dialed; `DialContext::direct()` never uses a relay.
        dial: transport::DialContext,
        auto_retry: AutoRetry,
    ) -> Self {
        Self::spawn_internal(
            endpoint,
            Startup {
                auto_retry,
                preferred,
                create,
                block,
                theme,
                label,
                ssh_auth_sock,
                prompts_enabled,
                max_api_revision: transport::API_REVISION,
                dial,
                #[cfg(test)]
                ssh_program: None,
                #[cfg(test)]
                tunnel_dir: None,
            },
            visible,
        )
    }

    /// Spawn a host worker offering at most `max_api_revision` in HELLO (clamped to
    /// `MIN_API_REVISION..=API_REVISION`). Used by protocol probes to verify lower-revision
    /// behavior against live servers.
    pub fn spawn_with_max_revision(
        endpoint: String,
        preferred: Option<String>,
        create: Option<NewSession>,
        block: Option<String>,
        visible: bool,
        theme: Option<SetTheme>,
        max_api_revision: u32,
    ) -> Self {
        Self::spawn_internal(
            endpoint,
            Startup {
                auto_retry: AutoRetry::On,
                preferred,
                create,
                block,
                theme,
                label: crate::settings::hostname(),
                ssh_auth_sock: None,
                prompts_enabled: false,
                max_api_revision,
                dial: transport::DialContext::direct(),
                #[cfg(test)]
                ssh_program: None,
                #[cfg(test)]
                tunnel_dir: None,
            },
            visible,
        )
    }

    fn spawn_internal(endpoint: String, startup: Startup, visible: bool) -> Self {
        let model = Arc::new(Mutex::new(HostModel {
            visible,
            status: "Connecting…".into(),
            ..Default::default()
        }));
        let (commands, receiver) = flume::unbounded();
        let (wake, notifications) = flume::bounded(1);
        let shared = Shared {
            model: model.clone(),
            wake: title_wake::HostWake::new(wake),
            dial: startup.dial.clone(),
        };
        let sender = commands.clone();
        let alive = HostThread(Arc::as_ptr(&model) as usize);
        running_hosts().push(alive.0);
        let interrupt_ssh = endpoint
            .starts_with("ssh://")
            .then(|| Arc::new(tokio::sync::Notify::new()));
        host_commands().push((
            alive.0,
            HostExit {
                commands: commands.clone(),
                interrupt_ssh: interrupt_ssh.clone(),
            },
        ));
        std::thread::Builder::new()
            .name("rex-host".into())
            .spawn(move || {
                // Ends after the runtime and its tasks are gone, which deletes partial files.
                let _alive = alive;
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(anyhow::Error::from)
                    .and_then(|runtime| {
                        let worker = run_host(endpoint, startup, receiver, sender, &shared);
                        let tasks = tokio::task::LocalSet::new();
                        let Some(interrupt) = interrupt_ssh else {
                            return tasks.block_on(&runtime, worker);
                        };
                        tasks.block_on(&runtime, async {
                            // Give a ready worker its ordinary Shutdown first. If it is
                            // stuck, dropping it also drops its Tunnel before fast exit.
                            tokio::select! {
                                biased;
                                result = worker => result,
                                () = interrupt.notified() => Ok(()),
                            }
                        })
                    });
                if let Err(error) = result {
                    shared.status(format!("{error:#}"), false);
                }
            })
            .expect("start host worker");
        Self {
            model,
            commands,
            wake: notifications,
        }
    }
}

fn prepare_creation_request(revision: u32, method: &str, payload: &mut Value) -> Result<()> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ring::rand::{SecureRandom, SystemRandom};

    if !matches!(
        method,
        "session.create"
            | "session.new_window"
            | "session.new_split"
            | "session.new_layer"
            | "session.new_block"
    ) {
        return Ok(());
    }
    let Some(args) = payload.as_object_mut() else {
        return Ok(());
    };
    if revision < IDEMPOTENT_CREATE_MIN_API_REVISION {
        args.remove("idempotency_key");
    } else if !args.contains_key("idempotency_key") {
        // One key per creation intent. Separate actions and different clients must not
        // share keys, even if their payloads match. The worker still sends each action once.
        let mut bytes = [0u8; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| anyhow::anyhow!("Could not generate a Rex creation key"))?;
        let key = URL_SAFE_NO_PAD.encode(bytes);
        args.insert("idempotency_key".into(), Value::String(key));
    }
    Ok(())
}

async fn request(control: &mut Client, method: &str, mut payload: Value) -> Result<Value> {
    prepare_creation_request(control.welcome().api_revision, method, &mut payload)?;
    Ok(
        tokio::time::timeout(Duration::from_secs(8), control.call_raw(method, payload))
            .await
            .context("Rex request timed out; action was not retried")??,
    )
}

/// Read on the server, not this machine or an OSC 7 cache. Bound the optional read so a
/// missing/unsupported process query cannot hold up creation indefinitely. A plugin block has
/// no shell to ask about, and Rex holds or refuses a call to a block that is down. A block the
/// view does not have yet, such as one just created, is still asked.
async fn shell_dir_of(
    control: &mut Client,
    shared: &Shared,
    session: &str,
    block: &str,
) -> Option<String> {
    let has_shell = shared
        .model
        .lock()
        .expect("host model")
        .view_block(session, block)
        .is_none_or(|b| b.is_terminal_creator() && b.takes_calls());
    if !has_shell {
        return None;
    }
    let method = format!("{}.process", activity::TERMINAL);
    let args = json!({"session_id":session,"block_id":block,"args":{}});
    let reply = tokio::time::timeout(Duration::from_secs(1), control.call_raw(&method, args));
    activity::shell_dir(&reply.await.ok()?.ok()?)
}

async fn attach(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) -> Result<()> {
    attach_within(control, shared, state, sweep, id, Duration::from_secs(8)).await
}

async fn attach_within(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
    timeout: Duration,
) -> Result<()> {
    shared.update(|m| m.protocol.attach_requests += 1);
    let reply =
        tokio::time::timeout(timeout, control.call_with_seq(session::Attach::new(id))).await??;
    state.view_seq.insert(id.into(), reply.seq);
    state.attached.insert(id.into());
    shared
        .model
        .lock()
        .expect("host model")
        .attached
        .insert(id.into());
    replace_view(shared, state, sweep, id, reply.value.view);
    Ok(())
}
fn apply_view(shared: &Shared, id: &str, view: session::ViewResponse) {
    shared.update(|m| apply_view_to_model(m, id, view));
}

fn replace_view(
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
    view: session::ViewResponse,
) {
    shared.update(|m| {
        let mut added = Vec::new();
        if let Some(old) = m.views.get(id) {
            if old.revision > view.revision {
                return;
            }
            let previous: HashSet<_> = terminal_ui_blocks(old).collect();
            let current: HashSet<_> = terminal_ui_blocks(&view).collect();
            let gone: Vec<_> = previous.difference(&current).cloned().collect();
            let previous_ports: HashSet<_> = view_blocks(old).collect();
            let current_ports: HashSet<_> = view_blocks(&view).collect();
            added = current_ports.difference(&previous_ports).cloned().collect();
            for block in gone {
                // A window transferred to another session takes its blocks along: they
                // left this view but are not closed, so keep what is known about them.
                if m.views.iter().any(|(other, view)| {
                    other != id && terminal_ui_blocks(view).any(|b| b == block)
                }) {
                    continue;
                }
                // An undoable close removes the block from the view and ends its stream
                // now, but does not deliver a control block_closed event while it is held.
                // Reconcile drops the worker; clear these reads even for unstreamed blocks.
                sweep.cancel_block(&block);
                state.forget_block(&block);
                m.forget_block(&block);
            }
        }
        for block in view_all_blocks(&view).filter(|b| b.takes_calls()) {
            if let Some(block) = &block.block_id
                && m.holds_calls(id, block)
            {
                state.themed.remove(block);
                state.recovered.insert(block.clone());
            }
        }
        state.pending_tab_changes.remove(id);
        apply_view_to_model(m, id, view);
        if !added.is_empty() {
            state
                .ports_reads
                .enqueue_new_watched_blocks(m, id, added.iter().cloned());
            state.resume_reads.enqueue_new_watched_blocks(m, id, added);
        }
    });
}

fn apply_view_to_model(m: &mut HostModel, id: &str, view: session::ViewResponse) {
    if m.views
        .get(id)
        .is_some_and(|old| old.revision > view.revision)
    {
        return;
    }
    if let Some(label) = &view.label
        && let Some(s) = m.sessions.iter_mut().find(|s| s.session_id == id)
    {
        s.label = label.clone();
    }
    for block in view
        .windows
        .iter()
        .flat_map(|w| &w.layers)
        .flat_map(|l| &l.blocks)
    {
        if let Some(connection) = block.block_id.as_ref().and_then(|id| m.terminals.get(id)) {
            let mut pane = connection.model.lock().expect("terminal model");
            pane.owner = block.owner.as_deref() == Some(&m.client_id);
            let unavailable = !block.takes_calls();
            if pane.unavailable && !unavailable {
                pane.available_again.notify_one();
            }
            pane.unavailable = unavailable;
        }
    }
    m.views.insert(id.into(), view);
}

const VIEW_FETCH_CAP: usize = 64;

fn record_view_fetches(
    m: &mut HostModel,
    entries: impl IntoIterator<Item = (u64, ViewFetchOutcome)>,
) {
    m.view_fetches.extend(entries);
    if m.view_fetches.len() > VIEW_FETCH_CAP {
        let extra = m.view_fetches.len() - VIEW_FETCH_CAP;
        m.view_fetches.drain(..extra);
    }
}
async fn refresh(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) -> Result<()> {
    let reply = tokio::time::timeout(
        Duration::from_secs(8),
        control.call_with_seq(session::View::new(id)),
    )
    .await??;
    state.view_seq.insert(id.into(), reply.seq);
    replace_view(shared, state, sweep, id, reply.value);
    Ok(())
}

/// Read an already-attached session's view via `session.attach` rather than `session.view`.
/// On API 19+, `session.view` records focus in the server's focus history while
/// `session.attach` returns the full fresh view without altering focus history.
async fn refresh_background(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) -> Result<()> {
    refresh_background_within(control, shared, state, sweep, id, Duration::from_secs(8)).await
}

async fn refresh_background_within(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
    timeout: Duration,
) -> Result<()> {
    let reply =
        tokio::time::timeout(timeout, control.call_with_seq(session::Attach::new(id))).await??;
    state.view_seq.insert(id.into(), reply.seq);
    state.attached.insert(id.into());
    shared
        .model
        .lock()
        .expect("host model")
        .attached
        .insert(id.into());
    replace_view(shared, state, sweep, id, reply.value.view);
    Ok(())
}

/// Refresh `id`'s view for a passive event or post-request sync without altering
/// server-side focus history when this connection is already attached to `id` on API 19+.
/// Unattached sessions keep using `session.view` so Rex Rune never joins unopened or
/// explicitly detached sessions.
async fn refresh_for_event(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) -> Result<()> {
    let slot = shared
        .model
        .lock()
        .expect("host model")
        .visible_windows
        .iter()
        .any(|w| w.session == id);
    if slot && !state.attached.contains(id) {
        return Ok(());
    }
    if state.attached.contains(id)
        && (slot || control.welcome().api_revision >= FOCUS_HISTORY_MIN_API_REVISION)
    {
        refresh_background(control, shared, state, sweep, id).await
    } else {
        refresh(control, shared, state, sweep, id).await
    }
}
async fn list(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
) -> Result<()> {
    list_within(control, shared, state, sweep, Duration::from_secs(8)).await
}

async fn list_within(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    timeout: Duration,
) -> Result<()> {
    let reply = tokio::time::timeout(
        timeout,
        control.call_with_seq(session::AttachAll::new("all")),
    )
    .await??;
    state.list_seq = reply.seq;
    let mut removed = Vec::<(String, Vec<String>)>::new();
    shared.update(|m| {
        let prev_sessions: HashSet<String> =
            m.sessions.iter().map(|s| s.session_id.clone()).collect();
        m.sessions = reply.value.sessions;
        for session in &m.sessions {
            if let Some(view) = m.views.get_mut(&session.session_id) {
                view.label = Some(session.label.clone());
            }
        }
        let current: HashSet<String> = m.sessions.iter().map(|s| s.session_id.clone()).collect();
        let mut gone: HashSet<String> = m
            .views
            .keys()
            .filter(|id| !current.contains(*id))
            .cloned()
            .collect();
        for id in prev_sessions {
            if !current.contains(&id) {
                gone.insert(id);
            }
        }
        for id in gone {
            m.background_views.remove(&id);
            let blocks: Vec<String> = m
                .views
                .remove(&id)
                .map(|view| terminal_ui_blocks(&view).collect())
                .unwrap_or_default();
            for block in &blocks {
                m.forget_block(block);
            }
            m.attached.remove(&id);
            removed.push((id, blocks));
        }
        if m.selected.as_ref().is_some_and(|id| !current.contains(id)) {
            m.selected = None;
        }
    });
    for (id, blocks) in removed {
        sweep.cancel_session(&id);
        state.forget_session(&id, blocks);
    }
    Ok(())
}

fn reconcile(
    endpoint: &str,
    shared: &Shared,
    sender: &flume::Sender<HostCommand>,
    workers: &mut HashMap<String, PaneWorker>,
    state: &ControlState,
    prune_hidden: bool,
) {
    let model = shared.model.lock().expect("host model").clone();
    // A block can disappear while control is disconnected, or before its
    // block_closed event is drained. The current view is authoritative.
    let stale: Vec<_> = workers
        .iter()
        .filter(|(id, worker)| {
            !model
                .sessions
                .iter()
                .any(|s| s.session_id == worker.session)
                || model.views.get(&worker.session).is_some_and(|view| {
                    !view
                        .windows
                        .iter()
                        .flat_map(|w| &w.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id.as_ref() == Some(id) && b.may_be_terminal_ui())
                })
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in stale {
        workers.remove(&id);
        shared.update(|m| {
            m.terminals.remove(&id);
        });
    }
    let mut wanted: HashMap<String, (&str, _, u64)> = HashMap::new();
    for (session_id, window) in model.visible_targets() {
        if !model.visible_windows.is_empty() && !state.attached.contains(session_id) {
            continue;
        }
        // Per-session `view.revision` counters are independent across sessions; use the
        // connection-wide `view_seq` reply sequence to compare freshness across sessions.
        let view_seq = state.view_seq.get(session_id).copied().unwrap_or(0);
        for layer in &window.layers {
            for block in &layer.blocks {
                let Some(id) = &block.block_id else {
                    continue;
                };
                if !block.may_be_terminal_ui() {
                    continue;
                }
                if !crate::layout::block_visible(window, layer, id) {
                    continue;
                }
                // If two visible slots temporarily list a transferred block (destination fresh,
                // source stale), process it once using the fresher `view_seq` (or the live
                // worker's session on equal `view_seq`) so one pass never flaps or recreates twice.
                let replace = match wanted.get(id) {
                    None => true,
                    Some((prev_session, _, prev_seq)) => {
                        if view_seq != *prev_seq {
                            view_seq > *prev_seq
                        } else {
                            workers.get(id).is_some_and(|w| {
                                w.session == *session_id && w.session != *prev_session
                            })
                        }
                    }
                };
                if replace {
                    wanted.insert(id.clone(), (session_id, block, view_seq));
                }
            }
        }
    }
    let visible: HashSet<String> = wanted.keys().cloned().collect();
    for (id, (session_id, block, _)) in wanted {
        match workers.get(&id) {
            Some(worker) if worker.session == session_id => continue,
            // The block's window moved here from another session: its worker and
            // pane still address the old one, so start both again for this session.
            Some(_) => {
                workers.remove(&id);
                shared.update(|m| {
                    m.terminals.remove(&id);
                });
            }
            None => {}
        }
        // Nothing to connect to until the block is back; the pane says why meanwhile.
        if !block.takes_calls() {
            continue;
        }
        let state = Arc::new(Mutex::new(Model {
            rtt: model.rtt.clone(),
            status: "Restoring terminal…".into(),
            session: session_id.to_owned(),
            block: id.clone(),
            owner: block.owner.as_deref() == Some(&model.client_id),
            control_connected: model.connected,
            control_epoch: model.connection_epoch,
            terminal_creator: block.is_terminal_creator(),
            ..Default::default()
        }));
        let (wake, receiver) = flume::bounded(1);
        let connection = Connection {
            model: state.clone(),
            commands: TerminalSender::new(sender.clone(), session_id.to_owned(), id.clone()),
            wake: receiver,
        };
        shared.update(|m| {
            m.terminals.insert(id.clone(), connection);
        });
        let pane = PaneShared {
            model: state,
            wake,
            host_wake: shared.wake.clone(),
            dial: shared.dial.clone(),
        };
        let (commands, data_commands) = flume::unbounded();
        let task = tokio::task::spawn_local(run_data(
            endpoint.to_owned(),
            session_id.to_owned(),
            id.clone(),
            sender.clone(),
            data_commands,
            pane,
        ));
        workers.insert(
            id.clone(),
            PaneWorker {
                session: session_id.to_owned(),
                commands,
                task,
                size: None,
                terminal_creator: block.is_terminal_creator(),
            },
        );
    }
    for (id, worker) in workers.iter() {
        let _ = worker
            .commands
            .send(DataCommand::Visible(visible.contains(id)));
    }
    if prune_hidden || !model.visible_windows.is_empty() {
        retain_visible_workers(shared, workers, &visible);
    }
}

fn retain_visible_workers(
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    visible: &HashSet<String>,
) {
    let before = workers.len();
    workers.retain(|id, _| visible.contains(id));
    if workers.len() != before {
        shared.update(|m| m.terminals.retain(|id, _| workers.contains_key(id)));
    }
}

/// A host switch publishes pending titles and updates pane workers without a control RPC.
fn apply_visibility(
    visible: Visible,
    endpoint: &str,
    shared: &Shared,
    sender: &flume::Sender<HostCommand>,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
) {
    let prune_hidden = !shared
        .model
        .lock()
        .expect("host model")
        .visible_windows
        .is_empty();
    shared.update(|m| {
        store_visibility(m, visible);
        mirror_visible_foreground(m, state);
        if prune_hidden && m.visible_windows.is_empty() {
            state.attach_restored_selection = m
                .selected
                .as_deref()
                .is_some_and(|id| !state.attached.contains(id));
        } else if !m.visible_windows.is_empty() {
            state.attach_restored_selection = false;
        }
    });
    state.slot_attach_failed.retain(|id| {
        shared
            .model
            .lock()
            .expect("host model")
            .visible_windows
            .iter()
            .any(|w| &w.session == id)
    });
    ports::reconcile_selected(shared, state);
    program_resume::reconcile_selected(shared, state);
    state.prune(&shared.model.lock().expect("host model"));
    reconcile(endpoint, shared, sender, workers, state, prune_hidden);
}

fn selected_visibility(visible: bool) -> Visible {
    if visible {
        Visible::Selected
    } else {
        Visible::Hidden
    }
}

fn store_visibility(m: &mut HostModel, visible: Visible) {
    let split = matches!(visible, Visible::Windows(_));
    let was_split = !m.visible_windows.is_empty();
    if split || was_split {
        m.clipboard = None;
    }
    if split && !was_split {
        m.pre_split_selected = Some(m.selected.clone());
    } else if !split && let Some(saved) = m.pre_split_selected.take() {
        let known = |id: &String| m.sessions.iter().any(|s| &s.session_id == id);
        match visible {
            // A background host goes back to the selection it had before the split, none
            // included; a saved session that has gone leaves the mirrored one.
            Visible::Hidden => match saved {
                None => m.selected = None,
                Some(session) if known(&session) => m.selected = Some(session),
                Some(_) => {}
            },
            // The host left on screen keeps the focused slot's session, which the slots
            // mirrored into `selected`: its streams stay and nothing flashes. Only a host
            // with nothing usable selected falls back to the pre-split one.
            _ => {
                if !m.selected.as_ref().is_some_and(known) {
                    m.selected = saved.filter(known);
                }
            }
        }
    }
    m.visible = !matches!(visible, Visible::Hidden);
    m.visible_windows = match visible {
        Visible::Windows(windows) => windows,
        _ => Vec::new(),
    };
    m.foreground_window = None;
}

fn mirror_visible_foreground(m: &mut HostModel, state: &ControlState) {
    let Some(target) = m.visible_windows.first() else {
        return;
    };
    if state.attached.contains(&target.session)
        && m.sessions.iter().any(|s| s.session_id == target.session)
    {
        m.selected = Some(target.session.clone());
        m.background_views.remove(&target.session);
        m.foreground_window.clone_from(&target.window);
    }
}

/// The next session a visible host shows but has not attached: a slot's, or after a
/// reconnect while split, the one view's selection restored from before the split (the
/// bootstrap attached no selection then). Hidden hosts attach nothing eagerly.
fn next_slot_attach(m: &HostModel, state: &ControlState) -> Option<String> {
    let wanted = |id: &&String| {
        !state.attached.contains(*id)
            && !state.slot_attach_failed.contains(*id)
            && m.sessions.iter().any(|s| &s.session_id == *id)
    };
    if m.visible_windows.is_empty() {
        return m
            .selected
            .as_ref()
            .filter(|_| m.visible && state.attach_restored_selection)
            .filter(wanted)
            .cloned();
    }
    m.visible_windows
        .iter()
        .map(|w| &w.session)
        .find(wanted)
        .cloned()
}

/// Blocks made by the terminal creator. Their methods and events carry terminal-only
/// features (activity, ports, Program Resume, clipboard copies, titles), so those features
/// keep this narrower list while terminal rendering uses [`terminal_ui_blocks`].
fn view_blocks(view: &session::ViewResponse) -> impl Iterator<Item = String> + '_ {
    view.windows
        .iter()
        .flat_map(|w| &w.layers)
        .flat_map(|l| &l.blocks)
        .filter(|b| b.creator_name.as_deref() == Some(activity::TERMINAL))
        .filter_map(|b| b.block_id.clone())
}

fn view_all_blocks(view: &session::ViewResponse) -> impl Iterator<Item = &session::LayerBlock> {
    view.windows
        .iter()
        .flat_map(|w| &w.layers)
        .flat_map(|l| &l.blocks)
}

/// Every block in the view a pane may hold a terminal for, including plugin blocks and those
/// that are down.
fn terminal_ui_blocks(view: &session::ViewResponse) -> impl Iterator<Item = String> + '_ {
    view_all_blocks(view)
        .filter(|b| b.may_be_terminal_ui())
        .filter_map(|b| b.block_id.clone())
}

fn remove_session(
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) {
    let blocks: Vec<_> = workers
        .iter()
        .filter(|(_, w)| w.session == id)
        .map(|(id, _)| id.clone())
        .collect();
    for block in &blocks {
        workers.remove(block);
    }
    let mut forgotten = blocks.clone();
    shared.update(|m| {
        m.sessions.retain(|s| s.session_id != id);
        m.background_views.remove(id);
        if let Some(view) = m.views.remove(id) {
            for block in terminal_ui_blocks(&view) {
                m.forget_block(&block);
                forgotten.push(block);
            }
        }
        for block in &blocks {
            m.terminals.remove(block);
            m.forget_block(block);
        }
        if m.selected.as_deref() == Some(id) {
            m.selected = None;
        }
        m.attached.remove(id);
    });
    sweep.cancel_session(id);
    state.forget_session(id, forgotten);
}

fn apply_bootstrap(
    shared: &Shared,
    state: &mut ControlState,
    reply: rexrs::Reply<session::BootstrapResponse>,
    started: Instant,
) {
    state.bootstrap_seq = reply.seq;
    state.list_seq = reply.seq;
    let boot = reply.value;
    shared.update(|m| {
        m.server_info.bootstrapped(&boot.server_status);
        m.sessions = boot.attach_all.sessions;
    });
    for attached in boot
        .attached_sessions
        .into_iter()
        .chain(boot.selected_session.map(|s| session::AttachedSession {
            session: s.session,
            view: s.view,
        }))
    {
        state
            .view_seq
            .insert(attached.session.session_id.clone(), reply.seq);
        state.attached.insert(attached.session.session_id.clone());
        shared
            .model
            .lock()
            .expect("host model")
            .attached
            .insert(attached.session.session_id.clone());
        apply_view(shared, &attached.session.session_id, attached.view);
    }
    state.add_tickets(boot.data_tickets, started);
}

/// Take directed prompt events even if the server has not answered bootstrap yet.
/// Other events still go through the normal post-bootstrap sequence cutoff.
async fn bootstrap(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    boot: session::Bootstrap,
    queued: &mut VecDeque<rexrs::Event>,
) -> Result<rexrs::Reply<session::BootstrapResponse>> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut response = control
            .transport()
            .detach(session::Bootstrap::NAME, boot)
            .await?;
        loop {
            tokio::select! {
                biased;
                reply = &mut response => return Ok(transport::detached_result_with_seq(&reply?)?),
                event = control.next_event() => {
                    let event = event?;
                    if prompt::PromptState::is_event(&event) {
                        state.prompt_event(control, shared, event).await?;
                    } else {
                        queued.push_back(event);
                    }
                }
            }
        }
    })
    .await?
}

#[allow(clippy::too_many_arguments)]
async fn handle_event(
    event: rexrs::Event,
    control: &mut Client,
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    keymap: &keymap::Declared,
    server_reads: &mut server_info::Reader,
    hosts_reads: &mut hosts::Reader,
) -> Result<()> {
    // Directed requests, not session updates: even an unattached session or a sequence below
    // bootstrap's cutoff needs an answer on this same connection.
    if event.name == "client_perform_requested" {
        return perform::receive(control, shared, event.payload, state.performs_since).await;
    }
    if prompt::PromptState::is_event(&event) {
        return state.prompt_event(control, shared, event).await;
    }
    if event.name == relay::EVENT {
        return state.relay_event(control, event).await;
    }
    // Config-wide and server-wide events have no session sequence. Do not broaden includes().
    if event.name == "keymap_changed" {
        if keymap.changed(shared, &event.payload) {
            keymap.invalidate(shared);
            keymap.refresh(control, shared).await;
        }
        return Ok(());
    }
    if event.name == "hosts_changed" {
        let reread = hosts::changed(
            &shared.model.lock().expect("host model").shared,
            hosts_reads.in_flight_hash(),
            &event.payload,
        );
        if reread {
            hosts_reads
                .reread_for(control, event.payload["hash"].as_str())
                .await?;
        }
        return Ok(());
    }
    if event.name == "tailscale_status_changed" {
        tailscale_changed(control, shared, server_reads).await?;
        return Ok(());
    }
    if event.name == "event_dropped" && event.payload["session_id"].as_str().is_none() {
        match event.payload["event_type"].as_str() {
            Some("keymap_changed") => {
                let connected = shared.model.lock().expect("host model").connected;
                if connected {
                    keymap.invalidate(shared);
                    keymap.refresh(control, shared).await;
                }
                return Ok(());
            }
            Some("hosts_changed") => {
                let supported = !matches!(
                    shared.model.lock().expect("host model").shared,
                    hosts::SharedHostState::Unsupported
                );
                if supported {
                    hosts_reads.reread_for(control, None).await?;
                }
                return Ok(());
            }
            Some("tailscale_status_changed") => {
                tailscale_changed(control, shared, server_reads).await?;
                return Ok(());
            }
            _ => {}
        }
    }
    if !state.includes(&event) {
        return Ok(());
    }
    match event.name.as_str() {
        "event_dropped" => {
            let event_type = event.payload["event_type"].as_str().unwrap_or("");
            let block_event_name = event.payload["block_event_name"].as_str();
            let dropped_block = event.payload["block_id"].as_str();
            let session_id = event
                .session_id
                .as_deref()
                .or_else(|| event.payload["session_id"].as_str());
            if event_type == "block_event" && block_event_name == Some("ports_changed") {
                ports::handle_dropped(control, shared, state, session_id, dropped_block, event.seq)
                    .await?;
                return Ok(());
            }
            if event_type == "block_event" && block_event_name == Some(program_resume::EVENT) {
                program_resume::handle_dropped(
                    control,
                    shared,
                    state,
                    session_id,
                    dropped_block,
                    event.seq,
                )
                .await?;
                return Ok(());
            }
            if event_type == "block_event" && block_event_name == Some("connection_requested") {
                if let Some(block) = dropped_block {
                    state.tunnels.request_dropped(shared, block);
                }
                return Ok(());
            }
            if event_type.is_empty() || (event_type == "block_event" && block_event_name.is_none())
            {
                ports::handle_dropped(control, shared, state, session_id, dropped_block, event.seq)
                    .await?;
                program_resume::handle_dropped(
                    control,
                    shared,
                    state,
                    session_id,
                    dropped_block,
                    event.seq,
                )
                .await?;
            }
            match event_type {
                "session_destroyed" => {
                    if let Some(id) = session_id {
                        remove_session(shared, workers, state, sweep, id);
                    } else {
                        list(control, shared, state, sweep).await?;
                    }
                }
                "session_created" | "session_moved" | "session_label_changed" => {
                    list(control, shared, state, sweep).await?;
                }
                _ if let Some(id) = session_id => {
                    let dropped_block = event.payload["block_id"].as_str().map(str::to_owned);
                    // Cancel any in-flight background status reads for this session before
                    // awaiting `refresh` so late replies cannot race with recovery.
                    sweep.cancel_session(id);
                    let (should_refresh, mut forget) = {
                        let m = shared.model.lock().expect("host model");
                        let has_view = m.views.contains_key(id);
                        let blocks: Vec<String> = m
                            .views
                            .get(id)
                            .map(|v| terminal_ui_blocks(v).collect())
                            .unwrap_or_default();
                        (has_view || m.selected.as_deref() == Some(id), blocks)
                    };
                    if let Some(block) = dropped_block {
                        forget.push(block);
                    }
                    if should_refresh {
                        match refresh_for_event(control, shared, state, sweep, id).await {
                            Ok(()) => {
                                let new_blocks: Vec<String> = shared
                                    .model
                                    .lock()
                                    .expect("host model")
                                    .views
                                    .get(id)
                                    .map(|v| terminal_ui_blocks(v).collect())
                                    .unwrap_or_default();
                                forget.extend(new_blocks);
                            }
                            Err(error)
                                if matches!(
                                    error.downcast_ref::<rexrs::Error>(),
                                    Some(rexrs::Error::Api(
                                        rexrs::ApiError::SessionNotFound { .. }
                                    ))
                                ) =>
                            {
                                remove_session(shared, workers, state, sweep, id);
                                return Ok(());
                            }
                            Err(error) => return Err(error),
                        }
                    } else {
                        state.viewed.remove(id);
                        if state.view_reading.as_deref() == Some(id) {
                            state.view_stale = true;
                        }
                        if state.fetch_reading.contains(id) {
                            state.fetch_stale.insert(id.to_owned());
                        }
                    }
                    shared.update(|m| {
                        for block in &forget {
                            m.status_read.remove(block);
                        }
                    });
                    for block in &forget {
                        state.queried.remove(block);
                        state.status_queried.remove(block);
                        state.status_failed.remove(block);
                        sweep.cancel_block(block);
                    }
                }
                _ if event_type.starts_with("session_") => {
                    list(control, shared, state, sweep).await?;
                }
                _ => {
                    log::debug!("ignoring unhandled server-wide event_dropped: {event_type:?}");
                }
            }
        }
        "session_created" | "session_moved" => {
            list(control, shared, state, sweep).await?;
        }
        "session_destroyed" => {
            if let Some(id) = event.payload["session_id"]
                .as_str()
                .or(event.session_id.as_deref())
            {
                state.tunnels.session_removed(shared, id);
                remove_session(shared, workers, state, sweep, id);
            }
        }
        "session_label_changed" => {
            if let Some(id) = event.session_id.as_deref()
                && let Some(label) = event.payload["label"].as_str()
            {
                shared.update(|m| {
                    if let Some(s) = m.sessions.iter_mut().find(|s| s.session_id == id) {
                        s.label = label.into();
                    }
                });
            }
        }
        "active_window_changed" | "window_closed" | "window_created" => {
            if let Some(id) = event.session_id
                && state.attached.contains(&id)
            {
                state.pending_tab_changes.insert(id);
            }
        }
        "session_view_changed" => {
            if let Some(id) = event.session_id.as_deref() {
                let revision = shared
                    .model
                    .lock()
                    .expect("host model")
                    .views
                    .get(id)
                    .map(|v| v.revision);
                if revision.is_some_and(|revision| {
                    event.payload["revision"]
                        .as_u64()
                        .is_some_and(|new| new > revision)
                }) {
                    refresh_for_event(control, shared, state, sweep, id).await?;
                } else if revision.is_none() {
                    // The reply on its way may predate this change.
                    if state.view_reading.as_deref() == Some(id) {
                        state.view_stale = true;
                    }
                    if state.fetch_reading.contains(id) {
                        state.fetch_stale.insert(id.to_owned());
                    }
                }
            }
        }
        "block_closed" => {
            if let Some(block) = event.payload["block_id"].as_str() {
                if let Some(worker) = workers.remove(block) {
                    let _ = worker.commands.send(DataCommand::Stop);
                }
                sweep.cancel_block(block);
                state.forget_block(block);
                shared.update(|m| {
                    m.terminals.remove(block);
                    m.forget_block(block);
                });
                state.tunnels.block_closed(shared, block);
            }
            if let Some(id) = event.session_id.as_deref()
                && shared
                    .model
                    .lock()
                    .expect("host model")
                    .views
                    .contains_key(id)
            {
                refresh_for_event(control, shared, state, sweep, id).await?;
            }
        }
        // A plugin went down or came back. A block that is back may list other interfaces,
        // which the event leaves out, so the view is read again.
        "block_availability_changed" => {
            if let Some(id) = event.session_id.as_deref()
                && shared
                    .model
                    .lock()
                    .expect("host model")
                    .views
                    .contains_key(id)
            {
                refresh_for_event(control, shared, state, sweep, id).await?;
            }
        }
        "block_event" => {
            if event.payload["creator_name"] == tunnels::CREATOR
                && event.payload["name"] == "connection_requested"
            {
                if let (Some(session), Some(block)) = (
                    event
                        .session_id
                        .as_deref()
                        .or_else(|| event.payload["session_id"].as_str()),
                    event.payload["block_id"].as_str(),
                ) {
                    state.tunnels.connection_requested(
                        shared,
                        session,
                        block,
                        &event.payload["payload"],
                    );
                }
                return Ok(());
            }
            if clipboard::is_copy(&event.payload) {
                if let (Some(session), Some(block)) = (
                    event.session_id.as_deref(),
                    event.payload["block_id"].as_str(),
                ) {
                    let accepts = clipboard::accepts(
                        &shared.model.lock().expect("host model"),
                        session,
                        block,
                    );
                    if accepts {
                        match clipboard::read(control, session, &event.payload).await {
                            Ok(copy) => shared.update(|m| {
                                if clipboard::accepts(m, &copy.session, &copy.block) {
                                    m.clipboard = Some(copy);
                                }
                            }),
                            Err(_) => shared.update(|m| {
                                m.notice = Some("Copy failed: terminal clipboard text could not be read (limit 8 MiB).".into());
                            }),
                        }
                    }
                }
                return Ok(());
            }
            if ports::is_ports_changed(&event.payload) {
                if control.welcome().api_revision >= crate::ports::PORTS_EVENTS_MIN_API_REVISION
                    && let (Some(session), Some(block)) = (
                        event.session_id.as_deref(),
                        event.payload["block_id"].as_str(),
                    )
                {
                    ports::apply_event(
                        shared,
                        state,
                        session,
                        block,
                        event.seq,
                        &event.payload["payload"],
                    );
                }
                return Ok(());
            }
            if program_resume::is_resume_changed(&event.payload) {
                if control.welcome().api_revision >= crate::program_resume::MIN_API_REVISION
                    && let (Some(session), Some(block)) = (
                        event.session_id.as_deref(),
                        event.payload["block_id"].as_str(),
                    )
                {
                    program_resume::apply_event(
                        shared,
                        state,
                        session,
                        block,
                        event.seq,
                        &event.payload["payload"],
                    );
                }
                return Ok(());
            }
            let (Some(id), Some((block, mut change))) = (
                event.session_id.as_deref(),
                activity::parse_block_event(&event.payload),
            ) else {
                return Ok(());
            };
            let (unplaced, closed) = {
                let m = shared.model.lock().expect("host model");
                let view = m.views.get(id);
                // A view that started after this report no longer has its pane: it closed.
                let closed = event.seq <= state.view_seq.get(id).copied().unwrap_or(0)
                    && view.is_some_and(|v| !view_blocks(v).any(|b| b == block));
                let unplaced = view.is_none() && m.sessions.iter().any(|s| s.session_id == id);
                (unplaced, closed)
            };
            if closed {
                return Ok(());
            }
            let seqs = state.report_seqs.entry(block.clone()).or_default();
            if seqs.report(&mut change, event.seq) {
                shared.block_event(id, block, change);
            } else if matches!(change, BlockEvent::StatusChanged { .. }) {
                shared.update_if(|m| report_seq::confirm(m.activity.get_mut(&block), &change));
            }
            // Read-only, and allowed for any session once attach_all is active. The layout
            // read is left to the paced background reader, so it never holds this event up,
            // but it goes to the front: a live report should not wait for the whole pass.
            if unplaced && !state.viewed.contains(id) && !state.urgent_views.iter().any(|s| s == id)
            {
                state.urgent_views.push(id.to_owned());
            }
        }
        // Becoming the owner, even without a resize, makes the block themable.
        "block_owner_changed" => {
            if let Some(block) = event.payload["block_id"].as_str() {
                let owner = event.payload["owner"].as_str();
                shared.update(|m| m.set_owner(block, owner));
                state.tunnels.owner_changed(shared, block, owner);
            }
        }
        "block_created" => {
            state.tunnels.note_change();
        }
        _ => {}
    }
    ports::reconcile_selected(shared, state);
    program_resume::reconcile_selected(shared, state);
    if state.ports_reads.can_pump() {
        state.ports_reads.pump(control, shared).await?;
    }
    if state.resume_reads.can_pump() {
        state.resume_reads.pump(control, shared).await?;
    }
    Ok(())
}

/// Whether a host worker connects to an `ssh://` host again on its own (#506). Every other
/// endpoint always does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoRetry {
    #[default]
    On,
    /// Connect once now, then only when asked.
    Paused,
    /// Do not connect until asked.
    PausedUntilAsked,
}

/// Why a host worker's attempt ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AttemptEnd {
    /// The worker is done.
    Quit,
    /// Nothing was tried: the host waits until asked.
    Held,
    /// A person asked to connect again.
    Reconnect,
    /// This client stopped the server, which asks for no new connection.
    Stopped,
}

/// What a host connection starts with.
struct Startup {
    auto_retry: AutoRetry,
    label: String,
    preferred: Option<String>,
    create: Option<NewSession>,
    block: Option<String>,
    theme: Option<SetTheme>,
    ssh_auth_sock: Option<PathBuf>,
    prompts_enabled: bool,
    max_api_revision: u32,
    /// How this host's connections are dialed.
    dial: transport::DialContext,
    #[cfg(test)]
    ssh_program: Option<PathBuf>,
    #[cfg(test)]
    tunnel_dir: Option<PathBuf>,
}

async fn run_host(
    configured: String,
    startup: Startup,
    commands: flume::Receiver<HostCommand>,
    sender: flume::Sender<HostCommand>,
    shared: &Shared,
) -> Result<()> {
    let mut forwards = forwards::ForwardManager::new(&configured, &startup, shared);
    let Startup {
        auto_retry,
        mut preferred,
        mut create,
        block: mut initial_block,
        mut theme,
        label,
        mut ssh_auth_sock,
        mut prompts_enabled,
        max_api_revision,
        dial: _,
        #[cfg(test)]
        ssh_program,
        #[cfg(test)]
        tunnel_dir,
    } = startup;
    let mut token: Option<String> = None;
    let mut workers = HashMap::<String, PaneWorker>::new();
    let mut retry = 0;
    let mut deferred_commands = VecDeque::new();
    let mut prefetch = prefetch::Prefetch::default();
    let mut keymap = keymap::Declared::default();
    let mut server_reads = server_info::Reader::default();
    let mut hosts_reads = hosts::Reader::default();
    let mut directory_reads = directory::Reader::default();
    let mut view_fetches = view_fetch::Reader::default();
    // An ssh:// host is reached through a forward of its Rex socket; every attempt opens a
    // fresh one, and its end is a disconnect like any other.
    let ssh = crate::ssh::Target::parse(&configured)?;
    let mut tunnel: Option<crate::ssh::Tunnel> = None;
    // Only an ssh:// host can wait for a person: each attempt there may prompt a hardware key.
    let mut paused = ssh.is_some() && auto_retry != AutoRetry::On;
    let mut hold = ssh.is_some() && auto_retry == AutoRetry::PausedUntilAsked;
    // A saved tailnet host waiting to reconnect tries again as soon as this computer's Rex
    // server offers a route to it, even one offered while the failed attempt was under way.
    let mut relay = shared
        .dial
        .may_relay(&configured)
        .then(|| shared.dial.watch());
    loop {
        // Each attempt has seen what is offered now; only a later offer ends its wait.
        if let Some(relay) = &mut relay {
            relay.borrow_and_update();
        }
        let held = std::mem::take(&mut hold);
        if !held {
            shared.update_if(|m| std::mem::take(&mut m.retries_paused));
        }
        let result: Result<AttemptEnd> = async {
            if held { return Ok(AttemptEnd::Held); }
            let endpoint = match &ssh {
                Some(target) => {
                    shared.status("Connecting over SSH…", false);
                    let opening = async {
                        #[cfg(test)]
                        if ssh_program.is_some() || tunnel_dir.is_some() {
                            crate::ssh::Tunnel::open_with(
                                target,
                                ssh_program
                                    .as_deref()
                                    .map_or(std::ffi::OsStr::new("ssh"), std::path::Path::as_os_str),
                                ssh_auth_sock.as_deref(),
                                tunnel_dir.as_deref(),
                            ).await
                        } else {
                            crate::ssh::Tunnel::open(target, ssh_auth_sock.as_deref()).await
                        }
                        #[cfg(not(test))]
                        {
                            crate::ssh::Tunnel::open(target, ssh_auth_sock.as_deref()).await
                        }
                    };
                    tokio::pin!(opening);
                    // A stalled SSH login must not hold up Stop on a live forward.
                    let opened = loop {
                        tokio::select! {
                            result = &mut opening => break result?,
                            command = commands.recv_async(), if forwards.has_jobs() => {
                                let Ok(command) = command else { return Ok(AttemptEnd::Quit) };
                                if matches!(command, HostCommand::Shutdown) { return Ok(AttemptEnd::Quit); }
                                if forwards.handle(&command) { continue; }
                                if let HostCommand::PauseRetries(pause) = command {
                                    paused = pause && ssh.is_some();
                                    continue;
                                }
                                deferred_commands.push_back(command);
                            }
                        }
                    };
                    let local = opened.endpoint().to_owned();
                    tunnel = Some(opened);
                    local
                }
                None => configured.clone(),
            };
            let mut control = transport::control_via(
                &shared.dial,
                &endpoint,
                token.as_deref(),
                &label,
                max_api_revision,
            )
            .await?;
            let identity = control.welcome().client.as_ref().context("Rex client identity")?;
            token = Some(identity.reconnect_token.clone());
            let (wanted, split_visibility) = {
                let m = shared.model.lock().expect("host model");
                (preferred.clone().or_else(|| m.selected.clone()), !m.visible_windows.is_empty())
            };
            shared.update(|m| {
                if split_visibility {
                    for target in &m.visible_windows {
                        m.views.remove(&target.session);
                    }
                    m.foreground_window = None;
                }
                m.connection_epoch += 1;
                m.themes_unsupported = false;
                m.performs.clear();
                m.prompt_events.clear();
                m.actions_in_flight = 0;
                m.view_fetches.clear();
                m.focus_history_result = None;
                m.client_id = identity.id.clone();
                m.protocol.api_revision = Some(control.welcome().api_revision);
                m.server_info = server_info::ServerInfo::welcomed(control.welcome());
                // A server is answering again, so "stop accepted" is no longer the news. A
                // refusal or an unconfirmed stop stays: the person has not seen it resolved.
                if m.server_stop_result.as_deref() == Some(STOP_ACCEPTED) {
                    m.server_stop_result = None;
                }
                // A Tailscale change belongs to its connection; the status read anew shows
                // where the last one left things.
                m.tailscale_in_flight = false;
                m.tailscale_result = None;
                if let Some(link) = &m.pairing_link { link.clear(); }
                m.pairing_link = None;
                m.pairing_symbol = None;
                m.pairing_in_flight = false;
                m.pairing_result = None;
                m.views.clear();
                m.background_views.clear();
                m.attached.clear();
                // Reports made while disconnected were missed; the per-connection pass refills them.
                m.activity.clear();
                m.status_read.clear();
                m.programs.clear();
                m.executables.clear();
                m.scripts.clear();
                m.foreground.clear();
                m.titles.clear();
                m.places.clear();
                m.progress.clear();
                m.ports.clear();
                m.ports_reading.clear();
                m.ports_read_completions = 0;
                m.program_resume.clear();
                m.program_resume_reading.clear();
                m.program_resume_unsupported = false;
                m.tunnels.clear();
                m.tunnels_loading = false;
                m.tunnels_loaded = false;
                m.tunnels_error = None;
                m.activity_epoch += 1;
                m.activity_reading = true;
                m.activity_incomplete = false;
            });
            let mut state = ControlState {
                prompts_enabled,
                tunnels: tunnels::Manager::new(shared.clone(), sender.clone(), endpoint.clone()),
                ..Default::default()
            };
            let mut sweep = status_sweep::Reader::default();
            let mut downloads = downloads::Downloads::default();
            #[cfg(test)]
            let mut tailscale_change = shared
                .model
                .lock()
                .expect("host model")
                .tailscale_timeout
                .map_or_else(tailscale::Writer::default, tailscale::Writer::with_timeout);
            #[cfg(not(test))]
            let mut tailscale_change = tailscale::Writer::default();
            let mut pairing_change = pairing::Writer::default();
            let mut inputs = input::Queue::new(shared.model.lock().expect("host model").rtt.clone());
            let mut busy_since = Some(Instant::now());
            let bundle_tickets = control.welcome().api_revision >= BOOTSTRAP_DATA_TICKETS_MIN_API_REVISION;
            let boot = if split_visibility {
                // A slot can outlive a session. Bootstrap must succeed before we validate it.
                bootstrap_request(None, true, std::iter::empty(), bundle_tickets)
            } else {
                bootstrap_request(wanted.as_deref(), create.is_some(), workers.values().map(|w| w.session.clone()), bundle_tickets)
            };
            let started = Instant::now();
            shared.update(|m| m.protocol.bootstrap_requests += 1);
            let mut deferred_events = VecDeque::new();
            let result = bootstrap(&mut control, shared, &mut state, boot, &mut deferred_events).await;
            let reply = match result {
                Ok(reply) => reply,
                Err(error) => {
                    // Setup may be partially applied. A graceful close ends the identity;
                    // never reuse its token or continue this partially initialized socket.
                    token = None;
                    let _ = tokio::time::timeout(Duration::from_secs(2), control.close()).await;
                    return Err(error);
                }
            };
            if inputs.rtt.enabled() { inputs.rtt.record(started.elapsed()); }
            apply_bootstrap(shared, &mut state, reply, started);
            if let Some(new) = create.take() {
                // Take before calling: an uncertain response must never create twice.
                let params = new.params(new_block_theme(shared, theme.as_ref()));
                let created = request(&mut control, "session.create", params).await?;
                preferred = created["session_id"].as_str().map(str::to_owned);
                list(&mut control, shared, &mut state, &mut sweep).await?;
            }
            let selected = {
                let model = shared.model.lock().expect("host model");
                let wanted = preferred.clone().or(wanted);
                if split_visibility && preferred.is_none() {
                    None
                } else {
                    select_session(&model.sessions, wanted.as_deref())
                }
            };
            if selected.is_some() { preferred = None; }
            shared.update(|m| {
                if let Some(id) = &selected {
                    m.background_views.remove(id);
                }
                m.selected = selected.clone();
            });
            let session_ids: HashSet<_> = shared.model.lock().expect("host model").sessions.iter().map(|s| s.session_id.clone()).collect();
            let stale: HashSet<_> = workers.values().filter(|w| !session_ids.contains(&w.session)).map(|w| w.session.clone()).collect();
            for id in stale { remove_session(shared, &mut workers, &mut state, &mut sweep, &id); }
            let mut attached: HashSet<String> = workers.values()
                .filter(|_| !split_visibility).map(|w| w.session.clone()).collect();
            if let Some(id) = &selected { attached.insert(id.clone()); }
            for id in attached {
                if !state.view_seq.contains_key(&id) { attach(&mut control, shared, &mut state, &mut sweep, &id).await?; }
            }
            if let (Some(id), Some(block)) = (&selected, initial_block.take()) {
                request(&mut control, "session.focus_block", json!({"session_id":id,"block_id":block})).await?;
                refresh(&mut control, shared, &mut state, &mut sweep, id).await?;
                shared.update(|m| {
                    if let Some(window) = m.window_with_block(id, &block) {
                        m.choose_tab(id, &window);
                    }
                });
            }
            state.performs_since = busy_since;
            server_reads.reset();
            hosts_reads.reset();
            deferred_events.extend(control.drain_events());
            while let Some(event) = deferred_events.pop_front() {
                handle_event(
                    event,
                    &mut control,
                    shared,
                    &mut workers,
                    &mut state,
                    &mut sweep,
                    &keymap,
                    &mut server_reads,
                    &mut hosts_reads,
                )
                .await?;
            }
            state.prune(&shared.model.lock().expect("host model"));
            shared.update(|m| m.ssh_problem = None);
            shared.status("Connected", true);
            // A paused host gets one attempt per request, and Retry pressed again while this
            // one was connecting asked for it. The rest keeps its order.
            if ssh.is_some() {
                let queued: Vec<_> = deferred_commands.drain(..).chain(commands.try_iter()).collect();
                for command in queued {
                    if forwards.handle(&command) { continue; }
                    match command {
                        HostCommand::Shutdown => {
                            let _ = control.close().await;
                            return Ok(AttemptEnd::Quit);
                        }
                        HostCommand::PauseRetries(pause) => paused = pause,
                        HostCommand::Reconnect if paused => {}
                        command => deferred_commands.push_back(command),
                    }
                }
                if paused {
                    deferred_commands.retain(|command| !matches!(command, HostCommand::Reconnect));
                }
            }
            reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
            replay_sizes(&mut control, shared, &mut workers, None).await?;
            state.recovered.clear();
            reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
            declare_themes(&mut control, shared, &mut state, &workers, theme.as_ref(), &mut deferred_events).await?;
            query_activity(&mut control, shared, &mut state, &mut deferred_events).await?;
            // Restore terminal sizes and state before a best-effort keymap can wait.
            keymap.refresh(&mut control, shared).await;
            let stale = shared.model.lock().expect("host model").server_info.tailscale_stale;
            server_reads.start(&mut control, stale).await?;
            hosts_reads.start(&mut control).await?;
            // The last connection's listing can no longer be answered.
            directory_reads.abandon(shared, directory::Failure::Disconnected);
            retry = 0;
            prefetch.reset();
            view_fetches.reset();
            let mut session_close_checks = session_close::Reader::default();
            let mut pace = tokio::time::interval(prefetch::PACE);
            pace.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut expiry = tokio::time::interval(Duration::from_millis(100));
            let mut metadata_due = false;
            loop {
                // An action of this computer's config for a session here holds typing as
                // this host's own actions do.
                let exclusive = state.actions.exclusive() || state.hold.exclusive();
                if !exclusive && tailscale_change.reread_due() {
                    tailscale_change.reread(&mut control, &mut server_reads).await?;
                }
                if !exclusive {
                    pairing_change.poll(&mut control, &mut server_reads, shared).await?;
                }
                if !exclusive && state.tunnels.wants_refresh() {
                    state.tunnels.refresh(&mut control, shared).await?;
                }
                if metadata_due && !exclusive && inputs.in_flight() == 0 {
                    if !state.recovered.is_empty() {
                        let recovered = std::mem::take(&mut state.recovered);
                        replay_sizes(&mut control, shared, &mut workers, Some(&recovered)).await?;
                    }
                    declare_themes(&mut control, shared, &mut state, &workers, theme.as_ref(), &mut deferred_events).await?;
                    query_activity(&mut control, shared, &mut state, &mut deferred_events).await?;
                    metadata_due = false;
                }
                state.performs_since = state.performs_since.or(busy_since.take());
                if !exclusive && (state.performs_since.is_some() || !deferred_events.is_empty()) {
                    // Buffered requests share the busy step's start, even when it took less
                    // than MAX_WAIT. They must not gain another five seconds in the UI queue.
                    use futures_util::FutureExt;
                    if let Some(event) = deferred_events.pop_front().map(Ok)
                        .or_else(|| control.next_event().now_or_never())
                    {
                        let event = event?;
                        if prompt::PromptState::is_event(&event) {
                            state.prompt_event(&mut control, shared, event).await?;
                            continue;
                        }
                        handle_event(
                            event,
                            &mut control,
                            shared,
                            &mut workers,
                            &mut state,
                            &mut sweep,
                            &keymap,
                            &mut server_reads,
                            &mut hosts_reads,
                        )
                        .await?;
                        state.prune(&shared.model.lock().expect("host model"));
                        reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                        metadata_due = true;
                        continue;
                    }
                    state.performs_since = None;
                }
                if !exclusive && inputs.in_flight() == 0
                    && deferred_commands.is_empty() && commands.is_empty()
                {
                    let next = next_slot_attach(&shared.model.lock().expect("host model"), &state);
                    if let Some(id) = next {
                        let (foreground, restored) = {
                            let m = shared.model.lock().expect("host model");
                            (m.visible_windows.first().is_some_and(|w| w.session == id), m.visible_windows.is_empty())
                        };
                        if restored {
                            state.attach_restored_selection = false;
                        }
                        busy_since = Some(Instant::now());
                        match attach(&mut control, shared, &mut state, &mut sweep, &id).await {
                            Ok(()) => {
                                state.viewed.insert(id.clone());
                                shared.update(|m| {
                                    m.background_views.remove(&id);
                                    if foreground {
                                        mirror_visible_foreground(m, &state);
                                    }
                                });
                                ports::reconcile_selected(shared, &mut state);
                                program_resume::reconcile_selected(shared, &mut state);
                                reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                                metadata_due = true;
                            }
                            Err(error) if matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) => {
                                state.slot_attach_failed.insert(id);
                            }
                            Err(error) => return Err(error),
                        }
                        continue;
                    }
                }
                if !exclusive && state.ports_reads.can_pump() {
                    state.ports_reads.pump(&mut control, shared).await?;
                }
                if !exclusive && state.resume_reads.can_pump() {
                    state.resume_reads.pump(&mut control, shared).await?;
                }
                let idle_for_reads = !exclusive && commands.is_empty() && deferred_commands.is_empty();
                let next = (!exclusive).then(|| status_sweep::next(shared, &state)).flatten();
                let out = sweep.in_flight() + usize::from(prefetch.in_flight());
                if !exclusive {
                    status_sweep::coverage(shared, &state, next.is_some() || out > 0);
                }
                // A few reads at once, at most one of them a layout; starts stay paced.
                let room = idle_for_reads && out < status_sweep::IN_FLIGHT;
                let due = match &next {
                    Some(status_sweep::Work::Status(..)) => room.then(Instant::now),
                    Some(status_sweep::Work::View(_)) => {
                        (room && !prefetch.in_flight()).then(Instant::now)
                    }
                    None if room => {
                        prefetch.due(&shared.model.lock().expect("host model"), Instant::now())
                    }
                    None => None,
                };
                let queued_ready = !exclusive && deferred_commands.front().is_some_and(|c| inputs.admits(c, shared));
                let blocked_front = !queued_ready && !deferred_commands.is_empty();
                tokio::select! {
                    _ = expiry.tick() => {
                        forwards.stop_closed_sessions();
                        shared.wake.flush_due();
                        state.prompts.expire(shared);
                        if exclusive { continue; }
                        busy_since = Some(Instant::now());
                        perform::expire(&mut control, shared).await?;
                    }
                    result = inputs.finished(shared), if inputs.in_flight() > 0 => {
                        result?;
                    }
                    ready = state.actions.ready(shared) => {
                        let result = match ready {
                            actions::Ready::Reply(reply) => {
                                send_reply(&mut control, reply).await?;
                                continue;
                            }
                            actions::Ready::Finished(result) => result,
                        };
                        let result = match result {
                            // The action may have switched the server's tab without asking this
                            // client to: read the session once and show that tab if it did.
                            Ok(Some((session, before))) => {
                                match refresh_for_event(&mut control, shared, &mut state, &mut sweep, &session).await {
                                    Ok(()) => {
                                        adopt_server_tab(shared, &session, before.as_deref(), None);
                                        reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                                        metadata_due = true;
                                        Ok(())
                                    }
                                    // The action may have ended the session; the event says so.
                                    Err(error) if matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) => Ok(()),
                                    Err(error) => Err(error),
                                }
                            }
                            result => result.map(|_| ()),
                        };
                        if let Err(error) = result {
                            shared.update(|m| m.notice = Some(format!("{error:#}")));
                            if !matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) { return Err(error); }
                        }
                    }
                    step = state.hold.next(), if state.hold.active() => {
                        match step {
                            relay::Step::Call { method, args, reply, deadline } => {
                                // This computer's worker stopped waiting: never make it late.
                                if reply.is_closed() {
                                    continue;
                                }
                                if std::time::Instant::now() >= deadline {
                                    let _ = reply.send(Err(rexrs::api::client::ReplyError::new(
                                        "timeout",
                                        "The host was busy until the call's time ran out; nothing was sent.",
                                    )));
                                    continue;
                                }
                                let payload = args.unwrap_or_else(|| json!({}));
                                // A write still unfinished at the call's deadline may or may not
                                // have reached the host: end the connection, never send it again.
                                let write = tokio::time::timeout_at(
                                    tokio::time::Instant::from_std(deadline),
                                    control.transport().detach(&method, payload),
                                )
                                .await
                                .map_err(|_| anyhow::anyhow!("Rex relayed call write timed out; it was not retried"))?;
                                match write {
                                    Ok(response) => state.hold.sent(reply, response, deadline),
                                    Err(error @ (rexrs::Error::Transport(_) | rexrs::Error::Closed { .. })) => {
                                        return Err(error.into());
                                    }
                                    Err(error) => {
                                        let _ = reply.send(Err(rexrs::api::client::ReplyError::new(
                                            "bad_request",
                                            format!("The call could not be sent: {error}"),
                                        )));
                                    }
                                }
                            }
                            relay::Step::Ended(ended, held) => {
                                let notice = match ended {
                                    relay::Ended::Done(Ok(actions)) if actions.is_empty() => {
                                        // The action may have switched the tab, as one of this
                                        // host's own actions may.
                                        if let Some((session, before)) = held.tab {
                                            match refresh_for_event(&mut control, shared, &mut state, &mut sweep, &session).await {
                                                Ok(()) => {
                                                    adopt_server_tab(shared, &session, before.as_deref(), None);
                                                    reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                                                }
                                                Err(error) if matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) => {}
                                                Err(error) => return Err(error),
                                            }
                                        }
                                        None
                                    }
                                    relay::Ended::Done(Ok(actions)) => {
                                        // Run against this host's session, under the usual guards.
                                        shared.update(|m| {
                                            m.client_actions.extend(actions.into_iter().map(|action| actions::Queued {
                                                generation: held.generation,
                                                session: held.session.clone(),
                                                block: held.block.clone(),
                                                action,
                                            }));
                                        });
                                        None
                                    }
                                    relay::Ended::Done(Err(message)) => Some(message),
                                    relay::Ended::Closed => Some(HOME_ACTION_LOST.to_owned()),
                                    relay::Ended::Expired => Some(HOME_ACTION_EXPIRED.to_owned()),
                                };
                                if let Some(notice) = notice {
                                    shared.update(|m| m.notice = Some(notice));
                                }
                                metadata_due = true;
                            }
                        }
                    }
                    result = state.prompts.finished() => {
                        if matches!(result, Err(rexrs::Error::Transport(_) | rexrs::Error::Closed { .. })) {
                            result?;
                        } else {
                            state.prompts.record(shared, result);
                        }
                    }
                    _ = prefetch::wait(&mut pace, due.unwrap_or_else(Instant::now)), if due.is_some() => {
                        busy_since = Some(Instant::now());
                        match next {
                            Some(status_sweep::Work::Status(session, block)) => {
                                state.status_queried.insert(block.clone());
                                sweep.start(&mut control, session, block).await?;
                            }
                            work => {
                                let id = match work {
                                    Some(status_sweep::Work::View(id)) => Some(id),
                                    _ => prefetch.next(&shared.model.lock().expect("host model"), Instant::now()),
                                };
                                if let Some(id) = id {
                                    state.viewed.insert(id.clone());
                                    state.urgent_views.retain(|s| *s != id);
                                    state.view_reading = Some(id.clone());
                                    state.view_stale = false;
                                    prefetch.start(&mut control, id).await?;
                                }
                            }
                        }
                    }
                    (id, text) = prefetch.finished(), if !exclusive && prefetch.in_flight() => {
                        state.view_reading = None;
                        let stale = std::mem::take(&mut state.view_stale);
                        if let Some((seq, view)) = prefetch.result(&id, text, Instant::now()) {
                            let placed = {
                                let m = shared.model.lock().expect("host model");
                                m.views.contains_key(&id) || !m.sessions.iter().any(|s| s.session_id == id)
                            };
                            if !placed {
                                state.view_seq.insert(id.clone(), seq);
                                apply_view(shared, &id, view);
                                shared.update(|m| {
                                    if m.selected.as_deref() != Some(id.as_str()) {
                                        m.background_views.insert(id.clone());
                                    }
                                });
                                // Its layout changed while this read was out, and that
                                // event had no layout to compare with: read it once more.
                                if stale {
                                    let _ = refresh_for_event(&mut control, shared, &mut state, &mut sweep, &id).await;
                                }
                            }
                        }
                    }
                    (session, block, reply) = sweep.finished(), if !exclusive && sweep.in_flight() > 0 => {
                        status_sweep::record(shared, &mut state, &session, &block, reply);
                    }
                    finished = state.ports_reads.finished(), if !exclusive && state.ports_reads.in_flight() > 0 => {
                        ports::record_reply(shared, &mut state, finished);
                        state.ports_reads.pump(&mut control, shared).await?;
                    }
                    finished = state.resume_reads.finished(), if !exclusive && state.resume_reads.in_flight() > 0 => {
                        program_resume::record_reply(shared, &mut state, finished);
                        state.resume_reads.pump(&mut control, shared).await?;
                    }
                    reply = server_reads.finished(), if !exclusive && server_reads.in_flight() => server_info::record(shared, reply),
                    // Settled even under an exclusive action, so its deadline holds; the
                    // status read waits for the control connection.
                    finished = tailscale_change.finished(), if tailscale_change.in_flight() => {
                        tailscale_change.settle(shared, finished);
                    }
                    finished = pairing_change.finished(), if pairing_change.in_flight() => {
                        pairing_change.settle(shared, finished);
                    }
                    reply = hosts_reads.finished(), if !exclusive && hosts_reads.in_flight() => hosts::record(shared, reply),
                    _ = directory_reads.finished(shared), if !exclusive && directory_reads.in_flight() => {}
                    _ = session_close_checks.finished(shared), if session_close_checks.in_flight() => {}
                    fetched = view_fetches.finished(), if !exclusive && view_fetches.in_flight() => {
                        match fetched {
                            view_fetch::Event::Reply { session, ids, result: Ok((seq, view)) } => {
                                if !view_fetches.reading(&session) {
                                    state.fetch_reading.remove(&session);
                                }
                                let stale = state.fetch_stale.remove(&session);
                                let mut placed = false;
                                shared.update(|m| {
                                    if !m.sessions.iter().any(|s| s.session_id == session) {
                                        record_view_fetches(
                                            m,
                                            ids.iter().map(|&id| (id, ViewFetchOutcome::NotFound)),
                                        );
                                        return;
                                    }
                                    if !m.views.contains_key(&session) {
                                        apply_view_to_model(m, &session, view);
                                        if m.selected.as_deref() != Some(session.as_str()) {
                                            m.background_views.insert(session.clone());
                                        }
                                        placed = true;
                                    }
                                    record_view_fetches(
                                        m,
                                        ids.iter().map(|&id| (id, ViewFetchOutcome::Loaded)),
                                    );
                                });
                                if placed {
                                    state.view_seq.insert(session.clone(), seq);
                                    if stale {
                                        let _ = refresh_for_event(&mut control, shared, &mut state, &mut sweep, &session).await;
                                    }
                                }
                            }
                            view_fetch::Event::Reply { session, ids, result: Err(outcome) } => {
                                if !view_fetches.reading(&session) {
                                    state.fetch_reading.remove(&session);
                                    state.fetch_stale.remove(&session);
                                }
                                shared.update(|m| {
                                    record_view_fetches(m, ids.into_iter().map(|id| (id, outcome)));
                                });
                            }
                            view_fetch::Event::Expired { session, ids, finished } => {
                                if finished && !view_fetches.reading(&session) {
                                    state.fetch_reading.remove(&session);
                                    state.fetch_stale.remove(&session);
                                }
                                shared.update(|m| {
                                    record_view_fetches(
                                        m,
                                        ids.into_iter().map(|id| (id, ViewFetchOutcome::Failed)),
                                    );
                                });
                            }
                        }
                    }
                    event = control.next_event() => {
                        let event = event?;
                        if prompt::PromptState::is_event(&event) {
                            state.prompt_event(&mut control, shared, event).await?;
                            continue;
                        }
                        // Answered at once, even while an action waits: it is that action's.
                        if event.name == relay::EVENT {
                            state.relay_event(&mut control, event).await?;
                            continue;
                        }
                        if exclusive {
                            deferred_events.push_back(event);
                            continue;
                        }
                        busy_since = Some(Instant::now());
                        handle_event(
                            event,
                            &mut control,
                            shared,
                            &mut workers,
                            &mut state,
                            &mut sweep,
                            &keymap,
                            &mut server_reads,
                            &mut hosts_reads,
                        )
                        .await?;
                        state.prune(&shared.model.lock().expect("host model"));
                        reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                        metadata_due = true;
                    }
                    error = crate::ssh::closed(&mut tunnel) => return Err(error),
                    command = async {
                        if queued_ready {
                            Ok(deferred_commands.pop_front().expect("ready front"))
                        } else {
                            commands.recv_async().await
                        }
                    } => {
                        // Closing is best effort: the Shutdown is spent, so a server already
                        // gone must not send the worker into a reconnect.
                        let Ok(mut command) = command else { let _ = control.close().await; return Ok(AttemptEnd::Quit); };
                        if matches!(command, HostCommand::Shutdown) { let _ = control.close().await; return Ok(AttemptEnd::Quit); }
                        if forwards.handle(&command) { continue; }
                        if let HostCommand::TunnelTicket {
                            epoch,
                            session,
                            block,
                            data_ref,
                            reply,
                        } = command
                        {
                            if exclusive {
                                deferred_commands.push_back(HostCommand::TunnelTicket {
                                    epoch,
                                    session,
                                    block,
                                    data_ref,
                                    reply,
                                });
                            } else {
                                tunnels::Manager::ticket_reply(
                                    &mut control,
                                    shared,
                                    epoch,
                                    session,
                                    block,
                                    data_ref,
                                    reply,
                                )
                                .await?;
                            }
                            continue;
                        }
                        // Never behind an input fence, which a later Reconnect passes.
                        if let HostCommand::PauseRetries(pause) = command {
                            paused = pause && ssh.is_some();
                            continue;
                        }
                        if matches!(command, HostCommand::Reconnect) { return Ok(AttemptEnd::Reconnect); }
                        if let HostCommand::Prompts(enabled) = command {
                            prompts_enabled = enabled;
                            state.prompts_enabled = enabled;
                            if !enabled { state.prompts.disable(&mut control, shared).await?; }
                            continue;
                        }
                        if let HostCommand::PromptReply { epoch, call_id, answer } = command {
                            state.prompts.answer(&mut control, shared, epoch, call_id, answer).await?;
                            continue;
                        }
                        if let HostCommand::ClipboardFocus(focused) = command {
                            shared.update(|m| {
                                m.clipboard_background = !focused;
                                m.clipboard = None;
                            });
                            continue;
                        }
                        if matches!(command, HostCommand::Visibility(_) | HostCommand::VisibleWindows(_)) {
                            // Visibility does not wait on input itself, but may not overtake an older
                            // value already queued behind an input fence.
                            if exclusive || blocked_front {
                                deferred_commands.push_back(command);
                            } else {
                                let visible = match command {
                                    HostCommand::Visibility(visible) => selected_visibility(visible),
                                    HostCommand::VisibleWindows(visible) => visible,
                                    _ => unreachable!(),
                                };
                                apply_visibility(
                                    visible,
                                    &endpoint,
                                    shared,
                                    &sender,
                                    &mut workers,
                                    &mut state,
                                );
                                metadata_due = true;
                            }
                            continue;
                        }
                        if let HostCommand::ForgetPairingLink { epoch } = command {
                            let live_epoch = shared.model.lock().expect("host model").connection_epoch;
                            if epoch == live_epoch { pairing_change.forget(shared); }
                            continue;
                        }
                        if let HostCommand::WatchPairing { epoch, enabled } = command {
                            let live_epoch = shared.model.lock().expect("host model").connection_epoch;
                            if epoch == live_epoch { pairing_change.watch(enabled); }
                            continue;
                        }
                        if exclusive || blocked_front || !inputs.admits(&command, shared) {
                            deferred_commands.push_back(command);
                            continue;
                        }
                        let command_started = Instant::now();
                        if !matches!(command, HostCommand::Terminal { .. }) {
                            busy_since = Some(command_started);
                        }
                        if let HostCommand::Action {
                            generation,
                            request,
                            window,
                        } = command
                        {
                            let Some(tab) = prepare_action(
                                &mut control,
                                shared,
                                &mut state,
                                &mut sweep,
                                &request,
                                window,
                            )
                            .await?
                            else {
                                continue;
                            };
                            state.prompts.expire(shared);
                            let prompt_deadline = state.prompts.deadline();
                            state
                                .actions
                                .start(
                                    &mut control,
                                    shared,
                                    generation,
                                    *request,
                                    prompt_deadline,
                                    tab,
                                    None,
                                )
                                .await?;
                            continue;
                        }
                        if let HostCommand::HomeAction(action) = command {
                            let relay::HomeAction {
                                generation,
                                epoch,
                                mut request,
                                window,
                                home,
                            } = *action;
                            if epoch != shared.model.lock().expect("host model").connection_epoch {
                                shared.update(|m| m.notice = Some(HOME_ACTION_STALE.into()));
                                continue;
                            }
                            // One at a time: a second waits behind the first while it holds
                            // typing, and is refused only once a question let typing go on.
                            if state.hold.active() {
                                shared.update(|m| m.notice = Some(HOME_ACTION_BUSY.into()));
                                continue;
                            }
                            let Some(tab) = prepare_action(
                                &mut control,
                                shared,
                                &mut state,
                                &mut sweep,
                                &request,
                                window,
                            )
                            .await?
                            else {
                                continue;
                            };
                            let token = relay::token();
                            request.servers =
                                vec![rexrs::api::client::Server::new(home.name.clone(), token.clone())];
                            request.server = Some(home.name.clone());
                            let held = relay::Held {
                                generation,
                                session: request.session_id.clone(),
                                block: request.block_id.clone(),
                                tab,
                            };
                            let link = state.hold.start(token, home.name, held);
                            let relayed = relay::Relayed {
                                generation,
                                epoch: home.epoch,
                                request,
                                link,
                            };
                            if home
                                .commands
                                .send(HostCommand::RelayedAction(Box::new(relayed)))
                                .is_err()
                            {
                                // The hold ends at once: its other end is gone.
                                shared.update(|m| m.notice = Some(HOME_ACTION_LOST.into()));
                            }
                            continue;
                        }
                        if let HostCommand::RelayedAction(relayed) = command {
                            let relay::Relayed {
                                generation,
                                epoch,
                                request,
                                link,
                            } = *relayed;
                            // The host stopped waiting (its limit or its connection): the
                            // action is never sent late.
                            if link.closed() {
                                continue;
                            }
                            if epoch != shared.model.lock().expect("host model").connection_epoch {
                                link.send(relay::ToHost::Done(Err(HOME_ACTION_RECONNECTED.into())));
                                continue;
                            }
                            state.prompts.expire(shared);
                            let prompt_deadline = state.prompts.deadline();
                            state
                                .actions
                                .start(
                                    &mut control,
                                    shared,
                                    generation,
                                    request,
                                    prompt_deadline,
                                    None,
                                    Some(link),
                                )
                                .await?;
                            continue;
                        }
                        if let HostCommand::SshAgent { socket, .. } = command {
                            ssh_auth_sock = socket;
                            continue;
                        }
                        if let HostCommand::StopServer { epoch } = command {
                            if epoch != shared.model.lock().expect("host model").connection_epoch {
                                shared.update(|m| m.notice = Some("Stop not sent: the connection changed. Review Stop server again.".into()));
                                continue;
                            }
                            let rev = control.welcome().api_revision;
                            if rev < STOP_SERVER_MIN_API_REVISION {
                                shared.update(|m| {
                                    m.notice = Some(format!(
                                        "Stop server requires Rex Server API revision {STOP_SERVER_MIN_API_REVISION} or newer (this host negotiated revision {rev})."
                                    ));
                                    m.server_stop_result = m.notice.clone();
                                });
                                continue;
                            }
                            match request(&mut control, "server.stop", json!({})).await {
                                Ok(_) => {
                                    shared.update(|m| {
                                        m.notice = Some(STOP_ACCEPTED.into());
                                        m.server_stop_result = m.notice.clone();
                                    });
                                    // The API replies before shutdown and asks the caller to close.
                                    let _ = control.close().await;
                                    return Ok(AttemptEnd::Stopped);
                                }
                                Err(error) => {
                                    let api = error.downcast_ref::<rexrs::Error>().and_then(|e| e.api());
                                    let message = api.map(|e| crate::download::display_text(&e.to_string()));
                                    shared.update(|m| {
                                        m.notice = Some(message.map_or_else(
                                            || "Could not confirm server stop: the connection dropped or did not reply. Check the host before trying again. Nothing was retried.".into(),
                                            |message| format!("Could not stop server: {message}. Nothing was retried.")));
                                        m.server_stop_result = m.notice.clone();
                                    });
                                    if api.is_none() { return Err(error); }
                                }
                            }
                            continue;
                        }
                        if let HostCommand::ReloadConfig { epoch } = command {
                            if epoch != shared.model.lock().expect("host model").connection_epoch {
                                shared.update(|m| m.config_reloads.push(ConfigReload::NotSent));
                                continue;
                            }
                            // The request Reload config has always sent, with no session: one
                            // attempt. Its outcome is the only word of it; a dropped connection
                            // is said there too, not again as this host's notice.
                            match request(&mut control, "server.config_reload", json!({})).await {
                                Ok(reply) => {
                                    after_request(&mut control, shared, &mut workers, &mut state, &mut sweep, None).await?;
                                    shared.update(|m| m.config_reloads.push(ConfigReload::reloaded(&reply)));
                                }
                                Err(error) => {
                                    let api = error.downcast_ref::<rexrs::Error>().and_then(|e| e.api());
                                    let Some(api) = api else {
                                        shared.update(|m| m.config_reloads.push(ConfigReload::Lost));
                                        return Err(error);
                                    };
                                    let message = crate::download::display_text(&api.to_string());
                                    shared.update(|m| m.config_reloads.push(ConfigReload::Refused(message)));
                                }
                            }
                            // What every other request's answer leads to, as before.
                            ports::reconcile_selected(shared, &mut state);
                            program_resume::reconcile_selected(shared, &mut state);
                            state.prune(&shared.model.lock().expect("host model"));
                            reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                            metadata_due = true;
                            continue;
                        }
                        if let HostCommand::Tailscale { epoch, action } = command {
                            tailscale_change.start(&mut control, shared, epoch, action).await?;
                            continue;
                        }
                        let pairing = match &command {
                            HostCommand::OpenPairing { epoch } => Some((*epoch, pairing::Action::Open)),
                            HostCommand::ClosePairing { epoch } => Some((*epoch, pairing::Action::Close)),
                            HostCommand::ConfirmPairing { epoch, device_id } => Some((*epoch, pairing::Action::Confirm(device_id.clone()))),
                            HostCommand::RejectPairing { epoch, device_id } => Some((*epoch, pairing::Action::Reject(device_id.clone()))),
                            HostCommand::RemovePairedDevice { epoch, device_id } => Some((*epoch, pairing::Action::Remove(device_id.clone()))),
                            _ => None,
                        };
                        if let Some((epoch, action)) = pairing {
                            pairing_change.start(&mut control, &mut server_reads, shared, epoch, action, ssh.is_some() || configured.starts_with("unix://") || configured.starts_with("npipe://")).await?;
                            continue;
                        }
                        if let HostCommand::ResizeLayer {
                            epoch,
                            session,
                            layer,
                            bounds,
                            raise_first,
                        } = command
                        {
                            let live_epoch = shared.model.lock().expect("host model").connection_epoch;
                            if epoch != live_epoch {
                                shared.update(|m| {
                                    m.notice = Some(crate::layers::Blocked::ChangedDuringDrag.sentence());
                                });
                                continue;
                            }
                            let rev = control.welcome().api_revision;
                            if rev < crate::layers::MIN_API_REVISION {
                                shared.update(|m| {
                                    m.notice = Some(crate::layers::Blocked::OldServer(rev).sentence());
                                });
                                continue;
                            }
                            let Some(bounds) = crate::layers::sendable(bounds) else {
                                continue;
                            };
                            let outcome: Result<()> = async {
                                if raise_first {
                                    request(
                                        &mut control,
                                        "session.raise_layer",
                                        json!({"session_id": session, "layer_id": layer}),
                                    )
                                    .await?;
                                }
                                request(
                                    &mut control,
                                    "session.resize_layer",
                                    json!({"session_id": session, "layer_id": layer, "bounds": bounds}),
                                )
                                .await?;
                                after_request(
                                    &mut control,
                                    shared,
                                    &mut workers,
                                    &mut state,
                                    &mut sweep,
                                    Some(&session),
                                )
                                .await
                            }
                            .await;
                            if let Err(error) = outcome {
                                shared.update(|m| m.notice = Some(format!("{error:#}")));
                                if !matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) {
                                    return Err(error);
                                }
                            }
                            state.prune(&shared.model.lock().expect("host model"));
                            reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                            metadata_due = true;
                            continue;
                        }
                        if let HostCommand::Keymap(new) = command {
                            keymap.declare(shared, new);
                            keymap.refresh(&mut control, shared).await;
                            continue;
                        }
                        if let HostCommand::MergedKeymap(new) = command {
                            keymap::refresh_merged(&mut control, shared, keymap.merge(new)).await;
                            continue;
                        }
                        if let HostCommand::DropMergedKeymap { for_host } = command {
                            keymap.drop_merge(shared, for_host);
                            continue;
                        }
                        if let HostCommand::PrefetchViews(sessions) = command { prefetch.set_eligible(sessions); continue; }
                        if let HostCommand::FetchView { id, epoch, deadline, session } = command {
                            let (live_epoch, already_loaded, listed) = {
                                let m = shared.model.lock().expect("host model");
                                (
                                    m.connection_epoch,
                                    m.views.contains_key(&session),
                                    m.sessions.iter().any(|s| s.session_id == session),
                                )
                            };
                            if epoch != live_epoch {
                                continue;
                            }
                            if already_loaded {
                                shared.update(|m| record_view_fetches(m, [(id, ViewFetchOutcome::Loaded)]));
                                continue;
                            }
                            if !listed {
                                shared.update(|m| record_view_fetches(m, [(id, ViewFetchOutcome::NotFound)]));
                                continue;
                            }
                            if Instant::now() >= deadline {
                                shared.update(|m| record_view_fetches(m, [(id, ViewFetchOutcome::Failed)]));
                                continue;
                            }
                            if view_fetches.start(&mut control, id, deadline, session.clone()).await? {
                                state.fetch_reading.insert(session);
                            } else {
                                shared.update(|m| record_view_fetches(m, [(id, ViewFetchOutcome::Failed)]));
                            }
                            continue;
                        }
                        if let HostCommand::Identify = command {
                            server_reads.want();
                            let stale = shared.model.lock().expect("host model").server_info.tailscale_stale;
                            server_reads.start(&mut control, stale).await?;
                            continue;
                        }
                        if let HostCommand::WatchSharedHosts = command {
                            let retryable = shared
                                .model
                                .lock()
                                .expect("host model")
                                .shared
                                .retryable();
                            hosts_reads.watch(&mut control, retryable).await?;
                            continue;
                        }
                        if let HostCommand::WatchPorts { epoch, session } = command {
                            if epoch == shared.model.lock().expect("host model").connection_epoch {
                                ports::watch(&mut control, shared, &mut state, session).await?;
                            }
                            continue;
                        }
                        if let HostCommand::ReadPorts { epoch, session } = command {
                            if epoch == shared.model.lock().expect("host model").connection_epoch {
                                ports::read_once(&mut control, shared, &mut state, &session).await?;
                            }
                            continue;
                        }
                        if let HostCommand::WatchProgramResume { epoch, session } = command {
                            if epoch == shared.model.lock().expect("host model").connection_epoch {
                                program_resume::watch(&mut control, shared, &mut state, session).await?;
                            }
                            continue;
                        }
                        if let HostCommand::PutSharedHost { id, epoch, host } = command {
                            hosts::execute_put(&mut control, shared, &mut hosts_reads, id, epoch, host).await?;
                            continue;
                        }
                        if let HostCommand::RemoveSharedHost { id, epoch, host_id } = command {
                            hosts::execute_remove(&mut control, shared, &mut hosts_reads, id, epoch, host_id).await?;
                            continue;
                        }
                        if let HostCommand::Upload { session, block, files } = command {
                            if let Err(error) = upload(&mut control, shared, &endpoint, &session, &block, files).await {
                                shared.update(|m| m.notice = Some(format!("Upload failed: {error:#}")));
                                if !matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_)) | None) { return Err(error); }
                            }
                            continue;
                        }
                        if let HostCommand::ListDir(request) = command {
                            directory_reads.start(&mut control, shared, *request).await?;
                            continue;
                        }
                        if let HostCommand::CheckEmptySession { epoch, session, deadline } = command {
                            session_close_checks.start(&mut control, shared, epoch, session, deadline).await?;
                            continue;
                        }
                        if let HostCommand::Download(request) = command {
                            downloads.start(&mut control, shared, &endpoint, *request, crate::download::new_ref).await?;
                            continue;
                        }
                        if let HostCommand::DownloadConfirm(id) = command { downloads.signal(id, downloads::Signal::Confirm); continue; }
                        if let HostCommand::DownloadCancel(id) = command { downloads.signal(id, downloads::Signal::Cancel); continue; }
                        if let HostCommand::Navigate { id, deadline, .. } = &command
                            && Instant::now() >= *deadline
                        {
                            shared.update(|m| {
                                m.navigation_result = Some((*id, false));
                                m.notice = Some("Navigation expired before it could be sent. Try again.".into());
                            });
                            continue;
                        }
                        if let HostCommand::ReverseFocusHistory { epoch, id, deadline, .. } = &command
                            && Instant::now() >= *deadline
                        {
                            focus_history::expire(shared, *epoch, *id);
                            continue;
                        }
                        if matches!(
                            command,
                            HostCommand::Select(_)
                                | HostCommand::RestoreSelected(_)
                                | HostCommand::Navigate { .. }
                                | HostCommand::CreateSession { .. }
                                | HostCommand::ReverseFocusHistory { .. }
                        ) {
                            preferred = None;
                        }
                        if let HostCommand::Terminal { session, block, command } = &mut command {
                            coalesce_terminal_command(
                                session,
                                block,
                                command,
                                &mut deferred_commands,
                                &commands,
                            );
                            // The scan can stop at a pause, which must not wait behind a fence.
                            if let Some(&HostCommand::PauseRetries(pause)) = deferred_commands.back() {
                                forwards.handle(&HostCommand::PauseRetries(pause));
                                paused = pause && ssh.is_some();
                                deferred_commands.pop_back();
                            }
                        }
                        let navigation = match &command { HostCommand::Navigate { id, .. } => Some(*id), _ => None };
                        let outcome = handle_command(
                            command,
                            &mut control,
                            shared,
                            &mut workers,
                            &mut state,
                            &mut sweep,
                            &mut inputs,
                            &mut theme,
                        )
                        .await;
                        if let Some(id) = navigation {
                            shared.update(|m| m.navigation_result = Some((id, outcome.is_ok())));
                        }
                        let effect = match outcome {
                            Ok(effect) => effect,
                            Err(error) => {
                                shared.update(|m| m.notice = Some(format!("{error:#}")));
                                if !matches!(error.downcast_ref::<rexrs::Error>(), Some(rexrs::Error::Api(_))) { return Err(error); }
                                CommandEffect::Full
                            }
                        };
                        if effect != CommandEffect::None
                            || command_started.elapsed() >= Duration::from_millis(5)
                        {
                            busy_since = Some(command_started);
                        }
                        match effect {
                            CommandEffect::None => {}
                            CommandEffect::Claimed => {
                                metadata_due = true;
                            }
                            CommandEffect::Full => {
                                ports::reconcile_selected(shared, &mut state);
                                program_resume::reconcile_selected(shared, &mut state);
                                state.prune(&shared.model.lock().expect("host model"));
                                reconcile(&endpoint, shared, &sender, &mut workers, &state, false);
                                metadata_due = true;
                            }
                        }
                    }
                }
            }
        }.await;
        tunnel = None;
        // The same for an attempt that failed before it connected: what is queued by now was
        // asked for while it ran.
        let mut during_attempt = if !held && !shared.model.lock().expect("host model").connected {
            deferred_commands.len() + commands.len()
        } else {
            0
        };
        tailscale::connection_lost(shared);
        pairing::connection_lost(shared);
        if matches!(result, Ok(AttemptEnd::Quit)) {
            deferred_commands.clear();
            shared.update(|m| {
                m.prompt_events.clear();
                m.actions_in_flight = 0;
            });
            return Ok(());
        }
        shared.update(|m| {
            m.performs.clear();
            m.view_fetches.clear();
            m.ssh_problem = result
                .as_ref()
                .err()
                .and_then(crate::ssh::Problem::from_error);
            m.retries_paused = paused && !matches!(result, Ok(AttemptEnd::Reconnect));
        });
        shared.status(
            match &result {
                Ok(AttemptEnd::Held) => String::new(),
                Ok(AttemptEnd::Stopped) if paused => String::new(),
                Err(e) => format!("Disconnected · {e:#}"),
                _ => "Reconnecting…".into(),
            },
            false,
        );
        if !shared
            .model
            .lock()
            .expect("host model")
            .visible_windows
            .is_empty()
        {
            retain_visible_workers(shared, &mut workers, &HashSet::new());
        }
        // A paused host asked to reconnect while it was connected makes its one attempt now.
        let mut retry_now = paused && matches!(result, Ok(AttemptEnd::Reconnect));
        let mut delay = None;
        loop {
            // Settle the older, deferred work before reading newer commands or starting
            // the retry timer. Drain the channel again at the end so nothing is replayed.
            let (command, in_backoff) = if let Some(command) = deferred_commands.pop_front() {
                (command, false)
            } else if retry_now {
                let Ok(command) = commands.try_recv() else {
                    break;
                };
                (command, false)
            } else {
                if !paused && delay.is_none() {
                    retry += 1;
                    delay = Some(Box::pin(tokio::time::sleep(Duration::from_secs(
                        (1_u64 << retry.min(3)).min(8),
                    ))));
                }
                tokio::select! {
                    // No timer runs while paused: only a command ends the wait.
                    Some(()) = async { delay.as_mut()?.await; Some(()) } => {
                        retry_now = true;
                        continue;
                    }
                    changed = async { relay.as_mut()?.changed().await.ok() }, if relay.is_some() => {
                        match changed {
                            None => relay = None,
                            Some(()) => {
                                let offered = relay.as_mut().is_some_and(|r| r.borrow_and_update().is_some());
                                if offered {
                                    retry = 0;
                                    retry_now = true;
                                }
                            }
                        }
                        continue;
                    }
                    command = commands.recv_async() => {
                        let Ok(command) = command else { return Ok(()); };
                        (command, true)
                    }
                }
            };
            let asked_during_attempt = during_attempt > 0;
            during_attempt = during_attempt.saturating_sub(1);
            if forwards.handle(&command) {
                continue;
            }
            match command {
                HostCommand::Shutdown => return Ok(()),
                HostCommand::Reconnect if paused && asked_during_attempt => {}
                HostCommand::Reconnect => retry_now = true,
                HostCommand::PauseRetries(pause) => {
                    let pause = pause && ssh.is_some();
                    if pause != paused {
                        paused = pause;
                        delay = None;
                        retry = 0;
                        retry_now = !pause;
                        shared.update(|m| m.retries_paused = pause);
                    }
                }
                HostCommand::Select(id) | HostCommand::RestoreSelected(id) => {
                    // Shown now, attached on reconnect: a later wake must not bring back the
                    // selection this replaced.
                    shared.update(|m| {
                        if m.sessions.iter().any(|s| s.session_id == id) {
                            m.selected = Some(id.clone());
                        }
                    });
                    preferred = Some(id);
                }
                HostCommand::Navigate { id, .. } => reject_navigation(shared, id),
                HostCommand::Visibility(visible) => shared.update(|m| store_visibility(m, selected_visibility(visible))),
                HostCommand::VisibleWindows(visible) => shared.update(|m| store_visibility(m, visible)),
                HostCommand::ClipboardFocus(focused) => shared.update(|m| {
                    m.clipboard_background = !focused;
                    m.clipboard = None;
                }),
                HostCommand::PrefetchViews(sessions) => prefetch.set_eligible(sessions),
                HostCommand::Theme(new) => theme = new,
                HostCommand::SshAgent { socket, wake_auth_retry } => {
                    ssh_auth_sock = socket;
                    if in_backoff
                        && wake_auth_retry
                        && !paused
                        && ssh.is_some()
                        && shared.model.lock().expect("host model").ssh_problem
                            == Some(crate::ssh::Problem::AuthFailed)
                    {
                        retry = 0;
                        retry_now = true;
                    }
                }
                HostCommand::Keymap(new) => keymap.declare(shared, new),
                // Kept for the next connection, which asks for it after the base keymap.
                HostCommand::MergedKeymap(new) => {
                    keymap.merge(new);
                }
                HostCommand::DropMergedKeymap { for_host } => keymap.drop_merge(shared, for_host),
                HostCommand::Prompts(enabled) => prompts_enabled = enabled,
                HostCommand::Identify => server_reads.want(),
                HostCommand::WatchSharedHosts => hosts_reads.want(),
                HostCommand::PutSharedHost { id, epoch, .. } => hosts::reject_write(
                    shared,
                    id,
                    epoch,
                    hosts::WriteKind::Put,
                    "disconnected",
                    if in_backoff {
                        "Shared host change not sent while disconnected. Try again after reconnecting."
                    } else {
                        "Shared host change not sent: the connection dropped first. Try again after reconnecting."
                    },
                ),
                HostCommand::RemoveSharedHost { id, epoch, .. } => hosts::reject_write(
                    shared,
                    id,
                    epoch,
                    hosts::WriteKind::Remove,
                    "disconnected",
                    if in_backoff {
                        "Shared host removal not sent while disconnected. Try again after reconnecting."
                    } else {
                        "Shared host removal not sent: the connection dropped first. Try again after reconnecting."
                    },
                ),
                HostCommand::Ticket { reply, .. } => {
                    let _ = reply.send(Err("Host is reconnecting".into()));
                }
                HostCommand::TunnelTicket { reply, .. } => {
                    let _ = reply.send(Err("Host is reconnecting".into()));
                }
                HostCommand::Terminal { session, block, command } => {
                    if !dispatch_disconnected_terminal(&mut workers, &session, &block, command, in_backoff)
                        && in_backoff
                    {
                        shared.update(|m| {
                            m.notice = Some(
                                "Action not sent while disconnected. Try it again after reconnecting.".into(),
                            );
                        });
                    }
                }
                HostCommand::ListDir(request) => {
                    directory::finish(shared, &request, Err(directory::Failure::Disconnected))
                }
                HostCommand::Download(request) => {
                    downloads::refuse(shared, *request, crate::download::Failure::Disconnected)
                }
                // Confirmed, but the connection failed before it was read: say so, since
                // the dialog has already closed.
                HostCommand::StopServer { .. } if !in_backoff => shared.update(|m| {
                    m.notice = Some(
                        "Stop not sent: the connection dropped first. Check the host before trying again. Nothing was retried."
                            .into(),
                    );
                    m.server_stop_result = m.notice.clone();
                }),
                HostCommand::Tailscale { .. } => tailscale::reject(shared, in_backoff),
                HostCommand::OpenPairing { .. }
                | HostCommand::ClosePairing { .. }
                | HostCommand::ConfirmPairing { .. }
                | HostCommand::RejectPairing { .. }
                | HostCommand::RemovePairedDevice { .. } => shared.update(|m| {
                    m.pairing_in_flight = false;
                    m.pairing_result = Some("Pairing action not sent while disconnected.".into());
                }),
                HostCommand::WatchPairing { .. } | HostCommand::ForgetPairingLink { .. } => {},
                HostCommand::ReloadConfig { .. } => {
                    shared.update(|m| m.config_reloads.push(ConfigReload::NotSent));
                }
                HostCommand::ResizeLayer { .. } => shared.update(|m| {
                    m.notice = Some(crate::layers::Blocked::NotConnected.sentence());
                }),
                HostCommand::UndoClose { .. } => shared.update(|m| {
                    m.notice = Some(UNDO_CLOSE_DISCONNECTED.into());
                }),
                HostCommand::ReverseFocusHistory { epoch, .. } => {
                    if in_backoff
                        && epoch == shared.model.lock().expect("host model").connection_epoch
                    {
                        shared.update(|m| {
                            m.notice = Some(FOCUS_HISTORY_DISCONNECTED_NOTICE.into());
                        });
                    }
                }
                HostCommand::CreateTunnel { .. }
                | HostCommand::TakeoverTunnel { .. }
                | HostCommand::CloseTunnel { .. } => shared.update(|m| {
                    let message = "Forward action not sent while disconnected. Try it again after reconnecting.";
                    m.tunnels_error = Some(message.into());
                    m.notice = Some(message.into());
                }),
                HostCommand::WatchTunnels { .. } | HostCommand::RefreshTunnels { .. } => {}
                HostCommand::Claim { .. }
                | HostCommand::PerformReply { .. }
                | HostCommand::PromptReply { .. }
                | HostCommand::FetchView { .. }
                | HostCommand::CheckEmptySession { .. }
                | HostCommand::Close { epoch: Some(_), .. }
                | HostCommand::WatchPorts { .. }
                | HostCommand::ReadPorts { .. }
                | HostCommand::WatchProgramResume { .. }
                | HostCommand::DownloadConfirm(_)
                | HostCommand::DownloadCancel(_)
                // Dropping it ends the session host's hold, which tells the person.
                | HostCommand::RelayedAction(_) => {}
                _ if in_backoff => shared.update(|m| {
                    m.notice = Some("Action not sent while disconnected. Try it again after reconnecting.".into());
                }),
                _ => {}
            }
        }
    }
}

/// Rex says its Tailscale status changed: treat the cached Tailscale status as out of date
/// for changes that depend on it until a status read answers, and read it again now, or
/// once the reads start on this connection.
async fn tailscale_changed(
    control: &mut Client,
    shared: &Shared,
    server_reads: &mut server_info::Reader,
) -> Result<()> {
    shared.update(|m| m.server_info.tailscale_stale = true);
    server_reads.reread_status(control).await?;
    Ok(())
}

fn reject_navigation(shared: &Shared, id: u64) {
    shared.update(|m| {
        m.navigation_result = Some((id, false));
        m.notice =
            Some("Navigation not sent while disconnected. Try again after reconnecting.".into());
    });
}

/// Local terminal commands handled while control is disconnected or in reconnect backoff.
/// Every dispatch requires the worker to still belong to `session`, so queued commands
/// addressed to a pre-transfer session never touch a rebound worker.
/// Returns `true` when the command was handled (including stale-session drops for these
/// local commands), `false` for server-bound terminal commands that need control.
fn dispatch_disconnected_terminal(
    workers: &mut HashMap<String, PaneWorker>,
    session: &str,
    block: &str,
    command: Command,
    in_backoff: bool,
) -> bool {
    if matches!(command.untracked(), Command::ClipboardReply { .. }) {
        // Stale or disconnected clipboard replies are silently dropped and never retried.
        return true;
    }
    if in_backoff {
        if let Command::Selection(input) = command {
            if let Some(worker) = workers.get(block).filter(|w| w.session == session) {
                let _ = worker.commands.send(DataCommand::Selection(input));
            }
            return true;
        }
        if let Command::Resize(a, b, c, d) = command.untracked() {
            if let Some(worker) = workers.get_mut(block).filter(|w| w.session == session) {
                worker.size = Some((*a, *b, *c, *d));
            }
            return true;
        }
    }
    forward_search(workers, session, block, &command)
}

/// Search and prompt navigation run on the pane's own terminal, so they need no server.
/// Cursor defaults are local drawing policy too. All reach the pane's worker even while
/// the host reconnects.
/// False for any other command.
fn forward_search(
    workers: &HashMap<String, PaneWorker>,
    session: &str,
    block: &str,
    command: &Command,
) -> bool {
    let command = match command {
        Command::Search(needle) => DataCommand::Search(needle.clone()),
        Command::SearchStep(older) => DataCommand::SearchStep(*older),
        Command::PromptStep(older) => DataCommand::PromptStep(*older),
        Command::CursorStyle(shape) => DataCommand::CursorStyle(*shape),
        Command::CopyMode(input) => DataCommand::CopyMode(*input),
        _ => return false,
    };
    if let Some(worker) = workers.get(block).filter(|w| w.session == session) {
        let _ = worker.commands.send(command);
    }
    true
}

/// Reserves every file of one drop or paste as a batch, then streams them off the control
/// loop. Nothing is retried: a failure leaves nothing typed and nothing on the server.
async fn upload(
    control: &mut Client,
    shared: &Shared,
    endpoint: &str,
    session: &str,
    block: &str,
    files: Vec<crate::upload::File>,
) -> Result<()> {
    use crate::upload;
    if files.is_empty() {
        return Ok(());
    }
    anyhow::ensure!(
        shared
            .model
            .lock()
            .expect("host model")
            .is_terminal_creator(session, block),
        "this pane is not a terminal"
    );
    anyhow::ensure!(
        control.welcome().api_revision >= upload::MIN_API_REVISION,
        "this host's Rex server is too old to receive files; update Rex there"
    );
    let sizes = files
        .iter()
        .map(upload::File::size)
        .collect::<Result<Vec<_>>>()?;
    let batch = if files.len() > 1 {
        Some(upload::new_uuid()?)
    } else {
        None
    };
    let mut tickets = Vec::with_capacity(files.len());
    for (index, (file, size)) in files.iter().zip(&sizes).enumerate() {
        let mut begin = rexrs::api::terminal::UploadBegin::new(
            format!("upload:{}", upload::new_uuid()?),
            file.name.clone(),
            i64::try_from(*size).context("file too large")?,
        );
        if let Some(batch) = &batch {
            begin = begin
                .batch(batch.clone())
                .index(index as i64)
                .count(files.len() as i64);
        }
        let reply = tokio::time::timeout(
            Duration::from_secs(8),
            control.call(begin.on(session.to_owned(), block.to_owned())),
        )
        .await
        .context("Rex request timed out; upload was not retried")??;
        tickets.push(reply.ticket);
    }
    let shared = shared.clone();
    let endpoint = endpoint.to_owned();
    tokio::task::spawn_local(async move {
        let sends = files
            .iter()
            .zip(&tickets)
            .zip(&sizes)
            .map(|((file, ticket), size)| {
                upload::send(&shared.dial, &endpoint, ticket, file, *size)
            });
        let failed = futures_util::future::join_all(sends)
            .await
            .into_iter()
            .find_map(Result::err);
        if let Some(error) = failed {
            shared.update(|m| m.notice = Some(format!("Upload failed: {error:#}")));
        }
    });
    Ok(())
}

/// Clear a successful request's notice and reconcile its session, which may have ended.
async fn after_request(
    control: &mut Client,
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    session: Option<&str>,
) -> Result<()> {
    shared.update(|m| m.notice = None);
    if let Some(id) = session {
        // Destroying a session, or closing its last tab, ends it: nothing to re-read.
        match refresh_for_event(control, shared, state, sweep, id).await {
            Err(error)
                if matches!(
                    error.downcast_ref::<rexrs::Error>(),
                    Some(rexrs::Error::Api(rexrs::ApiError::SessionNotFound { .. }))
                ) =>
            {
                remove_session(shared, workers, state, sweep, id)
            }
            result => result?,
        }
    }
    Ok(())
}

/// Refresh a cached `TransferWindow` destination before the source so moved blocks stay present
/// in a cached view across the source's `replace_view`. Uses `session.attach` when already
/// attached (preserving focus history) and read-only `session.view` otherwise, including when
/// the destination is an unattached visible workspace slot that `refresh_for_event` would skip.
async fn refresh_transfer_destination(
    control: &mut Client,
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    id: &str,
) -> Result<()> {
    let result = if state.attached.contains(id) {
        refresh_background(control, shared, state, sweep, id).await
    } else {
        refresh(control, shared, state, sweep, id).await
    };
    match result {
        Err(error)
            if matches!(
                error.downcast_ref::<rexrs::Error>(),
                Some(rexrs::Error::Api(rexrs::ApiError::SessionNotFound { .. }))
            ) =>
        {
            remove_session(shared, workers, state, sweep, id);
            Ok(())
        }
        result => result,
    }
}

/// Requests that act on the session's active tab as the server knows it. The server is told
/// this client's tab first when another client moved it.
const RELATIVE_TO_ACTIVE_TAB: [&str; 5] = [
    "session.focus_direction",
    "session.focus_next_pane",
    "session.focus_previous_pane",
    "session.focus_next_window",
    "session.focus_previous_window",
];

/// This client's requests that may move the server's active tab without naming where. When
/// one does, this client shows the tab it moved to. Requests that name a tab or a block are
/// resolved from what they name instead ([`tab_choice`]).
const MAY_MOVE_ACTIVE_TAB: [&str; 3] = [
    "session.swap_blocks",
    "session.focus_next_window",
    "session.focus_previous_window",
];

/// Before a config action, show the server this client's tab (or the focused workspace
/// slot's tab when one is on screen) and note where it was: a config action acts on the
/// server's active tab and may switch it. None when the action must not be sent, because
/// that failed or the server still names another tab (it would act on a tab this client
/// does not show); the notice says so. A block action needs no tab.
async fn prepare_action(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    request: &rexrs::api::client::Action,
    window: ActionWindow,
) -> Result<Option<Option<actions::TabWatch>>> {
    let refuse = || {
        shared.update(|m| m.notice = Some(ACTION_NOT_ALIGNED.into()));
        Ok(None)
    };
    let target = match window {
        ActionWindow::Unresolved => return refuse(),
        ActionWindow::Tab(target_window) => Some(target_window),
        ActionWindow::Session => None,
    };
    let session = match request.session_id.clone() {
        Some(session) if !request.action.contains('.') => session,
        _ => return Ok(Some(None)),
    };
    let api = |error: &anyhow::Error| {
        matches!(
            error.downcast_ref::<rexrs::Error>(),
            Some(rexrs::Error::Api(_))
        )
    };
    let target = target.or_else(|| {
        let m = shared.model.lock().expect("host model");
        (m.selected.as_deref() == Some(session.as_str()))
            .then(|| m.foreground_window.clone())
            .flatten()
    });
    let (expected, aligned) = if let Some(target_window) = target {
        let ok =
            match align_server_window_to(control, shared, state, sweep, &session, &target_window)
                .await
            {
                Ok(ok) => ok,
                Err(error) if api(&error) => false,
                Err(error) => return Err(error),
            };
        (Some(target_window), ok)
    } else {
        let wanted = shared
            .model
            .lock()
            .expect("host model")
            .drifted_tab(&session);
        let aligned = match align_server_window(control, shared, state, sweep, &session).await {
            Ok(_) => true,
            Err(error) if api(&error) => false,
            Err(error) => return Err(error),
        };
        (wanted, aligned)
    };
    let moved = expected.is_some_and(|wanted| {
        shared
            .model
            .lock()
            .expect("host model")
            .server_active_window_id(&session)
            != Some(wanted.as_str())
    });
    if !aligned || moved {
        return refuse();
    }
    let before = server_tab(shared, &session);
    Ok(Some(Some((session, before))))
}

/// Focus `target_window` on the server if it exists in `session`'s view and another tab is
/// currently active. Returns `Ok(false)` when `target_window` is not in the session's view,
/// so the caller refuses rather than acting on a different tab.
async fn align_server_window_to(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    session: &str,
    target_window: &str,
) -> Result<bool> {
    let needs_focus = {
        let m = shared.model.lock().expect("host model");
        let Some(view) = m.views.get(session) else {
            return Ok(false);
        };
        if !view
            .windows
            .iter()
            .any(|w| w.window_id.as_deref() == Some(target_window))
        {
            return Ok(false);
        }
        m.server_active_window_id(session) != Some(target_window)
    };
    if needs_focus {
        request(
            control,
            "session.focus_window",
            json!({"session_id":session,"window_id":target_window}),
        )
        .await?;
        refresh_for_event(control, shared, state, sweep, session).await?;
    }
    Ok(true)
}

/// Focus this client's tab on the server when another client left a different one active,
/// so a request that acts on the active tab acts on the one on screen. True when it did.
async fn align_server_window(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    session: &str,
) -> Result<bool> {
    let Some(window) = shared
        .model
        .lock()
        .expect("host model")
        .drifted_tab(session)
    else {
        return Ok(false);
    };
    request(
        control,
        "session.focus_window",
        json!({"session_id":session,"window_id":window}),
    )
    .await?;
    refresh_for_event(control, shared, state, sweep, session).await?;
    Ok(true)
}

/// Coming back to an attached session without naming a tab. On API 19 and newer the server
/// records the visit in its focus history: as a focus of this client's own tab when another
/// client left a different one active, else by reading the session's view.
async fn reselect(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    session: &str,
    api19: bool,
) -> Result<()> {
    let aligned = match align_server_window(control, shared, state, sweep, session).await {
        Ok(aligned) => aligned,
        // This client's tab closed before its event arrived: read the view, which settles
        // the tab on its neighbour (and records the visit on API 19 and newer).
        Err(error)
            if matches!(
                error.downcast_ref::<rexrs::Error>(),
                Some(rexrs::Error::Api(
                    rexrs::ApiError::NotFound { .. } | rexrs::ApiError::Conflict { .. }
                ))
            ) =>
        {
            refresh(control, shared, state, sweep, session).await?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    if !aligned && api19 {
        refresh(control, shared, state, sweep, session).await?;
    }
    Ok(())
}

/// The tab a request of this client's names to show once it is done.
enum TabChoice {
    Unnamed,
    /// The tab `session.new_window` creates, unless asked not to focus it.
    Created,
    Named(String),
    /// The tab that holds this block once the request is done.
    Block(String),
}

/// Read before the request is sent: whether a moved block was its tab's focused pane is a
/// question about the layout the person acted on.
fn tab_choice(shared: &Shared, method: &str, payload: &Value) -> TabChoice {
    let named = |key: &str| payload[key].as_str().map(str::to_owned);
    match method {
        "session.new_window" if payload["focus"] != json!(false) => TabChoice::Created,
        "session.focus_window" => named("window_id").map_or(TabChoice::Unnamed, TabChoice::Named),
        "session.focus_block" | "session.zoom_block" => {
            named("block_id").map_or(TabChoice::Unnamed, TabChoice::Block)
        }
        // A focused pane takes focus with it to its new tab; any other pane leaves this
        // client where it is, whatever another client does meanwhile.
        "session.move_block" => named("block_id")
            .filter(|block| {
                let m = shared.model.lock().expect("host model");
                payload["session_id"]
                    .as_str()
                    .and_then(|session| m.views.get(session))
                    .is_some_and(|view| {
                        view.windows
                            .iter()
                            .any(|w| w.focused_block_id.as_deref() == Some(block))
                    })
            })
            .map_or(TabChoice::Unnamed, TabChoice::Block),
        _ => TabChoice::Unnamed,
    }
}

/// Show the tab a finished request named, or the one it moved the server to when `before`
/// (the server's active tab before it was sent) is given.
fn choose_requested_tab(
    shared: &Shared,
    session: &str,
    chosen: &TabChoice,
    reply: &Value,
    before: Option<&Option<String>>,
) {
    let window = match chosen {
        TabChoice::Unnamed => None,
        TabChoice::Created => reply["window_id"].as_str().map(str::to_owned),
        TabChoice::Named(window) => Some(window.clone()),
        TabChoice::Block(block) => shared
            .model
            .lock()
            .expect("host model")
            .window_with_block(session, block),
    };
    if window.is_some() || before.is_some() {
        adopt_server_tab(
            shared,
            session,
            before.and_then(Option::as_deref),
            window.as_deref(),
        );
    }
}

/// Answer a `client_call_requested` without waiting for the server's receipt. An answer
/// too large to send is replaced by one saying so, so the action does not wait for it. A
/// write that does not finish within a call's time ends the connection, as an input write
/// does: whether the server got it is unknown, and it is never sent again.
async fn send_reply(control: &mut Client, reply: rexrs::api::client::Reply) -> Result<()> {
    use rexrs::api::{Method, client::Reply};
    fn settle(error: rexrs::Error) -> Result<()> {
        match error {
            error @ (rexrs::Error::Transport(_) | rexrs::Error::Closed { .. }) => Err(error.into()),
            error => {
                log::debug!("relay: client.reply not sent: {error}");
                Ok(())
            }
        }
    }
    async fn write(
        control: &mut Client,
        deadline: tokio::time::Instant,
        reply: Reply,
    ) -> Result<rexrs::Result<tokio::sync::oneshot::Receiver<String>>> {
        tokio::time::timeout_at(deadline, control.transport().detach(Reply::NAME, reply))
            .await
            .map_err(|_| anyhow::anyhow!("Rex client.reply write timed out; it was not retried"))
    }
    let deadline = tokio::time::Instant::now() + relay::CALL_TIMEOUT;
    let call_id = reply.call_id.clone();
    let reply = match write(control, deadline, reply).await? {
        Ok(_) => return Ok(()),
        Err(rexrs::Error::RequestTooLarge { .. }) => relay::reply(
            call_id,
            Err(rexrs::api::client::ReplyError::new(
                "too_large",
                "The call's result is too large to pass on.",
            )),
        ),
        Err(error) => return settle(error),
    };
    match write(control, deadline, reply).await? {
        Ok(_) => Ok(()),
        Err(error) => settle(error),
    }
}

/// The server's active tab in `session` now, to compare with after a request.
fn server_tab(shared: &Shared, session: &str) -> Option<String> {
    shared
        .model
        .lock()
        .expect("host model")
        .server_active_window_id(session)
        .map(str::to_owned)
}

/// After a request of this client's: show `chosen` if it names a tab, else the server's active
/// tab when the request moved it away from `before`.
fn adopt_server_tab(shared: &Shared, session: &str, before: Option<&str>, chosen: Option<&str>) {
    shared.update(|m| {
        let now = m.server_active_window_id(session).map(str::to_owned);
        let target = chosen
            .map(str::to_owned)
            .or_else(|| now.filter(|now| Some(now.as_str()) != before));
        if let Some(window) = target {
            m.choose_tab(session, &window);
        }
    });
}

async fn undo_close(
    control: &mut Client,
    shared: &Shared,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    epoch: u64,
) -> Result<()> {
    if shared.model.lock().expect("host model").connection_epoch != epoch {
        return Ok(());
    }
    if control.welcome().api_revision < UNDO_CLOSE_MIN_API_REVISION {
        shared.update(|m| m.notice = Some(UNDO_CLOSE_REQUIRES_API.into()));
        return Ok(());
    }
    let reopened = async {
        let reply = request(control, "client.undo_close", json!({})).await;
        let reply = match reply {
            Err(error)
                if matches!(
                    error.downcast_ref::<rexrs::Error>(),
                    Some(rexrs::Error::Api(rexrs::ApiError::NotFound { .. }))
                ) =>
            {
                shared.update(|m| m.notice = Some("Nothing to reopen".into()));
                return Ok(());
            }
            result => result?,
        };
        let id = reply["session_id"]
            .as_str()
            .context("missing reopened session ID")?;
        let window = reply["window_id"].as_str();
        let listed = shared
            .model
            .lock()
            .expect("host model")
            .sessions
            .iter()
            .any(|s| s.session_id == id);
        if !listed {
            list(control, shared, state, sweep).await?;
        }
        let selected = shared.model.lock().expect("host model").selected.as_deref() == Some(id);
        if selected {
            refresh(control, shared, state, sweep, id).await?;
        } else {
            attach(control, shared, state, sweep, id).await?;
        }
        shared.update(|m| {
            m.background_views.remove(id);
            m.selected = Some(id.into());
            m.notice = None;
            // The restored tab, or the tab of a restored pane, is the one to show.
            if let Some(window) = window {
                m.choose_tab(id, window);
            }
        });
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = reopened {
        shared.update(|m| m.notice = Some(format!("Could not finish Undo close: {error:#}")));
        if matches!(
            error.downcast_ref::<rexrs::Error>(),
            Some(rexrs::Error::Transport(_) | rexrs::Error::Closed { .. })
        ) {
            return Err(error);
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandEffect {
    /// Local pane forwarding or terminal input/resize: no layout or metadata changed.
    None,
    /// Input took size ownership of a block, which may make it newly eligible for `set_theme`.
    Claimed,
    /// Command may have changed sessions, views, workers, themes, or unqueried blocks.
    Full,
}

fn is_mouse_motion(payload: &Value) -> bool {
    payload["action"].as_str() == Some("motion")
}

/// Collapse queued `Resize` or identical-button/mods `Mouse(motion)` events for the same pane so
/// a slow link never replays stale intermediate drag/resize states. Other panes' terminal
/// commands are skipped in place, so split panes resizing together still collapse. Never
/// reorders across a non-terminal command or any other command for the same pane.
fn coalesce_terminal_command(
    session: &str,
    block: &str,
    command: &mut Command,
    deferred: &mut VecDeque<HostCommand>,
    incoming: &flume::Receiver<HostCommand>,
) {
    let coalescable = matches!(command.untracked(), Command::Resize(..))
        || matches!(command, Command::Mouse(payload) if is_mouse_motion(payload));
    if !coalescable {
        return;
    }
    // Ready commands are pulled only as the scan reaches them, so nothing past a barrier
    // leaves `incoming`.
    let mut index = 0;
    loop {
        if index == deferred.len() {
            let Ok(next) = incoming.try_recv() else {
                break;
            };
            deferred.push_back(next);
        }
        let HostCommand::Terminal {
            session: next_session,
            block: next_block,
            command: next,
        } = &deferred[index]
        else {
            break;
        };
        if next_session != session || next_block != block {
            index += 1;
            continue;
        }
        let matches_next = match (command.untracked(), next.untracked()) {
            // Keep the last receipt when collapsing tracked resizes. Do not drop a receipt
            // in favour of an untracked resize after the preference was switched off.
            (Command::Resize(..), Command::Resize(..)) => {
                !matches!(command, Command::EchoReset(_)) || matches!(next, Command::EchoReset(_))
            }
            (Command::Mouse(current), Command::Mouse(next_payload)) => {
                is_mouse_motion(next_payload)
                    && next_payload.get("button") == current.get("button")
                    && next_payload.get("mods") == current.get("mods")
            }
            _ => false,
        };
        if !matches_next {
            break;
        }
        if let Some(HostCommand::Terminal { command: newer, .. }) = deferred.remove(index) {
            *command = newer;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_command(
    command: HostCommand,
    control: &mut Client,
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    state: &mut ControlState,
    sweep: &mut status_sweep::Reader,
    inputs: &mut input::Queue,
    theme: &mut Option<SetTheme>,
) -> Result<CommandEffect> {
    match command {
        HostCommand::WatchTunnels {
            epoch,
            session,
            all,
        } => {
            if epoch == shared.model.lock().expect("host model").connection_epoch {
                if let Some(session) = session {
                    state.tunnels.watch(&session, all);
                    state.tunnels.refresh(control, shared).await?;
                } else {
                    state.tunnels.unwatch();
                }
            }
            return Ok(CommandEffect::None);
        }
        HostCommand::RefreshTunnels { epoch } => {
            if epoch == shared.model.lock().expect("host model").connection_epoch {
                state.tunnels.refresh(control, shared).await?;
            }
            return Ok(CommandEffect::None);
        }
        HostCommand::CreateTunnel { epoch, request } => {
            if epoch != shared.model.lock().expect("host model").connection_epoch {
                shared.update(|m| {
                    m.tunnels_error = Some("The connection changed".into());
                    m.notice = Some("Forward not created: the connection changed.".into());
                });
                return Ok(CommandEffect::None);
            }
            let session = request.session().to_owned();
            let listed = shared
                .model
                .lock()
                .expect("host model")
                .sessions
                .iter()
                .any(|s| s.session_id == session);
            if !listed {
                shared.update(|m| {
                    m.tunnels_error = Some("The session is no longer listed".into());
                    m.notice = Some("Forward not created: the session is no longer listed.".into());
                });
                return Ok(CommandEffect::None);
            }
            if !state.attached.contains(&session) {
                match attach(control, shared, state, sweep, &session).await {
                    Ok(()) => {}
                    Err(error) => {
                        if let Some(message) =
                            error.downcast_ref::<rexrs::Error>().and_then(|e| match e {
                                rexrs::Error::Api(api) => {
                                    Some(crate::download::display_text(api.message()))
                                }
                                _ => None,
                            })
                        {
                            shared.update(|m| {
                                m.tunnels_error = Some(message.clone());
                                m.notice = Some(format!("Forward not created: {message}"));
                            });
                            return Ok(CommandEffect::None);
                        }
                        return Err(error);
                    }
                }
            }
            state
                .tunnels
                .create(control, shared, epoch, request)
                .await?;
            return Ok(CommandEffect::None);
        }
        HostCommand::CloseTunnel {
            epoch,
            session,
            block,
        } => {
            state
                .tunnels
                .close(control, shared, epoch, &session, &block)
                .await?;
            return Ok(CommandEffect::None);
        }
        HostCommand::TakeoverTunnel {
            epoch,
            session,
            block,
        } => {
            state
                .tunnels
                .takeover(control, shared, epoch, &session, &block)
                .await?;
            return Ok(CommandEffect::None);
        }
        HostCommand::TunnelTicket { .. } => return Ok(CommandEffect::None),
        HostCommand::PerformReply {
            epoch,
            call_id,
            outcome,
        } => {
            if shared.model.lock().expect("host model").connection_epoch == epoch {
                perform::reply(control, &call_id, &outcome).await?;
            }
        }
        // Declared to every block it is due for right after this command.
        HostCommand::Theme(new) => *theme = new,
        HostCommand::Claim {
            session,
            blocks,
            mode,
        } => {
            if blocks.is_empty() {
                return Ok(CommandEffect::Full);
            }
            let Ok(result) = request(
                control,
                "session.own_block",
                json!({"session_id":session,"block_ids":blocks,"mode":mode.wire()}),
            )
            .await
            else {
                return Ok(CommandEffect::Full);
            };
            shared.update(|m| {
                for b in result["blocks"].as_array().into_iter().flatten() {
                    if let Some(id) = b["block_id"].as_str() {
                        m.set_owner(id, b["owner"].as_str());
                    }
                }
            });
        }
        HostCommand::Navigate {
            session, window, ..
        } => {
            state.attach_restored_selection = false;
            let api19 = control.welcome().api_revision >= FOCUS_HISTORY_MIN_API_REVISION;
            let attached = state.attached.contains(&session);
            let switching =
                shared.model.lock().expect("host model").selected.as_ref() != Some(&session);
            let needs_attach = switching && !(api19 && attached);
            if needs_attach {
                attach(control, shared, state, sweep, &session).await?;
            }
            if let Some(window) = &window {
                // Another client may have created and focused a tab or session before
                // its event reaches us. Always confirm the named tab and record the visit.
                let cached_revision =
                    if attached && !needs_attach && !state.pending_tab_changes.contains(&session) {
                        shared
                            .model
                            .lock()
                            .expect("host model")
                            .synced_tab_view(&session, window)
                            .map(|view| view.revision)
                    } else {
                        None
                    };
                let reply = request(
                    control,
                    "session.focus_window",
                    json!({"session_id":session,"window_id":window}),
                )
                .await?;
                if cached_revision
                    .is_none_or(|revision| reply["revision"].as_u64() != Some(revision))
                {
                    refresh(control, shared, state, sweep, &session).await?;
                }
            } else if switching {
                reselect(control, shared, state, sweep, &session, api19).await?;
            }
            shared.update(|m| {
                m.background_views.remove(&session);
                if let Some(window) = &window {
                    m.choose_tab(&session, window);
                }
                m.selected = Some(session);
                m.notice = None;
            });
        }
        HostCommand::Select(id) => {
            state.attach_restored_selection = false;
            let api19 = control.welcome().api_revision >= FOCUS_HISTORY_MIN_API_REVISION;
            if !(api19 && state.attached.contains(&id)) {
                attach(control, shared, state, sweep, &id).await?;
            }
            reselect(control, shared, state, sweep, &id, api19).await?;
            shared.update(|m| {
                m.background_views.remove(&id);
                m.selected = Some(id);
                m.notice = None;
            });
        }
        HostCommand::RestoreSelected(id) => {
            state.attach_restored_selection = false;
            let known = shared
                .model
                .lock()
                .expect("host model")
                .sessions
                .iter()
                .any(|s| s.session_id == id);
            if known {
                if !state.attached.contains(&id) {
                    attach(control, shared, state, sweep, &id).await?;
                }
                shared.update(|m| {
                    m.background_views.remove(&id);
                    m.selected = Some(id);
                    m.notice = None;
                });
            }
        }
        HostCommand::RefreshSessions => {
            list(control, shared, state, sweep).await?;
            // A selected session that has gone is forgotten by the list, not re-read.
            let selected = shared.model.lock().expect("host model").selected.clone();
            after_request(control, shared, workers, state, sweep, selected.as_deref()).await?;
        }
        HostCommand::CreateSession { label, shell } => {
            state.attach_restored_selection = false;
            let new = NewSession {
                label: label.filter(|l| !l.trim().is_empty()),
                shell,
                ..Default::default()
            };
            let payload = new.params(new_block_theme(shared, theme.as_ref()));
            let created = request(control, "session.create", payload).await?;
            let id = created["session_id"].as_str().context("new session ID")?;
            list(control, shared, state, sweep).await?;
            attach(control, shared, state, sweep, id).await?;
            shared.update(|m| {
                m.background_views.remove(id);
                m.selected = Some(id.into());
                m.notice = None;
            });
        }
        HostCommand::UndoClose { epoch } => {
            undo_close(control, shared, state, sweep, epoch).await?
        }
        HostCommand::ReverseFocusHistory {
            epoch,
            id,
            scope,
            cursor,
            deadline,
        } => {
            focus_history::reverse(
                control, shared, state, sweep, epoch, id, scope, cursor, deadline,
            )
            .await?
        }
        HostCommand::LayoutDrop { epoch, operation } => {
            if epoch != shared.model.lock().expect("host model").connection_epoch
                || matches!(operation, LayoutDrop::TransferWindow(_))
                    && control.welcome().api_revision < TRANSFER_WINDOW_MIN_API_REVISION
            {
                return Ok(CommandEffect::None);
            }
            let (method, payload) = operation.wire();
            let session = payload["session_id"].as_str().map(str::to_owned);
            let before = session
                .as_deref()
                .filter(|_| MAY_MOVE_ACTIVE_TAB.contains(&method))
                .map(|session| server_tab(shared, session));
            request(control, method, payload).await?;
            if matches!(operation, LayoutDrop::MoveSession(_)) {
                shared.update(|m| m.notice = None);
                list(control, shared, state, sweep).await?;
            } else {
                // On a cross-session transfer, refresh a cached destination before the source
                // so the destination's view already lists the moved blocks when `replace_view`
                // drops them from the source, keeping their cached metadata intact.
                if let LayoutDrop::TransferWindow(p) = &operation {
                    let cached = shared
                        .model
                        .lock()
                        .expect("host model")
                        .views
                        .contains_key(&p.to_session_id);
                    if cached {
                        refresh_transfer_destination(
                            control,
                            shared,
                            workers,
                            state,
                            sweep,
                            &p.to_session_id,
                        )
                        .await?;
                    }
                }
                after_request(control, shared, workers, state, sweep, session.as_deref()).await?;
                if let (Some(session), Some(before)) = (&session, &before) {
                    adopt_server_tab(shared, session, before.as_deref(), None);
                }
            }
        }
        HostCommand::Close { .. } | HostCommand::Request { .. } => {
            let (method, mut payload) = match command {
                HostCommand::Close {
                    kind,
                    mut payload,
                    epoch,
                    undo_for_secs,
                } => {
                    if epoch.is_some_and(|epoch| {
                        epoch != shared.model.lock().expect("host model").connection_epoch
                    }) {
                        return Ok(CommandEffect::None);
                    }
                    mark_close_undoable(
                        control.welcome().api_revision,
                        undo_for_secs,
                        &mut payload,
                    );
                    (std::borrow::Cow::Borrowed(kind.method()), payload)
                }
                HostCommand::Request { method, payload } => {
                    (std::borrow::Cow::Owned(method), payload)
                }
                _ => unreachable!(),
            };
            let session_id = payload["session_id"].as_str().map(str::to_owned);
            if let Some(session) = session_id.as_deref()
                && RELATIVE_TO_ACTIVE_TAB.contains(&&*method)
            {
                align_server_window(control, shared, state, sweep, session).await?;
            }
            let before = session_id
                .as_deref()
                .filter(|_| MAY_MOVE_ACTIVE_TAB.contains(&&*method))
                .map(|session| server_tab(shared, session));
            let chosen = tab_choice(shared, &method, &payload);
            translate_request_for_revision(control.welcome().api_revision, &method, &mut payload);
            let reply = request(control, &method, payload).await?;
            let after_session = if method == "session.detach" {
                state.attach_restored_selection = false;
                if let Some(detached) = session_id.as_deref() {
                    state.attached.remove(detached);
                    shared
                        .model
                        .lock()
                        .expect("host model")
                        .attached
                        .remove(detached);
                }
                None
            } else {
                session_id.as_deref()
            };
            after_request(control, shared, workers, state, sweep, after_session).await?;
            if let Some(session) = after_session {
                choose_requested_tab(shared, session, &chosen, &reply, before.as_ref());
            }
        }
        HostCommand::NewTerminal {
            method,
            mut payload,
            cwd_from,
        } => {
            let session = payload["session_id"]
                .as_str()
                .context("new terminal session")?
                .to_owned();
            if let Some(dir) = shell_dir_of(control, shared, &session, &cwd_from).await {
                crate::layout::with_cwd(&mut payload["layout"], &dir);
            }
            let chosen = tab_choice(shared, &method, &payload);
            translate_request_for_revision(control.welcome().api_revision, &method, &mut payload);
            // Creation is sent once. A failure follows the ordinary request path; never replay.
            let reply = request(control, &method, payload).await?;
            after_request(control, shared, workers, state, sweep, Some(&session)).await?;
            choose_requested_tab(shared, &session, &chosen, &reply, None);
        }
        HostCommand::Ticket {
            session,
            block,
            reply,
        } => {
            if !shared
                .model
                .lock()
                .expect("host model")
                .visible_windows
                .is_empty()
                && !workers
                    .get(&block)
                    .is_some_and(|worker| worker.session == session)
            {
                let _ = reply.send(Err("Terminal is no longer visible".into()));
                return Ok(CommandEffect::None);
            }
            // The pane waits for the view to say the block is back.
            if shared
                .model
                .lock()
                .expect("host model")
                .holds_calls(&session, &block)
            {
                let _ = reply.send(Err("Block is unavailable".into()));
                return Ok(CommandEffect::None);
            }
            state.prune(&shared.model.lock().expect("host model"));
            if let Some(ticket) = state.take_ticket(&session, &block) {
                if reply.send(Ok(ticket)).is_ok() {
                    shared.update(|m| m.protocol.bundled_tickets_used += 1);
                }
                return Ok(CommandEffect::Full);
            }
            shared.update(|m| m.protocol.data_connect_requests += 1);
            let result = request(control, "data.connect", json!({"session_id":session,"block_id":block,"data_ref_id":"terminal","subprotocol":wire::PROTOCOL})).await;
            let _ = reply.send(result.as_ref().map_err(|e| format!("{e:#}")).and_then(|v| {
                v["ticket"]
                    .as_str()
                    .map(|token| TerminalTicket {
                        token: token.into(),
                        bundled: false,
                    })
                    .ok_or_else(|| "Missing data ticket".into())
            }));
            result?;
        }
        HostCommand::Terminal {
            session,
            block,
            command,
        } => {
            let Some(worker) = workers.get_mut(&block).filter(|w| w.session == session) else {
                return Ok(CommandEffect::None);
            };
            let (command, receipt) = match command {
                Command::EchoReset(tracked) => {
                    let (command, receipt) = *tracked;
                    (command, Some(receipt))
                }
                command => (command, None),
            };
            // A call to a block that is down fails or waits, and Reconnect would drop a stream
            // that may still be good. The last size is kept for when it is back.
            if shared
                .model
                .lock()
                .expect("host model")
                .holds_calls(&session, &block)
            {
                match command {
                    Command::Resize(cols, rows, w, h) => {
                        worker.size = Some((cols, rows, w, h));
                        return Ok(CommandEffect::None);
                    }
                    Command::Selection(_)
                    | Command::CopyMode(_)
                    | Command::Scroll(_)
                    | Command::Search(_)
                    | Command::SearchStep(_)
                    | Command::PromptStep(_)
                    | Command::CursorStyle(_) => {}
                    _ => return Ok(CommandEffect::None),
                }
            }
            match command {
                Command::Selection(input) => {
                    let _ = worker.commands.send(DataCommand::Selection(input));
                    return Ok(CommandEffect::None);
                }
                Command::CopyMode(input) => {
                    let _ = worker.commands.send(DataCommand::CopyMode(input));
                    return Ok(CommandEffect::None);
                }
                Command::Resize(cols, rows, w, h) => {
                    worker.size = Some((cols, rows, w, h));
                    resize(
                        control,
                        &session,
                        &block,
                        (cols, rows, w, h),
                        worker.terminal_creator,
                    )
                    .await?;
                    if let Some(receipt) = receipt {
                        receipt.complete();
                    }
                    return Ok(CommandEffect::None);
                }
                Command::Scroll(delta) => {
                    let _ = worker.commands.send(DataCommand::Scroll(delta));
                    return Ok(CommandEffect::None);
                }
                Command::Search(needle) => {
                    let _ = worker.commands.send(DataCommand::Search(needle));
                    return Ok(CommandEffect::None);
                }
                Command::SearchStep(older) => {
                    let _ = worker.commands.send(DataCommand::SearchStep(older));
                    return Ok(CommandEffect::None);
                }
                Command::CursorStyle(shape) => {
                    let _ = worker.commands.send(DataCommand::CursorStyle(shape));
                    return Ok(CommandEffect::None);
                }
                Command::PromptStep(older) => {
                    let _ = worker.commands.send(DataCommand::PromptStep(older));
                    return Ok(CommandEffect::None);
                }
                Command::Reconnect => {
                    let _ = worker.commands.send(DataCommand::Reconnect);
                    return Ok(CommandEffect::None);
                }
                // Neither is input: the block is not claimed. A refusal becomes the host's
                // notice and a transport failure reconnects; either way it is not sent again.
                verb @ (Command::Reset | Command::Clear) => {
                    let short = match verb {
                        Command::Reset => "reset",
                        _ => "clear",
                    };
                    let (method, payload) = terminal_request(
                        &session,
                        &block,
                        short,
                        json!({}),
                        worker.terminal_creator,
                    );
                    request(control, &method, payload).await?;
                    if let Some(receipt) = receipt {
                        receipt.complete();
                    }
                    // The history the view may have been scrolled into is gone.
                    let _ = worker.commands.send(DataCommand::Bottom);
                }
                Command::ClipboardReply { auth, payload } => {
                    // Clipboard text goes only to Rex's own terminals, never to a plugin.
                    let terminal_creator = worker.terminal_creator;
                    let still_authorized = || {
                        if !terminal_creator || !auth.authorized.load(Ordering::Acquire) {
                            return false;
                        }
                        let m = shared.model.lock().expect("host model");
                        if !m.window_focus.matches(auth.focus_generation) {
                            return false;
                        }
                        m.connected
                            && m.connection_epoch == auth.control_epoch
                            && m.visible
                            && !m.clipboard_background
                            && m.selected.as_deref() == Some(session.as_str())
                            && m.focused() == Some(block.as_str())
                            && m.block_on_screen(&session, &block)
                            && m.terminals.get(&block).is_some_and(|connection| {
                                let Some(expected) = auth.terminal.upgrade() else {
                                    return false;
                                };
                                if !Arc::ptr_eq(&expected, &connection.model) {
                                    return false;
                                }
                                let pane = connection.model.lock().expect("terminal model");
                                pane.terminal_creator
                                    && pane.connected
                                    && pane.control_connected
                                    && !pane.unavailable
                                    && pane.control_epoch == auth.control_epoch
                                    && pane.stream_epoch == auth.stream_epoch
                                    && pane.restore_generation == auth.restore_generation
                                    && pane.owner
                                    && !pane.closed_on_server
                            })
                    };
                    if payload.as_str().is_empty() || !still_authorized() {
                        return Ok(CommandEffect::None);
                    }
                    let chunk_limit = control
                        .welcome()
                        .limits
                        .max_message_bytes
                        .saturating_sub(512);
                    if chunk_limit < MIN_CLIPBOARD_REPLY_CHUNK_BYTES {
                        shared.update(|m| {
                            m.notice = Some(
                                "Clipboard reply refused: server message limit is too small."
                                    .into(),
                            );
                        });
                        return Ok(CommandEffect::None);
                    }
                    let chunks = utf8_chunks(payload.as_str(), chunk_limit);
                    if chunks.len() > MAX_CLIPBOARD_REPLY_CHUNKS {
                        shared.update(|m| {
                            m.notice = Some(
                                "Clipboard reply refused: reply exceeds server chunk limit.".into(),
                            );
                        });
                        return Ok(CommandEffect::None);
                    }
                    for chunk in chunks {
                        if !still_authorized() {
                            return Ok(CommandEffect::None);
                        }
                        request(
                            control,
                            "com.superlogical.terminal.write",
                            json!({
                                "session_id": session,
                                "block_id": block,
                                "args": { "data": chunk }
                            }),
                        )
                        .await?;
                    }
                    return Ok(CommandEffect::None);
                }
                input => {
                    let (connected, owner) = {
                        let m = shared.model.lock().expect("host model");
                        let Some(connection) = m.terminals.get(&block) else {
                            return Ok(CommandEffect::None);
                        };
                        let m = connection.model.lock().expect("terminal model");
                        (m.connected && m.control_connected, m.owner)
                    };
                    if !connected {
                        return Ok(CommandEffect::None);
                    }
                    // Releases, pointer motion and wheel turns never claim the block; presses do.
                    let claimed = !owner && !input::passive(&input).unwrap_or(false);
                    if claimed {
                        let result = request(
                            control,
                            "session.own_block",
                            json!({"session_id":session,"block_ids":[block],"mode":"take"}),
                        )
                        .await?;
                        shared.update(|m| {
                            match result["blocks"]
                                .as_array()
                                .and_then(|blocks| blocks.iter().find(|b| b["block_id"] == block))
                            {
                                Some(b) => m.set_owner(&block, b["owner"].as_str()),
                                None => {
                                    if let Some(connection) = m.terminals.get(&block) {
                                        connection.model.lock().expect("terminal model").owner =
                                            false;
                                    }
                                }
                            }
                        });
                    }
                    // Typing, pasting and clicking return the view to the live screen; pointer
                    // motion, releases and wheel turns leave it (and its frame) alone.
                    if !matches!(&input, Command::Mouse(m) if m["action"] != "press")
                        && !matches!(input, Command::Wheel(_))
                    {
                        let _ = worker.commands.send(DataCommand::Bottom);
                    }
                    if matches!(
                        input,
                        Command::Key(_)
                            | Command::KeyWithPrefix { .. }
                            | Command::SendKey(_)
                            | Command::Paste(_)
                    ) && let Some(connection) = shared
                        .model
                        .lock()
                        .expect("host model")
                        .terminals
                        .get(&block)
                    {
                        connection
                            .model
                            .lock()
                            .expect("terminal model")
                            .input_events += 1;
                    }
                    if let Some((method, payload)) = input::wire_request(&session, &block, input) {
                        inputs
                            .send(control, shared, method, payload, receipt)
                            .await?;
                    }
                    return Ok(if claimed {
                        CommandEffect::Claimed
                    } else {
                        CommandEffect::None
                    });
                }
            }
        }
        HostCommand::ListDir(_)
        | HostCommand::CheckEmptySession { .. }
        | HostCommand::Visibility(_)
        | HostCommand::VisibleWindows(_)
        | HostCommand::ClipboardFocus(_)
        | HostCommand::Action { .. }
        | HostCommand::HomeAction(_)
        | HostCommand::RelayedAction(_)
        | HostCommand::Prompts(_)
        | HostCommand::PromptReply { .. }
        | HostCommand::Reconnect
        | HostCommand::SshAgent { .. }
        | HostCommand::PauseRetries(_)
        | HostCommand::Shutdown
        | HostCommand::StopServer { .. }
        | HostCommand::ReloadConfig { .. }
        | HostCommand::Tailscale { .. }
        | HostCommand::OpenPairing { .. }
        | HostCommand::ClosePairing { .. }
        | HostCommand::ConfirmPairing { .. }
        | HostCommand::RejectPairing { .. }
        | HostCommand::RemovePairedDevice { .. }
        | HostCommand::WatchPairing { .. }
        | HostCommand::ForgetPairingLink { .. }
        | HostCommand::ResizeLayer { .. }
        | HostCommand::PrefetchViews(_)
        | HostCommand::FetchView { .. }
        | HostCommand::Keymap(_)
        | HostCommand::MergedKeymap(_)
        | HostCommand::DropMergedKeymap { .. }
        | HostCommand::Identify
        | HostCommand::WatchSharedHosts
        | HostCommand::WatchPorts { .. }
        | HostCommand::ReadPorts { .. }
        | HostCommand::StartPortForward { .. }
        | HostCommand::StopPortForward { .. }
        | HostCommand::StopAllPortForwards
        | HostCommand::WatchProgramResume { .. }
        | HostCommand::PutSharedHost { .. }
        | HostCommand::RemoveSharedHost { .. }
        | HostCommand::Download(_)
        | HostCommand::DownloadConfirm(_)
        | HostCommand::DownloadCancel(_)
        | HostCommand::Upload { .. } => {
            unreachable!()
        }
    }
    Ok(CommandEffect::Full)
}

/// The theme a block this client creates starts with, unless the server refused themes.
fn new_block_theme<'a>(shared: &Shared, theme: Option<&'a SetTheme>) -> Option<&'a SetTheme> {
    let mut m = shared.model.lock().expect("host model");
    let theme = theme.filter(|_| !m.themes_unsupported);
    m.theme_declared |= theme.is_some();
    theme
}

/// Send each pane's last size again after reconnecting, only where this client still owns the
/// block, as a pane only resizes while it is the owner. A block that closed or changed owner
/// while disconnected is refused by the server: its size is forgotten and the rest go on. Only
/// a transport failure ends the connection. A block that is down keeps its size for when it is
/// back; `only` names blocks that just came back.
async fn replay_sizes(
    control: &mut Client,
    shared: &Shared,
    workers: &mut HashMap<String, PaneWorker>,
    only: Option<&HashSet<String>>,
) -> Result<()> {
    for (block, worker) in workers.iter_mut() {
        let Some((cols, rows, w, h)) = worker.size else {
            continue;
        };
        if only.is_some_and(|only| !only.contains(block)) {
            continue;
        }
        {
            let m = shared.model.lock().expect("host model");
            if !m.owns(&worker.session, block) || m.holds_calls(&worker.session, block) {
                continue;
            }
        }
        match resize(
            control,
            &worker.session,
            block,
            (cols, rows, w, h),
            worker.terminal_creator,
        )
        .await
        {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.downcast_ref::<rexrs::Error>(),
                    Some(rexrs::Error::Api(_))
                ) =>
            {
                worker.size = None;
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

async fn resize(
    control: &mut Client,
    session: &str,
    block: &str,
    (cols, rows, w, h): (u16, u16, u16, u16),
    terminal_creator: bool,
) -> Result<()> {
    let args = json!({"columns":cols,"rows":rows,"cell_width_px":w,"cell_height_px":h});
    let (method, payload) = terminal_request(session, block, "resize", args, terminal_creator);
    request(control, &method, payload).await?;
    Ok(())
}

fn fail_copy_mode(
    copy_mode: &mut crate::terminal::copy_mode::Controller,
    shared: &PaneShared,
    error: anyhow::Error,
) {
    let ended = copy_mode.reset();
    shared.update(|m| {
        m.notice = Some(format!("Copy mode failed: {error:#}"));
        if let Some(epoch) = ended {
            m.copy_ended_epoch = m.copy_ended_epoch.max(epoch);
        }
    });
}

fn sample_echo_facts(rtt: &Rtt, frame: &mut Frame, position: u64, ack: u64) {
    if rtt.enabled() {
        frame.output_position = position;
        frame.acked_input = ack;
    }
}

async fn run_data(
    endpoint: String,
    session: String,
    block: String,
    host: flume::Sender<HostCommand>,
    commands: flume::Receiver<DataCommand>,
    shared: PaneShared,
) {
    let (rtt, terminal_creator, available_again) = {
        let m = shared.model.lock().expect("terminal model");
        (m.rtt.clone(), m.terminal_creator, m.available_again.clone())
    };
    let mut welcome: Option<wire::Welcome> = None;
    let mut stream: Option<TerminalStream> = None;
    let mut selection = None;
    let mut copy_mode = crate::terminal::copy_mode::Controller::default();
    let mut pending_yank: Option<crate::terminal::copy_mode::CopyYank> = None;
    let mut selection_revision: u64 = 0;
    let mut search = crate::terminal::search::Controller::default();
    let mut prompt_anchor = false;
    let mut visible = true;
    let mut cursor_style = crate::terminal::CursorShape::Block;
    let mut renderer = match Renderer::new() {
        Ok(r) => r,
        Err(e) => {
            shared.status(format!("Renderer failed: {e:#}"), false);
            return;
        }
    };
    loop {
        let result: Result<bool> = async {
            let mut socket = None;
            if let (Some(previous), Some(state)) = (&welcome, &stream) {
                let mut next = transport::socket_via(&shared.dial, &endpoint, "/api/data", wire::PROTOCOL).await?;
                if let Ok(resumed) = wire::resume(&mut next, &previous.token, state.received).await {
                    anyhow::ensure!(resumed.nonce == previous.nonce, "Rex changed nonce during resume");
                    welcome = Some(resumed); socket = Some(next);
                    shared.status("Live · stream resumed", state.terminal.is_some());
                }
            }
            if socket.is_none() {
                let (next, fresh) = open_data(&shared.dial, &endpoint, &session, &block, &host).await?;
                selection = Some(crate::terminal::selection::Controller::new()?);
                let ended = copy_mode.reset();
                pending_yank = None;
                selection_revision = 0;
                search.forget_terminal();
                prompt_anchor = false;
                let mut restored = TerminalStream::new(fresh.nonce);
                restored.set_cursor_style(cursor_style)?;
                stream = Some(restored); welcome = Some(fresh);
                shared.update(|m| {
                    m.restore_generation += 1;
                    m.copy_yank = None;
                    m.clipboard_read = None;
                    if let Some(epoch) = ended {
                        m.copy_ended_epoch = m.copy_ended_epoch.max(epoch);
                    }
                });
                renderer = Renderer::new()?; socket = Some(next);
                shared.status("Restoring terminal…", false);
            }
            let mut socket = socket.context("data socket")?;
            let stream = stream.as_mut().context("terminal stream")?;
            let selection = selection.as_mut().context("selection controller")?;
            let mut pending_copy_search: Option<PendingCopySearch> = None;
            let mut pending_osc52: Option<crate::terminal::osc52::Osc52Query> = None;
            let mut ack_slot: Option<Arc<AtomicU64>> = None;
            let mut output_ack = 0;
            let mut dirty = true;
            let mut last_frame_at = Instant::now();
            let mut tick = tokio::time::interval(Duration::from_millis(8));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let mut due = false;
                tokio::select! {
                    bytes = wire::next_binary(&mut socket) => {
                        let bytes = bytes?;
                        if !bytes.is_empty() && rtt.enabled() {
                            // Stamp at receipt. A delayed render or local redraw after the ack
                            // must not turn pre-ack data into a post-ack frame.
                            let slot = ack_slot.get_or_insert_with(|| shared.model.lock().expect("terminal model").input_acks.slot());
                            output_ack = slot.load(Ordering::Acquire);
                        }
                        let mut held = stream.sync_output()?;
                        if let Err(error) = stream.feed(&bytes) { welcome = None; return Err(error); }
                        dirty = true;
                        let mut sync_just_ended = advance_sync_hold(&mut held, stream.sync_output()?);
                        // Draw what is already here, within one frame's budget: a burst of
                        // stream messages costs one render, not one per message. Stop as soon
                        // as a synchronized update ends so its finished frame is published
                        // before the next `?2026h`.
                        let mut drained = 1usize;
                        let mut drained_bytes = bytes.len();
                        const DRAIN_MESSAGES: usize = 32;
                        const DRAIN_BYTES: usize = 256 * 1024;
                        while !sync_just_ended
                            && drained < DRAIN_MESSAGES
                            && drained_bytes < DRAIN_BYTES
                        {
                            use futures_util::FutureExt;
                            let Some(next) = wire::next_binary(&mut socket).now_or_never() else {
                                break;
                            };
                            let next = next?;
                            if !next.is_empty() && rtt.enabled() {
                                let slot = ack_slot.get_or_insert_with(|| {
                                    shared.model.lock().expect("terminal model").input_acks.slot()
                                });
                                output_ack = slot.load(Ordering::Acquire);
                            }
                            drained += 1;
                            drained_bytes += next.len();
                            if let Err(error) = stream.feed(&next) { welcome = None; return Err(error); }
                            if advance_sync_hold(&mut held, stream.sync_output()?) {
                                sync_just_ended = true;
                                break;
                            }
                        }
                        // A plugin's query is taken and dropped here, whatever the setting says.
                        if let Some(query) = stream.take_osc52_query().filter(|_| terminal_creator)
                            && visible
                        {
                            let live = shared.model.lock().expect("terminal model").connected;
                            if live {
                                shared.update(|m| m.clipboard_read = Some(query));
                            } else {
                                pending_osc52 = Some(query);
                            }
                        }
                        if visible
                            && sync_end_due(
                                sync_just_ended,
                                commands.is_empty(),
                                dirty,
                                last_frame_at.elapsed(),
                            )
                        {
                            due = true;
                        }
                    }
                    command = commands.recv_async() => match command {
                        Ok(DataCommand::Selection(input)) => if input.generation == shared.model.lock().expect("terminal model").restore_generation && let Some(terminal) = &stream.terminal {
                            let replaces = matches!(
                                input.phase,
                                crate::terminal::selection::Phase::Down(_)
                                    | crate::terminal::selection::Phase::Clear
                                    | crate::terminal::selection::Phase::All
                            ) || (matches!(input.phase, crate::terminal::selection::Phase::Move)
                                && selection.is_dragging());
                            selection.apply(terminal, input)?;
                            selection_revision = selection.revision;
                            if replaces {
                                copy_mode.clear_owned_selection();
                            }
                            dirty = true;
                        },
                        Ok(DataCommand::CopyMode(input)) => if input.generation == shared.model.lock().expect("terminal model").restore_generation && let Some(terminal) = &mut stream.terminal {
                            let is_to_match = matches!(input.op, crate::terminal::copy_mode::CopyModeOp::ToMatch);
                            match copy_mode.apply(terminal, Some(&search), input) {
                                Ok(outcome) if outcome.accepted => {
                                    prompt_anchor = false;
                                    selection_revision = input.revision;
                                    if let Err(error) = selection.stop(terminal) {
                                        shared.update(|m| m.notice = Some(format!("Copy mode failed: {error:#}")));
                                    }
                                    if let Some(yank) = outcome.yank {
                                        pending_yank = Some(yank);
                                    }
                                    if is_to_match && search.has_needle() && !search.is_settled() {
                                        pending_copy_search = Some(PendingCopySearch {
                                            epoch: input.epoch,
                                            steps: Vec::new(),
                                        });
                                    } else {
                                        pending_copy_search = None;
                                    }
                                    dirty = true;
                                }
                                Ok(_) => {}
                                Err(error) => {
                                    pending_copy_search = None;
                                    fail_copy_mode(&mut copy_mode, &shared, error);
                                    dirty = true;
                                }
                            }
                        },
                        Ok(DataCommand::Visible(value)) => {
                            if value && !visible {
                                dirty = true;
                                due = true;
                            } else if !value {
                                pending_osc52 = None;
                                // Clear without bumping revision or waking the UI thread.
                                shared.model.lock().expect("terminal model").clipboard_read = None;
                                if let Some(terminal) = &stream.terminal {
                                    selection.stop(terminal)?;
                                }
                            }
                            visible = value;
                        }
                        Ok(DataCommand::Scroll(delta)) => if let Some(terminal) = &mut stream.terminal {
                            prompt_anchor = false;
                            pending_copy_search = None;
                            let before = terminal.scrollbar()?.offset as usize;
                            terminal.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Delta(delta));
                            selection.after_scroll(terminal)?;
                            if let Err(error) = copy_mode.after_viewport_scroll_delta(terminal, before, delta) {
                                fail_copy_mode(&mut copy_mode, &shared, error);
                            }
                            dirty = true;
                        },
                        Ok(DataCommand::CursorStyle(shape)) => { cursor_style = shape; stream.set_cursor_style(shape)?; dirty = true; },
                        Ok(DataCommand::PromptStep(older)) => if let Some(terminal) = &mut stream.terminal {
                            pending_copy_search = None;
                            let before = terminal.scrollbar()?.offset;
                            terminal.scroll_viewport(ghostty_vt::terminal::ScrollViewport::DeltaPrompt(if older { -1 } else { 1 }));
                            if terminal.scrollbar()?.offset != before {
                                prompt_anchor = !terminal.is_viewport_active()?;
                            }
                            selection.after_scroll(terminal)?;
                            if let Err(error) = copy_mode.after_viewport_scroll(terminal) {
                                fail_copy_mode(&mut copy_mode, &shared, error);
                            }
                            dirty = true;
                        },
                        Ok(DataCommand::Bottom) => if let Some(terminal) = &mut stream.terminal {
                            prompt_anchor = false;
                            pending_copy_search = None;
                            terminal.scroll_viewport(ghostty_vt::terminal::ScrollViewport::Bottom);
                            if let Err(error) = copy_mode.after_scroll_bottom(terminal) {
                                fail_copy_mode(&mut copy_mode, &shared, error);
                            }
                            dirty = true;
                        },
                        // A search that fails is dropped with a notice; the terminal's stream is not its to end.
                        Ok(DataCommand::Search(needle)) => {
                            prompt_anchor = false;
                            pending_copy_search = None;
                            if let Err(error) = search.set_needle(stream.terminal.as_ref(), needle) {
                                search = Default::default();
                                shared.update(|m| m.notice = Some(format!("Search failed: {error:#}")));
                            }
                            dirty = true;
                        }
                        // Ghostty scrolls the selected match into view.
                        Ok(DataCommand::SearchStep(older)) => if let Some(terminal) = &mut stream.terminal {
                            prompt_anchor = false;
                            if search.has_needle()
                                && !search.is_settled()
                                && let Some(epoch) = copy_mode.active_epoch()
                            {
                                pending_copy_search
                                    .get_or_insert(PendingCopySearch {
                                        epoch,
                                        steps: Vec::new(),
                                    })
                                    .steps
                                    .push(older);
                            } else {
                                if let Err(error) = search.step(terminal, older) {
                                    search = Default::default();
                                    pending_copy_search = None;
                                    shared.update(|m| m.notice = Some(format!("Search failed: {error:#}")));
                                }
                                selection.after_scroll(terminal)?;
                                if copy_mode.is_active()
                                    && let Err(error) = copy_mode.move_to_match(terminal, &search)
                                {
                                    fail_copy_mode(&mut copy_mode, &shared, error);
                                }
                            }
                            dirty = true;
                        },
                        Ok(DataCommand::Reconnect) => { shared.status("Reconnecting terminal…", false); return Ok(false); }
                        Ok(DataCommand::Stop) | Err(_) => return Ok(true),
                    },
                    _ = tick.tick(), if visible && commands.is_empty() && (dirty || stream.terminal.as_ref().is_some_and(|t| selection.autoscrolling(t))) => {
                        due = true;
                    }
                }
                if !due {
                    continue;
                }
                // Mid synchronized update: keep showing the last frame, check again next tick.
                if stream.render_held(Instant::now())? { continue; }
                if let Some(terminal) = &mut stream.terminal {
                    selection.tick(terminal)?;
                    let mut search_pending = match search.update(terminal) {
                        Ok(pending) => pending,
                        Err(error) => {
                            search = Default::default();
                            pending_copy_search = None;
                            shared.update(|m| m.notice = Some(format!("Search failed: {error:#}")));
                            false
                        }
                    };
                            if search_pending && pending_copy_search.is_some() {
                                for _ in 0..64 {
                                    match search.update(terminal) {
                                        Ok(false) => {
                                            search_pending = false;
                                            break;
                                        }
                                        Ok(true) => {}
                                        Err(error) => {
                                            search = Default::default();
                                            pending_copy_search = None;
                                            shared.update(|m| m.notice = Some(format!("Search failed: {error:#}")));
                                            search_pending = false;
                                            break;
                                        }
                                    }
                                }
                            }
                            if !search_pending
                                && let Some(pending) = pending_copy_search.take()
                                && copy_mode.active_epoch() == Some(pending.epoch)
                                && search.has_needle()
                            {
                                let mut failed = false;
                                for older in pending.steps {
                                    if let Err(error) = search.step(terminal, older) {
                                        search = Default::default();
                                        shared.update(|m| m.notice = Some(format!("Search failed: {error:#}")));
                                        failed = true;
                                        break;
                                    }
                                }
                                if !failed {
                                    selection.after_scroll(terminal)?;
                                    if let Err(error) = copy_mode.move_to_match(terminal, &search) {
                                        fail_copy_mode(&mut copy_mode, &shared, error);
                                    }
                                }
                            }
                            if let Err(error) = copy_mode.sync(terminal) {
                                fail_copy_mode(&mut copy_mode, &shared, error);
                            }
                            let mut frame = renderer.frame(terminal)?;
                            frame.viewport_active = terminal.is_viewport_active()?;
                            if frame.viewport_active { prompt_anchor = false; }
                            sample_echo_facts(&rtt, &mut frame, stream.received, output_ack);
                            frame.prompt_anchor = prompt_anchor;
                            frame.selection_revision = selection_revision;
                            frame.copy = match copy_mode.view(terminal) {
                                Ok(view) => view,
                                Err(error) => {
                                    fail_copy_mode(&mut copy_mode, &shared, error);
                                    None
                                }
                            };
                            frame.search = match search.results(terminal) {
                                Ok(results) => results,
                                Err(error) => { search = Default::default(); shared.update(|m| m.notice = Some(format!("Search failed: {error:#}"))); None }
                            };
                            let yank = pending_yank.take();
                            let osc52 = pending_osc52.take();
                            let ended = copy_mode.ended_epoch();
                            let mut transitioned = false;
                            shared.update(|m| {
                                frame.stream_epoch = m.stream_epoch;
                                m.frame = Some(Arc::new(frame));
                                if let Some(yank) = yank {
                                    m.copy_yank = Some(yank);
                                }
                                if let Some(query) = osc52 {
                                    m.clipboard_read = Some(query);
                                }
                                if ended > m.copy_ended_epoch {
                                    m.copy_ended_epoch = ended;
                                }
                                if !m.connected { m.connected = true; m.status = "Live · snapshot restored".into(); transitioned = true; }
                                if let Some(code) = stream.exit_code { m.status = format!("Process exited · {code}"); }
                            });
                            if transitioned { shared.host_wake.notify(); }
                            dirty = search_pending;
                            last_frame_at = Instant::now();
                } else {
                    dirty = false;
                }
            }
        }.await;
        match result {
            Ok(true) => return,
            Ok(false) => {}
            Err(error) => {
                if error
                    .downcast_ref::<wire::DataClosed>()
                    .is_some_and(|closed| closed.code == Some(4000))
                {
                    shared.update(|m| m.closed_on_server = true);
                    shared.status("Terminal closed on the server", false);
                    return;
                }
                shared.status(format!("Reconnecting · {error:#}"), false);
                // A block that is down gets no attempts, and one that is back gets the next
                // at once. The view that says so clears the flag before it wakes this pane,
                // so the wake is never missed.
                let down = || shared.model.lock().expect("terminal model").unavailable;
                if down() {
                    while down() {
                        available_again.notified().await;
                    }
                } else {
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                        _ = available_again.notified() => {}
                    }
                }
            }
        }
    }
}

/// The shortest gap between two frames when a finished synchronized update is drawn at
/// once, so a program that spams updates is still bounded to 250 frames a second.
pub const SYNC_END_PUBLISH_MIN: Duration = Duration::from_millis(4);

/// Tracks a synchronized-update (`?2026h`/`?2026l`) transition across a burst of
/// stream chunks. Returns `true` when an active hold just ended.
fn advance_sync_hold(held: &mut bool, now_held: bool) -> bool {
    let ended = *held && !now_held;
    *held = now_held;
    ended
}

/// Whether a synchronized update that just ended may be published now rather than at the
/// next tick. A hold that has not ended keeps the last frame, a burst still arriving is
/// drawn by the tick, and the floor bounds a program that spams finished updates.
fn sync_end_due(sync_just_ended: bool, idle: bool, dirty: bool, since_last: Duration) -> bool {
    sync_just_ended && idle && dirty && since_last >= SYNC_END_PUBLISH_MIN
}

/// Queued copy-mode jump/steps waiting for an in-flight search scan to settle.
struct PendingCopySearch {
    epoch: u64,
    steps: Vec<bool>,
}

async fn open_data(
    dial: &transport::DialContext,
    endpoint: &str,
    session: &str,
    block: &str,
    host: &flume::Sender<HostCommand>,
) -> Result<(transport::Socket, wire::Welcome)> {
    loop {
        let (reply, ticket) = tokio::sync::oneshot::channel();
        host.send(HostCommand::Ticket {
            session: session.into(),
            block: block.into(),
            reply,
        })
        .map_err(|_| anyhow::anyhow!("host worker stopped"))?;
        let ticket = ticket.await?.map_err(anyhow::Error::msg)?;
        let mut next = transport::socket_via(dial, endpoint, "/api/data", wire::PROTOCOL).await?;
        match wire::handshake(&mut next, &ticket.token).await {
            Ok(welcome) => return Ok((next, welcome)),
            // The pool removed this single-use token before handing it out. The
            // next request goes through data.connect on a fresh socket.
            Err(error) if ticket.bundled && error.is::<wire::HandshakeRejected>() => {}
            Err(error) => return Err(error),
        }
    }
}

/// Splits `text` into non-empty UTF-8 slices each at most `max_bytes` long.
fn utf8_chunks(mut text: &str, max_bytes: usize) -> Vec<&str> {
    if text.is_empty() || max_bytes == 0 {
        return Vec::new();
    }
    let mut chunks = Vec::new();
    while !text.is_empty() {
        let split = if text.len() <= max_bytes {
            text.len()
        } else {
            let mut end = max_bytes;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            if end == 0 {
                text.chars().next().map_or(text.len(), char::len_utf8)
            } else {
                end
            }
        };
        let (head, tail) = text.split_at(split);
        chunks.push(head);
        text = tail;
    }
    chunks
}

#[cfg(test)]
mod tests;
