use super::*;
use tokio::net::UnixListener;

// The control connection stays offline. Only a managed -L can open a listener.
const FORWARD_SSH: &str = r#"
exec python3 - "$@" <<'PY'
import json, os, pathlib, socket, sys, time
path = pathlib.Path
args = sys.argv[1:]
if '-L' not in args or not args[args.index('-L')+1].startswith('127.0.0.1:'):
    print('Permission denied (publickey).', file=sys.stderr)
    sys.exit(255)
spec = args[args.index('-L')+1].split(':')
assert spec[::2] == ['127.0.0.1', '127.0.0.1']
assert os.getenv('LC_ALL') == 'C'
with open('calls', 'a') as f:
    print(json.dumps([args, os.getenv('SSH_AUTH_SOCK')]), file=f)
if path('reject').exists():
    print('private banner ' * 1000, file=sys.stderr)
    print('Host key verification failed.', file=sys.stderr)
    sys.exit(255)
if path('conflict').exists():
    path('conflict').unlink()
    print('bind: Address already in use', file=sys.stderr)
    sys.exit(255)
if path('transient').exists():
    path('transient').unlink()
    print('Connection refused', file=sys.stderr)
    sys.exit(255)
while not path('ready').exists(): time.sleep(.01)
s = socket.socket()
s.bind((spec[0], int(spec[1])))
s.listen()
while not path('disconnect').exists(): time.sleep(.01)
path('disconnect').unlink()
PY
"#;

fn forward_host(dir: &std::path::Path) -> HostConnection {
    let ssh = crate::ssh::fake_tool::write(&dir.join("ssh"), FORWARD_SSH);
    spawn_with_fake_ssh(
        "ssh://dev@box:2222/socket",
        ssh,
        Some(dir.join("agent")),
        dir.join("sockets"),
        AutoRetry::On,
    )
}

#[tokio::test]
async fn managed_forwards_are_bounded_stop_on_session_close_and_ignore_switches() {
    use crate::ports::{MAX_PORT_FORWARDS, PortForwardState::*};
    let shared = test_shared(HostModel {
        sessions: boot().attach_all.sessions,
        selected: Some(SESSION.into()),
        views: [(SESSION.into(), terminal_view(SESSION, 1, &[("b", None)]))].into(),
        ..Default::default()
    });
    let startup = Startup {
        auto_retry: AutoRetry::On,
        label: "fixture".into(),
        preferred: None,
        create: None,
        block: None,
        theme: None,
        ssh_auth_sock: None,
        prompts_enabled: false,
        max_api_revision: transport::API_REVISION,
        dial: transport::DialContext::direct(),
        ssh_program: Some(PathBuf::new()),
        tunnel_dir: None,
    };
    let report = crate::ports::PortSnapshot::parse(&json!({
        "ports": (1..=17).map(|port| json!({"port":port,"protocol":"tcp","address":"127.0.0.1"})).collect::<Vec<_>>()
    }));
    shared.update(|m| {
        m.ports.insert("b".into(), report);
        m.ports.insert(
            "other".into(),
            crate::ports::PortSnapshot::parse(&json!({
                "ports":[{"port":99, "address":"127.0.0.1", "protocol":"tcp"}]
            })),
        );
    });
    // Dispatch synchronously before any job gets its first poll.
    tokio::task::LocalSet::new()
        .run_until(async {
            let mut manager = forwards::ForwardManager::new("ssh://fixture", &startup, &shared);
            for remote_port in [0, 99, 1].into_iter().chain(1..=17) {
                manager.handle(&HostCommand::StartPortForward { remote_port });
            }
            let states = || shared.model.lock().unwrap().port_forwards.clone();
            assert_eq!(
                states().keys().copied().collect::<Vec<_>>(),
                (1..=16).collect::<Vec<_>>()
            );
            assert_eq!(states().len(), MAX_PORT_FORWARDS);
            shared.update(|m| {
                m.selected = None;
                m.ports.clear();
            });
            manager.stop_closed_sessions();
            assert!(states().values().all(|s| *s == Starting));
            shared.update(|m| m.sessions.clear());
            manager.stop_closed_sessions();
            assert!(states().values().all(|s| *s == Stopping));
            wait_for(Duration::from_secs(2), || states().is_empty()).await;
        })
        .await;
}

async fn start_forward(host: &HostConnection, port: u16) {
    wait_for(Duration::from_secs(5), || {
        host.model.lock().unwrap().ssh_problem == Some(crate::ssh::Problem::AuthFailed)
    })
    .await;
    offer_port(host, port);
}

/// Reports a listening port in the selected session and forwards it.
pub(super) fn offer_port(host: &HostConnection, port: u16) {
    let report = crate::ports::PortSnapshot::parse(&json!({
        "ports":[{"port":port, "address":"0.0.0.0", "protocol":"tcp"}]
    }));
    {
        let mut model = host.model.lock().unwrap();
        model.selected = Some(SESSION.into());
        model
            .views
            .insert(SESSION.into(), terminal_view(SESSION, 1, &[("b", None)]));
        model.ports.insert("b".into(), report);
    }
    host.commands
        .send(HostCommand::StartPortForward { remote_port: port })
        .unwrap();
}

#[tokio::test]
async fn managed_forward_waits_for_listener_reconnects_on_same_port_and_stops_offline() {
    use crate::ports::PortForwardState::*;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let remote = occupied.local_addr().unwrap().port();
    let host = forward_host(root);
    let state = || {
        host.model
            .lock()
            .unwrap()
            .port_forwards
            .get(&remote)
            .copied()
    };
    let limit = Duration::from_secs(6);
    start_forward(&host, remote).await;
    wait_for(limit, || root.join("calls").exists()).await;
    assert_eq!(state(), Some(Starting));
    std::fs::write(root.join("ready"), "").unwrap();
    wait_for(limit, || matches!(state(), Some(Active { .. }))).await;
    let Some(Active { local }) = state() else {
        unreachable!()
    };
    assert_ne!(local, remote);
    host.commands
        .send(HostCommand::SshAgent {
            socket: Some(root.join("new-agent")),
            wake_auth_retry: false,
        })
        .unwrap();
    std::fs::write(root.join("disconnect"), "").unwrap();
    wait_for(limit, || {
        state() == Some(Reconnecting { local, attempt: 1 })
    })
    .await;
    wait_for(limit, || state() == Some(Active { local })).await;
    let calls = std::fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2);
    for (line, agent) in calls.lines().zip(["agent", "new-agent"]) {
        let (args, socket): (Vec<String>, PathBuf) = serde_json::from_str(line).unwrap();
        assert_eq!(socket, root.join(agent));
        assert!(args.ends_with(&[
            "-N".into(),
            "-T".into(),
            "-o".into(),
            "ExitOnForwardFailure=yes".into(),
            "-o".into(),
            "GatewayPorts=no".into(),
            "-o".into(),
            "ForkAfterAuthentication=no".into(),
            "-L".into(),
            format!("127.0.0.1:{local}:127.0.0.1:{remote}"),
            "--".into(),
            "dev@box".into()
        ]));
        assert!(args.windows(2).any(|pair| pair == ["-p", "2222"]));
        assert!(args.contains(&"StrictHostKeyChecking=yes".into()));
        assert!(!args.iter().any(|s| s.contains("IdentityAgent")));
    }
    host.commands
        .send(HostCommand::StopPortForward {
            remote_port: remote,
        })
        .unwrap();
    wait_for(limit, || state().is_none()).await;
    std::net::TcpListener::bind(("127.0.0.1", local)).unwrap();
}

#[tokio::test]
async fn managed_forward_can_change_ports_before_first_active_listener() {
    use crate::{ports::PortForwardState::*, ssh::forward::Forward};
    use std::{cell::RefCell, net::TcpListener};
    use tokio::sync::{oneshot, watch};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let program = crate::ssh::fake_tool::write(&root.join("ssh"), FORWARD_SSH);
    std::fs::write(root.join("transient"), "").unwrap();
    let preferred = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let remote = preferred.local_addr().unwrap().port();
    let (_agent, agent) = watch::channel(None);
    let (stop, stopped) = oneshot::channel();
    let stop = std::cell::Cell::new(Some(stop));
    let occupied = RefCell::new(None);
    let forward = Forward {
        target: crate::ssh::Target::parse("ssh://fixture").unwrap().unwrap(),
        program,
        agent,
        paused: watch::channel(false).1,
        remote,
    };
    let report = |state| match state {
        Reconnecting { local, attempt: 1 } => {
            // Claim the first candidate synchronously, before the retry can start.
            let listener = TcpListener::bind(("127.0.0.1", local)).unwrap();
            occupied.replace(Some(listener));
            std::fs::write(root.join("ready"), "").unwrap();
        }
        Active { local } => {
            let first = occupied.borrow();
            assert_ne!(local, first.as_ref().unwrap().local_addr().unwrap().port());
            stop.take().unwrap().send(()).unwrap();
        }
        other => panic!("unexpected forward state: {other:?}"),
    };
    let result = tokio::time::timeout(Duration::from_secs(6), forward.run(stopped, report))
        .await
        .unwrap();
    assert_eq!(result, None);
}

#[tokio::test]
async fn managed_forward_reports_a_taken_reconnect_port_and_stop_all_reaps_the_rest() {
    use crate::ports::PortForwardState::*;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = forward_host(root);
    let limit = Duration::from_secs(6);
    let states = || host.model.lock().unwrap().port_forwards.clone();
    std::fs::write(root.join("ready"), "").unwrap();
    start_forward(&host, 80).await;
    wait_for(limit, || matches!(states().get(&80), Some(Active { .. }))).await;
    let Active { local } = states()[&80] else {
        unreachable!()
    };
    std::fs::write(root.join("disconnect"), "").unwrap();
    wait_for(limit, || {
        matches!(states().get(&80), Some(Reconnecting { .. }))
    })
    .await;
    let _occupied = std::net::TcpListener::bind(("127.0.0.1", local)).unwrap();
    wait_for(limit, || {
        states().get(&80)
            == Some(&Failed {
                reason: "Local port in use",
            })
    })
    .await;
    for port in [81, 82] {
        start_forward(&host, port).await;
        wait_for(limit, || matches!(states().get(&port), Some(Active { .. }))).await;
    }
    let running = states();
    host.commands
        .send(HostCommand::StopAllPortForwards)
        .unwrap();
    wait_for(limit, || states().len() == 1).await;
    assert!(matches!(states().get(&80), Some(Failed { .. })));
    for port in [81, 82] {
        let Active { local } = running[&port] else {
            unreachable!()
        };
        std::net::TcpListener::bind(("127.0.0.1", local)).unwrap();
    }
}

#[tokio::test]
async fn managed_forward_rejects_early_exit_retries_bind_and_reaps_on_host_exit() {
    use crate::ports::PortForwardState::*;
    for fast_exit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let host = forward_host(root);
        let remote = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let state = || {
            host.model
                .lock()
                .unwrap()
                .port_forwards
                .get(&remote)
                .copied()
        };
        let limit = Duration::from_secs(6);
        std::fs::write(root.join("reject"), "").unwrap();
        start_forward(&host, remote).await;
        wait_for(limit, || matches!(state(), Some(Failed { .. }))).await;
        assert_eq!(
            state(),
            Some(Failed {
                reason: "SSH host key rejected"
            })
        );
        std::fs::remove_file(root.join("reject")).unwrap();
        std::fs::write(root.join("conflict"), "").unwrap();
        std::fs::write(root.join("ready"), "").unwrap();
        host.model.lock().unwrap().ports.clear();
        host.commands
            .send(HostCommand::StartPortForward {
                remote_port: remote,
            })
            .unwrap();
        wait_for(limit, || matches!(state(), Some(Active { .. }))).await;
        let Some(Active { local }) = state() else {
            unreachable!()
        };
        assert_eq!(
            std::fs::read_to_string(root.join("calls"))
                .unwrap()
                .lines()
                .count(),
            3
        );
        let id = Arc::as_ptr(&host.model) as usize;
        if fast_exit {
            shut_down_hosts_where(|h| h == id);
        } else {
            drop(host);
        }
        assert!(wait_until(Duration::from_secs(2), |running| !running.contains(&id)));
        std::net::TcpListener::bind(("127.0.0.1", local)).unwrap();
    }
}

pub(super) fn spawn_with_fake_ssh(
    endpoint: &str,
    ssh_program: PathBuf,
    ssh_auth_sock: Option<PathBuf>,
    tunnel_dir: PathBuf,
    auto_retry: AutoRetry,
) -> HostConnection {
    HostConnection::spawn_internal(
        endpoint.into(),
        Startup {
            auto_retry,
            label: "test".into(),
            preferred: None,
            create: None,
            block: None,
            theme: None,
            ssh_auth_sock,
            prompts_enabled: false,
            max_api_revision: transport::API_REVISION,
            dial: transport::DialContext::direct(),
            ssh_program: Some(ssh_program),
            tunnel_dir: Some(tunnel_dir),
        },
        false,
    )
}

#[allow(clippy::result_large_err)] // tungstenite's callback fixes the error type.
pub(super) async fn accept_unix(
    listener: &UnixListener,
) -> WebSocketStream<tokio::net::UnixStream> {
    // Tunnel::open probes readiness with a raw connect-and-drop before WebSocket connects.
    loop {
        let (stream, _) = listener.accept().await.unwrap();
        if let Ok(ws) = tokio_tungstenite::accept_hdr_async(
            stream,
            |_: &_, mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                response
                    .headers_mut()
                    .insert("Sec-WebSocket-Protocol", "rex.control.v1".parse().unwrap());
                Ok(response)
            },
        )
        .await
        {
            return ws;
        }
    }
}

pub(super) async fn wait_for(timeout: Duration, predicate: impl Fn() -> bool) {
    tokio::time::timeout(timeout, async {
        while !predicate() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for host state");
}

#[tokio::test]
async fn ssh_agent_command_does_not_drop_connected_host_and_wakes_only_auth_failed_ssh() {
    let dir = tempfile::tempdir().unwrap();
    let good_sock = dir.path().join("good-agent.sock");
    let bad_sock = dir.path().join("bad-agent.sock");
    let count_file = dir.path().join("attempts");

    // Start a real mock Rex control server on a local Unix socket; our fake `ssh -L`
    // simply symlinks the requested local tunnel path to this server socket and waits on stdin.
    let server_sock = dir.path().join("rex-server.sock");
    let listener = UnixListener::bind(&server_sock).unwrap();
    let server = tokio::spawn(async move {
        let mut ws = accept_unix(&listener).await;
        let hello =
            serde_json::from_str::<Value>(ws.next().await.unwrap().unwrap().to_text().unwrap())
                .unwrap();
        assert_eq!(hello["api_revision"], transport::API_REVISION);
        ws.send(Message::Text(
            json!({
                "type": "welcome",
                "protocol": "rex.control.v1",
                "api_revision": 13,
                "limits": {"max_message_bytes": 65536},
                "client": {"id": "client:ssh-test", "reconnect_token": "tok"}
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        let req =
            serde_json::from_str::<Value>(ws.next().await.unwrap().unwrap().to_text().unwrap())
                .unwrap();
        assert_eq!(req["method"], "session.bootstrap");
        ws.send(Message::Text(
            json!({
                "type": "response",
                "id": req["id"],
                "seq": 1,
                "payload": boot()
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        while let Some(Ok(msg)) = ws.next().await {
            if matches!(msg, Message::Close(_)) {
                break;
            }
        }
    });

    let fake_ssh = dir.path().join("fake-ssh");
    crate::ssh::fake_tool::write(
        &fake_ssh,
        &format!(
            r#"#!/bin/sh
echo "attempt" >> '{}'
if [ "${{SSH_AUTH_SOCK-}}" != '{}' ]; then
  echo "tester@box: Permission denied (publickey)." >&2
  exit 255
fi
forward=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-L" ]; then
    forward="$arg"
  fi
  prev="$arg"
done
if [ -n "$forward" ]; then
  local_sock="${{forward%%:*}}"
  ln -sf '{}' "$local_sock"
  exec cat
fi
printf 'sock /run/rex/server.sock\n'
"#,
            count_file.display(),
            good_sock.display(),
            server_sock.display(),
        ),
    );

    // Start with the wrong agent: first attempt fails with AuthFailed and enters 2s backoff.
    let tunnel_dir = dir.path().join("tunnels");
    let host = spawn_with_fake_ssh(
        "ssh://tester@auth-test-box",
        fake_ssh.clone(),
        Some(bad_sock.clone()),
        tunnel_dir.clone(),
        AutoRetry::On,
    );
    wait_for(Duration::from_secs(5), || {
        host.model.lock().unwrap().ssh_problem == Some(crate::ssh::Problem::AuthFailed)
    })
    .await;

    // Sending SshAgent with wake_auth_retry = false must NOT wake backoff.
    host.commands
        .send(HostCommand::SshAgent {
            socket: Some(good_sock.clone()),
            wake_auth_retry: false,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !host.model.lock().unwrap().connected,
        "wake_auth_retry=false must not wake backoff immediately"
    );

    // Sending SshAgent with wake_auth_retry = true immediately wakes AuthFailed SSH host!
    let wake_started = Instant::now();
    host.commands
        .send(HostCommand::SshAgent {
            socket: Some(good_sock.clone()),
            wake_auth_retry: true,
        })
        .unwrap();
    connected(&host).await;
    assert!(
        tunnel_dir
            .join(format!("ssh-{}", std::process::id()))
            .is_dir(),
        "tunnel socket must live inside the test's isolated tunnel_dir"
    );
    assert!(
        wake_started.elapsed() < Duration::from_secs(1),
        "expected immediate auth retry wake, took {:?}",
        wake_started.elapsed()
    );
    let epoch_before = host.model.lock().unwrap().connection_epoch;
    let attempts_before = std::fs::read_to_string(&count_file)
        .unwrap()
        .lines()
        .count();

    // Updating SshAgent while connected must NEVER drop the live connection or bump epoch.
    host.commands
        .send(HostCommand::SshAgent {
            socket: Some(bad_sock),
            wake_auth_retry: true,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    {
        let model = host.model.lock().unwrap();
        assert!(model.connected, "connected host must stay connected");
        assert_eq!(model.connection_epoch, epoch_before);
    }
    assert_eq!(
        std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count(),
        attempts_before,
        "connected host must not spawn ssh again"
    );

    drop(host);
    server.await.unwrap();
}

#[tokio::test]
async fn ssh_agent_wake_ignores_key_problems_no_server_and_non_ssh_hosts() {
    let dir = tempfile::tempdir().unwrap();
    let good_sock = dir.path().join("good-agent.sock");

    for (name, stderr_or_stdout, expected_problem) in [
        (
            "unknown-key",
            "echo 'No ED25519 host key is known for box and you have requested strict checking.' >&2; exit 255",
            crate::ssh::Problem::UnknownKey,
        ),
        (
            "changed-key",
            "echo 'WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!' >&2; exit 255",
            crate::ssh::Problem::ChangedKey,
        ),
        (
            "no-server",
            "printf 'none tester Linux 1000 rex\\n'",
            crate::ssh::Problem::NoServer(crate::ssh::Facts {
                user: "tester".into(),
                os: "Linux".into(),
                uid: Some(1000),
                rex: true,
            }),
        ),
    ] {
        let count_file = dir.path().join(format!("{name}.count"));
        let fake_ssh = dir.path().join(format!("ssh-{name}"));
        crate::ssh::fake_tool::write(
            &fake_ssh,
            &format!(
                "#!/bin/sh\necho x >> '{}'\n{stderr_or_stdout}\n",
                count_file.display()
            ),
        );

        let host = spawn_with_fake_ssh(
            &format!("ssh://tester@{name}"),
            fake_ssh,
            None,
            dir.path().join(format!("tunnels-{name}")),
            AutoRetry::On,
        );
        wait_for(Duration::from_secs(5), || {
            host.model.lock().unwrap().ssh_problem.as_ref() == Some(&expected_problem)
        })
        .await;
        let before = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        host.commands
            .send(HostCommand::SshAgent {
                socket: Some(good_sock.clone()),
                wake_auth_retry: true,
            })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let after = std::fs::read_to_string(&count_file)
            .unwrap()
            .lines()
            .count();
        assert_eq!(
            after, before,
            "{name} must NOT wake early on HostCommand::SshAgent"
        );
        drop(host);
    }

    // Non-SSH host (unix://) also ignores wake_auth_retry cleanly.
    let unix_host = HostConnection::spawn(
        format!("unix://{}", dir.path().join("missing-rex.sock").display()),
        None,
        None,
        None,
        false,
        None,
    );
    wait_for(Duration::from_secs(5), || {
        unix_host
            .model
            .lock()
            .unwrap()
            .status
            .starts_with("Disconnected")
    })
    .await;
    unix_host
        .commands
        .send(HostCommand::SshAgent {
            socket: Some(good_sock),
            wake_auth_retry: true,
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(!unix_host.model.lock().unwrap().connected);
    drop(unix_host);
}

#[tokio::test]
async fn fast_exit_drops_a_gateway_forward_during_a_stalled_handshake() {
    let dir = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(dir.path().join("server.sock")).unwrap();
    let ssh = crate::ssh::fake_tool::write(
        &dir.path().join("gateway"),
        r#"#!/bin/sh
for last in "$@"; do
    if [ "$prev" = "-L" ]; then local_sock="${last%%:*}"; fi
    prev="$last"
done
case "$last" in
    "rex server status --json --autostart=false") echo '{"endpoint":"unix:///run/rex/server.sock"}';;
    "sh -c 'exec cat'") echo "exec request failed on channel 0" >&2; exit 255;;
    gateway)
        echo "$local_sock" > forward
        ln -s "$PWD/server.sock" "$local_sock"
        exec sleep 15;;
    *) exit 1;;
esac
"#,
    );
    let host = spawn_with_fake_ssh(
        "ssh://gateway",
        ssh,
        None,
        dir.path().join("tunnels"),
        AutoRetry::On,
    );
    // Accept the control socket but never answer the client's hello.
    let mut ws = tokio::time::timeout(Duration::from_secs(5), accept_unix(&listener))
        .await
        .unwrap();
    let _hello = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let local = std::fs::read_to_string(dir.path().join("forward")).unwrap();
    let socket = std::path::Path::new(local.trim());
    assert!(socket.exists());
    let address = Arc::as_ptr(&host.model) as usize;
    shut_down_hosts_where(|other| other == address);
    assert!(wait_until(Duration::from_secs(2), |hosts| !hosts.contains(&address)));
    assert!(
        !socket.exists(),
        "the stalled tunnel must drop before fast exit"
    );
}
