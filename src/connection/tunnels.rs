//! Native `rex forward`: detached `com.superlogical.tunnel` blocks, local listeners and
//! byte relays over the `rex.data.bytes.v1` data stream.
//!
//! Nothing here starts on its own. A person asks for a forward in the UI; the worker creates
//! the block, binds the local side (for `-L`) or records the local target (for `-R` and
//! `ssh-agent`), and carries connections until this control connection ends or the person
//! closes the forward. No request is replayed on another connection.
use super::{Client, HostCommand, Shared};
use crate::{platform::local_socket as local, transport, upload, wire};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{oneshot, watch},
    task::JoinHandle,
};
use tokio_tungstenite::tungstenite::Message;

pub const CREATOR: &str = "com.superlogical.tunnel";
pub const DIAL_FLAVOR: &str = "com.superlogical.tunnel.dial";
pub const LISTEN_FLAVOR: &str = "com.superlogical.tunnel.listen";
pub const INFO_METHOD: &str = "com.superlogical.tunnel.info";
/// The first API revision with the tunnel block creator.
pub const MIN_API_REVISION: u32 = 14;
/// The first API revision whose tunnel flavors take a Unix socket `path`.
pub const UNIX_PATH_MIN_API_REVISION: u32 = 28;
/// The first API revision whose listen flavor accepts `ssh_agent`.
pub const SSH_AGENT_MIN_API_REVISION: u32 = 29;
/// Concurrent relayed connections one forward carries before refusing more.
pub const MAX_CONNECTIONS_PER_TUNNEL: usize = 64;
/// The longest `client_address` or `client_target` Rex accepts.
pub const MAX_CLIENT_TEXT: usize = 255;
const MAX_LABEL_CHARS: usize = 128;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelMode {
    Local,
    Remote,
    SshAgent,
}

impl TunnelMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "-L",
            Self::Remote => "-R",
            Self::SshAgent => "ssh-agent",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Local => "Local (-L): listen here, connect from the server",
            Self::Remote => "Remote (-R): listen on the server, connect from here",
            Self::SshAgent => "SSH agent: forward this machine's agent to the session",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelEndpoint {
    Tcp { host: String, port: u16 },
    Unix { path: String },
}

impl TunnelEndpoint {
    pub fn display(&self) -> String {
        match self {
            Self::Tcp { host, port } => {
                let host = host.trim();
                if host.contains(':') && !host.starts_with('[') {
                    format!("[{host}]:{port}")
                } else {
                    format!("{host}:{port}")
                }
            }
            Self::Unix { path } => path.clone(),
        }
    }
    pub fn is_unix(&self) -> bool {
        matches!(self, Self::Unix { .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TunnelRequest {
    Local {
        session: String,
        /// Local listener on this machine.
        listen: TunnelEndpoint,
        /// Target the server dials.
        target: TunnelEndpoint,
    },
    Remote {
        session: String,
        /// Listener on the server.
        listen: TunnelEndpoint,
        /// Target this machine dials.
        target: TunnelEndpoint,
    },
    SshAgent {
        session: String,
        /// Local SSH agent socket, usually `SSH_AUTH_SOCK`.
        agent: String,
    },
}

impl TunnelRequest {
    pub fn session(&self) -> &str {
        match self {
            Self::Local { session, .. }
            | Self::Remote { session, .. }
            | Self::SshAgent { session, .. } => session,
        }
    }
    pub fn mode(&self) -> TunnelMode {
        match self {
            Self::Local { .. } => TunnelMode::Local,
            Self::Remote { .. } => TunnelMode::Remote,
            Self::SshAgent { .. } => TunnelMode::SshAgent,
        }
    }

    /// Validate what this machine can check before creating the block. Server-side refusals
    /// (ports in use, malformed paths the server rejects) still come back from Rex.
    pub fn validate(&self, api_revision: u32) -> std::result::Result<(), String> {
        if api_revision < MIN_API_REVISION {
            return Err(format!(
                "Tunnel forwards require Rex Server API {MIN_API_REVISION} or newer (this server negotiated {api_revision})"
            ));
        }
        match self {
            Self::Local {
                session,
                listen,
                target,
            } => {
                validate_session(session)?;
                match listen {
                    TunnelEndpoint::Tcp { host, .. } => {
                        validate_local_host(host, "local listen address")?;
                    }
                    TunnelEndpoint::Unix { path } => {
                        if api_revision < UNIX_PATH_MIN_API_REVISION {
                            return Err(format!(
                                "Unix socket forwards require Rex Server API {UNIX_PATH_MIN_API_REVISION} or newer"
                            ));
                        }
                        validate_local_socket_path(path)?;
                        let resolved = local::local_path(path)?;
                        if resolved.as_os_str().len() > MAX_CLIENT_TEXT {
                            return Err(format!(
                                "local socket path is longer than {MAX_CLIENT_TEXT} bytes"
                            ));
                        }
                    }
                }
                match target {
                    TunnelEndpoint::Tcp { host, port } => {
                        validate_server_host(host)?;
                        if *port == 0 {
                            return Err("server target port must be between 1 and 65535".into());
                        }
                    }
                    TunnelEndpoint::Unix { path } => {
                        if api_revision < UNIX_PATH_MIN_API_REVISION {
                            return Err(format!(
                                "Unix socket forwards require Rex Server API {UNIX_PATH_MIN_API_REVISION} or newer"
                            ));
                        }
                        validate_server_socket_path(path)?;
                    }
                }
            }
            Self::Remote {
                session,
                listen,
                target,
            } => {
                validate_session(session)?;
                match listen {
                    TunnelEndpoint::Tcp { host, .. } => {
                        if !host.trim().is_empty() {
                            validate_server_host(host)?;
                        }
                    }
                    TunnelEndpoint::Unix { path } => {
                        if api_revision < UNIX_PATH_MIN_API_REVISION {
                            return Err(format!(
                                "Unix socket forwards require Rex Server API {UNIX_PATH_MIN_API_REVISION} or newer"
                            ));
                        }
                        validate_server_socket_path(path)?;
                    }
                }
                match target {
                    TunnelEndpoint::Tcp { host, port } => {
                        validate_local_host(host, "local target host")?;
                        if *port == 0 {
                            return Err("local target port must be between 1 and 65535".into());
                        }
                    }
                    TunnelEndpoint::Unix { path } => {
                        validate_local_socket_path(path)?;
                    }
                }
                let target_text = local_target_text(target)?;
                if target_text.len() > MAX_CLIENT_TEXT {
                    return Err(format!(
                        "local target is longer than {MAX_CLIENT_TEXT} bytes"
                    ));
                }
            }
            Self::SshAgent { session, agent } => {
                validate_session(session)?;
                if api_revision < SSH_AGENT_MIN_API_REVISION {
                    return Err(format!(
                        "SSH agent forwarding requires Rex Server API {SSH_AGENT_MIN_API_REVISION} or newer"
                    ));
                }
                validate_local_socket_path(agent)?;
                let resolved = local::local_path(agent)?;
                if resolved.as_os_str().len() > MAX_CLIENT_TEXT {
                    return Err(format!(
                        "agent socket path is longer than {MAX_CLIENT_TEXT} bytes"
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn flavor(&self) -> &'static str {
        match self {
            Self::Local { .. } => DIAL_FLAVOR,
            Self::Remote { .. } | Self::SshAgent { .. } => LISTEN_FLAVOR,
        }
    }

    pub fn label(&self) -> String {
        let text = match self {
            Self::Local { listen, target, .. } => {
                format!("fwd -L {} -> {}", listen.display(), target.display())
            }
            Self::Remote { listen, target, .. } => {
                format!("fwd -R {} -> {}", listen.display(), target.display())
            }
            Self::SshAgent { agent, .. } => format!("fwd ssh-agent {agent}"),
        };
        text.chars().take(MAX_LABEL_CHARS).collect()
    }
}

fn validate_session(session: &str) -> std::result::Result<(), String> {
    if session.trim().is_empty() {
        Err("choose a session".into())
    } else {
        Ok(())
    }
}

fn validate_local_host(host: &str, what: &str) -> std::result::Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err(format!("{what} cannot be empty"));
    }
    if host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("{what} contains an invalid character"));
    }
    Ok(())
}

fn validate_server_host(host: &str) -> std::result::Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("target host cannot be empty".into());
    }
    if host.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("target host contains an invalid character".into());
    }
    Ok(())
}

fn validate_local_socket_path(path: &str) -> std::result::Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("socket path cannot be empty".into());
    }
    if path.chars().any(|c| c.is_control() || c == '\0') {
        return Err("socket path contains an invalid character".into());
    }
    if !local::UNIX_SOCKETS {
        return Err("Unix sockets are not supported on this platform".into());
    }
    if path.len() > MAX_CLIENT_TEXT {
        return Err(format!(
            "socket path is longer than {MAX_CLIENT_TEXT} bytes"
        ));
    }
    Ok(())
}

/// A path on the server must be absolute or start with `~/`.
pub fn validate_server_socket_path(path: &str) -> std::result::Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("server socket path cannot be empty".into());
    }
    if path.chars().any(|c| c.is_control() || c == '\0') {
        return Err("server socket path contains an invalid character".into());
    }
    if path.contains(':') {
        return Err("server socket path cannot contain ':'".into());
    }
    if !(path.starts_with('/') || path.starts_with("~/")) {
        return Err("server socket path must be absolute or start with ~/".into());
    }
    if path.len() > MAX_CLIENT_TEXT {
        return Err(format!(
            "server socket path is longer than {MAX_CLIENT_TEXT} bytes"
        ));
    }
    Ok(())
}

fn parse_host_port(text: &str) -> Option<(String, u16)> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        let port = port.parse().ok()?;
        return (!host.is_empty()).then(|| (host.to_owned(), port));
    }
    let (host, port) = text.rsplit_once(':')?;
    if host.is_empty() {
        return None;
    }
    let port = port.parse().ok()?;
    Some((host.to_owned(), port))
}

fn parse_server_endpoint(text: &str) -> std::result::Result<TunnelEndpoint, String> {
    let text = text.trim();
    if text.starts_with('/') || text.starts_with("~/") {
        validate_server_socket_path(text)?;
        return Ok(TunnelEndpoint::Unix {
            path: text.to_owned(),
        });
    }
    let (host, port) =
        parse_host_port(text).ok_or_else(|| format!("cannot parse server target {text:?}"))?;
    validate_server_host(&host)?;
    Ok(TunnelEndpoint::Tcp { host, port })
}

fn parse_local_endpoint(text: &str) -> std::result::Result<TunnelEndpoint, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("address cannot be empty".into());
    }
    if text.contains('/') || text.starts_with('~') || text.starts_with('.') {
        let resolved = local::local_path(text)?;
        return Ok(TunnelEndpoint::Unix {
            path: resolved.to_string_lossy().into_owned(),
        });
    }
    let (host, port) =
        parse_host_port(text).ok_or_else(|| format!("cannot parse address {text:?}"))?;
    Ok(TunnelEndpoint::Tcp { host, port })
}

fn local_target_text(target: &TunnelEndpoint) -> std::result::Result<String, String> {
    match target {
        TunnelEndpoint::Tcp { host, port } => Ok(format!("{}:{port}", host.trim())),
        TunnelEndpoint::Unix { path } => {
            let resolved = local::local_path(path)?;
            resolved
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| "socket path is not valid UTF-8".into())
                .map(|s| {
                    if s.len() > MAX_CLIENT_TEXT {
                        s.chars().take(MAX_CLIENT_TEXT).collect()
                    } else {
                        s
                    }
                })
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelRole {
    Local,
    Remote,
    SshAgent,
}

impl TunnelRole {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "-L",
            Self::Remote => "-R",
            Self::SshAgent => "ssh-agent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelState {
    Active,
    Away,
    Orphaned,
    Failed,
}

impl TunnelState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Away => "away",
            Self::Orphaned => "orphaned",
            Self::Failed => "failed",
        }
    }
}

/// One tunnel block as the Forward panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelView {
    pub session: String,
    pub block_id: String,
    pub label: String,
    pub role: TunnelRole,
    pub state: TunnelState,
    pub owner: Option<String>,
    pub last_owner: Option<String>,
    pub target: Option<String>,
    pub address: Option<String>,
    pub client_address: Option<String>,
    pub client_target: Option<String>,
    pub requested_path: Option<String>,
    pub ssh_agent: bool,
    pub connections: i64,
    /// This TUI process is carrying the local side on this connection.
    pub managed: bool,
    /// Actual local listener address for `-L`, when managed here.
    pub local_address: Option<String>,
    pub error: Option<String>,
}

impl TunnelView {
    pub fn listen_display(&self) -> String {
        match self.role {
            TunnelRole::Local => self
                .local_address
                .clone()
                .or_else(|| self.client_address.clone())
                .or_else(|| self.requested_path.clone())
                .unwrap_or_else(|| "-".into()),
            TunnelRole::Remote | TunnelRole::SshAgent => self
                .address
                .clone()
                .or_else(|| self.requested_path.clone())
                .unwrap_or_else(|| "-".into()),
        }
    }

    pub fn connect_display(&self) -> String {
        match self.role {
            TunnelRole::Local => self.target.clone().unwrap_or_else(|| "-".into()),
            TunnelRole::Remote | TunnelRole::SshAgent => {
                self.client_target.clone().unwrap_or_else(|| "-".into())
            }
        }
    }

    pub fn is_orphaned(&self) -> bool {
        self.state == TunnelState::Orphaned
    }
}

/// One tunnel block record read from `session.list_blocks` and `info`.
struct Record {
    session: String,
    block_id: String,
    label: String,
    owner: Option<String>,
    block_flavor: Option<String>,
    info: Option<Value>,
    info_error: Option<String>,
}

#[derive(Debug)]
enum FetchError {
    Api(String),
    Transport(anyhow::Error),
}

async fn call(control: &mut Client, method: &str, payload: Value) -> Result<Value> {
    Ok(
        tokio::time::timeout(REQUEST_TIMEOUT, control.call_raw(method, payload))
            .await
            .context("Rex request timed out; action was not retried")??,
    )
}

fn api_message(error: &anyhow::Error) -> Option<String> {
    error.downcast_ref::<rexrs::Error>().and_then(|e| match e {
        rexrs::Error::Api(api) => Some(crate::download::display_text(api.message())),
        _ => None,
    })
}

async fn fetch_session(
    control: &mut Client,
    session: &str,
) -> std::result::Result<Vec<Record>, FetchError> {
    let reply = match call(
        control,
        "session.list_blocks",
        json!({"session_id": session}),
    )
    .await
    {
        Ok(reply) => reply,
        Err(error) => {
            return Err(match api_message(&error) {
                Some(message) => FetchError::Api(message),
                None => FetchError::Transport(error),
            });
        }
    };
    let mut records = Vec::new();
    for block in reply["blocks"].as_array().into_iter().flatten() {
        if block["creator_name"].as_str() != Some(CREATOR) {
            continue;
        }
        let Some(block_id) = block["block_id"].as_str() else {
            continue;
        };
        let label = block["label"].as_str().unwrap_or("").to_owned();
        let owner = block["owner"].as_str().map(str::to_owned);
        let block_flavor = block["flavor"].as_str().map(str::to_owned);
        let (info, info_error) = match call(
            control,
            INFO_METHOD,
            json!({"session_id": session, "block_id": block_id, "args": {}}),
        )
        .await
        {
            Ok(info) => (Some(info), None),
            Err(error) => match api_message(&error) {
                Some(message) => (None, Some(message)),
                None => return Err(FetchError::Transport(error)),
            },
        };
        records.push(Record {
            session: session.to_owned(),
            block_id: block_id.to_owned(),
            label,
            owner,
            block_flavor,
            info,
            info_error,
        });
    }
    Ok(records)
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn role_of(record: &Record) -> TunnelRole {
    let info = record.info.as_ref();
    let ssh_agent = info.and_then(|v| v["ssh_agent"].as_bool()).unwrap_or(false);
    let flavor = info.and_then(|v| v["flavor"].as_str()).unwrap_or("");
    let kind = if flavor.is_empty() {
        record.block_flavor.as_deref().unwrap_or("")
    } else {
        flavor
    };
    if kind == "dial" || kind == DIAL_FLAVOR || record.block_flavor.as_deref() == Some(DIAL_FLAVOR)
    {
        TunnelRole::Local
    } else if ssh_agent {
        TunnelRole::SshAgent
    } else {
        TunnelRole::Remote
    }
}

struct LocalTarget {
    endpoint: TunnelEndpoint,
}

impl LocalTarget {
    async fn connect(&self) -> std::io::Result<local::LocalStream> {
        match &self.endpoint {
            TunnelEndpoint::Tcp { host, port } => {
                tokio::time::timeout(CONNECT_TIMEOUT, local::connect_tcp(host, *port))
                    .await
                    .map_err(|_| {
                        std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out")
                    })?
            }
            TunnelEndpoint::Unix { path } => {
                let resolved = local::local_path(path)
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
                tokio::time::timeout(CONNECT_TIMEOUT, local::connect_unix(&resolved))
                    .await
                    .map_err(|_| {
                        std::io::Error::new(std::io::ErrorKind::TimedOut, "connection timed out")
                    })?
            }
        }
    }
}

struct Job {
    session: String,
    role: TunnelRole,
    /// Local target for `-R` / `ssh-agent`; none for `-L`, whose listener dials the server.
    target: Option<LocalTarget>,
    local_address: Option<String>,
    /// Actual options sent when the block was created, reported back to people.
    client_address: Option<String>,
    client_target: Option<String>,
    shutdown: watch::Sender<bool>,
    listener: Option<JoinHandle<()>>,
    active: Arc<AtomicUsize>,
    error: Option<String>,
}

#[derive(Default)]
pub(super) struct Manager {
    shared: Option<Shared>,
    sender: Option<flume::Sender<HostCommand>>,
    endpoint: String,
    jobs: HashMap<String, Job>,
    watched: Option<(String, bool)>,
    refresh_pending: bool,
}

impl Manager {
    pub(super) fn new(
        shared: Shared,
        sender: flume::Sender<HostCommand>,
        endpoint: String,
    ) -> Self {
        Self {
            shared: Some(shared),
            sender: Some(sender),
            endpoint,
            jobs: HashMap::new(),
            watched: None,
            refresh_pending: false,
        }
    }

    fn shared(&self) -> Option<&Shared> {
        self.shared.as_ref()
    }

    pub(super) fn watch(&mut self, session: &str, all: bool) {
        self.watched = Some((session.to_owned(), all));
    }

    pub(super) fn unwatch(&mut self) {
        self.watched = None;
        self.refresh_pending = false;
    }

    pub(super) fn wants_refresh(&self) -> bool {
        self.refresh_pending && self.watched.is_some()
    }

    /// Mark the watched list for a re-read after a block event.
    pub(super) fn note_change(&mut self) {
        if self.watched.is_some() {
            self.refresh_pending = true;
        }
    }

    /// Stop every local listener and relay carried by this connection. Server blocks remain
    /// where Rex puts them and show up again on the next listing.
    pub(super) fn stop_all(&mut self, shared: Option<&Shared>) {
        for (_, mut job) in self.jobs.drain() {
            let _ = job.shutdown.send(true);
            if let Some(listener) = job.listener.take() {
                listener.abort();
            }
        }
        if let Some(shared) = shared.or(self.shared()) {
            shared.update(|m| {
                for view in &mut m.tunnels {
                    view.managed = false;
                    view.local_address = None;
                    if view.state == TunnelState::Active && view.owner == Some(m.client_id.clone())
                    {
                        view.state = TunnelState::Away;
                    }
                }
            });
        }
        self.refresh_pending = false;
    }

    pub(super) fn block_closed(&mut self, shared: &Shared, block: &str) {
        if let Some(mut job) = self.jobs.remove(block) {
            let _ = job.shutdown.send(true);
            if let Some(listener) = job.listener.take() {
                listener.abort();
            }
        }
        shared.update(|m| m.tunnels.retain(|v| v.block_id != block));
        self.note_change();
    }

    /// Refresh the watched forward list now. A transport failure is returned so the host
    /// reconnects; refusals stay in `HostModel::tunnels_error`.
    pub(super) async fn refresh(&mut self, control: &mut Client, shared: &Shared) -> Result<()> {
        let Some((watched_session, all)) = self.watched.clone() else {
            return Ok(());
        };
        let epoch = shared.model.lock().expect("host model").connection_epoch;
        let client_id = shared.model.lock().expect("host model").client_id.clone();
        let sessions: Vec<String> = if all {
            shared
                .model
                .lock()
                .expect("host model")
                .sessions
                .iter()
                .map(|s| s.session_id.clone())
                .collect()
        } else {
            vec![watched_session.clone()]
        };
        shared.update(|m| {
            m.tunnels_loading = true;
            m.tunnels_error = None;
        });
        let mut records = Vec::new();
        let mut first_error: Option<String> = None;
        for session in &sessions {
            match fetch_session(control, session).await {
                Ok(mut list) => records.append(&mut list),
                Err(FetchError::Api(message)) => {
                    first_error.get_or_insert(message);
                }
                Err(FetchError::Transport(error)) => {
                    shared.update(|m| m.tunnels_loading = false);
                    return Err(error);
                }
            }
        }
        // A job whose block is gone in a session we just read is no longer carried.
        let present: std::collections::HashSet<String> =
            records.iter().map(|r| r.block_id.clone()).collect();
        let gone: Vec<String> = self
            .jobs
            .iter()
            .filter(|(block, job)| sessions.contains(&job.session) && !present.contains(*block))
            .map(|(block, _)| block.clone())
            .collect();
        for block in gone {
            if let Some(mut job) = self.jobs.remove(&block) {
                let _ = job.shutdown.send(true);
                if let Some(listener) = job.listener.take() {
                    listener.abort();
                }
            }
        }
        let mut views: Vec<TunnelView> = records
            .iter()
            .map(|record| self.build_view(record, &client_id))
            .collect();
        views.sort_by(|a, b| {
            (a.session.as_str(), a.block_id.as_str())
                .cmp(&(b.session.as_str(), b.block_id.as_str()))
        });
        self.refresh_pending = false;
        shared.update(|m| {
            if m.connection_epoch != epoch {
                return;
            }
            m.tunnels_loading = false;
            m.tunnels_loaded = true;
            m.tunnels_error = first_error;
            m.tunnels = views;
        });
        Ok(())
    }

    fn build_view(&self, record: &Record, client_id: &str) -> TunnelView {
        let job = self.jobs.get(&record.block_id);
        let info = record.info.as_ref();
        let role = job.map(|j| j.role).unwrap_or_else(|| role_of(record));
        let ssh_agent = info
            .and_then(|v| v["ssh_agent"].as_bool())
            .unwrap_or(role == TunnelRole::SshAgent);
        let owner = record.owner.clone();
        let last_owner = info.and_then(|v| opt_str(v, "last_owner"));
        let state = if let Some(job) = job {
            if job.error.is_some() {
                TunnelState::Failed
            } else {
                TunnelState::Active
            }
        } else {
            match &owner {
                Some(owner) if owner == client_id => TunnelState::Away,
                Some(_) => TunnelState::Active,
                None => TunnelState::Orphaned,
            }
        };
        let error = job
            .and_then(|j| j.error.clone())
            .or_else(|| record.info_error.clone());
        TunnelView {
            session: record.session.clone(),
            block_id: record.block_id.clone(),
            label: record.label.clone(),
            role,
            state,
            owner,
            last_owner,
            target: info.and_then(|v| opt_str(v, "target")),
            address: info.and_then(|v| opt_str(v, "address")),
            client_address: job
                .and_then(|j| j.client_address.clone())
                .or_else(|| info.and_then(|v| opt_str(v, "client_address"))),
            client_target: job
                .and_then(|j| j.client_target.clone())
                .or_else(|| info.and_then(|v| opt_str(v, "client_target"))),
            requested_path: info.and_then(|v| opt_str(v, "requested_path")),
            ssh_agent,
            connections: info.and_then(|v| v["connections"].as_i64()).unwrap_or(0),
            managed: job.is_some(),
            local_address: job.and_then(|j| j.local_address.clone()),
            error,
        }
    }

    /// Create one tunnel block and start carrying its local side.
    pub(super) async fn create(
        &mut self,
        control: &mut Client,
        shared: &Shared,
        epoch: u64,
        request: TunnelRequest,
    ) -> Result<()> {
        let revision = control.welcome().api_revision;
        if let Err(message) = request.validate(revision) {
            shared.update(|m| {
                m.tunnels_error = Some(message.clone());
                m.notice = Some(format!("Forward not created: {message}"));
            });
            return Ok(());
        }
        if shared.model.lock().expect("host model").connection_epoch != epoch {
            shared.update(|m| {
                m.tunnels_error = Some("Connection changed".into());
                m.notice = Some("Forward not created: the connection changed.".into());
            });
            return Ok(());
        }
        // Bind the local side first for -L so a failed bind creates no block.
        let bound = match &request {
            TunnelRequest::Local { listen, .. } => match listen {
                TunnelEndpoint::Tcp { host, port } => match local::bind_tcp(host, *port).await {
                    Ok(bound) => Some(bound),
                    Err(error) => {
                        let message = format!("cannot listen on {}: {error}", listen.display());
                        shared.update(|m| {
                            m.tunnels_error = Some(message.clone());
                            m.notice = Some(format!("Forward not created: {message}"));
                        });
                        return Ok(());
                    }
                },
                TunnelEndpoint::Unix { path } => match local::local_path(path) {
                    Ok(resolved) => match local::bind_unix(&resolved).await {
                        Ok(bound) => Some(bound),
                        Err(error) => {
                            let message = format!("cannot listen on {}: {error}", path);
                            shared.update(|m| {
                                m.tunnels_error = Some(message.clone());
                                m.notice = Some(format!("Forward not created: {message}"));
                            });
                            return Ok(());
                        }
                    },
                    Err(message) => {
                        shared.update(|m| {
                            m.tunnels_error = Some(message.clone());
                            m.notice = Some(format!("Forward not created: {message}"));
                        });
                        return Ok(());
                    }
                },
            },
            _ => None,
        };
        let local_address = bound.as_ref().map(|b| b.display.clone());
        let options = match build_options(&request, local_address.as_deref()) {
            Ok(options) => options,
            Err(message) => {
                shared.update(|m| {
                    m.tunnels_error = Some(message.clone());
                    m.notice = Some(format!("Forward not created: {message}"));
                });
                return Ok(());
            }
        };
        let payload = json!({
            "session_id": request.session(),
            "flavor": request.flavor(),
            "options": options,
            "label": request.label(),
        });
        let reply = match super::request(control, "session.new_block", payload).await {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(message) = api_message(&error) {
                    shared.update(|m| {
                        m.tunnels_error = Some(message.clone());
                        m.notice = Some(format!("Forward not created: {message}"));
                    });
                    return Ok(());
                }
                return Err(error);
            }
        };
        let Some(block_id) = reply["block_id"].as_str().map(str::to_owned) else {
            shared.update(|m| {
                m.tunnels_error = Some("Rex created no tunnel block".into());
                m.notice = Some("Forward not created: Rex created no tunnel block.".into());
            });
            return Ok(());
        };
        let session = request.session().to_owned();
        let (shutdown, shutdown_rx) = watch::channel(false);
        let active = Arc::new(AtomicUsize::new(0));
        let role = match request.mode() {
            TunnelMode::Local => TunnelRole::Local,
            TunnelMode::Remote => TunnelRole::Remote,
            TunnelMode::SshAgent => TunnelRole::SshAgent,
        };
        let connect_target = match &request {
            TunnelRequest::Remote { target, .. } => Some(LocalTarget {
                endpoint: target.clone(),
            }),
            TunnelRequest::SshAgent { agent, .. } => Some(LocalTarget {
                endpoint: TunnelEndpoint::Unix {
                    path: agent.clone(),
                },
            }),
            TunnelRequest::Local { .. } => None,
        };
        let client_target = match &request {
            TunnelRequest::Remote { target, .. } => local_target_text(target).ok(),
            TunnelRequest::SshAgent { agent, .. } => local::local_path(agent)
                .ok()
                .and_then(|p| p.to_str().map(str::to_owned)),
            TunnelRequest::Local { .. } => None,
        };
        let mut listener = None;
        if let Some(bound) = bound {
            let shared2 = shared.clone();
            let dial = shared.dial.clone();
            let sender = self.sender.clone();
            let endpoint = self.endpoint.clone();
            let session2 = session.clone();
            let block2 = block_id.clone();
            let active2 = active.clone();
            let mut shutdown2 = shutdown_rx;
            let handle = tokio::task::spawn_local(async move {
                let Some(sender) = sender else {
                    return;
                };
                run_dial_listener(
                    bound,
                    shared2,
                    dial,
                    sender,
                    endpoint,
                    epoch,
                    session2,
                    block2,
                    active2,
                    &mut shutdown2,
                )
                .await;
            });
            listener = Some(handle);
        }
        self.jobs.insert(
            block_id.clone(),
            Job {
                session: session.clone(),
                role,
                target: connect_target,
                local_address: local_address.clone(),
                client_address: local_address.clone(),
                client_target,
                shutdown,
                listener,
                active,
                error: None,
            },
        );
        // Ask info for the authoritative listen address and connection count. A refusal
        // leaves a local fallback view so the block is still visible.
        let info = match call(
            control,
            INFO_METHOD,
            json!({"session_id": session, "block_id": block_id, "args": {}}),
        )
        .await
        {
            Ok(info) => Some(info),
            Err(error) => {
                if api_message(&error).is_none() {
                    return Err(error);
                }
                None
            }
        };
        let record = Record {
            session: session.clone(),
            block_id: block_id.clone(),
            label: request.label(),
            owner: Some(shared.model.lock().expect("host model").client_id.clone()),
            block_flavor: Some(request.flavor().to_owned()),
            info,
            info_error: None,
        };
        let view = self.build_view(&record, &record.owner.clone().unwrap_or_default());
        let summary = format!(
            "Created {} forward: {} -> {}",
            role.label(),
            view.listen_display(),
            view.connect_display()
        );
        shared.update(|m| {
            m.tunnels
                .retain(|v| !(v.block_id == block_id && v.session == session));
            m.tunnels.push(view);
            m.tunnels_loaded = true;
            m.tunnels_error = None;
            m.notice = Some(summary);
        });
        if self.watched.is_some() {
            self.refresh_pending = true;
        }
        Ok(())
    }

    /// Close one tunnel block on this connection only, then stop its local side.
    pub(super) async fn close(
        &mut self,
        control: &mut Client,
        shared: &Shared,
        epoch: u64,
        session: &str,
        block: &str,
    ) -> Result<()> {
        if shared.model.lock().expect("host model").connection_epoch != epoch {
            return Ok(());
        }
        match super::request(
            control,
            "block.close",
            json!({"session_id": session, "block_id": block}),
        )
        .await
        {
            Ok(_) => {
                self.block_closed(shared, block);
                shared.update(|m| m.tunnels_error = None);
                shared.update(|m| m.notice = Some("Closed forward".into()));
                if self.watched.is_some() {
                    self.refresh_pending = true;
                }
            }
            Err(error) => {
                if let Some(message) = api_message(&error) {
                    shared.update(|m| {
                        m.tunnels_error = Some(message.clone());
                        m.notice = Some(format!("Forward not closed: {message}"));
                    });
                } else {
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Answer a `connection_requested` event by carrying the server's accepted connection
    /// to this machine's target. Only the named owner answers.
    pub(super) fn connection_requested(
        &mut self,
        shared: &Shared,
        session: &str,
        block: &str,
        payload: &Value,
    ) {
        let Some(sender) = self.sender.clone() else {
            return;
        };
        let Some(shared_ref) = self.shared.as_ref() else {
            return;
        };
        let client_id = shared.model.lock().expect("host model").client_id.clone();
        if payload["client"].as_str() != Some(client_id.as_str()) {
            return;
        }
        let Some(data_ref) = payload["ref"].as_str() else {
            return;
        };
        if !data_ref.starts_with("conn:")
            || data_ref.len() > 128
            || data_ref
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return;
        }
        let Some(job) = self
            .jobs
            .get_mut(block)
            .filter(|job| job.session == session)
        else {
            return;
        };
        if !matches!(job.role, TunnelRole::Remote | TunnelRole::SshAgent) {
            return;
        }
        if job.active.load(Ordering::Relaxed) >= MAX_CONNECTIONS_PER_TUNNEL {
            return;
        }
        let Some(target) = job.target.as_ref().map(|t| LocalTarget {
            endpoint: t.endpoint.clone(),
        }) else {
            return;
        };
        let active = job.active.clone();
        let mut shutdown = job.shutdown.subscribe();
        let dial = shared_ref.dial.clone();
        let endpoint = self.endpoint.clone();
        let shared2 = shared_ref.clone();
        let error_shared = shared_ref.clone();
        let session2 = session.to_owned();
        let block2 = block.to_owned();
        let data_ref = data_ref.to_owned();
        let epoch = shared.model.lock().expect("host model").connection_epoch;
        tokio::task::spawn_local(async move {
            active.fetch_add(1, Ordering::Relaxed);
            let _guard = ActiveGuard(active);
            if let Err(error) = run_listen_connection(
                shared2,
                dial,
                sender,
                endpoint,
                epoch,
                session2,
                block2.clone(),
                data_ref,
                target,
                &mut shutdown,
            )
            .await
            {
                record_error(
                    &error_shared,
                    &block2,
                    format!("forward connection failed: {error:#}"),
                );
            }
        });
    }

    /// Stop carrying tunnels of a session that was destroyed and drop their rows.
    pub(super) fn session_removed(&mut self, shared: &Shared, session: &str) {
        let blocks: Vec<String> = self
            .jobs
            .iter()
            .filter(|(_, job)| job.session == session)
            .map(|(block, _)| block.clone())
            .collect();
        for block in blocks {
            if let Some(mut job) = self.jobs.remove(&block) {
                let _ = job.shutdown.send(true);
                if let Some(listener) = job.listener.take() {
                    listener.abort();
                }
            }
        }
        shared.update(|m| m.tunnels.retain(|v| v.session != session));
        self.note_change();
    }

    /// An owner change away from this client stops the local relay at once.
    pub(super) fn owner_changed(&mut self, shared: &Shared, block: &str, owner: Option<&str>) {
        let client_id = shared.model.lock().expect("host model").client_id.clone();
        let known = self.jobs.contains_key(block)
            || shared
                .model
                .lock()
                .expect("host model")
                .tunnels
                .iter()
                .any(|v| v.block_id == block);
        if !known {
            return;
        }
        let ours = owner == Some(client_id.as_str());
        if !ours && let Some(mut job) = self.jobs.remove(block) {
            let _ = job.shutdown.send(true);
            if let Some(listener) = job.listener.take() {
                listener.abort();
            }
        }
        let managed = ours && self.jobs.contains_key(block);
        shared.update(|m| {
            if let Some(view) = m.tunnels.iter_mut().find(|v| v.block_id == block) {
                view.owner = owner.map(str::to_owned);
                view.managed = managed;
                if !ours {
                    view.local_address = None;
                    view.state = if owner.is_none() {
                        TunnelState::Orphaned
                    } else {
                        TunnelState::Active
                    };
                } else if !managed {
                    view.state = TunnelState::Away;
                }
            }
        });
        self.note_change();
    }

    /// Answer a connection_requested event that was dropped before this client saw it.
    pub(super) fn request_dropped(&mut self, shared: &Shared, block: &str) {
        record_error(
            shared,
            block,
            "a connection request event was dropped by the server".into(),
        );
    }

    /// Claim an away/orphaned tunnel block and start carrying its local side again.
    pub(super) async fn takeover(
        &mut self,
        control: &mut Client,
        shared: &Shared,
        epoch: u64,
        session: &str,
        block: &str,
    ) -> Result<()> {
        if shared.model.lock().expect("host model").connection_epoch != epoch {
            return Ok(());
        }
        let view = {
            let m = shared.model.lock().expect("host model");
            m.tunnels
                .iter()
                .find(|v| v.block_id == block && v.session == session)
                .cloned()
        };
        let Some(view) = view else {
            shared.update(|m| {
                m.tunnels_error = Some("The forward is no longer listed".into());
                m.notice = Some("Forward not taken over: it is no longer listed.".into());
            });
            return Ok(());
        };
        let (client_id, revision) = {
            let m = shared.model.lock().expect("host model");
            (m.client_id.clone(), m.protocol.api_revision.unwrap_or(0))
        };
        if view.state == TunnelState::Active && view.owner.as_deref() != Some(client_id.as_str()) {
            shared.update(|m| {
                m.tunnels_error = Some("The forward is active on another client".into());
                m.notice = Some(
                    "Forward not taken over: another client carries it. Close it first.".into(),
                );
            });
            return Ok(());
        }
        if revision < MIN_API_REVISION {
            shared.update(|m| {
                m.tunnels_error = Some("Tunnel forwards are not supported by this server".into());
            });
            return Ok(());
        }
        // Bind the local side before claiming, so a failure changes nothing on the server.
        let bound = match view.role {
            TunnelRole::Local => {
                let Some(address) = view.client_address.as_deref() else {
                    shared.update(|m| {
                        m.tunnels_error =
                            Some("The forward did not report a local listen address".into());
                    });
                    return Ok(());
                };
                let listen = match parse_local_endpoint(address) {
                    Ok(listen) => listen,
                    Err(message) => {
                        shared.update(|m| m.tunnels_error = Some(message));
                        return Ok(());
                    }
                };
                let bound = match &listen {
                    TunnelEndpoint::Tcp { host, port } => local::bind_tcp(host, *port).await,
                    TunnelEndpoint::Unix { path } => match local::local_path(path) {
                        Ok(resolved) => local::bind_unix(&resolved).await,
                        Err(message) => {
                            shared.update(|m| m.tunnels_error = Some(message));
                            return Ok(());
                        }
                    },
                };
                match bound {
                    Ok(bound) => Some(bound),
                    Err(error) => {
                        let message = format!("cannot listen on {}: {error}", listen.display());
                        shared.update(|m| {
                            m.tunnels_error = Some(message.clone());
                            m.notice = Some(format!("Forward not taken over: {message}"));
                        });
                        return Ok(());
                    }
                }
            }
            TunnelRole::Remote | TunnelRole::SshAgent => None,
        };
        let claim = super::request(
            control,
            "session.own_block",
            json!({"session_id": session, "block_ids": [block], "mode": "take"}),
        )
        .await;
        let claim = match claim {
            Ok(reply) => reply,
            Err(error) => {
                if let Some(message) = api_message(&error) {
                    shared.update(|m| {
                        m.tunnels_error = Some(message.clone());
                        m.notice = Some(format!("Forward not taken over: {message}"));
                    });
                    return Ok(());
                }
                return Err(error);
            }
        };
        if let Some(owner) = claim["blocks"]
            .as_array()
            .and_then(|list| list.first())
            .and_then(|b| b["owner"].as_str())
            && owner != client_id
        {
            shared.update(|m| {
                m.tunnels_error = Some("Rex did not make this client the owner".into());
                m.notice = Some("Forward not taken over: Rex kept another owner.".into());
            });
            return Ok(());
        }
        let (shutdown, _shutdown_rx) = watch::channel(false);
        let active = Arc::new(AtomicUsize::new(0));
        let local_address = bound.as_ref().map(|b| b.display.clone());
        let (connect_target, client_target) = match view.role {
            TunnelRole::Local => {
                let Some(target) = view.target.as_deref() else {
                    shared.update(|m| {
                        m.tunnels_error =
                            Some("The forward did not report its server target".into());
                    });
                    return Ok(());
                };
                if let Err(message) = parse_server_endpoint(target) {
                    shared.update(|m| m.tunnels_error = Some(message));
                    return Ok(());
                }
                (None, None)
            }
            TunnelRole::Remote => {
                let Some(target_text) = view.client_target.as_deref() else {
                    shared.update(|m| {
                        m.tunnels_error =
                            Some("The forward did not report its local target".into());
                    });
                    return Ok(());
                };
                let target = match parse_local_endpoint(target_text) {
                    Ok(target) => target,
                    Err(message) => {
                        shared.update(|m| m.tunnels_error = Some(message));
                        return Ok(());
                    }
                };
                (
                    Some(LocalTarget { endpoint: target }),
                    Some(target_text.to_owned()),
                )
            }
            TunnelRole::SshAgent => {
                let agent_text = view
                    .client_target
                    .clone()
                    .or_else(|| {
                        std::env::var("SSH_AUTH_SOCK")
                            .ok()
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or_default();
                let resolved = match local::local_path(&agent_text) {
                    Ok(path) => path,
                    Err(message) => {
                        shared.update(|m| m.tunnels_error = Some(message));
                        return Ok(());
                    }
                };
                let text = resolved.to_string_lossy().into_owned();
                (
                    Some(LocalTarget {
                        endpoint: TunnelEndpoint::Unix { path: text.clone() },
                    }),
                    Some(text),
                )
            }
        };
        if let Some(mut old) = self.jobs.remove(block) {
            let _ = old.shutdown.send(true);
            if let Some(listener) = old.listener.take() {
                listener.abort();
            }
        }
        let role = view.role;
        let mut listener = None;
        if let Some(bound) = bound {
            let shared2 = shared.clone();
            let dial = shared.dial.clone();
            let sender = self.sender.clone();
            let endpoint = self.endpoint.clone();
            let session2 = session.to_owned();
            let block2 = block.to_owned();
            let active2 = active.clone();
            let mut shutdown2 = shutdown.subscribe();
            let handle = tokio::task::spawn_local(async move {
                let Some(sender) = sender else {
                    return;
                };
                run_dial_listener(
                    bound,
                    shared2,
                    dial,
                    sender,
                    endpoint,
                    epoch,
                    session2,
                    block2,
                    active2,
                    &mut shutdown2,
                )
                .await;
            });
            listener = Some(handle);
        }
        self.jobs.insert(
            block.to_owned(),
            Job {
                session: session.to_owned(),
                role,
                target: connect_target,
                local_address: local_address.clone(),
                client_address: local_address
                    .clone()
                    .or_else(|| view.client_address.clone()),
                client_target,
                shutdown,
                listener,
                active,
                error: None,
            },
        );
        shared.update(|m| {
            if let Some(v) = m
                .tunnels
                .iter_mut()
                .find(|v| v.block_id == block && v.session == session)
            {
                v.owner = Some(client_id.clone());
                v.state = TunnelState::Active;
                v.managed = true;
                v.local_address = local_address.clone();
                v.error = None;
            }
            m.tunnels_error = None;
            m.notice = Some(format!("Took over {} forward", role.label()));
        });
        if self.watched.is_some() {
            self.refresh_pending = true;
        }
        Ok(())
    }

    pub(super) async fn ticket_reply(
        control: &mut Client,
        shared: &Shared,
        epoch: u64,
        session: String,
        block: String,
        data_ref: String,
        reply: oneshot::Sender<std::result::Result<String, String>>,
    ) -> Result<()> {
        if shared.model.lock().expect("host model").connection_epoch != epoch {
            let _ = reply.send(Err("The connection changed".into()));
            return Ok(());
        }
        if !data_ref.starts_with("conn:") {
            let _ = reply.send(Err("Invalid tunnel stream reference".into()));
            return Ok(());
        }
        shared.update(|m| m.protocol.data_connect_requests += 1);
        let payload = json!({
            "session_id": session,
            "block_id": block,
            "data_ref_id": data_ref,
            "subprotocol": upload::PROTOCOL,
        });
        let result = match super::request(control, "data.connect", payload).await {
            Ok(reply) => reply["ticket"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "Missing data ticket".to_owned()),
            Err(error) => {
                if let Some(message) = api_message(&error) {
                    Err(message)
                } else {
                    let _ = reply.send(Err(format!("{error:#}")));
                    return Err(error);
                }
            }
        };
        let _ = reply.send(result);
        Ok(())
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        let shared = self.shared.clone();
        self.stop_all(shared.as_ref());
    }
}

struct ActiveGuard(Arc<AtomicUsize>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn build_options(
    request: &TunnelRequest,
    local_address: Option<&str>,
) -> std::result::Result<Value, String> {
    match request {
        TunnelRequest::Local { target, .. } => {
            let mut options = match target {
                TunnelEndpoint::Tcp { host, port } => json!({"host": host.trim(), "port": port}),
                TunnelEndpoint::Unix { path } => json!({"path": path.trim()}),
            };
            if let Some(address) = local_address {
                if address.len() > MAX_CLIENT_TEXT {
                    return Err(format!(
                        "local listen address is longer than {MAX_CLIENT_TEXT} bytes"
                    ));
                }
                options["client_address"] = json!(address);
            }
            Ok(options)
        }
        TunnelRequest::Remote { listen, target, .. } => {
            let mut options = match listen {
                TunnelEndpoint::Tcp { host, port } => {
                    let address = match host.trim() {
                        "" => "127.0.0.1",
                        "*" => "0.0.0.0",
                        other => other,
                    };
                    json!({"address": address, "port": port})
                }
                TunnelEndpoint::Unix { path } => json!({"path": path.trim()}),
            };
            let client_target = local_target_text(target)?;
            options["client_target"] = json!(client_target);
            Ok(options)
        }
        TunnelRequest::SshAgent { agent, .. } => {
            let resolved = local::local_path(agent)?;
            let target = resolved
                .to_str()
                .ok_or_else(|| "agent socket path is not valid UTF-8".to_string())?;
            if target.len() > MAX_CLIENT_TEXT {
                return Err(format!(
                    "agent socket path is longer than {MAX_CLIENT_TEXT} bytes"
                ));
            }
            Ok(json!({"ssh_agent": true, "client_target": target}))
        }
    }
}

fn record_error(shared: &Shared, block: &str, message: String) {
    shared.update(|m| {
        if let Some(view) = m.tunnels.iter_mut().find(|v| v.block_id == block) {
            view.error = Some(message);
        }
    });
}

#[allow(clippy::too_many_arguments)]
async fn run_dial_listener(
    bound: local::BoundLocal,
    shared: Shared,
    dial: transport::DialContext,
    sender: flume::Sender<HostCommand>,
    endpoint: String,
    epoch: u64,
    session: String,
    block: String,
    active: Arc<AtomicUsize>,
    shutdown: &mut watch::Receiver<bool>,
) {
    loop {
        let accepted = tokio::select! {
            _ = shutdown.changed() => break,
            result = bound.accept() => result,
        };
        let (stream, _peer) = match accepted {
            Ok(accepted) => accepted,
            Err(error) => {
                record_error(&shared, &block, format!("local listener stopped: {error}"));
                shared.update(|m| {
                    if let Some(view) = m.tunnels.iter_mut().find(|v| v.block_id == block) {
                        view.state = TunnelState::Failed;
                    }
                });
                break;
            }
        };
        if active.load(Ordering::Relaxed) >= MAX_CONNECTIONS_PER_TUNNEL {
            stream.abort();
            continue;
        }
        active.fetch_add(1, Ordering::Relaxed);
        let dial = dial.clone();
        let sender = sender.clone();
        let endpoint2 = endpoint.clone();
        let session2 = session.clone();
        let block2 = block.clone();
        let shared2 = shared.clone();
        let active2 = active.clone();
        let mut shutdown2 = shutdown.clone();
        tokio::task::spawn_local(async move {
            let _guard = ActiveGuard(active2);
            let data_ref = match upload::new_uuid() {
                Ok(id) => format!("conn:{id}"),
                Err(error) => {
                    stream.abort();
                    record_error(
                        &shared2,
                        &block2,
                        format!("cannot make a stream reference: {error:#}"),
                    );
                    return;
                }
            };
            let ticket = match request_ticket(
                &sender,
                epoch,
                &session2,
                &block2,
                &data_ref,
                &mut shutdown2,
            )
            .await
            {
                Ok(ticket) => ticket,
                Err(error) => {
                    stream.abort();
                    record_error(&shared2, &block2, error);
                    return;
                }
            };
            let socket = match open_data(&dial, &endpoint2, &ticket).await {
                Ok(socket) => socket,
                Err(error) => {
                    stream.abort();
                    record_error(&shared2, &block2, format!("data stream failed: {error:#}"));
                    return;
                }
            };
            if let Err(error) = relay(socket, stream, &mut shutdown2).await {
                record_error(&shared2, &block2, format!("relay ended: {error:#}"));
            }
        });
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_listen_connection(
    shared: Shared,
    dial: transport::DialContext,
    sender: flume::Sender<HostCommand>,
    endpoint: String,
    epoch: u64,
    session: String,
    block: String,
    data_ref: String,
    target: LocalTarget,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<()> {
    let stream = match target.connect().await {
        Ok(stream) => stream,
        Err(error) => {
            // Report the failure promptly by opening and dropping the stream: Rex resets the
            // server-side connection when an owner's stream ends with an error.
            record_error(
                &shared,
                &block,
                format!(
                    "cannot connect local target {}: {error}",
                    match &target.endpoint {
                        TunnelEndpoint::Tcp { host, port } => format!("{}:{port}", host.trim()),
                        TunnelEndpoint::Unix { path } => path.clone(),
                    }
                ),
            );
            if let Ok(ticket) =
                request_ticket(&sender, epoch, &session, &block, &data_ref, shutdown).await
                && let Ok(socket) = open_data(&dial, &endpoint, &ticket).await
            {
                drop(socket);
            }
            return Ok(());
        }
    };
    let ticket = match request_ticket(&sender, epoch, &session, &block, &data_ref, shutdown).await {
        Ok(ticket) => ticket,
        Err(error) => {
            stream.abort();
            return Err(anyhow::anyhow!(error));
        }
    };
    let socket = match open_data(&dial, &endpoint, &ticket).await {
        Ok(socket) => socket,
        Err(error) => {
            stream.abort();
            return Err(error);
        }
    };
    relay(socket, stream, shutdown).await
}

async fn request_ticket(
    sender: &flume::Sender<HostCommand>,
    epoch: u64,
    session: &str,
    block: &str,
    data_ref: &str,
    shutdown: &mut watch::Receiver<bool>,
) -> std::result::Result<String, String> {
    let (reply, response) = oneshot::channel();
    sender
        .send(HostCommand::TunnelTicket {
            epoch,
            session: session.to_owned(),
            block: block.to_owned(),
            data_ref: data_ref.to_owned(),
            reply,
        })
        .map_err(|_| "the host connection ended".to_owned())?;
    let wait = async {
        tokio::select! {
            _ = shutdown.changed() => Err("the forward stopped".to_owned()),
            result = tokio::time::timeout(Duration::from_secs(10), response) => {
                match result {
                    Ok(Ok(Ok(ticket))) => Ok(ticket),
                    Ok(Ok(Err(message))) => Err(message),
                    Ok(Err(_)) => Err("the host did not answer the ticket request".into()),
                    Err(_) => Err("the ticket request timed out".into()),
                }
            }
        }
    };
    wait.await
}

async fn open_data(
    dial: &transport::DialContext,
    endpoint: &str,
    ticket: &str,
) -> Result<transport::Socket> {
    let mut socket = transport::socket_via(dial, endpoint, "/api/data", upload::PROTOCOL).await?;
    wire::handshake(&mut socket, ticket).await?;
    Ok(socket)
}

/// Pump bytes both ways between one tunnel data stream and the local connection, preserving
/// TCP half-close: an empty binary message ends one direction without ending the other.
async fn relay(
    socket: transport::Socket,
    local: local::LocalStream,
    shutdown: &mut watch::Receiver<bool>,
) -> Result<()> {
    let (mut sink, mut source) = socket.split();
    let (mut reader, mut writer) = tokio::io::split(local);
    let mut buffer = vec![0u8; CHUNK];
    let mut local_read_done = false;
    let mut local_write_done = false;
    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                return Ok(());
            }
            read = reader.read(&mut buffer), if !local_read_done => {
                match read {
                    Ok(0) => {
                        local_read_done = true;
                        sink.send(Message::Binary(Vec::new().into())).await?;
                    }
                    Ok(n) => {
                        sink.send(Message::Binary(buffer[..n].to_vec().into())).await?;
                    }
                    Err(error) => {
                        abort_halves(reader, writer);
                        return Err(error.into());
                    }
                }
            }
            message = source.next() => {
                match message {
                    Some(Ok(Message::Binary(bytes))) => {
                        if bytes.is_empty() {
                            if !local_write_done {
                                writer.shutdown().await?;
                                local_write_done = true;
                            }
                            if local_read_done {
                                let _ = sink.close().await;
                                return Ok(());
                            }
                        } else if let Err(error) = writer.write_all(&bytes).await {
                            abort_halves(reader, writer);
                            return Err(error.into());
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sink.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Text(_))) => {}
                    Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        let code = frame.as_ref().map(|f| u16::from(f.code));
                        if code.is_some_and(|code| code != 1000) {
                            abort_halves(reader, writer);
                            return Ok(());
                        }
                        if !local_write_done {
                            let _ = writer.shutdown().await;
                        }
                        let _ = sink.close().await;
                        return Ok(());
                    }
                    Some(Err(error)) => {
                        abort_halves(reader, writer);
                        return Err(error.into());
                    }
                    None => {
                        if !local_write_done {
                            let _ = writer.shutdown().await;
                        }
                        return Ok(());
                    }
                }
            }
        }
    }
}

fn abort_halves(
    reader: tokio::io::ReadHalf<local::LocalStream>,
    writer: tokio::io::WriteHalf<local::LocalStream>,
) {
    reader.unsplit(writer).abort();
}
