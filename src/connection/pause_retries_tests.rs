//! Paused automatic retries for `ssh://` hosts (#506): how often `ssh` runs, counted through a
//! fake one, since each run can prompt a hardware key.
use super::ssh_agent_tests::{accept_unix, offer_port, spawn_with_fake_ssh, wait_for};
use super::*;
use tokio::net::UnixListener;

/// Longer than the 2 s before a first automatic retry.
const PAST_A_RETRY: Duration = Duration::from_millis(2600);
const LIMIT: Duration = Duration::from_secs(8);

struct Fixture {
    dir: tempfile::TempDir,
    host: HostConnection,
}

impl Fixture {
    /// A host whose `ssh` notes each lookup and then runs `body`.
    fn new(auto_retry: AutoRetry, body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let lookups = dir.path().join("lookups");
        let ssh = crate::ssh::fake_tool::write(
            &dir.path().join("ssh"),
            &format!(
                r#"#!/bin/sh
forward=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-L" ]; then forward="${{arg%%:*}}"; fi
  prev="$arg"
done
if [ -z "$forward" ]; then echo lookup >> '{}'; fi
{body}
"#,
                lookups.display()
            ),
        );
        let host = spawn_with_fake_ssh(
            "ssh://tester@touch-key",
            ssh,
            None,
            dir.path().join("tunnels"),
            auto_retry,
        );
        Self { dir, host }
    }

    /// One attempt stops at its first failed lookup, so this counts attempts.
    fn attempts(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("lookups"))
            .map_or(0, |calls| calls.lines().count())
    }

    fn send(&self, command: HostCommand) {
        self.host.commands.send(command).unwrap();
    }

    async fn until(&self, ready: impl Fn(&HostModel) -> bool) {
        wait_for(LIMIT, || ready(&self.host.model.lock().unwrap())).await;
    }

    async fn stays_at(&self, attempts: usize) {
        tokio::time::sleep(PAST_A_RETRY).await;
        assert_eq!(self.attempts(), attempts, "ssh ran without being asked");
        assert!(self.host.model.lock().unwrap().awaits_retry());
    }
}

const REFUSED: &str = "sleep 0.3
echo 'tester@touch-key: Permission denied (publickey).' >&2
exit 255";

/// A Rex server behind the fake `ssh -L`, for one connection at a time.
struct Server {
    dir: tempfile::TempDir,
    /// Ends the live connection.
    drops: Arc<tokio::sync::Notify>,
    /// The methods asked for after bootstrap. Only `server.stop` is answered.
    asked: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("rex.sock")).unwrap();
        let drops = Arc::new(tokio::sync::Notify::new());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (dropped, seen) = (drops.clone(), asked.clone());
        let task = tokio::spawn(async move {
            loop {
                let mut ws = accept_unix(&listener).await;
                let _hello = ws.next().await;
                ws.send(Message::Text(
                    json!({
                        "type": "welcome", "protocol": "rex.control.v1", "api_revision": 13,
                        "limits": {"max_message_bytes": 65536},
                        "client": {"id": "client:touch", "reconnect_token": "tok"}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
                // Read until told to drop, or until the client leaves.
                loop {
                    let message = tokio::select! {
                        () = dropped.notified() => break,
                        message = ws.next() => message,
                    };
                    let Some(Ok(message)) = message else { break };
                    let Ok(text) = message.to_text() else {
                        continue;
                    };
                    let Ok(request) = serde_json::from_str::<Value>(text) else {
                        continue;
                    };
                    let method = request["method"].as_str().unwrap_or_default().to_owned();
                    let payload = match method.as_str() {
                        "session.bootstrap" => serde_json::to_value(boot()).unwrap(),
                        "server.stop" => json!({}),
                        _ => {
                            seen.lock().unwrap().push(method);
                            continue;
                        }
                    };
                    let reply = json!({
                        "type": "response", "id": request["id"], "seq": 1, "payload": payload
                    });
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        Self {
            dir,
            drops,
            asked,
            task,
        }
    }

    /// What the fake `ssh` does to reach this server, half a second after it is asked. A
    /// managed port forward only stays open.
    fn tunnel(&self) -> String {
        format!(
            r#"case "$forward" in
127.0.0.1) exec sleep 30 ;;
?*) ln -sf '{}' "$forward"; exec cat ;;
esac
sleep 0.5
printf 'sock /run/rex/server.sock\n'"#,
            self.dir.path().join("rex.sock").display()
        )
    }
}

#[tokio::test]
async fn a_paused_ssh_host_tries_once_per_request_and_retries_again_once_resumed() {
    let f = Fixture::new(AutoRetry::Paused, REFUSED);
    f.until(HostModel::awaits_retry).await;
    assert_eq!(f.attempts(), 1);
    {
        let model = f.host.model.lock().unwrap();
        assert_eq!(model.ssh_problem, Some(crate::ssh::Problem::AuthFailed));
        let line = model.status_line();
        assert!(line.starts_with("Automatic retries paused. Press Retry to connect. Last error: "));
        assert!(line.contains("Permission denied"), "{line}");
    }
    f.stays_at(1).await;

    // An agent that starts answering retries every other host that failed to sign in.
    f.send(HostCommand::SshAgent {
        socket: None,
        wake_auth_retry: true,
    });
    f.stays_at(1).await;

    // Retry makes one attempt. Pressing it again while that one connects adds none.
    f.send(HostCommand::Reconnect);
    f.until(|m| !m.retries_paused).await;
    f.send(HostCommand::Reconnect);
    f.send(HostCommand::Reconnect);
    f.until(HostModel::awaits_retry).await;
    f.stays_at(2).await;
    f.send(HostCommand::Reconnect);
    wait_for(LIMIT, || f.attempts() == 3).await;
    f.until(HostModel::awaits_retry).await;

    // Resuming connects at once and then keeps trying by itself.
    let resumed = Instant::now();
    f.send(HostCommand::PauseRetries(false));
    wait_for(LIMIT, || f.attempts() == 4).await;
    assert!(resumed.elapsed() < Duration::from_secs(1));
    wait_for(LIMIT, || f.attempts() == 5).await;

    // Pausing during an attempt lets it finish and stops there.
    f.send(HostCommand::PauseRetries(true));
    f.until(HostModel::awaits_retry).await;
    f.stays_at(5).await;
}

#[tokio::test]
async fn pausing_between_automatic_retries_stops_them() {
    let f = Fixture::new(AutoRetry::On, REFUSED);
    f.until(|m| m.status.starts_with("Disconnected")).await;
    assert!(!f.host.model.lock().unwrap().awaits_retry());
    f.send(HostCommand::PauseRetries(true));
    f.until(HostModel::awaits_retry).await;
    f.stays_at(1).await;
}

#[tokio::test]
async fn a_paused_host_waits_at_launch_and_after_its_connection_drops() {
    let server = Server::start();
    let f = Fixture::new(AutoRetry::PausedUntilAsked, &server.tunnel());

    // Not the host in front at launch: nothing runs until it is asked for.
    f.until(HostModel::awaits_retry).await;
    f.stays_at(0).await;
    assert_eq!(
        f.host.model.lock().unwrap().status_line(),
        "Automatic retries paused. Press Retry to connect."
    );
    f.send(HostCommand::Reconnect);
    connected(&f.host).await;
    let once = f.attempts();
    assert!(once > 0);
    assert!(!f.host.model.lock().unwrap().awaits_retry());

    // A dropped connection waits for Retry.
    server.drops.notify_one();
    f.until(HostModel::awaits_retry).await;
    f.stays_at(once).await;

    // Resuming brings it back at once, and pausing leaves the live connection alone.
    f.send(HostCommand::PauseRetries(false));
    connected(&f.host).await;
    let epoch = f.host.model.lock().unwrap().connection_epoch;
    f.send(HostCommand::PauseRetries(true));

    // Reconnect host while connected is one request: it does not end in the paused state.
    f.send(HostCommand::Reconnect);
    f.until(|m| m.connected && m.connection_epoch == epoch + 1)
        .await;
    assert_eq!(f.attempts(), once * 3);
    server.drops.notify_one();
    f.until(HostModel::awaits_retry).await;
    f.stays_at(once * 3).await;
}

#[tokio::test]
async fn only_ssh_hosts_can_pause_automatic_retries() {
    let dir = tempfile::tempdir().unwrap();
    let host = HostConnection::spawn_with_prompts(
        format!("unix://{}", dir.path().join("missing.sock").display()),
        None,
        None,
        None,
        false,
        None,
        "test".into(),
        None,
        false,
        transport::DialContext::direct(),
        AutoRetry::PausedUntilAsked,
    );
    wait_for(LIMIT, || {
        let model = host.model.lock().unwrap();
        model.status.starts_with("Disconnected")
    })
    .await;
    host.commands.send(HostCommand::PauseRetries(true)).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!host.model.lock().unwrap().awaits_retry());
}

#[tokio::test]
async fn a_dropped_port_forward_waits_for_retry_while_paused() {
    use crate::{ports::PortForwardState, ssh::forward::Forward};
    use tokio::sync::{oneshot, watch};

    let dir = tempfile::tempdir().unwrap();
    let runs = dir.path().join("runs");
    let program = crate::ssh::fake_tool::write(
        &dir.path().join("ssh"),
        &format!(
            "#!/bin/sh\necho run >> '{}'\necho 'Connection refused' >&2\nexit 255\n",
            runs.display()
        ),
    );
    let count = || std::fs::read_to_string(&runs).unwrap().lines().count();
    let (paused, watching) = watch::channel(true);
    let forward = |program: PathBuf| Forward {
        target: crate::ssh::Target::parse("ssh://fixture").unwrap().unwrap(),
        program,
        agent: watch::channel(None).1,
        paused: watching.clone(),
        remote: 4321,
    };
    let (_stop, stopped) = oneshot::channel();
    let result = tokio::time::timeout(LIMIT, forward(program.clone()).run(stopped, |_| {}));
    assert_eq!(result.await.unwrap(), Some("Automatic retries paused"));
    assert_eq!(count(), 1);

    // Pausing while a forward waits for its own next try ends that wait.
    paused.send_replace(false);
    let (_stop, stopped) = oneshot::channel();
    let report = |state| {
        if matches!(state, PortForwardState::Reconnecting { .. }) {
            paused.send_replace(true);
        }
    };
    let result = tokio::time::timeout(LIMIT, forward(program).run(stopped, report));
    assert_eq!(result.await.unwrap(), Some("Automatic retries paused"));
    assert_eq!(count(), 2);
}

#[test]
fn only_a_failure_is_told_as_the_last_error() {
    let hint = "Automatic retries paused. Press Retry to connect.";
    let line = |status: &str| {
        HostModel {
            retries_paused: true,
            status: status.into(),
            ..Default::default()
        }
        .status_line()
    };
    for status in ["", "Reconnecting…", "Disconnected · "] {
        assert_eq!(line(status), hint, "{status:?}");
    }
    assert_eq!(
        line("Disconnected · ssh touch: timed out"),
        format!("{hint} Last error: ssh touch: timed out")
    );
}

#[tokio::test]
async fn retry_pressed_again_during_an_attempt_that_connects_adds_none() {
    // A port forward makes the worker read commands while `ssh` still runs.
    for (forwarding, pause_first) in [(false, false), (true, false), (false, true)] {
        let case = format!("forwarding {forwarding}, pausing first {pause_first}");
        let server = Server::start();
        let start = if pause_first {
            AutoRetry::On
        } else {
            AutoRetry::PausedUntilAsked
        };
        let f = Fixture::new(start, &server.tunnel());
        if !pause_first {
            f.until(HostModel::awaits_retry).await;
        }
        if forwarding {
            offer_port(&f.host, 4321);
        }
        if pause_first {
            f.send(HostCommand::Reconnect);
            f.send(HostCommand::PauseRetries(true));
        } else {
            f.send(HostCommand::Reconnect);
        }
        wait_for(LIMIT, || f.attempts() == 1).await;
        f.send(HostCommand::Reconnect);
        f.send(HostCommand::Reconnect);
        connected(&f.host).await;
        assert_eq!(
            f.host.model.lock().unwrap().port_forwards.len(),
            usize::from(forwarding),
            "{case}"
        );
        let once = f.attempts();
        tokio::time::sleep(Duration::from_millis(700)).await;
        {
            let model = f.host.model.lock().unwrap();
            assert!(model.connected, "{case}");
            assert_eq!(model.connection_epoch, 1, "{case}");
        }
        assert_eq!(f.attempts(), once, "{case}");

        // Asked for on the live connection, it still reconnects.
        f.send(HostCommand::Reconnect);
        f.until(|m| m.connected && m.connection_epoch == 2).await;
        assert_eq!(f.attempts(), once * 2, "{case}");
    }
}

#[tokio::test]
async fn stopping_the_server_leaves_a_paused_host_waiting() {
    let server = Server::start();
    let f = Fixture::new(AutoRetry::Paused, &server.tunnel());
    connected(&f.host).await;
    let once = f.attempts();
    f.send(HostCommand::StopServer { epoch: 1 });
    f.until(HostModel::awaits_retry).await;
    {
        let model = f.host.model.lock().unwrap();
        assert_eq!(model.server_stop_result.as_deref(), Some(STOP_ACCEPTED));
        assert_eq!(
            model.status_line(),
            "Automatic retries paused. Press Retry to connect."
        );
    }
    f.stays_at(once).await;
    f.send(HostCommand::Reconnect);
    connected(&f.host).await;
    assert_eq!(f.attempts(), once * 2);
}

#[tokio::test]
async fn a_pause_never_waits_behind_a_running_action() {
    let server = Server::start();
    let f = Fixture::new(AutoRetry::On, &server.tunnel());
    connected(&f.host).await;
    f.send(HostCommand::Action {
        generation: 1,
        request: Box::new(rexrs::api::client::Action::new("test.hold")),
        window: ActionWindow::Session,
    });
    let asked = server.asked.clone();
    wait_for(LIMIT, || {
        asked.lock().unwrap().iter().any(|m| m == "client.action")
    })
    .await;
    f.send(HostCommand::PauseRetries(true));
    f.send(HostCommand::Reconnect);

    // The host was paused by then, so the request is its one attempt, and it stays paused.
    f.until(|m| m.connected && m.connection_epoch == 2).await;
    let twice = f.attempts();
    server.drops.notify_one();
    f.until(HostModel::awaits_retry).await;
    f.stays_at(twice).await;
}
