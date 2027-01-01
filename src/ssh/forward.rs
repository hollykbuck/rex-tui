//! One local TCP forward. A host keeps this future alive across Rex reconnects.
use super::{Target, apply_agent_std, auth_problem, drain, key_problem};
use crate::{
    platform::group::Group,
    ports::{PortForwardState as State, preferred_local_port},
};
use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    path::PathBuf,
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    net::TcpStream,
    process::ChildStderr,
    sync::{oneshot, watch},
    time::{Instant, sleep, timeout},
};

const LOOPBACK: Ipv4Addr = Ipv4Addr::LOCALHOST;
const POLL: Duration = Duration::from_millis(100);
const READY: Duration = Duration::from_secs(20);
const STABLE: Duration = Duration::from_secs(60);
const BACKOFF: [u64; 6] = [1, 2, 4, 8, 16, 30];
const PAUSED: &str = "Automatic retries paused";
const TAKEN: &str = "Local port in use";

fn reconnect(attempt: usize, uptime: Option<Duration>) -> Option<(usize, Duration)> {
    let used = if uptime.is_some_and(|time| time >= STABLE) {
        0
    } else {
        attempt
    };
    Some((used + 1, Duration::from_secs(*BACKOFF.get(used)?)))
}

pub(crate) struct Forward {
    pub target: Target,
    pub program: PathBuf,
    pub agent: watch::Receiver<Option<PathBuf>>,
    /// The host's automatic retries are paused: a dropped forward waits for Retry too.
    pub paused: watch::Receiver<bool>,
    pub remote: u16,
}

#[derive(Debug, PartialEq)]
enum Failure {
    Bind,
    Transient,
    Permanent(&'static str),
}

// Never put SSH diagnostics (which can include a remote banner) in the popover.
fn failure(stderr: &str, was_active: bool) -> Failure {
    let lower = stderr.to_ascii_lowercase();
    if key_problem(stderr).is_some() || lower.contains("host key verification failed") {
        Failure::Permanent("SSH host key rejected")
    } else if auth_problem(stderr)
        || lower.contains("permission denied")
        || lower.contains("authentication failed")
    {
        Failure::Permanent("SSH authentication failed")
    } else if lower.contains("address already in use") {
        Failure::Bind
    } else if lower.contains("bad configuration")
        || lower.contains("configuration option")
        || lower.contains("bad local forwarding specification")
        || lower.contains("unknown option")
    {
        Failure::Permanent("Invalid SSH configuration")
    } else if was_active
        || [
            "connection refused",
            "connection reset",
            "connection closed",
            "timed out",
            "unreachable",
            "no route to host",
            "resolve hostname",
            "broken pipe",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        Failure::Transient
    } else {
        Failure::Permanent("SSH exited before forwarding")
    }
}

fn candidate(
    remote: u16,
    assigned: Option<u16>,
    conflicts: usize,
) -> Result<TcpListener, &'static str> {
    let preferred = assigned.unwrap_or_else(|| {
        if conflicts == 0 {
            preferred_local_port(remote)
        } else {
            0
        }
    });
    match TcpListener::bind((LOOPBACK, preferred)) {
        Ok(socket) => Ok(socket),
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            if assigned.is_some() {
                return Err(TAKEN);
            }
            TcpListener::bind((LOOPBACK, 0)).map_err(|_| TAKEN)
        }
        Err(_) => Err("Cannot bind local port"),
    }
}

impl Forward {
    fn spawn(&self, probe: TcpListener, local: u16) -> Result<Group, &'static str> {
        let mut command = Command::new(&self.program);
        apply_agent_std(&mut command, self.agent.borrow().as_deref());
        command
            .env("LC_ALL", "C") // failure() classifies the SSH diagnostics.
            .args(self.target.options())
            .args([
                "-N",
                "-T",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "GatewayPorts=no",
                "-o",
                "ForkAfterAuthentication=no",
                "-L",
            ])
            .arg(format!("127.0.0.1:{local}:127.0.0.1:{}", self.remote))
            .arg("--")
            .arg(self.target.destination())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        drop(probe);
        Group::spawn(&mut command).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => "SSH executable not found",
            io::ErrorKind::Unsupported => "SSH forwarding unavailable",
            _ => "Could not start SSH",
        })
    }

    /// `None` means stopped by the person. A failure stays visible until Retry or Dismiss.
    pub async fn run(
        mut self,
        mut stop: oneshot::Receiver<()>,
        report: impl Fn(State),
    ) -> Option<&'static str> {
        let mut assigned = None;
        let mut attempt = 0;
        let mut conflicts = 0;
        loop {
            if !matches!(stop.try_recv(), Err(oneshot::error::TryRecvError::Empty)) {
                return None;
            }
            let probe = match candidate(self.remote, assigned, conflicts) {
                Ok(probe) => probe,
                Err(reason) => return Some(reason),
            };
            let local = probe.local_addr().ok().map(|a| a.port());
            let Some(local) = local else {
                return Some("Cannot read local port");
            };
            let mut child = match self.spawn(probe, local) {
                Ok(child) => child,
                Err(reason) => return Some(reason),
            };
            let Ok(pipe) = ChildStderr::from_std(child.0.stderr.take().expect("piped stderr"))
            else {
                return Some("Cannot read SSH errors");
            };
            let stderr = Arc::new(Mutex::new(String::new()));
            let mut reader = tokio::spawn(drain(pipe, stderr.clone()));
            let mut active = None;
            let result = tokio::select! {
                biased;
                _ = &mut stop => {
                    child.terminate();
                    let _ = timeout(Duration::from_millis(250), async {
                        while !child.exited().unwrap_or(true) {
                            sleep(Duration::from_millis(10)).await;
                        }
                    }).await;
                    reader.abort();
                    return None;
                }
                result = monitor(&child, local, &mut active, &report) => result,
            };
            drop(child);
            if timeout(POLL, &mut reader).await.is_err() {
                reader.abort();
            }
            if active.is_some() {
                assigned = Some(local);
            }
            let error = result
                .err()
                .unwrap_or_else(|| failure(&stderr.lock().expect("ssh stderr"), active.is_some()));
            match error {
                Failure::Bind if assigned.is_none() && conflicts < 3 => {
                    conflicts += 1;
                    continue;
                }
                Failure::Bind => return Some(TAKEN),
                Failure::Permanent(reason) => return Some(reason),
                Failure::Transient if *self.paused.borrow() => return Some(PAUSED),
                Failure::Transient => {}
            }
            let Some((next, delay)) = reconnect(attempt, active.map(|since| since.elapsed()))
            else {
                return Some("SSH reconnect limit reached");
            };
            attempt = next;
            report(State::Reconnecting { local, attempt });
            tokio::select! {
                _ = &mut stop => return None,
                Ok(_) = self.paused.wait_for(|paused| *paused) => return Some(PAUSED),
                _ = sleep(delay) => {}
            }
        }
    }
}

async fn monitor(
    child: &Group,
    local: u16,
    active: &mut Option<Instant>,
    report: impl Fn(State),
) -> Result<(), Failure> {
    let deadline = Instant::now() + READY;
    let exited = || {
        child
            .exited()
            .map_err(|_| Failure::Permanent("Cannot monitor SSH"))
    };
    loop {
        if exited()? {
            return Ok(());
        }
        if active.is_none() {
            if Instant::now() >= deadline {
                return Err(Failure::Transient);
            }
            if listener_ready(child, local).await {
                // Re-verify the child is still alive after confirming ownership so an exit
                // or late ExitOnForwardFailure cannot mark the forward Active.
                if exited()? {
                    return Ok(());
                }
                *active = Some(Instant::now());
                report(State::Active { local });
            }
        }
        sleep(if active.is_some() {
            Duration::from_millis(500)
        } else {
            POLL
        })
        .await;
    }
}

async fn listener_ready(child: &Group, local: u16) -> bool {
    match crate::platform::listener::owns_loopback_listener(child.0.id(), local) {
        Some(owned) => owned,
        None => {
            if matches!(
                timeout(POLL, TcpStream::connect((LOOPBACK, local))).await,
                Ok(Ok(_))
            ) {
                // ExitOnForwardFailure may still be settling a bind conflict.
                sleep(POLL).await;
                true
            } else {
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn managed_forward_limits_reconnects_and_never_retries_permanent_errors() {
        for (used, seconds) in [1, 2, 4, 8, 16, 30].into_iter().enumerate() {
            assert_eq!(
                reconnect(used, None),
                Some((used + 1, Duration::from_secs(seconds)))
            );
        }
        assert_eq!(reconnect(6, Some(Duration::from_secs(59))), None);
        assert_eq!(
            reconnect(6, Some(Duration::from_secs(60))),
            reconnect(0, None)
        );
        for stderr in [
            "Host key verification failed.",
            "Permission denied (publickey).",
            "Bad configuration option: BadKey",
        ] {
            assert!(matches!(failure(stderr, false), Failure::Permanent(_)));
        }
        assert_eq!(
            failure("Connection reset by peer", false),
            Failure::Transient
        );
        assert_eq!(failure("", true), Failure::Transient);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn listener_ownership_rejects_foreign_listener_without_probing() {
        if !crate::platform::listener::SUPPORTS_OWNERSHIP_CHECK {
            return;
        }
        let imposter = TcpListener::bind((LOOPBACK, 0)).unwrap();
        imposter.set_nonblocking(true).unwrap();
        let port = imposter.local_addr().unwrap().port();

        // Sanity check: our own process does own the listener, without connecting to it.
        assert_eq!(
            crate::platform::listener::owns_loopback_listener(std::process::id(), port),
            Some(true)
        );
        assert_eq!(
            imposter.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            crate::platform::listener::owns_loopback_listener(0, port),
            Some(false)
        );

        // A separate child process that never bound `port` must NOT be seen as owner.
        let mut cmd = Command::new("sleep");
        cmd.arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = Group::spawn(&mut cmd).unwrap();
        let child_pid = child.0.id();
        assert_eq!(
            crate::platform::listener::owns_loopback_listener(child_pid, port),
            Some(false)
        );

        let mut active = None;
        let reported = Arc::new(Mutex::new(Vec::new()));
        let reported_sink = reported.clone();
        let poll = timeout(
            Duration::from_millis(300),
            monitor(&child, port, &mut active, move |state| {
                reported_sink.lock().unwrap().push(state);
            }),
        )
        .await;
        assert!(
            poll.is_err(),
            "monitor must stay pending when another process holds the port"
        );
        assert!(active.is_none());
        assert!(reported.lock().unwrap().is_empty());
        assert_eq!(
            imposter.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "ownership check must never open a TCP connection to the listener"
        );

        drop(child);
        assert_eq!(
            crate::platform::listener::owns_loopback_listener(child_pid, port),
            Some(false)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn listener_ownership_confirms_child_listener_without_probing() {
        if !crate::platform::listener::SUPPORTS_OWNERSHIP_CHECK {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let probe = TcpListener::bind((LOOPBACK, 0)).unwrap();
        let port = probe.local_addr().unwrap().port();
        let script = crate::ssh::fake_tool::write(
            &root.join("child-listener"),
            r#"
exec python3 - "$@" <<'PY'
import pathlib, select, socket, sys
port = int(sys.argv[1])
s = socket.socket()
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(('127.0.0.1', port))
s.listen()
pathlib.Path('bound').write_text('ok')
while not pathlib.Path('stop').exists():
    readable, _, _ = select.select([s], [], [], 0.01)
    if readable:
        conn, _ = s.accept()
        conn.close()
        pathlib.Path('probed').write_text('unexpected')
s.close()
PY
"#,
        );
        drop(probe);
        let mut cmd = Command::new(&script);
        cmd.arg(port.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let child = Group::spawn(&mut cmd).unwrap();
        let child_pid = child.0.id();

        let mut active = None;
        let (tx, rx) = oneshot::channel();
        let tx = Mutex::new(Some(tx));
        let wait_active = tokio::select! {
            res = monitor(&child, port, &mut active, |state| {
                if let State::Active { local } = state
                    && let Some(sender) = tx.lock().unwrap().take()
                {
                    let _ = sender.send(local);
                }
            }) => panic!("monitor exited early: {res:?}"),
            res = timeout(Duration::from_secs(5), rx) => res.expect("timed out waiting for Active").unwrap(),
        };
        assert_eq!(wait_active, port);
        assert!(active.is_some());
        assert!(!child.exited().unwrap());
        assert!(
            !root.join("probed").exists(),
            "readiness check must not open a TCP probe connection"
        );

        std::fs::write(root.join("stop"), "").unwrap();
        timeout(Duration::from_secs(3), async {
            while !child.exited().unwrap_or(true) {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("child should exit");
        assert_eq!(
            crate::platform::listener::owns_loopback_listener(child_pid, port),
            Some(false)
        );
        assert!(!root.join("probed").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn managed_forward_ignores_stolen_port_and_retries_without_probing() {
        if !crate::platform::listener::SUPPORTS_OWNERSHIP_CHECK {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let fake_ssh = crate::ssh::fake_tool::write(
            &root.join("ssh"),
            r#"
exec python3 - "$@" <<'PY'
import pathlib, select, socket, sys, time
args = sys.argv[1:]
spec = args[args.index('-L') + 1].split(':')
local_port = int(spec[1])
p1 = pathlib.Path('port1')
if not p1.exists():
    tmp = pathlib.Path('port1.tmp')
    tmp.write_text(str(local_port))
    tmp.rename(p1)
    while not pathlib.Path('proceed').exists():
        time.sleep(0.01)
    print('bind: Address already in use', file=sys.stderr)
    sys.exit(255)
s = socket.socket()
s.bind(('127.0.0.1', local_port))
s.listen()
while True:
    readable, _, _ = select.select([s], [], [], 0.01)
    if readable:
        conn, _ = s.accept()
        conn.close()
        pathlib.Path('probed').write_text('unexpected')
PY
"#,
        );
        let (_agent_tx, agent_rx) = watch::channel(None);
        let (_pause_tx, paused) = watch::channel(false);
        let (stop_tx, stop_rx) = oneshot::channel();
        let (active_tx, active_rx) = oneshot::channel();
        let active_tx = Arc::new(Mutex::new(Some(active_tx)));
        let states = Arc::new(Mutex::new(Vec::new()));
        let states_sink = states.clone();
        let active_sink = active_tx.clone();

        let forward = Forward {
            target: Target::parse("ssh://fixture").unwrap().unwrap(),
            program: fake_ssh,
            agent: agent_rx,
            paused,
            remote: 9425,
        };
        let task = tokio::spawn(async move {
            forward
                .run(stop_rx, move |state| {
                    states_sink.lock().unwrap().push(state);
                    if let State::Active { local } = state
                        && let Some(tx) = active_sink.lock().unwrap().take()
                    {
                        let _ = tx.send(local);
                    }
                })
                .await
        });

        // Wait for attempt 1 to announce its candidate port, then steal that port in our process.
        timeout(Duration::from_secs(5), async {
            while !root.join("port1").exists() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("timed out waiting for attempt 1");
        let stolen_port: u16 = std::fs::read_to_string(root.join("port1"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let imposter = TcpListener::bind((LOOPBACK, stolen_port)).unwrap();
        imposter.set_nonblocking(true).unwrap();

        // Let multiple monitor polls run while attempt 1 is still authenticating and imposter holds the port.
        sleep(Duration::from_millis(300)).await;
        assert!(
            states.lock().unwrap().is_empty(),
            "stolen port must never be reported Active: {:?}",
            states.lock().unwrap()
        );
        assert_eq!(
            imposter.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "monitor must never open a TCP probe connection to the imposter"
        );

        // Release attempt 1 so it exits with EADDRINUSE; Forward::run must retry on a new port.
        std::fs::write(root.join("proceed"), "").unwrap();
        let active_port = timeout(Duration::from_secs(6), active_rx)
            .await
            .expect("timed out waiting for retry Active")
            .unwrap();
        assert_ne!(active_port, stolen_port);
        assert_eq!(
            imposter.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(!root.join("probed").exists());

        stop_tx.send(()).unwrap();
        let result = timeout(Duration::from_secs(3), task)
            .await
            .expect("forward task should stop")
            .unwrap();
        assert_eq!(result, None);
        assert!(!root.join("probed").exists());
    }
}
