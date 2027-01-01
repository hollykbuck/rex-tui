//! Coverage for terminal-UI plugin blocks: generic worker creation, data tickets,
//! terminal-only feature isolation, and availability refresh.
use super::input_tests::close;
use super::*;
use rexrs::api::session;

fn layer_block(id: &str, creator: &str, ui: &[&str]) -> session::LayerBlock {
    session::LayerBlock {
        block_id: Some(id.into()),
        creator_name: Some(creator.into()),
        label: Some(id.into()),
        owner: Some("client:test".into()),
        ui: ui.iter().map(|kind| (*kind).to_owned()).collect(),
        ..Default::default()
    }
}

fn view_with(blocks: Vec<session::LayerBlock>, revision: u64) -> session::ViewResponse {
    let focused = blocks.first().and_then(|b| b.block_id.clone());
    session::ViewResponse {
        session_id: Some(SESSION.into()),
        label: Some("snapshot".into()),
        revision,
        active_window_id: Some("w1".into()),
        windows: vec![session::Window {
            window_id: Some("w1".into()),
            focused_block_id: focused,
            layers: vec![session::Layer {
                layer_id: Some("l1".into()),
                kind: "tiled".into(),
                blocks,
                ..Default::default()
            }],
            ..Default::default()
        }],
    }
}

fn boot_with(view: session::ViewResponse) -> Value {
    let mut value = json!(boot());
    value["attach_all"]["sessions"] = json!([{"session_id": SESSION, "label": "snapshot"}]);
    value["selected_session"]["view"] = json!(view);
    value
}

#[tokio::test]
async fn reconcile_starts_workers_only_for_terminal_ui_blocks() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let legacy = "block:legacy";
            let plugin = "block:plugin";
            let graphics = "block:graphics";
            let old_other = "block:old-other";
            let m = HostModel {
                visible: true,
                selected: Some(SESSION.into()),
                sessions: vec![session::Session {
                    session_id: SESSION.into(),
                    label: "snapshot".into(),
                }],
                views: HashMap::from([(
                    SESSION.into(),
                    view_with(
                        vec![
                            layer_block(legacy, activity::TERMINAL, &[]),
                            layer_block(plugin, "com.superlogical.fs", &["terminal"]),
                            layer_block(graphics, "com.superlogical.onboarding", &["graphics"]),
                            layer_block(old_other, "com.superlogical.fs", &[]),
                        ],
                        1,
                    ),
                )]),
                ..Default::default()
            };
            let shared = Shared {
                dial: Default::default(),
                model: Arc::new(Mutex::new(m)),
                wake: title_wake::HostWake::new(flume::bounded(1).0),
            };
            let mut workers = HashMap::new();
            let (commands, _rx) = flume::unbounded();
            let state = ControlState {
                attached: HashSet::from([SESSION.to_owned()]),
                ..Default::default()
            };
            reconcile("unused", &shared, &commands, &mut workers, &state, false);
            let started: HashSet<_> = workers.keys().cloned().collect();
            assert_eq!(
                started,
                HashSet::from([legacy.to_owned(), plugin.to_owned()]),
                "legacy creator fallback and explicit terminal UI start; unsupported and old \
                 non-terminal blocks do not"
            );
            assert_eq!(
                shared
                    .model
                    .lock()
                    .unwrap()
                    .terminals
                    .keys()
                    .cloned()
                    .collect::<HashSet<_>>(),
                started
            );
            assert!(workers[legacy].terminal_creator);
            assert!(
                !workers[plugin].terminal_creator,
                "plugin terminal blocks route standard methods through block.method"
            );

            // A plugin that stops offering the terminal UI loses its worker, while the old
            // creator fallback still holds.
            shared.update(|m| {
                m.views.insert(
                    SESSION.into(),
                    view_with(
                        vec![
                            layer_block(legacy, activity::TERMINAL, &[]),
                            layer_block(plugin, "com.superlogical.fs", &["graphics"]),
                            layer_block(old_other, "com.superlogical.fs", &[]),
                        ],
                        2,
                    ),
                );
            });
            reconcile("unused", &shared, &commands, &mut workers, &state, false);
            assert_eq!(
                workers.keys().cloned().collect::<HashSet<_>>(),
                HashSet::from([legacy.to_owned()])
            );
            assert!(!shared.model.lock().unwrap().terminals.contains_key(plugin));
        })
        .await;
}

#[test]
fn terminal_only_filters_still_ignore_plugin_blocks() {
    let view = view_with(
        vec![
            layer_block("block:legacy", activity::TERMINAL, &[]),
            layer_block("block:plugin", "com.superlogical.fs", &["terminal"]),
            layer_block(
                "block:graphics",
                "com.superlogical.onboarding",
                &["graphics"],
            ),
        ],
        1,
    );
    assert_eq!(
        view_blocks(&view).collect::<Vec<_>>(),
        vec!["block:legacy".to_owned()],
        "terminal-only features keep the terminal creator"
    );
    assert_eq!(
        terminal_ui_blocks(&view).collect::<HashSet<_>>(),
        HashSet::from(["block:legacy".to_owned(), "block:plugin".to_owned()])
    );

    let block = "block:plugin";
    let creator = "com.superlogical.fs";
    assert!(
        activity::parse_block_event(&json!({
            "block_id": block, "creator_name": creator, "name": "title_changed",
            "payload": {"title": "Files"}
        }))
        .is_none()
    );
    assert!(!clipboard::is_copy(&json!({
        "block_id": block, "creator_name": creator, "name": "clipboard_written",
        "payload": {}
    })));
    assert!(!ports::is_ports_changed(&json!({
        "block_id": block, "creator_name": creator, "name": "ports_changed",
        "payload": {}
    })));
    assert!(!program_resume::is_resume_changed(&json!({
        "block_id": block, "creator_name": creator, "name": "program_resume_changed",
        "payload": {}
    })));
}

fn empty_snapshot() -> Vec<u8> {
    let source = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
        cols: 20,
        rows: 4,
        max_scrollback: 1 << 12,
    })
    .unwrap();
    ghostty_vt::snapshot::encode(&source).unwrap().to_vec()
}

async fn data_handshake(ws: &mut WebSocketStream<TcpStream>) {
    let hello = ws.next().await.unwrap().unwrap().into_data();
    assert_eq!((hello.len(), hello[0]), (17, 1));
    greet(ws).await;
}

async fn greet(ws: &mut WebSocketStream<TcpStream>) {
    let mut welcome = vec![0; 32];
    welcome[0] = 0x81;
    welcome[24] = 1;
    ws.send(Message::Binary(welcome.into())).await.unwrap();
    ws.send(Message::Binary(empty_snapshot().into()))
        .await
        .unwrap();
}

async fn wait_pane_live(host: &HostConnection, block: &str) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let live = host
                .model
                .lock()
                .unwrap()
                .terminals
                .get(block)
                .is_some_and(|t| {
                    let m = t.model.lock().unwrap();
                    m.connected && m.control_connected
                });
            if live {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("plugin terminal stream did not become live");
}

fn key_payload(text: &str) -> Value {
    json!({
        "key": "key_a",
        "mods": "",
        "consumed_mods": "",
        "text": text,
        "unshifted_codepoint": text.chars().next().map_or(0, |c| c as u32),
        "composing": false,
        "action": "press",
    })
}

#[tokio::test]
async fn plugin_terminal_ui_block_gets_a_ticket_stream_and_input() {
    let plugin = "block:01a2a119-d54a-7a54-b65d-e93498c7cf2d";
    let view = view_with(
        vec![layer_block(plugin, "com.superlogical.fs", &["terminal"])],
        1,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut control = accept(&listener, "rex.control.v1").await;
        welcome(&mut control, 64).await;
        let boot = recv(&mut control).await;
        assert_eq!(boot["method"], "session.bootstrap");
        reply(&mut control, &boot, 1, boot_with(view)).await;

        // No bundled ticket for a plugin creator: the pane asks for a terminal data ref.
        let connect = recv(&mut control).await;
        assert_eq!(connect["method"], "data.connect");
        assert_eq!(connect["payload"]["block_id"], plugin);
        assert_eq!(connect["payload"]["data_ref_id"], "terminal");
        reply(
            &mut control,
            &connect,
            2,
            json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"}),
        )
        .await;
        let mut data = accept(&listener, wire::PROTOCOL).await;
        data_handshake(&mut data).await;

        // The plugin pane sends input to the plugin block through the same worker path.
        let request = recv(&mut control).await;
        let method = request["method"].as_str().unwrap_or_default();
        assert_eq!(method, "client.key", "unexpected request: {method}");
        assert_eq!(request["payload"]["block_id"], plugin);
        assert_eq!(request["payload"]["key"]["text"], "x");
        reply(&mut control, &request, 3, json!({})).await;
        control
    });

    let host = HostConnection::spawn(endpoint, None, None, None, true, None);
    tokio::time::timeout(Duration::from_secs(5), wait_pane_live(&host, plugin))
        .await
        .unwrap();
    host.commands
        .send(HostCommand::Terminal {
            session: SESSION.into(),
            block: plugin.into(),
            command: Command::Key(key_payload("x")),
        })
        .unwrap();
    let mut control = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    close(host, &mut control).await;
}

#[tokio::test]
async fn plugin_terminal_ui_standard_methods_go_through_block_method() {
    let plugin = "block:01a2a119-d564-7f76-b96a-9e21c629b5d8";
    let view = view_with(
        vec![layer_block(plugin, "com.superlogical.fs", &["terminal"])],
        1,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut control = accept(&listener, "rex.control.v1").await;
        welcome(&mut control, 64).await;
        let boot = recv(&mut control).await;
        assert_eq!(boot["method"], "session.bootstrap");
        reply(&mut control, &boot, 1, boot_with(view)).await;
        let connect = recv(&mut control).await;
        assert_eq!(connect["method"], "data.connect");
        reply(
            &mut control,
            &connect,
            2,
            json!({"ticket": "AAAAAAAAAAAAAAAAAAAAAA"}),
        )
        .await;
        let mut data = accept(&listener, wire::PROTOCOL).await;
        data_handshake(&mut data).await;

        // resize, reset and clear reach a plugin block by short name through block.method.
        let resize = recv(&mut control).await;
        assert_eq!(resize["method"], "block.method");
        assert_eq!(resize["payload"]["method"], "resize");
        assert_eq!(
            resize["payload"]["args"],
            json!({"columns": 100, "rows": 30, "cell_width_px": 8, "cell_height_px": 16})
        );
        reply(&mut control, &resize, 3, json!({})).await;

        let reset = recv(&mut control).await;
        assert_eq!(reset["method"], "block.method");
        assert_eq!(reset["payload"]["method"], "reset");
        assert_eq!(reset["payload"]["args"], json!({}));
        reply(&mut control, &reset, 4, json!({})).await;

        let clear = recv(&mut control).await;
        assert_eq!(clear["method"], "block.method");
        assert_eq!(clear["payload"]["method"], "clear");
        assert_eq!(clear["payload"]["args"], json!({}));
        reply(&mut control, &clear, 5, json!({})).await;

        // Theme declarations use the same short-name route for plugin blocks.
        let theme = recv(&mut control).await;
        assert_eq!(theme["method"], "block.method");
        assert_eq!(theme["payload"]["method"], "set_theme");
        assert_eq!(theme["payload"]["args"]["foreground"], json!("#ffffff"));
        reply(&mut control, &theme, 6, json!({})).await;
        control
    });

    let host = HostConnection::spawn(endpoint, None, None, None, true, None);
    tokio::time::timeout(Duration::from_secs(5), wait_pane_live(&host, plugin))
        .await
        .unwrap();
    let send = |command: Command| {
        host.commands
            .send(HostCommand::Terminal {
                session: SESSION.into(),
                block: plugin.into(),
                command,
            })
            .unwrap();
    };
    send(Command::Resize(100, 30, 8, 16));
    send(Command::Reset);
    send(Command::Clear);
    host.commands
        .send(HostCommand::Theme(Some(
            SetTheme::new().foreground("#ffffff"),
        )))
        .unwrap();
    let mut control = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    close(host, &mut control).await;
}

#[tokio::test]
async fn unsupported_ui_block_never_requests_a_data_ticket() {
    let block = "block:01a2a119-d54a-7a54-b65d-e93498c7cf2d";
    let view = view_with(
        vec![layer_block(
            block,
            "com.superlogical.onboarding",
            &["graphics"],
        )],
        1,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let (done, finished) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let mut control = accept(&listener, "rex.control.v1").await;
        welcome(&mut control, 64).await;
        let boot = recv(&mut control).await;
        assert_eq!(boot["method"], "session.bootstrap");
        reply(&mut control, &boot, 1, boot_with(view)).await;
        let sentinel = recv(&mut control).await;
        assert_eq!(
            sentinel["method"], "test.sentinel",
            "an unsupported UI block must not open a data stream"
        );
        reply(&mut control, &sentinel, 2, json!({})).await;
        done.send(()).unwrap();
        control
    });
    let host = HostConnection::spawn(endpoint, None, None, None, true, None);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !host.model.lock().unwrap().connected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    host.commands
        .send(HostCommand::Request {
            method: "test.sentinel".into(),
            payload: json!({}),
        })
        .unwrap();
    let mut control = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    finished.await.unwrap();
    assert!(host.model.lock().unwrap().terminals.is_empty());
    close(host, &mut control).await;
}

fn down(mut block: session::LayerBlock, state: &str) -> session::LayerBlock {
    block.availability = Some(session::Availability {
        state: state.into(),
        reason: "plugin_crashed".into(),
        message: Some("the plugin crashed".into()),
        retry_at: None,
    });
    block
}

/// What a test does to every open terminal stream.
#[derive(Clone, Debug)]
enum Stream {
    Output(&'static [u8]),
    Drop,
}

/// Picks the refusal code for a request, if any.
type Refuse = fn(&str, &Value) -> Option<&'static str>;

/// A scripted Rex server: it answers every request from the view it holds now, records each
/// one, sends the events a test pushes, and keeps terminal streams open until told otherwise.
struct BlockServer {
    endpoint: String,
    view: Arc<Mutex<session::ViewResponse>>,
    events: tokio::sync::mpsc::UnboundedSender<Value>,
    requests: tokio::sync::mpsc::UnboundedReceiver<(String, Value)>,
    streams: tokio::sync::broadcast::Sender<Stream>,
}

impl BlockServer {
    #[allow(clippy::result_large_err)] // tungstenite's callback fixes the error type.
    async fn start(revision: u32, view: session::ViewResponse, refuse: Refuse) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let view = Arc::new(Mutex::new(view));
        let shown = view.clone();
        let (events, mut pushed) = tokio::sync::mpsc::unbounded_channel::<Value>();
        let (record, requests) = tokio::sync::mpsc::unbounded_channel();
        let (streams, _) = tokio::sync::broadcast::channel(16);
        let outputs = streams.clone();
        tokio::spawn(async move {
            let mut control: Option<WebSocketStream<TcpStream>> = None;
            let mut seq = 1;
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (tcp, _) = accepted.unwrap();
                        let mut path = String::new();
                        let mut ws = tokio_tungstenite::accept_hdr_async(
                            tcp,
                            |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                             mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
                                path = request.uri().path().to_owned();
                                if let Some(protocol) = request.headers().get("Sec-WebSocket-Protocol") {
                                    response
                                        .headers_mut()
                                        .insert("Sec-WebSocket-Protocol", protocol.clone());
                                }
                                Ok(response)
                            },
                        )
                        .await
                        .unwrap();
                        if path == "/api/control" {
                            welcome(&mut ws, revision).await;
                            control = Some(ws);
                        } else {
                            tokio::spawn(serve_stream(ws, outputs.subscribe()));
                        }
                    }
                    message = async { control.as_mut().unwrap().next().await }, if control.is_some() => {
                        let Some(Ok(Message::Text(text))) = message else {
                            if !matches!(message, Some(Ok(_))) {
                                control = None;
                            }
                            continue;
                        };
                        let ws = control.as_mut().unwrap();
                        let request: Value = serde_json::from_str(&text).unwrap();
                        let method = request["method"].as_str().unwrap_or_default().to_owned();
                        let _ = record.send((method.clone(), request["payload"].clone()));
                        seq += 1;
                        if let Some(code) = refuse(&method, &request["payload"]) {
                            send(ws, json!({"type":"response","id":request["id"],
                                "error":{"code":code,"message":"no","status":404}})).await;
                            continue;
                        }
                        let view = shown.lock().unwrap().clone();
                        let payload = match method.as_str() {
                            "session.bootstrap" => boot_with(view),
                            "session.attach" => json!({"client_id":"client:test","view":view}),
                            "session.view" => json!(view),
                            "data.connect" => json!({"ticket":"AAAAAAAAAAAAAAAAAAAAAA"}),
                            _ => json!({}),
                        };
                        reply(ws, &request, seq, payload).await;
                    }
                    Some(event) = pushed.recv(), if control.is_some() => {
                        seq += 1;
                        send(control.as_mut().unwrap(), json!({"type":"event","seq":seq,
                            "payload":{"type":"session_event",
                                "payload":{"session_id":SESSION,"event":event}}})).await;
                    }
                }
            }
        });
        Self {
            endpoint,
            view,
            events,
            requests,
            streams,
        }
    }

    fn spawn(&self) -> HostConnection {
        HostConnection::spawn(self.endpoint.clone(), None, None, None, true, None)
    }

    /// Changes `block`, then says so as Rex does: a session event with the block's id and
    /// its availability, left out when it is back.
    fn change(&self, block: &session::LayerBlock) {
        let mut view = self.view.lock().unwrap();
        view.revision += 1;
        for b in &mut view.windows[0].layers[0].blocks {
            if b.block_id == block.block_id {
                *b = block.clone();
            }
        }
        let mut payload = json!({"block_id": block.block_id});
        if let Some(availability) = &block.availability {
            payload["availability"] = json!(availability);
        }
        self.events
            .send(json!({"type":"block_availability_changed","payload":payload}))
            .unwrap();
    }

    /// Every request up to one queued now, which the host answers after all before it.
    async fn seen(&mut self, host: &HostConnection) -> Vec<(String, Value)> {
        host.commands
            .send(HostCommand::Request {
                method: "test.sentinel".into(),
                payload: json!({}),
            })
            .unwrap();
        self.seen_until(|method, _| method == "test.sentinel").await
    }

    async fn seen_until(&mut self, last: impl Fn(&str, &Value) -> bool) -> Vec<(String, Value)> {
        let mut seen = Vec::new();
        loop {
            let next = tokio::time::timeout(Duration::from_secs(8), self.requests.recv()).await;
            let Ok(Some((method, payload))) = next else {
                panic!("the expected request never came after {seen:?}");
            };
            let done = last(&method, &payload);
            seen.push((method, payload));
            if done {
                return seen;
            }
        }
    }
}

async fn serve_stream(
    mut ws: WebSocketStream<TcpStream>,
    mut outputs: tokio::sync::broadcast::Receiver<Stream>,
) {
    // A restarted plugin does not know the old stream: refuse to resume it.
    let hello = ws.next().await.unwrap().unwrap().into_data();
    if hello[0] == 2 {
        let _ = ws.send(Message::Binary(vec![0x82, 1].into())).await;
        return;
    }
    greet(&mut ws).await;
    loop {
        tokio::select! {
            output = outputs.recv() => match output {
                Ok(Stream::Output(bytes)) => {
                    let _ = ws.send(Message::Binary(bytes.to_vec().into())).await;
                }
                _ => return,
            },
            message = ws.next() => if !matches!(message, Some(Ok(_))) {
                return;
            },
        }
    }
}

/// The terminal methods sent for `block`, by either route, as (route, short name).
fn terminal_calls<'a>(seen: &'a [(String, Value)], block: &str) -> Vec<(&'a str, &'a str)> {
    seen.iter()
        .filter(|(_, payload)| payload["block_id"] == block)
        .filter_map(|(method, payload)| {
            if method == "block.method" {
                Some(("block.method", payload["method"].as_str()?))
            } else {
                let name = method.strip_prefix("com.superlogical.terminal.")?;
                matches!(name, "resize" | "set_theme" | "reset" | "clear" | "write")
                    .then_some((activity::TERMINAL, name))
            }
        })
        .collect()
}

fn tickets(seen: &[(String, Value)], block: &str) -> usize {
    seen.iter()
        .filter(|(method, payload)| method == "data.connect" && payload["block_id"] == block)
        .count()
}

fn terminal(host: &HostConnection, block: &str, command: Command) {
    host.commands
        .send(HostCommand::Terminal {
            session: SESSION.into(),
            block: block.into(),
            command,
        })
        .unwrap();
}

fn theme(host: &HostConnection, colour: &str) {
    host.commands
        .send(HostCommand::Theme(Some(SetTheme::new().foreground(colour))))
        .unwrap();
}

/// Waits for `block`'s pane to be as `done` says.
async fn pane(host: &HostConnection, block: &str, done: impl Fn(&Model) -> bool) {
    until(host, |m| {
        m.terminals
            .get(block)
            .is_some_and(|t| done(&t.model.lock().unwrap()))
    })
    .await;
}

const REAL: &str = "block:01a2a119-0000-7a54-b65d-000000000001";
const PLUGIN: &str = "block:01a2a119-0000-7a54-b65d-000000000002";
const FILES: &str = "com.superlogical.fs";

#[tokio::test]
async fn an_api_41_server_without_ui_keeps_todays_terminals_and_methods() {
    let mut server = BlockServer::start(
        41,
        view_with(
            vec![
                layer_block(REAL, activity::TERMINAL, &[]),
                layer_block(PLUGIN, FILES, &[]),
            ],
            1,
        ),
        |_, _| None,
    )
    .await;
    let host = server.spawn();
    wait_pane_live(&host, REAL).await;
    terminal(&host, REAL, Command::Resize(90, 20, 8, 16));
    terminal(&host, REAL, Command::Reset);
    terminal(&host, REAL, Command::Clear);
    theme(&host, "#ffffff");
    let seen = server.seen(&host).await;
    assert_eq!(
        terminal_calls(&seen, REAL),
        ["resize", "reset", "clear", "set_theme"].map(|name| (activity::TERMINAL, name))
    );
    assert_eq!(tickets(&seen, REAL), 1);
    assert_eq!(tickets(&seen, PLUGIN), 0);
    assert!(!seen.iter().any(|(method, _)| method == "block.method"));
    let m = host.model.lock().unwrap();
    assert!(!m.terminals.contains_key(PLUGIN));
    assert!(m.terminals[REAL].model.lock().unwrap().terminal_creator);
}

#[tokio::test]
async fn a_plugins_theme_refusal_leaves_the_hosts_terminals_themed() {
    // Several plugins, as panes are asked in no fixed order: one is all but sure to answer
    // before the terminal does.
    let plugins = ["block:p1", "block:p2", "block:p3", "block:p4"];
    let mut blocks = vec![layer_block(REAL, activity::TERMINAL, &["terminal"])];
    blocks.extend(plugins.map(|id| layer_block(id, FILES, &["terminal"])));
    let mut server = BlockServer::start(64, view_with(blocks, 1), |method, payload| {
        (method == "block.method" && payload["method"] == "set_theme").then(|| {
            if payload["block_id"] == "block:p1" {
                "method_not_found"
            } else {
                "not_supported"
            }
        })
    })
    .await;
    let host = server.spawn();
    wait_pane_live(&host, REAL).await;
    server.seen(&host).await;

    for colour in ["#ffffff", "#eeeeee"] {
        theme(&host, colour);
        let mut seen = server.seen(&host).await;
        // Another pass sends nothing more: each plugin's refusal is remembered.
        seen.extend(server.seen(&host).await);
        assert_eq!(
            terminal_calls(&seen, REAL),
            [(activity::TERMINAL, "set_theme")],
            "{colour}"
        );
        for plugin in plugins {
            assert_eq!(
                terminal_calls(&seen, plugin),
                [("block.method", "set_theme")],
                "{colour} {plugin}"
            );
        }
        let m = host.model.lock().unwrap();
        assert!(!m.themes_unsupported);
        assert!(m.theme_declared);
        assert_eq!(m.notice, None);
    }
}

#[tokio::test]
async fn a_crashed_plugin_keeps_its_stream_gets_no_calls_and_is_told_everything_when_back() {
    let plugin = layer_block(PLUGIN, FILES, &["terminal"]);
    let mut server = BlockServer::start(64, view_with(vec![plugin.clone()], 1), |_, _| None).await;
    let host = server.spawn();
    wait_pane_live(&host, PLUGIN).await;
    terminal(&host, PLUGIN, Command::Resize(100, 30, 8, 16));
    theme(&host, "#ffffff");
    let seen = server.seen(&host).await;
    assert_eq!(
        terminal_calls(&seen, PLUGIN),
        [("block.method", "resize"), ("block.method", "set_theme")]
    );

    // The interface may be left out while the plugin is down: the pane stays all the same.
    server.change(&down(layer_block(PLUGIN, FILES, &[]), "unavailable"));
    pane(&host, PLUGIN, |m| m.unavailable).await;
    for command in [
        Command::Key(key_payload("x")),
        Command::Paste("text".into()),
        Command::Resize(80, 25, 8, 16),
        Command::Reset,
        Command::Clear,
        Command::Reconnect,
    ] {
        terminal(&host, PLUGIN, command);
    }
    theme(&host, "#eeeeee");
    let seen = server.seen(&host).await;
    assert!(
        !seen
            .iter()
            .any(|(_, payload)| payload["block_id"] == PLUGIN),
        "a block that is down is sent nothing: {seen:?}"
    );
    pane(&host, PLUGIN, |m| m.connected && m.control_connected).await;

    // Back: the last size asked for and the current theme go out, on the same stream.
    server.change(&plugin);
    pane(&host, PLUGIN, |m| !m.unavailable && m.connected).await;
    terminal(&host, PLUGIN, Command::Key(key_payload("y")));
    let seen = server
        .seen_until(|method, payload| method == "block.method" && payload["method"] == "set_theme")
        .await;
    let mut rest = server.seen(&host).await;
    rest.splice(0..0, seen);
    assert_eq!(
        terminal_calls(&rest, PLUGIN),
        [("block.method", "resize"), ("block.method", "set_theme")]
    );
    let args = |name: &str| {
        rest.iter()
            .find(|(_, payload)| payload["method"] == name)
            .map(|(_, payload)| payload["args"].clone())
            .unwrap()
    };
    assert_eq!(args("resize")["columns"], 80);
    assert_eq!(args("set_theme")["foreground"], "#eeeeee");
    let keys: Vec<_> = rest
        .iter()
        .filter(|(method, _)| method == "client.key")
        .map(|(_, payload)| payload["key"]["text"].clone())
        .collect();
    assert_eq!(keys, ["y"], "input made while it was down is not replayed");
    assert_eq!(tickets(&rest, PLUGIN), 0, "the open stream was kept");
}

#[tokio::test]
async fn a_dropped_stream_waits_for_its_plugin_and_connects_when_it_is_back() {
    let plugin = layer_block(PLUGIN, FILES, &["terminal"]);
    let mut server = BlockServer::start(64, view_with(vec![plugin.clone()], 1), |_, _| None).await;
    let host = server.spawn();
    wait_pane_live(&host, PLUGIN).await;
    server.seen(&host).await;

    server.change(&down(plugin.clone(), "unavailable"));
    pane(&host, PLUGIN, |m| m.unavailable).await;
    server.streams.send(Stream::Drop).unwrap();
    pane(&host, PLUGIN, |m| !m.connected).await;
    // Longer than the wait between ordinary attempts.
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(tickets(&server.seen(&host).await, PLUGIN), 0);

    server.change(&plugin);
    wait_pane_live(&host, PLUGIN).await;
    assert_eq!(tickets(&server.seen(&host).await, PLUGIN), 1);
}

#[tokio::test]
async fn a_block_that_is_down_at_first_gets_a_pane_only_once_it_is_up() {
    let plugin = layer_block(PLUGIN, FILES, &["terminal"]);
    for state in ["starting", "unavailable", "a_later_state"] {
        let mut server = BlockServer::start(
            64,
            view_with(vec![down(plugin.clone(), state)], 1),
            |_, _| None,
        )
        .await;
        let host = server.spawn();
        connected(&host).await;
        theme(&host, "#ffffff");
        terminal(&host, PLUGIN, Command::Key(key_payload("x")));
        let seen = server.seen(&host).await;
        assert!(
            !seen
                .iter()
                .any(|(_, payload)| payload["block_id"] == PLUGIN),
            "{state}: {seen:?}"
        );
        assert!(host.model.lock().unwrap().terminals.is_empty(), "{state}");

        server.change(&plugin);
        wait_pane_live(&host, PLUGIN).await;
        // Once each, in either order: the theme does not wait for the stream.
        let mut seen = server
            .seen_until(|method, payload| {
                method == "block.method" && payload["method"] == "set_theme"
            })
            .await;
        seen.extend(server.seen(&host).await);
        assert_eq!(tickets(&seen, PLUGIN), 1, "{state}");
        assert_eq!(
            terminal_calls(&seen, PLUGIN),
            [("block.method", "set_theme")],
            "{state}"
        );
    }
}

#[tokio::test]
async fn availability_is_a_session_event_not_a_block_event() {
    let plugin = layer_block(PLUGIN, FILES, &["terminal"]);
    let mut server = BlockServer::start(64, view_with(vec![plugin.clone()], 1), |_, _| None).await;
    let host = server.spawn();
    wait_pane_live(&host, PLUGIN).await;
    server.seen(&host).await;

    // A plugin may name an event of its own like Rex's. It says nothing about the block.
    server
        .events
        .send(json!({"type":"block_event","payload":{"block_id":PLUGIN,
            "creator_name":FILES,"name":"block_availability_changed","payload":{}}}))
        .unwrap();
    // The real one follows, so everything the first caused is recorded before its refresh.
    server.change(&down(plugin, "unavailable"));
    pane(&host, PLUGIN, |m| m.unavailable).await;
    let refreshes = server
        .seen(&host)
        .await
        .iter()
        .filter(|(method, _)| matches!(method.as_str(), "session.attach" | "session.view"))
        .count();
    assert_eq!(refreshes, 1, "only Rex's own event reads the view");
    let m = host.model.lock().unwrap();
    let block = m.view_block(SESSION, PLUGIN).unwrap();
    assert_eq!(
        block.availability.as_ref().unwrap().reason,
        "plugin_crashed"
    );
}

#[tokio::test]
async fn a_plugins_clipboard_query_is_dropped_by_its_stream() {
    let mut server = BlockServer::start(
        64,
        view_with(
            vec![
                layer_block(REAL, activity::TERMINAL, &["terminal"]),
                layer_block(PLUGIN, FILES, &["terminal"]),
            ],
            1,
        ),
        |_, _| None,
    )
    .await;
    let host = server.spawn();
    for block in [REAL, PLUGIN] {
        wait_pane_live(&host, block).await;
        pane(&host, block, |m| m.frame.is_some()).await;
    }
    server
        .streams
        .send(Stream::Output(b"\x1b]52;c;?\x07seen"))
        .unwrap();
    for block in [REAL, PLUGIN] {
        pane(&host, block, |m| {
            m.frame.as_ref().is_some_and(|frame| {
                frame.cells.iter().any(|row| {
                    row.iter()
                        .map(|c| c.text.as_str())
                        .collect::<String>()
                        .contains("seen")
                })
            })
        })
        .await;
    }
    pane(&host, REAL, |m| m.clipboard_read.is_some()).await;
    pane(&host, PLUGIN, |m| m.clipboard_read.is_none()).await;
    server.seen(&host).await;
}

#[tokio::test]
async fn a_clipboard_reply_is_never_written_to_a_plugin() {
    use super::clipboard_reply_tests::{make_pane_live_owned, send_reply};
    for (block, creator, writes) in [(REAL, activity::TERMINAL, 1), (PLUGIN, FILES, 0)] {
        let mut server = BlockServer::start(
            64,
            view_with(vec![layer_block(block, creator, &["terminal"])], 1),
            |_, _| None,
        )
        .await;
        let host = server.spawn();
        wait_pane_live(&host, block).await;
        server.seen(&host).await;
        // The worker refuses on its own word, whatever the pane's model says.
        for claims_creator in [false, true] {
            if creator == FILES {
                let m = host.model.lock().unwrap();
                m.terminals[block].model.lock().unwrap().terminal_creator = claims_creator;
            } else if claims_creator {
                continue;
            }
            let auth = make_pane_live_owned(&host, block, true);
            send_reply(&host, block, auth, "\x1b]52;c;YQ==\x07");
            let seen = server.seen(&host).await;
            let sent = terminal_calls(&seen, block)
                .iter()
                .filter(|(_, name)| *name == "write")
                .count();
            assert_eq!(sent, writes, "{creator} {claims_creator}: {seen:?}");
            assert!(
                !seen
                    .iter()
                    .any(|(_, payload)| payload.to_string().contains("YQ=="))
                    || writes == 1,
                "{seen:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_new_terminal_asks_only_a_real_reachable_shell_for_its_directory() {
    let real = layer_block(REAL, activity::TERMINAL, &["terminal"]);
    let plugin = layer_block(PLUGIN, FILES, &["terminal"]);
    for (source, asked) in [
        (real.clone(), 1),
        (plugin.clone(), 0),
        (down(real.clone(), "starting"), 0),
        (down(real, "unavailable"), 0),
        (down(plugin, "starting"), 0),
    ] {
        let block = source.block_id.clone().unwrap();
        let case = format!("{source:?}");
        let mut server = BlockServer::start(64, view_with(vec![source], 1), |_, _| None).await;
        let host = server.spawn();
        connected(&host).await;
        // The status queries of a new connection ask for the process too.
        until(&host, |m| m.views.contains_key(SESSION)).await;
        server.seen(&host).await;
        server.seen(&host).await;
        host.commands
            .send(HostCommand::NewTerminal {
                method: "session.new_split".into(),
                payload: json!({"session_id":SESSION,"anchor_id":block,"direction":"horizontal",
                    "side":"after","focus":true,"layout":crate::layout::shell_layout(None, None)}),
                cwd_from: block.clone(),
            })
            .unwrap();
        let seen = server
            .seen_until(|method, _| method == "session.new_split")
            .await;
        let lookups = seen
            .iter()
            .filter(|(method, payload)| {
                method == "com.superlogical.terminal.process" && payload["block_id"] == block
            })
            .count();
        assert_eq!(lookups, asked, "{case}: {seen:?}");
    }
}
