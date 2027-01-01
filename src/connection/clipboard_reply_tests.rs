//! `Command::ClipboardReply`: sends chunked `com.superlogical.terminal.write` calls without
//! claiming ownership, fences pipelined `input::Queue`, enforces worker-side eligibility and
//! revocable authorization before every chunk, caps chunk count / minimum chunk size, and
//! never retries on transport error.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const WRITE: &str = "com.superlogical.terminal.write";

pub(super) fn make_pane_live_owned(
    host: &HostConnection,
    block: &str,
    owner: bool,
) -> ClipboardReplyAuth {
    let model = host.model.lock().unwrap();
    let control_epoch = model.connection_epoch;
    let pane = model.terminals.get(block).expect("pane connection");
    let (stream_epoch, restore_generation) = {
        let mut pane_model = pane.model.lock().unwrap();
        pane_model.connected = true;
        pane_model.control_connected = true;
        pane_model.control_epoch = control_epoch;
        pane_model.owner = owner;
        pane_model.closed_on_server = false;
        (pane_model.stream_epoch, pane_model.restore_generation)
    };
    ClipboardReplyAuth {
        control_epoch,
        stream_epoch,
        restore_generation,
        terminal: Arc::downgrade(&pane.model),
        focus_generation: 0,
        authorized: Arc::new(AtomicBool::new(true)),
    }
}

pub(super) fn send_reply(
    host: &HostConnection,
    block: &str,
    auth: ClipboardReplyAuth,
    payload: &str,
) {
    host.commands
        .send(HostCommand::Terminal {
            session: SESSION.into(),
            block: block.into(),
            command: Command::ClipboardReply {
                auth,
                payload: ClipboardPayload::new(payload.to_owned()),
            },
        })
        .unwrap();
}

type OnWriteHook = Arc<dyn Fn(usize) + Send + Sync>;
type TriggerCell = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

struct MockReplyServer {
    endpoint: String,
    requests: tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
    drop_after_writes: Option<Arc<std::sync::atomic::AtomicUsize>>,
}

impl MockReplyServer {
    async fn start(
        max_message_bytes: usize,
        owner: Option<&str>,
        drop_on_first_write: bool,
        on_write: Option<OnWriteHook>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let (tx, requests) = tokio::sync::mpsc::unbounded_channel();
        let owner = owner.map(str::to_owned);
        let drop_counter =
            drop_on_first_write.then(|| Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let drop_counter_task = drop_counter.clone();
        let write_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        tokio::spawn(async move {
            let mut seq = 1;
            loop {
                let mut ws = accept(&listener, "rex.control.v1").await;
                let Some(Ok(Message::Text(hello))) = ws.next().await else {
                    continue;
                };
                if !hello.contains("api_revision") {
                    continue;
                }
                send(
                    &mut ws,
                    json!({
                        "type": "welcome",
                        "protocol": "rex.control.v1",
                        "api_revision": 21,
                        "limits": { "max_message_bytes": max_message_bytes },
                        "client": { "id": "client:test", "reconnect_token": "test-token" }
                    }),
                )
                .await;
                while let Some(Ok(message)) = ws.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let request: Value = serde_json::from_str(&text).unwrap();
                    let method = request["method"].as_str().unwrap_or_default().to_owned();
                    let req_payload = request["payload"].clone();
                    let _ = tx.send((method.clone(), req_payload));
                    seq += 1;
                    if method == WRITE {
                        let nth = write_count.fetch_add(1, Ordering::SeqCst) + 1;
                        if let Some(hook) = &on_write {
                            hook(nth);
                        }
                        if let Some(counter) = &drop_counter_task
                            && counter.fetch_add(1, Ordering::SeqCst) == 0
                        {
                            // Simulate abrupt transport drop during the first write.
                            let _ = ws.close(None).await;
                            break;
                        }
                    }
                    let payload = match method.as_str() {
                        "session.bootstrap" => {
                            let mut boot = serde_json::to_value(boot()).unwrap();
                            boot["selected_session"]["view"] = json!({
                                "session_id": SESSION,
                                "label": "work",
                                "revision": 1,
                                "active_window_id": "w",
                                "windows": [{
                                    "window_id": "w",
                                    "focused_block_id": "block:a",
                                    "layers": [{
                                        "kind": "tiled",
                                        "layout": {
                                            "split": {
                                                "direction": "horizontal",
                                                "ratio": 0.5,
                                                "before": { "block_id": "block:a" },
                                                "after": { "block_id": "block:b" }
                                            }
                                        },
                                        "blocks": [
                                            {
                                                "block_id": "block:a",
                                                "creator_name": activity::TERMINAL,
                                                "owner": owner
                                            },
                                            {
                                                "block_id": "block:b",
                                                "creator_name": activity::TERMINAL,
                                                "owner": owner
                                            }
                                        ]
                                    }]
                                }]
                            });
                            boot
                        }
                        "data.connect" => json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"}),
                        _ => json!({}),
                    };
                    reply(&mut ws, &request, seq, payload).await;
                }
            }
        });
        Self {
            endpoint,
            requests,
            drop_after_writes: drop_counter,
        }
    }

    async fn until_sentinel(&mut self, host: &HostConnection) -> Vec<(String, Value)> {
        host.commands
            .send(HostCommand::Request {
                method: "test.sentinel".into(),
                payload: json!({}),
            })
            .unwrap();
        let mut seen = Vec::new();
        loop {
            let (method, payload) =
                tokio::time::timeout(Duration::from_secs(8), self.requests.recv())
                    .await
                    .expect("sentinel")
                    .unwrap();
            if method == "test.sentinel" {
                return seen;
            }
            if matches!(
                method.as_str(),
                WRITE | "session.own_block" | "client.key" | "block.event"
            ) {
                seen.push((method, payload));
            }
        }
    }
}

#[tokio::test]
async fn clipboard_reply_chunks_to_limit_fences_input_and_never_claims_ownership() {
    // 1536 - 512 = 1024 byte max chunk per com.superlogical.terminal.write call.
    let mut server = MockReplyServer::start(1536, Some("client:test"), false, None).await;
    let host = HostConnection::spawn(server.endpoint.clone(), None, None, None, true, None);
    connected(&host).await;
    until(&host, |m| {
        m.terminals.contains_key("block:a") && m.terminals.contains_key("block:b")
    })
    .await;
    server.until_sentinel(&host).await;

    let auth = make_pane_live_owned(&host, "block:a", true);
    let payload = crate::terminal::osc52::format_reply(
        crate::terminal::osc52::Osc52Selector::Clipboard,
        &"A".repeat(1800),
        crate::terminal::osc52::Osc52Terminator::St,
    );
    assert!(
        payload.len() > 2048,
        "payload should span 3 chunks of <=1024 bytes"
    );

    // Queue a keystroke before, the chunked clipboard reply, and a keystroke after.
    host.commands
        .send(HostCommand::Terminal {
            session: SESSION.into(),
            block: "block:a".into(),
            command: Command::Key(json!({"key":"a","action":"press"})),
        })
        .unwrap();
    send_reply(&host, "block:a", auth, &payload);
    host.commands
        .send(HostCommand::Terminal {
            session: SESSION.into(),
            block: "block:a".into(),
            command: Command::Key(json!({"key":"b","action":"press"})),
        })
        .unwrap();

    let seen = server.until_sentinel(&host).await;
    assert!(
        !seen.iter().any(|(m, _)| m == "session.own_block"),
        "ClipboardReply must never call session.own_block: {seen:?}"
    );
    assert_eq!(seen.first().map(|(m, _)| m.as_str()), Some("client.key"));
    assert_eq!(seen.last().map(|(m, _)| m.as_str()), Some("client.key"));

    let writes: Vec<&str> = seen[1..seen.len() - 1]
        .iter()
        .map(|(m, p)| {
            assert_eq!(m, WRITE, "all middle frames must be ordered terminal.write");
            assert_eq!(p["session_id"], SESSION);
            assert_eq!(p["block_id"], "block:a");
            let data = p["args"]["data"].as_str().expect("chunk data");
            assert!(data.len() <= 1024, "chunk exceeded max_message_bytes - 512");
            data
        })
        .collect();
    assert_eq!(
        writes.len(),
        3,
        "expected 3 chunks for {} bytes",
        payload.len()
    );
    assert_eq!(writes.concat(), payload);
    drop(host);
}

#[tokio::test]
async fn clipboard_reply_drops_stale_epoch_non_owner_and_unfocused_pane() {
    let mut server = MockReplyServer::start(65536, Some("client:test"), false, None).await;
    let host = HostConnection::spawn(server.endpoint.clone(), None, None, None, true, None);
    connected(&host).await;
    until(&host, |m| {
        m.terminals.contains_key("block:a") && m.terminals.contains_key("block:b")
    })
    .await;
    server.until_sentinel(&host).await;

    let auth_a = make_pane_live_owned(&host, "block:a", true);
    let auth_b = make_pane_live_owned(&host, "block:b", true);

    // 1. Stale control_epoch is dropped.
    let mut stale_epoch = auth_a.clone();
    stale_epoch.control_epoch = stale_epoch.control_epoch.wrapping_add(1);
    send_reply(&host, "block:a", stale_epoch, "\x1b]52;c;YQ==\x07");
    // 2. Unfocused pane block:b is dropped.
    send_reply(&host, "block:b", auth_b, "\x1b]52;c;YQ==\x07");
    // 3. Revoked authorization flag is dropped.
    let revoked = auth_a.clone();
    revoked.authorized.store(false, Ordering::Release);
    send_reply(&host, "block:a", revoked, "\x1b]52;c;YQ==\x07");
    // 4. Stale stream_epoch and restore_generation are dropped.
    let mut stale_stream = auth_a.clone();
    stale_stream.authorized = Arc::new(AtomicBool::new(true));
    stale_stream.stream_epoch += 1;
    send_reply(&host, "block:a", stale_stream, "\x1b]52;c;YQ==\x07");
    let mut stale_restore = auth_a.clone();
    stale_restore.authorized = Arc::new(AtomicBool::new(true));
    stale_restore.restore_generation += 1;
    send_reply(&host, "block:a", stale_restore, "\x1b]52;c;YQ==\x07");
    // 5. Replaced pane model Arc (Weak::ptr_eq mismatch) is dropped.
    let mut wrong_model = auth_a.clone();
    wrong_model.authorized = Arc::new(AtomicBool::new(true));
    let other_model = Arc::new(Mutex::new(Model::default()));
    wrong_model.terminal = Arc::downgrade(&other_model);
    send_reply(&host, "block:a", wrong_model, "\x1b]52;c;YQ==\x07");
    // 6. Non-owned focused pane is dropped.
    let unowned = make_pane_live_owned(&host, "block:a", false);
    send_reply(&host, "block:a", unowned, "\x1b]52;c;YQ==\x07");
    let seen = server.until_sentinel(&host).await;
    assert!(
        seen.is_empty(),
        "stale/revoked/unfocused/non-owner ClipboardReply must send zero writes: {seen:?}"
    );
    // 7. Window blur (HostModel::window_focus) is dropped.
    let fresh = make_pane_live_owned(&host, "block:a", true);
    host.set_window_focus(false, 1);
    send_reply(&host, "block:a", fresh, "\x1b]52;c;YQ==\x07");
    let seen = server.until_sentinel(&host).await;
    assert!(
        seen.is_empty(),
        "blurred-window ClipboardReply must send zero writes: {seen:?}"
    );
    // 8. Owned + focused window but clipboard_background is dropped.
    host.set_window_focus(true, 2);
    let mut bg = make_pane_live_owned(&host, "block:a", true);
    bg.focus_generation = 2;
    host.commands
        .send(HostCommand::ClipboardFocus(false))
        .unwrap();
    send_reply(&host, "block:a", bg, "\x1b]52;c;YQ==\x07");
    let seen = server.until_sentinel(&host).await;
    assert!(
        seen.is_empty(),
        "clipboard_background ClipboardReply must send zero writes: {seen:?}"
    );
    drop(host);
}

#[tokio::test]
async fn clipboard_reply_aborts_remaining_chunks_on_mid_reply_revocation() {
    #[derive(Clone, Copy)]
    enum MidRevoke {
        Token,
        Blur,
        StreamEpoch,
        RestoreGeneration,
        ModelReplaced,
    }

    for kind in [
        MidRevoke::Token,
        MidRevoke::Blur,
        MidRevoke::StreamEpoch,
        MidRevoke::RestoreGeneration,
        MidRevoke::ModelReplaced,
    ] {
        let trigger: TriggerCell = Arc::new(Mutex::new(None));
        let trigger_hook = Arc::clone(&trigger);
        let hook: OnWriteHook = Arc::new(move |nth| {
            if nth == 1
                && let Some(action) = trigger_hook.lock().unwrap().take()
            {
                action();
            }
        });
        let mut server = MockReplyServer::start(1536, Some("client:test"), false, Some(hook)).await;
        let host = HostConnection::spawn(server.endpoint.clone(), None, None, None, true, None);
        connected(&host).await;
        until(&host, |m| m.terminals.contains_key("block:a")).await;
        server.until_sentinel(&host).await;

        let auth = make_pane_live_owned(&host, "block:a", true);
        let auth_flag = Arc::clone(&auth.authorized);
        let host_model = Arc::clone(&host.model);
        *trigger.lock().unwrap() = Some(Box::new(move || match kind {
            MidRevoke::Token => auth_flag.store(false, Ordering::Release),
            MidRevoke::Blur => host_model.lock().unwrap().window_focus.set(false, 1),
            MidRevoke::StreamEpoch => {
                let m = host_model.lock().unwrap();
                m.terminals["block:a"].model.lock().unwrap().stream_epoch += 1;
            }
            MidRevoke::RestoreGeneration => {
                let m = host_model.lock().unwrap();
                m.terminals["block:a"]
                    .model
                    .lock()
                    .unwrap()
                    .restore_generation += 1;
            }
            MidRevoke::ModelReplaced => {
                let mut m = host_model.lock().unwrap();
                let old = m.terminals.get("block:a").unwrap().clone();
                let old_state = old.model.lock().unwrap();
                let replacement = Arc::new(Mutex::new(Model {
                    session: old_state.session.clone(),
                    block: old_state.block.clone(),
                    connected: true,
                    control_connected: true,
                    control_epoch: old_state.control_epoch,
                    stream_epoch: old_state.stream_epoch,
                    restore_generation: old_state.restore_generation,
                    owner: true,
                    ..Model::default()
                }));
                drop(old_state);
                m.terminals.insert(
                    "block:a".into(),
                    Connection {
                        model: replacement,
                        commands: old.commands,
                        wake: old.wake,
                    },
                );
            }
        }));

        let payload = crate::terminal::osc52::format_reply(
            crate::terminal::osc52::Osc52Selector::Clipboard,
            &"B".repeat(2500),
            crate::terminal::osc52::Osc52Terminator::St,
        );
        send_reply(&host, "block:a", auth, &payload);
        let seen = server.until_sentinel(&host).await;
        let writes: Vec<_> = seen.iter().filter(|(m, _)| m == WRITE).collect();
        assert_eq!(
            writes.len(),
            1,
            "mid-reply revocation must abort chunks 2..N immediately: {writes:?}"
        );
        drop(host);
    }
}

#[tokio::test]
async fn clipboard_reply_refuses_tiny_message_limit_and_excessive_chunk_count() {
    // 1. max_message_bytes = 1024 -> chunk_limit = 512 < MIN_CLIPBOARD_REPLY_CHUNK_BYTES (1024).
    let mut small_server = MockReplyServer::start(1024, Some("client:test"), false, None).await;
    let host = HostConnection::spawn(small_server.endpoint.clone(), None, None, None, true, None);
    connected(&host).await;
    until(&host, |m| m.terminals.contains_key("block:a")).await;
    small_server.until_sentinel(&host).await;

    let auth = make_pane_live_owned(&host, "block:a", true);
    send_reply(&host, "block:a", auth, "\x1b]52;c;YQ==\x07");
    until(&host, |m| {
        m.notice
            .as_deref()
            .is_some_and(|n| n.contains("message limit is too small"))
    })
    .await;
    let seen = small_server.until_sentinel(&host).await;
    assert!(
        seen.is_empty(),
        "tiny max_message_bytes must send zero writes: {seen:?}"
    );
    drop(host);

    // 2. max_message_bytes = 1536 (chunk_limit = 1024) with payload needing > 256 chunks.
    let mut cap_server = MockReplyServer::start(1536, Some("client:test"), false, None).await;
    let host = HostConnection::spawn(cap_server.endpoint.clone(), None, None, None, true, None);
    connected(&host).await;
    until(&host, |m| m.terminals.contains_key("block:a")).await;
    cap_server.until_sentinel(&host).await;

    let auth = make_pane_live_owned(&host, "block:a", true);
    let oversized_for_small_limit = crate::terminal::osc52::format_reply(
        crate::terminal::osc52::Osc52Selector::Clipboard,
        &"C".repeat(250_000),
        crate::terminal::osc52::Osc52Terminator::Bel,
    );
    assert!(oversized_for_small_limit.len() > 256 * 1024);
    send_reply(&host, "block:a", auth, &oversized_for_small_limit);
    until(&host, |m| {
        m.notice
            .as_deref()
            .is_some_and(|n| n.contains("chunk limit"))
    })
    .await;
    let seen = cap_server.until_sentinel(&host).await;
    assert!(
        seen.is_empty(),
        "reply exceeding MAX_CLIPBOARD_REPLY_CHUNKS must send zero writes: {seen:?}"
    );
    drop(host);
}

#[tokio::test]
async fn clipboard_reply_never_retries_after_transport_error() {
    let mut server = MockReplyServer::start(65536, Some("client:test"), true, None).await;
    let host = HostConnection::spawn(server.endpoint.clone(), None, None, None, true, None);
    connected(&host).await;
    until(&host, |m| m.terminals.contains_key("block:a")).await;
    server.until_sentinel(&host).await;

    let auth = make_pane_live_owned(&host, "block:a", true);
    let epoch = auth.control_epoch;
    send_reply(&host, "block:a", auth, "\x1b]52;c;c2VjcmV0\x07");

    // Wait for reconnect on a fresh epoch after the transport drop.
    until(&host, |m| m.connected && m.connection_epoch > epoch).await;
    let seen = server.until_sentinel(&host).await;
    let writes = seen.iter().filter(|(m, _)| m == WRITE).count();
    assert_eq!(
        writes, 1,
        "ClipboardReply must never retry after disconnect: {seen:?}"
    );
    assert_eq!(
        server
            .drop_after_writes
            .as_ref()
            .unwrap()
            .load(Ordering::SeqCst),
        1
    );
    drop(host);
}
