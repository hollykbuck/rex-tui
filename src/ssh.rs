//! Reaching a Rex server over SSH. An `ssh://[user@]host[:port][/socket]` endpoint forwards the
//! server's Unix socket on that machine to a local one with `ssh -L`, and the client attaches
//! to the local end like any `unix://` endpoint. Only `sshd` is needed on the other side, so a
//! machine with Tailscale SSH, or any SSH key already set up, works without configuring Rex
//! there. Without a `/socket`, the machine is asked where its server listens: first its own
//! `rex`, as the official client asks ([`STATUS`]), then a shell lookup ([`RESOLVE`]).
use anyhow::{Context, Result, bail, ensure};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub mod agent;
pub(crate) mod forward;
pub mod hostkey;
pub mod install;
pub mod setup;

/// Propagate the chosen SSH agent to a child command via `SSH_AUTH_SOCK` only.
/// Never passes `-o IdentityAgent=...`, so `IdentityAgent` in `~/.ssh/config` still takes
/// precedence for hosts it names.
pub(crate) fn apply_agent_tokio(cmd: &mut tokio::process::Command, agent: Option<&Path>) {
    if let Some(socket) = agent {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
}

pub(crate) fn apply_agent_std(cmd: &mut std::process::Command, agent: Option<&Path>) {
    if let Some(socket) = agent {
        cmd.env("SSH_AUTH_SOCK", socket);
    }
}

/// Test-only stand-ins for external programs.
///
/// By default the program is a symlink to a checked-in shell script that runs a body with
/// `sh`, so tests execute a file that is never opened for writing. Another test
/// forking while a body is written therefore cannot leave a write descriptor on
/// the executed inode, which Linux refuses to run with `ETXTBSY`.
#[cfg(all(test, unix))]
pub(crate) mod fake_tool {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    const SHELL_TOOL: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/ssh-fixture/shell-tool"
    );

    /// Write only the script body for a wrapper or a standalone installer fixture.
    pub(crate) fn write_body(path: &Path, body: &str) -> PathBuf {
        let name = path.file_name().expect("a fixture program has a name");
        let mut body_name = OsString::from(name);
        body_name.push(".body");
        let script = path.with_file_name(body_name);
        std::fs::write(&script, body).unwrap();
        script
    }

    /// Makes `path` a stand-in program that runs `body` with `sh`.
    pub(crate) fn write(path: &Path, body: &str) -> PathBuf {
        write_body(path, body);
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("could not replace {}: {error}", path.display()),
        }
        std::os::unix::fs::symlink(SHELL_TOOL, path).unwrap();
        path.to_path_buf()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProblem {
    Unknown,
    Changed,
}

impl std::fmt::Display for KeyProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Unknown => "SSH host key not trusted. Choose Check host key… before connecting.",
            Self::Changed => {
                "SSH host key changed. Connection refused. Choose Check host key… for details."
            }
        })
    }
}

impl std::error::Error for KeyProblem {}

fn key_problem(stderr: &str) -> Option<KeyProblem> {
    if stderr.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || stderr.contains("REVOKED HOST KEY DETECTED")
        || stderr.contains("POSSIBLE DNS SPOOFING DETECTED")
        || stderr.lines().any(|line| {
            line.starts_with("Host key for ")
                && line.ends_with("has changed and you have requested strict checking.")
        })
    {
        Some(KeyProblem::Changed)
    } else if stderr
        .lines()
        .any(|line| line.starts_with("Certificate invalid:"))
    {
        None
    } else if stderr.lines().any(|line| {
        line.starts_with("No ")
            && line.contains(" host key is known for ")
            && line.ends_with("and you have requested strict checking.")
    }) {
        Some(KeyProblem::Unknown)
    } else {
        None
    }
}

#[derive(Debug)]
pub struct AuthProblem {
    message: String,
}

impl std::fmt::Display for AuthProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AuthProblem {}

fn auth_problem(stderr: &str) -> bool {
    stderr.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        (lower.contains("permission denied (") && lower.contains("publickey"))
            || lower.contains("too many authentication failures")
            || lower.contains("no more authentication methods to try")
    })
}

/// Facts from the last line of the read-only remote lookup. Legacy replies carry
/// only the user; an unknown OS or uid cannot authorize an installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub user: String,
    pub os: String,
    pub uid: Option<u32>,
    pub rex: bool,
}

impl Facts {
    fn parse(line: &str) -> Result<Self> {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        match fields.as_slice() {
            [user, os, uid, rex @ ("rex" | "norex")] => Ok(Self {
                user: (*user).into(),
                os: (*os).into(),
                uid: Some(uid.parse()?),
                rex: *rex == "rex",
            }),
            [user] => Ok(Self {
                user: (*user).into(),
                os: String::new(),
                uid: None,
                rex: false,
            }),
            _ => bail!("The SSH host did not report usable setup facts."),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    NoServer(Facts),
    UnknownKey,
    ChangedKey,
    AuthFailed,
}

impl Problem {
    pub fn from_error(error: &anyhow::Error) -> Option<Self> {
        if let Some(missing) = error.downcast_ref::<MissingServer>() {
            return Some(Self::NoServer(missing.facts.clone()));
        }
        if let Some(key) = error.downcast_ref::<KeyProblem>() {
            return Some(match key {
                KeyProblem::Unknown => Self::UnknownKey,
                KeyProblem::Changed => Self::ChangedKey,
            });
        }
        error
            .downcast_ref::<AuthProblem>()
            .map(|_| Self::AuthFailed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupOffer {
    Start,
    Install,
    Key,
}

impl SetupOffer {
    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Start personal server…",
            Self::Install => "Install Rex on this host…",
            Self::Key => "Check host key…",
        }
    }
}

#[derive(Debug)]
pub struct MissingServer {
    pub facts: Facts,
    message: String,
}
impl std::fmt::Display for MissingServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for MissingServer {}

/// Where an `ssh://` endpoint points.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// The login name; none lets `ssh` apply its configuration and the local user name.
    pub user: Option<String>,
    pub host: String,
    pub port: Option<u16>,
    /// The Rex socket's absolute path on that machine, when the user named it; none asks the
    /// machine (see [`RESOLVE`]).
    pub socket: Option<String>,
}

const USAGE: &str = "Use ssh://user@host, with an optional :port and /path/to/server.sock";

impl Target {
    /// `None` for endpoints of other schemes; an error for a malformed `ssh://` one.
    pub fn parse(endpoint: &str) -> Result<Option<Target>> {
        let Some(rest) = endpoint.strip_prefix("ssh://") else {
            return Ok(None);
        };
        ensure!(!rest.contains(char::is_whitespace), "{USAGE}");
        let (rest, socket) = match rest.find('/') {
            Some(slash) => {
                let socket = &rest[slash..];
                ensure!(
                    socket.len() > 1 && !socket.contains(['\'', '"', '$', '`', '\\']),
                    "Use an absolute socket path after the host, such as /run/rex/server.sock"
                );
                (&rest[..slash], Some(socket))
            }
            None => (rest, None),
        };
        let (user, address) = match rest.rsplit_once('@') {
            Some((user, address)) => (Some(user), address),
            None => (None, rest),
        };
        // An IPv6 address is written in brackets, as in a URL.
        let (host, after) = match address.strip_prefix('[') {
            Some(inner) => {
                let (host, after) = inner.rsplit_once(']').with_context(|| USAGE)?;
                (host, after)
            }
            None => match address.rsplit_once(':') {
                Some((host, _)) => (host, &address[host.len()..]),
                None => (address, ""),
            },
        };
        let port = match after.strip_prefix(':') {
            Some(port) => Some(
                port.parse::<u16>()
                    .ok()
                    .filter(|p| *p > 0)
                    .with_context(|| format!("\"{port}\" is not a port number"))?,
            ),
            None => {
                ensure!(after.is_empty(), "{USAGE}");
                None
            }
        };
        ensure!(!host.is_empty() && !host.starts_with('-'), "{USAGE}");
        ensure!(
            user.is_none_or(|u| !u.is_empty() && !u.starts_with('-') && !u.contains(':')),
            "{USAGE}"
        );
        Ok(Some(Target {
            user: user.map(str::to_owned),
            host: host.to_owned(),
            port,
            socket: socket.map(str::to_owned),
        }))
    }

    /// The `ssh://` endpoint of this target.
    pub fn endpoint(&self) -> String {
        let mut out = String::from("ssh://");
        if let Some(user) = &self.user {
            out.push_str(user);
            out.push('@');
        }
        out.push_str(&self.host_in_url());
        if let Some(port) = self.port {
            out.push_str(&format!(":{port}"));
        }
        if let Some(socket) = &self.socket {
            out.push_str(socket);
        }
        out
    }

    pub fn setup_offer(&self, problem: &Problem) -> Option<SetupOffer> {
        match problem {
            Problem::UnknownKey | Problem::ChangedKey => Some(SetupOffer::Key),
            Problem::NoServer(facts) if self.socket.is_none() && facts.rex => {
                Some(SetupOffer::Start)
            }
            Problem::NoServer(facts)
                if self.socket.is_none()
                    && facts.os == "Linux"
                    && facts.uid.is_some_and(|uid| uid != 0) =>
            {
                Some(SetupOffer::Install)
            }
            _ => None,
        }
    }

    fn missing_server(&self, facts: Facts) -> MissingServer {
        let user = &facts.user;
        let guide = match self.setup_offer(&Problem::NoServer(facts.clone())) {
            Some(offer @ (SetupOffer::Start | SetupOffer::Install)) => {
                format!("Choose {} to review setup.", offer.label())
            }
            _ => "Set up Rex on the host by hand; see docs/tui.md#ssh-hosts.".into(),
        };
        let message = format!(
            "No Rex server found on {} for {user}: nothing in {user}'s runtime directory, /run/rex or /var/run/rex. Attachment never starts a server. {guide} If a server already runs elsewhere, name its socket in the SSH endpoint.",
            self.host
        );
        MissingServer { facts, message }
    }

    /// The host as a URL writes it: an IPv6 address in brackets.
    fn host_in_url(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    /// `user@host` as `ssh` takes it.
    pub fn destination(&self) -> String {
        match &self.user {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }

    /// The options every `ssh` run uses: never prompt or update known hosts, refuse unknown
    /// and changed keys, notice a dead link within a minute, and keep clear of a
    /// `ControlMaster` in the user's configuration, which would take the forward over and keep
    /// it after this `ssh` ends, so the next forward of that path never listens. Logging stays
    /// at its default so a server's banner (how Tailscale SSH explains a refused login) is
    /// seen.
    fn options(&self) -> Vec<String> {
        let mut args = self.config_options();
        args.extend([
            "-o".into(),
            "StrictHostKeyChecking=yes".into(),
            "-o".into(),
            "UpdateHostKeys=no".into(),
        ]);
        args
    }

    fn config_options(&self) -> Vec<String> {
        let mut args = vec![
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            "ControlPath=none".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            "-o".into(),
            "ConnectTimeout=10".into(),
            "-o".into(),
            "ServerAliveInterval=15".into(),
            "-o".into(),
            "ServerAliveCountMax=3".into(),
        ];
        if let Some(port) = self.port {
            args.push("-p".into());
            args.push(port.to_string());
        }
        args
    }

    /// The local socket the forward binds: fixed per endpoint within this process, so panes
    /// reconnect through the same path after a new tunnel replaces a dead one, and in a
    /// directory of this process's own, so another instance (or a probe) forwarding the same
    /// endpoint neither takes this path over nor removes it when it closes.
    pub fn local_socket(&self) -> PathBuf {
        self.local_socket_in(&tunnels_directory())
    }

    pub(crate) fn local_socket_in(&self, base: &Path) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        self.endpoint().hash(&mut hasher);
        base.join(format!("ssh-{}", std::process::id()))
            .join(format!("{:016x}.sock", hasher.finish()))
    }
}

/// Where every process's tunnel sockets live.
fn tunnels_directory() -> PathBuf {
    crate::platform::dirs::runtime()
}

/// Finds the Rex socket on the other machine, trying in order: the path `rex server status`
/// reports, the login user's own server in the runtime directory (Linux) or under
/// Application Support (macOS), then a shared server's `/run/rex/server.sock` or FreeBSD's
/// `/var/run/rex/server.sock`. Prints `sock <path>` for the first that is a socket, else
/// `none <user> <os> <uid> <rex|norex>`. Wrapped in `sh -c '…'`, so no single quotes.
const RESOLVE: &str = r#"p=""; for c in "$(rex server status --autostart=false 2>/dev/null | grep -o "unix:///[^[:space:]]*\.sock" | head -n 1 | sed "s#^unix://##")" "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/rex/server.sock" "$HOME/Library/Application Support/rex/server.sock" /run/rex/server.sock /var/run/rex/server.sock; do if [ -n "$c" ] && [ -S "$c" ]; then p="$c"; break; fi; done; if [ -n "$p" ]; then printf "sock %s\n" "$p"; else r=norex; if command -v rex >/dev/null 2>&1 || [ -x "$HOME/.local/bin/rex" ]; then r=rex; fi; printf "none %s %s %s %s\n" "$(id -un)" "$(uname -s)" "$(id -u)" "$r"; fi"#;

/// What the official Rex client asks a host first: its own `rex`'s status, as JSON. It runs
/// without `sh -c`, so a host whose login shell is not POSIX, or one that runs only Rex's own
/// commands (a Rex gateway), still answers; and it never starts a server.
const STATUS: &str = "rex server status --json --autostart=false";

/// The Unix socket a `rex server status --json` answer names: the primary Unix listener's
/// first address, else a `unix://` endpoint. `None` for anything else, including a path that
/// `ssh -L` could not take.
fn socket_from_status(stdout: &str) -> Option<String> {
    let json = &stdout[stdout.find('{')?..];
    let status: serde_json::Value = serde_json::from_str(json.trim_end()).ok()?;
    let listener = status
        .get("listeners")
        .and_then(serde_json::Value::as_array)
        .and_then(|listeners| {
            listeners.iter().find(|l| {
                l.get("primary").and_then(serde_json::Value::as_bool) == Some(true)
                    && l.get("transport").and_then(serde_json::Value::as_str) == Some("unix")
            })
        })
        .and_then(|l| l.get("addresses")?.as_array()?.first()?.as_str())
        .map(str::to_owned);
    let path = listener.or_else(|| {
        status
            .get("endpoint")?
            .as_str()?
            .strip_prefix("unix://")
            .map(str::to_owned)
    })?;
    let usable = path.starts_with('/')
        && path.len() > 1
        && !path.contains(|c: char| c == ':' || c.is_whitespace() || c.is_control());
    usable.then_some(path)
}

// A login banner can precede the command. Look for the byte we sent, not just any output.
const ECHO: u8 = 0;

/// The command that holds a forward up and echoes [`ECHO`]: the host's own `cat`, which ends
/// when its input does. The login shell runs the command after its startup files, and an alias
/// or function they define for `cat` (fish reads its config for every command, so
/// `alias cat=bat` applies) can hold the byte back until its input ends (#402). Given only
/// `sh -c`, the login shell runs `sh`, which reads no startup files and whose `exec` finds
/// `cat` on the `PATH`. Single quotes mean the same in sh, bash, zsh, fish, csh and tcsh;
/// `command cat` is not a csh command, and `/bin/cat` is missing on NixOS.
const HOLD: &str = "sh -c 'exec cat'";

/// How a forward's `ssh` stays up: `Cat` runs `cat` on the host ([`HOLD`]), which ends when
/// this process's end of its stdin closes, so a client that dies without dropping the tunnel
/// takes the forward with it; `NoCommand` (`-N`), what the official client uses, is for a host
/// that runs no commands, such as a Rex gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Cat,
    NoCommand,
}

/// Whether `ssh` ended because the host refused the remote command, not the login or the
/// forward.
fn command_refused(stderr: &str) -> bool {
    stderr
        .lines()
        .any(|l| l.trim_start().starts_with("exec request failed on channel"))
}

/// The check for a socket the user named: `sock <path>` when it is one, else `missing <path>`.
fn check_script(socket: &str) -> String {
    format!(
        "if [ -S \"{socket}\" ]; then printf \"sock %s\\n\" \"{socket}\"; else printf \"missing %s\\n\" \"{socket}\"; fi"
    )
}

/// Whether `endpoint` is reached over SSH, whatever else is wrong with it.
pub fn is_endpoint(endpoint: &str) -> bool {
    endpoint.starts_with("ssh://")
}

/// A running `ssh -L` forward. Dropping it ends the forward.
pub struct Tunnel {
    child: tokio::process::Child,
    /// Held here because `Child::wait` closes the stdin it still owns, and that would end the
    /// remote `cat` and with it the login the forward lives on.
    stdin: Option<tokio::process::ChildStdin>,
    /// Whether the remote `cat` has echoed the byte written to it: the host ran it, so the
    /// forward is held. A host that refuses the command still sets the forward up for a
    /// moment first, so the local socket accepting is not enough.
    echoed: Arc<AtomicBool>,
    stderr: Arc<Mutex<String>>,
    /// The task copying `ssh`'s stderr into `stderr`; done once `ssh` has exited and the
    /// pipe has drained.
    drained: Option<tokio::task::JoinHandle<()>>,
    local: PathBuf,
    endpoint: String,
    target: Target,
}

impl Tunnel {
    /// A forward for `endpoint` if it is an `ssh://` one, else `None`.
    pub async fn for_endpoint(endpoint: &str) -> Result<Option<Tunnel>> {
        match Target::parse(endpoint)? {
            Some(target) => Ok(Some(Tunnel::open(&target, None).await?)),
            None => Ok(None),
        }
    }

    /// Find the Rex socket on `target`, then forward it to a local socket and wait until the
    /// local end accepts connections and the remote command, if any, has answered.
    pub async fn open(target: &Target, agent: Option<&Path>) -> Result<Tunnel> {
        Self::open_with(target, std::ffi::OsStr::new("ssh"), agent, None).await
    }

    pub(crate) async fn open_with(
        target: &Target,
        ssh: &std::ffi::OsStr,
        agent: Option<&Path>,
        tunnel_dir: Option<&Path>,
    ) -> Result<Tunnel> {
        crate::platform::local::require_ssh()?;
        let remote = resolve_with(target, ssh, agent).await?;
        let local = match tunnel_dir {
            Some(dir) => target.local_socket_in(dir),
            None => target.local_socket(),
        };
        let mut hold = Hold::Cat;
        let mut tunnel = Tunnel::spawn(target, ssh, agent, &local, &remote, hold).await?;
        let started = std::time::Instant::now();
        loop {
            if let Some(status) = tunnel.child.try_wait()? {
                tunnel.settle_stderr().await;
                // A host that runs no commands refuses `cat`; forward without one, as the
                // official client does.
                if hold == Hold::Cat && command_refused(&tunnel.stderr.lock().expect("ssh stderr"))
                {
                    hold = Hold::NoCommand;
                    // Dropping the refused forward removes the local socket and its
                    // directory, so it goes before the next one is made there.
                    drop(tunnel);
                    tunnel = Tunnel::spawn(target, ssh, agent, &local, &remote, hold).await?;
                    continue;
                }
                return Err(tunnel.exit_error(status));
            }
            let held = hold == Hold::NoCommand || tunnel.echoed.load(Ordering::Acquire);
            if held && crate::platform::local::connect(&tunnel.local).await.is_ok() {
                return Ok(tunnel);
            }
            ensure!(
                started.elapsed() < Duration::from_secs(20),
                "ssh {} did not open the forward in time",
                tunnel.target.destination()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Start `ssh -L` from `local` to `remote`, held up as `hold` says.
    async fn spawn(
        target: &Target,
        ssh: &std::ffi::OsStr,
        agent: Option<&Path>,
        local: &Path,
        remote: &str,
        hold: Hold,
    ) -> Result<Tunnel> {
        if let Some(parent) = local.parent() {
            crate::platform::local::prepare_tunnel_directory(parent).await?;
        }
        // Only this process's own earlier forward of the endpoint can be here.
        let _ = tokio::fs::remove_file(local).await;
        let mut cmd = tokio::process::Command::new(ssh);
        apply_agent_tokio(&mut cmd, agent);
        cmd.args(target.options());
        if hold == Hold::NoCommand {
            cmd.arg("-N");
        }
        cmd.args([
            "-T",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "StreamLocalBindUnlink=yes",
        ])
        .arg("-L")
        .arg(format!("{}:{remote}", local.display()))
        .arg("--")
        .arg(target.destination());
        // The remote `cat` ends when its input does, so if this process dies without dropping
        // the tunnel, the closed stdin pipe still ends the forward instead of leaving `ssh`
        // behind. Without a command (`-N`) that guard is gone, and only dropping the tunnel
        // ends the forward.
        if hold == Hold::Cat {
            cmd.arg(HOLD);
        }
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(if hold == Hold::Cat {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(ssh_error)?;
        let mut tunnel = Tunnel::adopt(child, target, local.to_path_buf());
        // `cat` echoes this back once it runs; that is the sign the forward is held.
        if hold == Hold::Cat
            && let Some(stdin) = tunnel.stdin.as_mut()
        {
            let _ = stdin.write_all(&[ECHO]).await;
        }
        Ok(tunnel)
    }

    fn adopt(mut child: tokio::process::Child, target: &Target, local: PathBuf) -> Tunnel {
        let stderr = Arc::new(Mutex::new(String::new()));
        let drained = child.stderr.take().map(|pipe| {
            let sink = stderr.clone();
            tokio::spawn(drain(pipe, sink))
        });
        let echoed = Arc::new(AtomicBool::new(false));
        if let Some(mut pipe) = child.stdout.take() {
            let echoed = echoed.clone();
            // Note the first echo, then keep reading so `cat` never blocks on a full pipe.
            tokio::spawn(async move {
                let mut buffer = [0u8; 64];
                while let Ok(n) = pipe.read(&mut buffer).await {
                    if n == 0 {
                        break;
                    }
                    if buffer[..n].contains(&ECHO) {
                        echoed.store(true, Ordering::Release);
                    }
                }
            });
        }
        Tunnel {
            stdin: child.stdin.take(),
            echoed,
            child,
            stderr,
            drained,
            endpoint: format!("unix://{}", local.display()),
            local,
            target: target.clone(),
        }
    }

    /// Wait (briefly) until everything `ssh` wrote to stderr has been read, once it has
    /// exited.
    async fn settle_stderr(&mut self) {
        if let Some(drained) = self.drained.take() {
            let _ = tokio::time::timeout(Duration::from_secs(1), drained).await;
        }
    }

    /// The `unix://` endpoint of the local end.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Resolves once the forward ends, with why.
    pub async fn closed(&mut self) -> anyhow::Error {
        match self.child.wait().await {
            Ok(status) => self.exit_error(status),
            Err(error) => anyhow::Error::from(error).context("waiting for ssh"),
        }
    }

    fn exit_error(&self, status: std::process::ExitStatus) -> anyhow::Error {
        let stderr = self.stderr.lock().expect("ssh stderr").clone();
        if let Some(problem) = key_problem(&stderr) {
            return problem.into();
        }
        let message = self.exit_message(status);
        if auth_problem(&stderr) {
            return AuthProblem { message }.into();
        }
        anyhow::anyhow!("{message}")
    }

    fn exit_message(&self, status: std::process::ExitStatus) -> String {
        let stderr = self.stderr.lock().expect("ssh stderr");
        match last_line(&stderr) {
            Some(line) => format!("ssh {}: {line}", self.target.destination()),
            None if status.success() => {
                format!("ssh {} closed the forward", self.target.destination())
            }
            None => format!("ssh {} exited ({status})", self.target.destination()),
        }
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(&self.local);
        // Gone once the last forward of this process ends; it fails harmlessly otherwise.
        if let Some(parent) = self.local.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Wait for a tunnel to end; pends forever without one, for `select!` arms.
pub async fn closed(tunnel: &mut Option<Tunnel>) -> anyhow::Error {
    match tunnel {
        Some(tunnel) => tunnel.closed().await,
        None => std::future::pending().await,
    }
}

async fn drain(mut pipe: tokio::process::ChildStderr, sink: Arc<Mutex<String>>) {
    let mut buffer = [0u8; 1024];
    while let Ok(n) = pipe.read(&mut buffer).await {
        if n == 0 {
            break;
        }
        let mut text = sink.lock().expect("ssh stderr");
        text.push_str(&String::from_utf8_lossy(&buffer[..n]));
        truncate_stderr(&mut text);
    }
}

/// Keep roughly the last 4 KiB of `ssh`'s stderr once it passes 8 KiB, cutting on a character
/// boundary so multi-byte text never splits.
fn truncate_stderr(text: &mut String) {
    if text.len() > 8192 {
        let mut cut = text.len() - 4096;
        while !text.is_char_boundary(cut) {
            cut += 1;
        }
        text.drain(..cut);
    }
}

/// The last line `ssh` printed that explains something, without its `ssh: ` prefix. A
/// server's parting words (such as Tailscale SSH refusing a user) beat the generic "Connection
/// closed" that follows them.
fn last_line(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("Warning: Permanently added"))
        .collect();
    let generic = |l: &str| {
        l.starts_with("Connection closed by")
            || l.starts_with("Connection to ")
            || l.starts_with("Transferred:")
            || l.starts_with("Bytes per second:")
    };
    lines
        .iter()
        .rfind(|l| !generic(l))
        .or(lines.last())
        .map(|l| l.strip_prefix("ssh: ").unwrap_or(l).to_owned())
}

fn ssh_error(error: std::io::Error) -> anyhow::Error {
    if error.kind() == std::io::ErrorKind::NotFound {
        anyhow::anyhow!("ssh isn't installed on this machine")
    } else {
        anyhow::Error::from(error).context("run ssh")
    }
}

/// Ask the other machine where its Rex server listens, or whether the socket the user named
/// is there.
pub async fn resolve(target: &Target, agent: Option<&Path>) -> Result<String> {
    resolve_with(target, std::ffi::OsStr::new("ssh"), agent).await
}

async fn resolve_with(
    target: &Target,
    ssh: &std::ffi::OsStr,
    agent: Option<&Path>,
) -> Result<String> {
    let (stdout, stderr) = match lookup(target, ssh, agent).await? {
        Lookup::Socket(path) => return Ok(path),
        Lookup::Shell(stdout, stderr) => (stdout, stderr),
    };
    enum Answer {
        Sock(String),
        None(String),
        Missing(String),
    }
    let answer = stdout.lines().rev().find_map(|l| {
        l.strip_prefix("sock ")
            .map(|p| Answer::Sock(p.to_owned()))
            .or_else(|| {
                l.strip_prefix("none ")
                    .map(|u| Answer::None(u.trim().to_owned()))
            })
            .or_else(|| {
                l.strip_prefix("missing ")
                    .map(|p| Answer::Missing(p.trim().to_owned()))
            })
    });
    match answer {
        Some(Answer::Sock(path)) => Ok(path),
        Some(Answer::None(line)) => Err(target.missing_server(Facts::parse(&line)?).into()),
        Some(Answer::Missing(path)) => bail!(
            "{path} on {} is not a socket. Is Rex running there?",
            target.host
        ),
        None => bail!(
            "ssh {} did not report a Rex socket: {}",
            target.destination(),
            last_line(&stderr).unwrap_or_else(|| stdout.trim().to_owned())
        ),
    }
}

/// Ask the host's own `rex` where its server listens ([`STATUS`]). `None` when it could not
/// say: no `rex` there, no server running, or an answer without a usable Unix socket. An
/// error only when `ssh` itself failed (it exits 255), which the shell lookup would repeat.
async fn status(
    target: &Target,
    ssh: &std::ffi::OsStr,
    agent: Option<&Path>,
) -> Result<Option<String>> {
    let output = run(target, ssh, agent, STATUS).await?;
    if output.status.code() == Some(255) {
        return Err(failure(target, &output));
    }
    if !output.status.success() {
        return Ok(None);
    }
    Ok(socket_from_status(&String::from_utf8_lossy(&output.stdout)))
}

enum Lookup {
    Socket(String),
    Shell(String, String),
}

/// First contact and the strict recheck after confirming a host key must work on
/// the same machines. A successful login need not have a server running yet.
async fn lookup(target: &Target, ssh: &std::ffi::OsStr, agent: Option<&Path>) -> Result<Lookup> {
    if target.socket.is_none()
        && let Some(path) = status(target, ssh, agent).await?
    {
        return Ok(Lookup::Socket(path));
    }
    let script = match &target.socket {
        Some(socket) => check_script(socket),
        None => RESOLVE.to_owned(),
    };
    let output = run(target, ssh, agent, &format!("sh -c '{script}'")).await?;
    if !output.status.success() {
        return Err(failure(target, &output));
    }
    Ok(Lookup::Shell(
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

/// Run `command` on the host and collect what it printed, within 30 seconds.
async fn run(
    target: &Target,
    ssh: &std::ffi::OsStr,
    agent: Option<&Path>,
    command: &str,
) -> Result<std::process::Output> {
    crate::platform::local::require_ssh()?;
    let mut cmd = tokio::process::Command::new(ssh);
    apply_agent_tokio(&mut cmd, agent);
    tokio::time::timeout(
        Duration::from_secs(30),
        cmd.args(target.options())
            .arg("--")
            .arg(target.destination())
            .arg(command)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .with_context(|| format!("ssh {} did not answer", target.destination()))?
    .map_err(ssh_error)
}

/// Why a remote command failed: a host-key or login problem when `ssh` says so, else its last
/// useful line.
fn failure(target: &Target, output: &std::process::Output) -> anyhow::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(problem) = key_problem(&stderr) {
        return problem.into();
    }
    let message = format!(
        "ssh {}: {}",
        target.destination(),
        last_line(&stderr).unwrap_or_else(|| format!("exited ({})", output.status))
    );
    if auth_problem(&stderr) {
        return AuthProblem { message }.into();
    }
    anyhow::anyhow!("{message}")
}

// Tunnel fixtures execute Unix shells and depend on Unix socket paths.
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn stderr_truncation_cuts_on_a_character_boundary() {
        // 9001 bytes: the naive cut at 4905 lands inside a three-byte character.
        let three = format!("a{}", "€".repeat(3000));
        // 8201 bytes: the naive cut at 4105 lands inside a two-byte character.
        let two = format!("{}a", "é".repeat(4100));
        // 8401 bytes: the naive cut at 4305 lands inside a four-byte character.
        let four = format!("{}a", "😀".repeat(2100));
        for original in [three, two, four] {
            assert!(!original.is_char_boundary(original.len() - 4096));
            let mut text = original.clone();
            truncate_stderr(&mut text);
            assert!(std::str::from_utf8(text.as_bytes()).is_ok());
            assert!(text.len() <= 4096 && text.len() >= 4093, "{}", text.len());
            assert!(original.ends_with(&text));
        }
        let mut short = "é".repeat(4096);
        truncate_stderr(&mut short);
        assert_eq!(short.len(), 8192, "at the limit nothing is cut");
    }

    #[test]
    fn only_key_errors_are_classified_and_change_takes_priority() {
        assert_eq!(
            key_problem(
                "No ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed."
            ),
            Some(KeyProblem::Unknown)
        );
        assert_eq!(
            key_problem(
                "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.\n"
            ),
            Some(KeyProblem::Changed)
        );
        for (stderr, expected) in [
            ("Host key verification failed.\r\n", None),
            (
                "WARNING: POSSIBLE DNS SPOOFING DETECTED!\nHost key verification failed.\n",
                Some(KeyProblem::Changed),
            ),
            (
                "Host key for box has changed and you have requested strict checking.\nHost key verification failed.\n",
                Some(KeyProblem::Changed),
            ),
            (
                "Certificate invalid: name is not a listed principal\nHost key verification failed.\n",
                None,
            ),
            (
                "Certificate invalid: expired\nNo ED25519 host key is known for box and you have requested strict checking.\nHost key verification failed.\n",
                None,
            ),
        ] {
            assert_eq!(key_problem(stderr), expected, "{stderr:?}");
        }
        assert_eq!(key_problem("box: Permission denied (publickey)."), None);
        assert_eq!(
            key_problem("ssh: connect to host box port 22: Connection refused"),
            None
        );
        assert!(
            Target::parse("ssh://box")
                .unwrap()
                .unwrap()
                .options()
                .contains(&"StrictHostKeyChecking=yes".into())
        );
    }

    #[test]
    fn targets_parse_and_print() {
        let t = Target::parse("ssh://shuv@box.tail1234.ts.net")
            .unwrap()
            .unwrap();
        assert_eq!(t.user.as_deref(), Some("shuv"));
        assert_eq!(t.host, "box.tail1234.ts.net");
        assert_eq!(t.port, None);
        assert_eq!(t.endpoint(), "ssh://shuv@box.tail1234.ts.net");
        assert_eq!(t.destination(), "shuv@box.tail1234.ts.net");

        let t = Target::parse("ssh://box:2222").unwrap().unwrap();
        assert_eq!(t.user, None);
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.socket, None);
        assert_eq!(t.endpoint(), "ssh://box:2222");
        assert_eq!(t.destination(), "box");

        let t = Target::parse("ssh://ops@box:2222/run/rex/server.sock")
            .unwrap()
            .unwrap();
        assert_eq!(t.user.as_deref(), Some("ops"));
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.socket.as_deref(), Some("/run/rex/server.sock"));
        assert_eq!(t.endpoint(), "ssh://ops@box:2222/run/rex/server.sock");
        assert_eq!(t.destination(), "ops@box");

        let t = Target::parse("ssh://me@[fd7a::1]:22/run/rex/server.sock")
            .unwrap()
            .unwrap();
        assert_eq!(t.host, "fd7a::1");
        assert_eq!(t.port, Some(22));
        assert_eq!(t.endpoint(), "ssh://me@[fd7a::1]:22/run/rex/server.sock");
        assert_eq!(t.destination(), "me@fd7a::1");
        let t = Target::parse("ssh://[fd7a::1]").unwrap().unwrap();
        assert_eq!(t.host, "fd7a::1");
        assert_eq!(t.port, None);

        assert!(Target::parse("https://box").unwrap().is_none());
        assert!(Target::parse("unix:///tmp/x.sock").unwrap().is_none());
        for bad in [
            "ssh://",
            "ssh://@box",
            "ssh://-box",
            "ssh://me@-box",
            "ssh://-user@box",
            "ssh://[-box]",
            "ssh://box:x",
            "ssh://box:0",
            "ssh://box/",
            "ssh://box/run/a b.sock",
            "ssh://box/run/$(x).sock",
            "ssh://a b",
            "ssh://[fd7a::1",
            "ssh://[fd7a::1]x",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn facts_from_current_and_legacy_replies_guide_setup() {
        let target = Target::parse("ssh://ops@box:2222").unwrap().unwrap();
        for (last, expected) in [
            ("ops Linux 1000 norex", Some(SetupOffer::Install)),
            ("ops Linux 0 norex", None),
            ("ops Darwin 1000 norex", None),
            ("ops FreeBSD 1000 rex", Some(SetupOffer::Start)),
            ("ops", None),
        ] {
            let facts = Facts::parse(last).unwrap();
            assert_eq!(facts.user, "ops");
            assert_eq!(
                target.setup_offer(&Problem::NoServer(facts.clone())),
                expected
            );
            let message = target.missing_server(facts).to_string();
            assert!(message.contains("Attachment never starts a server"));
            assert!(message.contains(expected.map_or("docs/tui.md#ssh-hosts", SetupOffer::label)));
        }
        assert_eq!(
            Facts::parse("me Linux 1009 rex").unwrap(),
            Facts {
                user: "me".into(),
                os: "Linux".into(),
                uid: Some(1009),
                rex: true
            }
        );
        assert!(Facts::parse("ops Linux -1 norex").is_err());
        assert!(Facts::parse("ops Linux 1000 maybe").is_err());
    }

    #[test]
    fn the_local_socket_is_fixed_per_endpoint_and_owned_by_this_process() {
        let a = Target::parse("ssh://shuv@box").unwrap().unwrap();
        let b = Target::parse("ssh://shuv@box").unwrap().unwrap();
        let c = Target::parse("ssh://root@box").unwrap().unwrap();
        let d = Target::parse("ssh://shuv@box/run/rex/server.sock")
            .unwrap()
            .unwrap();
        assert_eq!(a.local_socket(), b.local_socket());
        assert_ne!(a.local_socket(), c.local_socket());
        assert_ne!(a.local_socket(), d.local_socket());
        assert!(a.local_socket().to_string_lossy().ends_with(".sock"));
        let own = format!("ssh-{}", std::process::id());
        assert_eq!(
            a.local_socket().parent().unwrap().file_name().unwrap(),
            own.as_str(),
            "another instance forwarding the same endpoint uses another directory"
        );
    }

    #[tokio::test]
    async fn waiting_for_a_tunnel_to_end_leaves_its_login_running() {
        // Stands in for `ssh … cat`, which ends when its stdin does.
        let child = tokio::process::Command::new("sh")
            .args(["-c", "cat >/dev/null; echo the login ended >&2; exit 3"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let target = Target::parse("ssh://me@box").unwrap().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let local = temp.path().join("rex-tunnel.sock");
        let mut tunnel = Tunnel::adopt(child, &target, local);
        assert!(
            tokio::time::timeout(Duration::from_millis(300), tunnel.closed())
                .await
                .is_err(),
            "the forward lasts as long as this process holds it"
        );
        // This process ending closes the pipe, and that ends the forward.
        tunnel.stdin = None;
        let error = tokio::time::timeout(Duration::from_secs(5), tunnel.closed())
            .await
            .expect("the login ends with its stdin");
        assert!(error.to_string().starts_with("ssh me@box"), "{error}");
    }

    #[test]
    fn ssh_stays_clear_of_a_shared_control_master() {
        let target = Target::parse("ssh://me@box").unwrap().unwrap();
        let options = target.options();
        for option in ["ControlMaster=no", "ControlPath=none"] {
            assert!(options.iter().any(|o| o == option), "{option}: {options:?}");
        }
    }

    #[test]
    fn the_check_script_names_the_socket() {
        let script = check_script("/run/rex/server.sock");
        assert!(script.contains("-S \"/run/rex/server.sock\""));
        assert!(!script.contains('\''), "it is wrapped in sh -c '…'");
    }

    #[test]
    fn the_last_useful_stderr_line_is_reported() {
        assert_eq!(
            last_line(
                "Warning: Permanently added 'box' (ED25519) to the list of known hosts.\nshuv@box: Permission denied (publickey).\n"
            ),
            Some("shuv@box: Permission denied (publickey).".into())
        );
        assert_eq!(last_line("\n  \n"), None);
        assert_eq!(
            last_line("ssh: connect to host box port 22: Connection refused"),
            Some("connect to host box port 22: Connection refused".into())
        );
        assert_eq!(
            last_line(
                "tailscale: tailnet policy does not permit you to SSH as user \"me\"\nConnection closed by 100.1.2.3 port 22\n"
            ),
            Some("tailscale: tailnet policy does not permit you to SSH as user \"me\"".into())
        );
        assert_eq!(
            last_line("Connection closed by 100.1.2.3 port 22\n"),
            Some("Connection closed by 100.1.2.3 port 22".into())
        );
    }

    #[test]
    fn the_resolve_script_has_no_single_quotes_and_knows_the_documented_paths() {
        assert!(!RESOLVE.contains('\''), "it is wrapped in sh -c '…'");
        for path in [
            "rex server status",
            "/rex/server.sock",
            "/run/rex/server.sock",
            "/var/run/rex/server.sock",
            "Application Support/rex/server.sock",
        ] {
            assert!(RESOLVE.contains(path), "{path}");
        }
        // The shell accepts it.
        let status = std::process::Command::new("sh")
            .arg("-n")
            .arg("-c")
            .arg(RESOLVE)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn the_status_answer_names_the_primary_unix_socket() {
        // A Rex server's own answer (1.0.2), trimmed.
        let server = r#"{
  "endpoint": "unix:///run/user/1000/rex/server.sock",
  "api_revision": 37,
  "listeners": [
    {"endpoint": "login-server:///run/user/1000/rex/login-server.sock",
     "addresses": ["/run/user/1000/rex/login-server.sock"], "transport": "unix",
     "admission": "login_server"},
    {"endpoint": "unix:///run/user/1000/rex/server.sock",
     "addresses": ["/run/user/1000/rex/server.sock"], "transport": "unix",
     "admission": "peer_credentials", "primary": true}
  ]
}"#;
        assert_eq!(
            socket_from_status(server).as_deref(),
            Some("/run/user/1000/rex/server.sock")
        );
        // A Rex gateway's discovery answer, after a login banner.
        let gateway = "Welcome\n{\"endpoint\":\"unix:///run/rex-gateway/rex.sock\",\"rex_version\":\"1.0.1\",\"api_revision\":31,\"started\":false,\"listeners\":[{\"endpoint\":\"unix:///run/rex-gateway/rex.sock\",\"addresses\":[\"/run/rex-gateway/rex.sock\"],\"transport\":\"unix\",\"primary\":true}]}";
        assert_eq!(
            socket_from_status(gateway).as_deref(),
            Some("/run/rex-gateway/rex.sock")
        );
        // An older answer without listeners still names its endpoint.
        assert_eq!(
            socket_from_status(r#"{"endpoint":"unix:///run/rex/server.sock"}"#).as_deref(),
            Some("/run/rex/server.sock")
        );
        for unusable in [
            "",
            "rex server is not running",
            "sock /run/rex/server.sock",
            r#"{"endpoint":"https://box:7000"}"#,
            r#"{"endpoint":"unix://relative.sock"}"#,
            r#"{"endpoint":"unix:///run/a:b.sock"}"#,
            r#"{"endpoint":"unix:///run/a b.sock"}"#,
            r#"{"listeners":[{"addresses":["/run/x.sock"],"transport":"tcp","primary":true}]}"#,
        ] {
            assert_eq!(socket_from_status(unusable), None, "{unusable:?}");
        }
        assert!(!STATUS.contains('\''), "it runs without a shell");
    }

    #[tokio::test]
    async fn the_hosts_own_rex_is_asked_before_the_shell_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("commands.log");
        let target = Target::parse("ssh://me@box").unwrap().unwrap();

        // A host whose rex answers: the shell lookup never runs.
        let answers = dir.path().join("answers-ssh");
        fake_tool::write(
            &answers,
            &format!(
                r#"#!/bin/sh
for last in "$@"; do :; done
printf '%s\n' "$last" >> '{}'
case "$last" in
  "rex server status --json --autostart=false") printf '{{"endpoint":"unix:///run/rex-gateway/rex.sock"}}\n' ;;
  *) echo "exec request failed on channel 0" >&2; exit 255 ;;
esac
"#,
                log.display()
            ),
        );
        let sock = resolve_with(&target, answers.as_os_str(), None)
            .await
            .unwrap();
        assert_eq!(sock, "/run/rex-gateway/rex.sock");
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);

        // An SSH failure ends discovery immediately, without a second login.
        std::fs::remove_file(&log).unwrap();
        let denied = dir.path().join("denied-ssh");
        fake_tool::write(
            &denied,
            &format!(
                r#"#!/bin/sh
echo attempt >> '{}'
echo "me@box: Permission denied (publickey)." >&2
exit 255
"#,
                log.display()
            ),
        );
        let error = resolve_with(&target, denied.as_os_str(), None)
            .await
            .unwrap_err();
        assert!(error.is::<AuthProblem>());
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "attempt\n");

        // A host without a running server (rex exits 1): the shell lookup decides.
        std::fs::remove_file(&log).unwrap();
        let shell = dir.path().join("shell-ssh");
        fake_tool::write(
            &shell,
            &format!(
                r#"#!/bin/sh
for last in "$@"; do :; done
printf '%s\n' "$last" >> '{}'
case "$last" in
  "rex server status --json --autostart=false") echo "Error: rex server is not running" >&2; exit 1 ;;
  *) printf 'sock /run/rex/server.sock\n' ;;
esac
"#,
                log.display()
            ),
        );
        let sock = resolve_with(&target, shell.as_os_str(), None)
            .await
            .unwrap();
        assert_eq!(sock, "/run/rex/server.sock");
        let commands = std::fs::read_to_string(&log).unwrap();
        assert_eq!(commands.lines().count(), 2, "{commands}");
        assert!(commands.lines().nth(1).unwrap().starts_with("sh -c '"));

        // A named socket is only checked, never looked up through rex.
        std::fs::remove_file(&log).unwrap();
        let named = Target::parse("ssh://me@box/run/rex/server.sock")
            .unwrap()
            .unwrap();
        resolve_with(&named, shell.as_os_str(), None).await.unwrap();
        let commands = std::fs::read_to_string(&log).unwrap();
        assert_eq!(commands.lines().count(), 1, "{commands}");
        assert!(commands.starts_with("sh -c '"));
    }

    #[tokio::test]
    async fn a_host_that_refuses_cat_is_forwarded_without_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("server.sock");
        let _listener = tokio::net::UnixListener::bind(&server).unwrap();
        let log = dir.path().join("forwards.log");
        let ssh = dir.path().join("gateway-ssh");
        fake_tool::write(
            &ssh,
            &format!(
                r#"#!/bin/sh
for last in "$@"; do :; done
case "$last" in
  "rex server status --json --autostart=false") printf '{{"endpoint":"unix:///run/rex-gateway/rex.sock"}}\n'; exit 0 ;;
esac
forward=""; prev=""; hold=command
for arg in "$@"; do
  [ "$prev" = "-L" ] && forward="$arg"
  [ "$arg" = "-N" ] && hold=none
  prev="$arg"
done
echo "$hold" >> '{log}'
ln -sf '{server}' "${{forward%%:*}}"
if [ "$last" = "sh -c 'exec cat'" ]; then
  # A login banner and a working local socket are not proof that cat ran.
  echo "Welcome"
  sleep 0.3
  echo "exec request failed on channel 0" >&2
  exit 255
fi
exec cat
"#,
                log = log.display(),
                server = server.display(),
            ),
        );
        let target = Target::parse("ssh://me@gateway").unwrap().unwrap();
        let tunnels = dir.path().join("tunnels");
        let tunnel = Tunnel::open_with(&target, ssh.as_os_str(), None, Some(&tunnels))
            .await
            .unwrap();
        assert!(tunnel.endpoint().starts_with("unix://"));
        assert!(tokio::net::UnixStream::connect(&tunnel.local).await.is_ok());
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "command\nnone\n",
            "cat first, then -N"
        );

        let local = tunnel.local.clone();
        drop(tunnel);
        assert!(!local.exists());

        // A host that fails for another reason is not retried without a command.
        let refused = dir.path().join("refused-ssh");
        let refused_log = dir.path().join("refused.log");
        fake_tool::write(
            &refused,
            &format!(
                r#"#!/bin/sh
for last in "$@"; do :; done
case "$last" in
  "rex server status --json --autostart=false") printf '{{"endpoint":"unix:///run/rex/server.sock"}}\n'; exit 0 ;;
esac
echo x >> '{}'
echo "channel 2: open failed: administratively prohibited: open failed" >&2
echo "Could not request local forwarding." >&2
exit 255
"#,
                refused_log.display()
            ),
        );
        let error = Tunnel::open_with(&target, refused.as_os_str(), None, Some(&tunnels))
            .await
            .err()
            .expect("the forward is refused");
        assert!(
            error
                .to_string()
                .contains("Could not request local forwarding"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(&refused_log)
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_login_shell_that_makes_cat_buffer_still_echoes() {
        let dir = tempfile::tempdir().unwrap();
        let server = dir.path().join("server.sock");
        let _listener = tokio::net::UnixListener::bind(&server).unwrap();
        let argv = dir.path().join("argv.log");
        let ssh = dir.path().join("login-ssh");
        // The login shell runs the command line with a `cat` function that holds its output
        // until its input ends, as fish's `alias cat=bat` does (#402).
        fake_tool::write(
            &ssh,
            &format!(
                r#"#!/bin/sh
for last in "$@"; do :; done
case "$last" in
  "rex server status --json --autostart=false") printf '{{"endpoint":"unix:///run/rex/server.sock"}}\n'; exit 0 ;;
esac
printf '%s\n' "$@" > '{argv}'
forward=""; prev=""
for arg in "$@"; do
  [ "$prev" = "-L" ] && forward="$arg"
  prev="$arg"
done
ln -sf '{server}' "${{forward%%:*}}"
exec sh -c 'cat() {{ held=$(command cat); printf "%s" "$held"; }}; eval "$1"' login "$last"
"#,
                argv = argv.display(),
                server = server.display(),
            ),
        );
        let target = Target::parse("ssh://me@box").unwrap().unwrap();
        let tunnels = dir.path().join("tunnels");
        let tunnel = Tunnel::open_with(&target, ssh.as_os_str(), None, Some(&tunnels))
            .await
            .unwrap();
        assert!(tunnel.echoed.load(Ordering::Acquire));
        let forward = format!("{}:/run/rex/server.sock", tunnel.local.display());
        assert_eq!(
            std::fs::read_to_string(&argv)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            [
                "-o",
                "ControlMaster=no",
                "-o",
                "ControlPath=none",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "UpdateHostKeys=no",
                "-T",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "StreamLocalBindUnlink=yes",
                "-L",
                &forward,
                "--",
                "me@box",
                "sh -c 'exec cat'",
            ]
        );
    }

    #[test]
    fn only_a_refused_command_counts_as_refused() {
        assert!(command_refused("exec request failed on channel 0\n"));
        assert!(!command_refused("Could not request local forwarding.\n"));
        assert!(!command_refused("me@box: Permission denied (publickey).\n"));
    }

    #[test]
    fn auth_failures_are_classified_below_host_key_problems() {
        for stderr in [
            "user@box: Permission denied (publickey).",
            "user@box: Permission denied (publickey,keyboard-interactive).",
            "Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures",
            "user@box: No more authentication methods to try.",
            "sign_and_send_pubkey: signing failed for ED25519 \"key\" from agent: agent refused operation\nuser@box: Permission denied (publickey).",
        ] {
            assert!(auth_problem(stderr), "{stderr:?}");
            assert_eq!(key_problem(stderr), None, "{stderr:?}");
        }
        // "agent refused operation" alone can be a non-fatal warning before another key succeeds;
        // if the tunnel later drops for an unrelated reason, it must not be mislabeled AuthFailed.
        for non_auth in [
            "ssh: connect to host box port 22: Connection refused",
            "user@box: Permission denied (password).",
            "Host key verification failed.",
            "sign_and_send_pubkey: signing failed for ED25519 \"key\" from agent: agent refused operation",
        ] {
            assert!(!auth_problem(non_auth), "{non_auth:?}");
        }
        // Host key problems must keep higher priority when both lines appear.
        let combined = "No ED25519 host key is known for box and you have requested strict checking.\nuser@box: Permission denied (publickey).\n";
        assert_eq!(key_problem(combined), Some(KeyProblem::Unknown));
    }

    #[tokio::test]
    async fn lookup_propagates_ssh_auth_sock_only_when_configured_without_identity_agent_flag() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("fake-ssh");
        let env_log = dir.path().join("env.log");
        let args_log = dir.path().join("args.log");
        fake_tool::write(
            &ssh,
            &format!(
                "#!/bin/sh\nprintf '%s' \"${{SSH_AUTH_SOCK-UNSET}}\" > '{}'\nprintf '%s\\n' \"$@\" > '{}'\nprintf 'sock /run/rex/server.sock\\n'\n",
                env_log.display(),
                args_log.display()
            ),
        );

        let target = Target::parse("ssh://me@box").unwrap().unwrap();
        let custom = dir.path().join("custom-agent.sock");

        // Configured agent sets SSH_AUTH_SOCK and never passes -o IdentityAgent.
        let sock = resolve_with(&target, ssh.as_os_str(), Some(&custom))
            .await
            .unwrap();
        assert_eq!(sock, "/run/rex/server.sock");
        assert_eq!(
            std::fs::read_to_string(&env_log).unwrap(),
            custom.display().to_string()
        );
        let args = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            !args.to_ascii_lowercase().contains("identityagent"),
            "must never pass -o IdentityAgent: {args}"
        );

        // System default (None) leaves inherited SSH_AUTH_SOCK untouched.
        let expected_inherited =
            std::env::var("SSH_AUTH_SOCK").unwrap_or_else(|_| "UNSET".to_owned());
        resolve_with(&target, ssh.as_os_str(), None).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(&env_log).unwrap(),
            expected_inherited
        );

        // Auth failure from lookup maps to Problem::AuthFailed.
        let deny = dir.path().join("deny-ssh");
        fake_tool::write(
            &deny,
            "#!/bin/sh\necho 'me@box: Permission denied (publickey).' >&2\nexit 255\n",
        );
        let err = resolve_with(&target, deny.as_os_str(), Some(&custom))
            .await
            .unwrap_err();
        assert_eq!(Problem::from_error(&err), Some(Problem::AuthFailed));
        assert!(err.to_string().contains("Permission denied (publickey)"));
    }

    #[test]
    fn ssh_config_identity_agent_takes_precedence_over_ssh_auth_sock_env() {
        let Ok(probe) = std::process::Command::new("ssh").arg("-V").output() else {
            return;
        };
        if !probe.status.success() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("ssh_config");
        let config_agent = dir.path().join("from-config.sock");
        let env_agent = dir.path().join("from-env.sock");
        std::fs::write(
            &config,
            format!(
                "Host special-box\n  IdentityAgent \"{}\"\n",
                config_agent.display()
            ),
        )
        .unwrap();
        let mut cmd = std::process::Command::new("ssh");
        apply_agent_std(&mut cmd, Some(&env_agent));
        let out = cmd
            .args(["-F", config.to_str().unwrap(), "-G", "special-box"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        let identity_agent = stdout
            .lines()
            .find_map(|l| l.strip_prefix("identityagent "))
            .unwrap_or_default();
        assert_eq!(identity_agent, config_agent.to_str().unwrap());
    }
}
