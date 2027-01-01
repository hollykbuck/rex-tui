//! Headless UI security tests for opt-in OSC 52 clipboard read access (#488).
use super::*;
use crate::app::{
    clipboard_read::{DENY_COOLDOWN, MAX_CLIPBOARD_READ_BYTES, PROMPT_TIMEOUT, SUBMIT_GUARD},
    panel::{Intent, SettingsSection},
    scratch, select_copy,
    workspace::HostId,
};
use rex_rune::{
    connection::{Command, Connection, HostCommand, HostConnection, Model, TerminalSender},
    settings::{Host, Settings, terminal::ClipboardReadAccess},
    terminal::{
        Renderer, TerminalStream,
        osc52::{Osc52Query, Osc52Selector, Osc52Terminator, format_reply},
    },
};
use rune::{AppSpec, ClipboardContent, Key, KeyEvent, Mods, Runtime, clipboard::MemoryClipboard};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn session_view(session_id: &str, focused: &str) -> rexrs::api::session::ViewResponse {
    serde_json::from_value(serde_json::json!({
        "revision": 1,
        "session_id": session_id,
        "label": "dev-session",
        "active_window_id": "win:1",
        "windows": [{
            "window_id": "win:1",
            "label": "editor",
            "focused_block_id": focused,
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
                    { "block_id": "block:a", "label": "nvim", "owner": "client:me",
                      "creator_name": "com.superlogical.terminal" },
                    { "block_id": "block:b", "label": "shell", "owner": "client:me",
                      "creator_name": "com.superlogical.terminal" }
                ]
            }]
        }]
    }))
    .expect("valid view")
}

struct Rig {
    rt: Runtime<Workspace>,
    clipboard: MemoryClipboard,
    pty: flume::Receiver<HostCommand>,
    host_id: HostId,
    now: Instant,
}

impl Rig {
    fn new(policy: ClipboardReadAccess) -> Self {
        let endpoint_a = "unix:///nonexistent/rex-clip-a.sock";
        let endpoint_b = "unix:///nonexistent/rex-clip-b.sock";
        let options = Options::parse_from(["rex-rune", "--endpoint", endpoint_a]);
        let mut settings = Settings {
            hosts: vec![
                Host {
                    label: "prod-box".into(),
                    endpoint: endpoint_a.into(),
                    remote_control: false,
                    prompts: true,
                    pause_retries: false,
                    collapsed: false,
                    shell: None,
                    shared: None,
                },
                Host {
                    label: "staging-box".into(),
                    endpoint: endpoint_b.into(),
                    remote_control: false,
                    prompts: true,
                    pause_retries: false,
                    collapsed: false,
                    shell: None,
                    shared: None,
                },
            ],
            ..Settings::default()
        };
        settings.terminal.clipboard_read = policy;
        let handle = rune::App::new(AppSpec::new(
            "Rex",
            (1024., 700.),
            crate::app::placeholder,
            view,
        ))
        .handle();
        let folder = scratch::Folder::new("clipboard-read");
        let path = folder.join("workspace.json");
        let mut ws = Workspace::new(options, settings, path, handle, None);
        ws.window_focused = true;
        ws.test_folder = Some(folder);
        let now = Instant::now();
        ws.clipboard_read.test_now = Some(now);

        let (pty_tx, pty) = flume::unbounded();
        let host_id = ws.hosts[0].id;
        {
            let host = &mut ws.hosts[0];
            host.model.connected = true;
            host.model.visible = true;
            host.model.clipboard_background = false;
            host.model.connection_epoch = 7;
            host.model.client_id = "client:me".into();
            host.model.sessions = vec![
                rexrs::api::session::Session {
                    session_id: "s1".into(),
                    label: "dev-session".into(),
                },
                rexrs::api::session::Session {
                    session_id: "s2".into(),
                    label: "other-session".into(),
                },
            ];
            host.model.selected = Some("s1".into());
            host.model
                .views
                .insert("s1".into(), session_view("s1", "block:a"));
            host.model
                .views
                .insert("s2".into(), session_view("s2", "block:a"));
            host.connection = HostConnection {
                model: Default::default(),
                commands: pty_tx.clone(),
                wake: flume::unbounded().1,
            };
        }
        for block in ["block:a", "block:b"] {
            let mut stream = TerminalStream::new(1);
            let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
                cols: 80,
                rows: 24,
                ..Default::default()
            })
            .unwrap();
            terminal.vt_write(b"$ ");
            let snap = ghostty_vt::snapshot::encode(&terminal).unwrap();
            stream.feed(&snap).unwrap();
            let mut renderer = Renderer::new().unwrap();
            let frame = renderer.frame(stream.terminal.as_ref().unwrap()).unwrap();
            let model = Arc::new(Mutex::new(Model {
                frame: Some(Arc::new(frame)),
                session: "s1".into(),
                block: block.into(),
                connected: true,
                control_connected: true,
                control_epoch: 7,
                stream_epoch: 1,
                restore_generation: 1,
                owner: true,
                terminal_creator: true,
                ..Model::default()
            }));
            let (_wake_tx, wake) = flume::bounded(1);
            let conn = Connection {
                model,
                commands: TerminalSender::new(pty_tx.clone(), "s1".into(), block.into()),
                wake,
            };
            let mut term = crate::app::term::Term::new(conn);
            term.refresh();
            ws.terminals.insert((host_id, block.into()), term);
        }

        let clipboard = rune::clipboard::memory();
        clipboard.set_content(ClipboardContent::new("top-secret-password"));
        let mut rt = polled_runtime(ws);
        rt.use_clipboard(&clipboard);
        rt.window_focus(true);
        rt.frame(1. / 60.);
        // Clear any initial claims/commands from startup.
        while pty.try_recv().is_ok() {}
        Self {
            rt,
            clipboard,
            pty,
            host_id,
            now,
        }
    }

    fn key(&self, block: &str) -> (HostId, String) {
        (self.host_id, block.into())
    }

    fn advance(&mut self, delta: Duration) {
        self.now += delta;
        self.rt.state.clipboard_read.test_now = Some(self.now);
        self.rt.frame(1. / 60.);
    }

    fn emit_query(&mut self, block: &str, selector: Osc52Selector, terminator: Osc52Terminator) {
        let key = self.key(block);
        let query = Osc52Query {
            selector,
            terminator,
        };
        self.rt.update(move |s, tx| {
            if let Some(term) = s.terminals.get(&key) {
                term.connection.model.lock().unwrap().clipboard_read = Some(query);
            }
            s.terminal_woke(&key, tx);
        });
        self.rt.frame(1. / 60.);
    }

    fn take_replies(&self) -> Vec<(String, u64, String)> {
        self.take_reply_commands()
            .into_iter()
            .map(|(block, auth, payload)| (block, auth.control_epoch, payload))
            .collect()
    }

    fn take_reply_commands(
        &self,
    ) -> Vec<(String, rex_rune::connection::ClipboardReplyAuth, String)> {
        let mut replies = Vec::new();
        while let Ok(cmd) = self.pty.try_recv() {
            if let HostCommand::Terminal {
                block,
                command: Command::ClipboardReply { auth, payload },
                ..
            } = cmd
            {
                replies.push((block, auth, payload.as_str().to_owned()));
            }
        }
        replies
    }

    fn take_pty_keys(&self) -> Vec<serde_json::Value> {
        let mut keys = Vec::new();
        while let Ok(cmd) = self.pty.try_recv() {
            if let HostCommand::Terminal {
                command: Command::Key(k),
                ..
            } = cmd
            {
                keys.push(k);
            }
        }
        keys
    }
}

#[test]
fn ask_mode_shows_safe_default_deny_enforces_submit_guard_and_never_leaks_clipboard_or_keys() {
    let mut rig = Rig::new(ClipboardReadAccess::Ask);
    rig.clipboard
        .set_content(ClipboardContent::new("SECRET_SHOULD_NEVER_BE_SHOWN"));

    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::St);
    assert!(rig.rt.state.is_clipboard_read_open());
    assert!(rig.take_replies().is_empty());

    // Client-owned attribution is shown, warning is shown, and clipboard text is never previewed.
    let elements = rig.rt.elements();
    let all_text: String = elements
        .iter()
        .filter_map(|e| e.text.as_deref())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        all_text.contains("prod-box"),
        "host label missing: {all_text}"
    );
    assert!(
        all_text.contains("dev-session") && all_text.contains("editor"),
        "pane attribution missing: {all_text}"
    );
    assert!(
        all_text.contains("passwords"),
        "warning copy missing: {all_text}"
    );
    assert!(
        !all_text.contains("SECRET_SHOULD_NEVER_BE_SHOWN"),
        "clipboard contents must NEVER be previewed in the modal"
    );

    // Keys typed while modal is open must never leak to PTY.
    rig.rt.key(KeyEvent {
        key: Key::Text("x".into()),
        mods: Mods::default(),
    });
    rig.rt.frame(1. / 60.);
    assert!(
        rig.take_pty_keys().is_empty(),
        "keys must not leak to PTY while clipboard read prompt is open"
    );

    // Allow within 300 ms SUBMIT_GUARD is rejected.
    rig.rt.update(|s, tx| s.allow_clipboard_read(tx));
    rig.rt.frame(1. / 60.);
    assert!(
        rig.rt.state.is_clipboard_read_open(),
        "Allow must be blocked during SUBMIT_GUARD"
    );
    assert!(rig.take_replies().is_empty());

    // After 300 ms, Allow succeeds and sends base64 OSC 52 reply with exact ST terminator.
    rig.advance(SUBMIT_GUARD);
    rig.rt.update(|s, tx| s.allow_clipboard_read(tx));
    rig.rt.frame(1. / 60.);
    assert!(!rig.rt.state.is_clipboard_read_open());
    assert_eq!(
        rig.take_replies(),
        vec![(
            "block:a".into(),
            7,
            format_reply(
                Osc52Selector::Clipboard,
                "SECRET_SHOULD_NEVER_BE_SHOWN",
                Osc52Terminator::St
            )
        )]
    );
}

#[test]
fn ask_mode_interactive_deny_escape_and_scrim_send_empty_reply_and_start_cooldown() {
    for trigger in ["deny-button", "escape", "scrim"] {
        let mut rig = Rig::new(ClipboardReadAccess::Ask);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.is_clipboard_read_open(), "{trigger}");

        match trigger {
            "deny-button" => {
                rig.rt.update(|s, tx| s.deny_clipboard_read(Some(tx)));
            }
            "escape" => {
                rig.rt.key(KeyEvent {
                    key: Key::Escape,
                    mods: Mods::default(),
                });
            }
            "scrim" => {
                rig.rt.update(|s, tx| s.cancel_panel(tx));
            }
            _ => unreachable!(),
        }
        rig.rt.frame(1. / 60.);
        assert!(!rig.rt.state.is_clipboard_read_open(), "{trigger}");
        // Interactive Deny unblocks Neovim with an empty OSC 52 reply.
        assert_eq!(
            rig.take_replies(),
            vec![("block:a".into(), 7, "\x1b]52;c;\x07".into())],
            "{trigger}"
        );

        // Prompt flooding during 10 s cooldown is silently dropped.
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(
            !rig.rt.state.is_clipboard_read_open(),
            "{trigger}: cooldown must suppress immediate re-prompt"
        );
        assert!(rig.take_replies().is_empty(), "{trigger}");

        // After 10 s cooldown expires, prompting works again.
        rig.advance(DENY_COOLDOWN);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(
            rig.rt.state.is_clipboard_read_open(),
            "{trigger}: prompt must reopen after cooldown"
        );
    }
}

#[test]
fn ask_mode_30s_timeout_auto_dismisses_with_zero_writes_and_cooldown() {
    let mut rig = Rig::new(ClipboardReadAccess::Ask);
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(rig.rt.state.is_clipboard_read_open());

    rig.advance(PROMPT_TIMEOUT - Duration::from_secs(1));
    assert!(rig.rt.state.is_clipboard_read_open());

    rig.advance(Duration::from_secs(1));
    assert!(!rig.rt.state.is_clipboard_read_open());
    assert!(
        rig.take_replies().is_empty(),
        "30 s timeout must auto-dismiss with zero PTY writes"
    );

    // Cooldown applies after auto-dismiss too.
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(!rig.rt.state.is_clipboard_read_open());
}

#[test]
fn global_deny_drops_silently_with_zero_reads_or_writes() {
    let mut rig = Rig::new(ClipboardReadAccess::Deny);
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(!rig.rt.state.is_clipboard_read_open());
    assert!(rig.take_replies().is_empty());
}

#[test]
fn allow_mode_handles_utf8_empty_oversize_and_token_bucket_rate_limit() {
    let mut rig = Rig::new(ClipboardReadAccess::Allow);
    // 1. UTF-8 text + Selection selector
    rig.clipboard
        .set_content(ClipboardContent::new("café 🦀\nline2"));
    rig.emit_query("block:a", Osc52Selector::Selection, Osc52Terminator::St);
    assert_eq!(
        rig.take_replies(),
        vec![(
            "block:a".into(),
            7,
            format_reply(
                Osc52Selector::Selection,
                "café 🦀\nline2",
                Osc52Terminator::St
            )
        )]
    );

    // 2. Empty clipboard text -> valid empty OSC 52 reply
    rig.clipboard.set_content(ClipboardContent::new(""));
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert_eq!(
        rig.take_replies(),
        vec![("block:a".into(), 7, "\x1b]52;c;\x07".into())]
    );

    // 3. Burst of 4 total (2 already used above; 2 more succeed, 5th is dropped)
    rig.clipboard.set_content(ClipboardContent::new("ok"));
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert_eq!(rig.take_replies().len(), 1);
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert_eq!(rig.take_replies().len(), 1);
    // 5th in same instant is rate-limited
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(
        rig.take_replies().is_empty(),
        "5th burst read must be dropped"
    );

    // 4. After 249 ms still rate-limited; at 250 ms 1 token refills
    rig.advance(Duration::from_millis(249));
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(rig.take_replies().is_empty());
    rig.advance(Duration::from_millis(1));
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert_eq!(rig.take_replies().len(), 1);

    // 5. Oversize (> 1 MiB) is refused with a notice and never truncated
    rig.advance(Duration::from_secs(2));
    rig.clipboard.set_content(ClipboardContent::new(
        "x".repeat(MAX_CLIPBOARD_READ_BYTES + 1),
    ));
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(
        rig.take_replies().is_empty(),
        "oversize clipboard must not send"
    );
    assert!(
        rig.rt
            .state
            .notices
            .iter()
            .any(|n| n.text.contains("1 MiB")),
        "user must be notified when clipboard exceeds 1 MiB"
    );
}

#[test]
fn full_ineligibility_matrix_silently_drops_under_ask_and_allow() {
    type Mutator = (&'static str, Box<dyn Fn(&mut Rig)>);
    for policy in [ClipboardReadAccess::Ask, ClipboardReadAccess::Allow] {
        let cases: Vec<Mutator> = vec![
            (
                "unfocused window",
                Box::new(|r| {
                    r.rt.window_focus(false);
                }),
            ),
            (
                "inactive host",
                Box::new(|r| {
                    r.rt.state.active = 1;
                }),
            ),
            (
                "host not visible",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.visible = false;
                }),
            ),
            (
                "clipboard_background",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.clipboard_background = true;
                }),
            ),
            (
                "disconnected host",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.connected = false;
                }),
            ),
            (
                "non-owner pane",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals[&key]
                        .connection
                        .model
                        .lock()
                        .unwrap()
                        .owner = false;
                }),
            ),
            (
                "unfocused split pane",
                Box::new(|r| {
                    r.rt.state.hosts[0]
                        .model
                        .views
                        .insert("s1".into(), session_view("s1", "block:b"));
                }),
            ),
            (
                "different selected session",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.selected = Some("s2".into());
                }),
            ),
            (
                "other modal open",
                Box::new(|r| {
                    r.rt.state.picker(true);
                }),
            ),
            (
                "copy mode active",
                Box::new(|r| {
                    r.rt.update(|s, tx| s.enter_copy_mode(tx));
                    assert!(r.rt.state.in_copy_mode());
                }),
            ),
            (
                "focused find bar",
                Box::new(|r| {
                    let key = r.key("block:a");
                    let mut edit = rune::TextEdit::new("needle");
                    edit.focused = true;
                    r.rt.state.terminals.get_mut(&key).unwrap().search = Some(edit);
                }),
            ),
            (
                "divider drag active",
                Box::new(|r| {
                    r.rt.state.drag = Some(crate::app::workspace::DividerDrag {
                        host: 0,
                        session: "s1".into(),
                        divider: rex_rune::layout::Divider {
                            before: "block:a".into(),
                            after: "block:b".into(),
                            horizontal: true,
                            rect: [0., 0., 800., 600.],
                            ratio: 0.5,
                            layer_index: 0,
                        },
                        start: 400.,
                        ratio: 0.5,
                    });
                }),
            ),
            (
                "closed on server",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals[&key]
                        .connection
                        .model
                        .lock()
                        .unwrap()
                        .closed_on_server = true;
                }),
            ),
        ];

        for (name, mutate) in cases {
            let mut rig = Rig::new(policy);
            mutate(&mut rig);
            rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
            assert!(
                !rig.rt.state.is_clipboard_read_open(),
                "{policy:?} / {name}: must not open prompt"
            );
            assert!(
                rig.take_replies().is_empty(),
                "{policy:?} / {name}: must send zero PTY writes"
            );
        }
    }
}

#[test]
fn toctou_mutations_auto_dismiss_prompt_and_cancel_in_flight_clipboard_read() {
    type Mutator = (&'static str, Box<dyn Fn(&mut Rig)>);
    let mutators = || -> Vec<Mutator> {
        vec![
            ("window blur", Box::new(|r| r.rt.window_focus(false))),
            (
                "pane removed",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals.remove(&key);
                }),
            ),
            (
                "session switch",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.selected = Some("s2".into());
                }),
            ),
            (
                "host switch",
                Box::new(|r| {
                    r.rt.state.active = 1;
                }),
            ),
            (
                "policy changed to Deny",
                Box::new(|r| {
                    r.rt.state.settings.terminal.clipboard_read = ClipboardReadAccess::Deny;
                }),
            ),
            (
                "restore_generation bumped",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals[&key]
                        .connection
                        .model
                        .lock()
                        .unwrap()
                        .restore_generation += 1;
                }),
            ),
            (
                "stream_epoch bumped",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals[&key]
                        .connection
                        .model
                        .lock()
                        .unwrap()
                        .stream_epoch += 1;
                }),
            ),
            (
                "control_epoch bumped",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.connection_epoch += 1;
                }),
            ),
            (
                "host disconnected",
                Box::new(|r| {
                    r.rt.state.hosts[0].model.connected = false;
                }),
            ),
            (
                "ownership lost",
                Box::new(|r| {
                    let key = r.key("block:a");
                    r.rt.state.terminals[&key]
                        .connection
                        .model
                        .lock()
                        .unwrap()
                        .owner = false;
                }),
            ),
        ]
    };

    // Part 1: mutations while the Ask modal is open auto-dismiss with zero PTY writes.
    for (name, mutate) in mutators() {
        let mut rig = Rig::new(ClipboardReadAccess::Ask);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.is_clipboard_read_open(), "{name}");
        mutate(&mut rig);
        rig.rt.frame(1. / 60.);
        assert!(
            !rig.rt.state.is_clipboard_read_open(),
            "{name}: prompt must auto-dismiss"
        );
        assert!(
            rig.take_replies().is_empty(),
            "{name}: auto-dismiss must send zero PTY writes"
        );
    }

    // Part 2: mutations between queuing tx.read_clipboard and its async callback firing cancel with zero PTY writes.
    // Control case: with no mutation, flushing delivers the reply.
    {
        let mut control = Rig::new(ClipboardReadAccess::Allow);
        control.rt.state.clipboard_read.defer_clipboard = true;
        control.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(control.rt.state.clipboard_read.has_deferred_clipboard());
        assert!(control.take_replies().is_empty());
        control.rt.state.flush_deferred_clipboard_reads();
        assert_eq!(control.take_replies().len(), 1);
    }

    for (name, mutate) in mutators() {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.rt.state.clipboard_read.defer_clipboard = true;
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(
            rig.rt.state.clipboard_read.has_deferred_clipboard(),
            "{name}: read should be in flight"
        );
        // Mutate state BEFORE the async clipboard callback finishes!
        mutate(&mut rig);
        rig.rt.frame(1. / 60.);
        rig.rt.state.flush_deferred_clipboard_reads();
        assert!(
            rig.take_replies().is_empty(),
            "{name}: async clipboard callback must cancel on TOCTOU mutation"
        );
    }

    // Weak::ptr_eq check: replacing the terminal Model Arc with identical epochs/block ID cancels delivery.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.rt.state.clipboard_read.defer_clipboard = true;
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.clipboard_read.has_deferred_clipboard());
        let key = rig.key("block:a");
        let old_term = rig.rt.state.terminals.get(&key).unwrap();
        let replacement_model = Arc::new(Mutex::new(Model {
            frame: old_term.frame.clone(),
            session: "s1".into(),
            block: "block:a".into(),
            connected: true,
            control_connected: true,
            control_epoch: 7,
            stream_epoch: 1,
            restore_generation: 1,
            owner: true,
            ..Model::default()
        }));
        let (_wake_tx, wake) = flume::bounded(1);
        let replacement = Connection {
            model: replacement_model,
            commands: old_term.connection.commands.clone(),
            wake,
        };
        let mut new_term = crate::app::term::Term::new(replacement);
        new_term.refresh();
        rig.rt.state.terminals.insert(key, new_term);
        rig.rt.state.flush_deferred_clipboard_reads();
        assert!(
            rig.take_replies().is_empty(),
            "Weak::ptr_eq mismatch must cancel delivery even when block ID and epochs match"
        );
    }
}

#[test]
fn primary_selector_is_isolated_from_system_clipboard() {
    // 1. When primary_selection is off, selector `p` is silently dropped and never reads system clipboard.
    let mut rig = Rig::new(ClipboardReadAccess::Allow);
    rig.rt.state.settings.terminal.primary_selection = false;
    rig.clipboard
        .set_content(ClipboardContent::new("SYSTEM_CLIPBOARD_SECRET"));
    select_copy::memory::set("PRIMARY_SECRET".into());

    rig.emit_query("block:a", Osc52Selector::Primary, Osc52Terminator::Bel);
    assert!(
        rig.take_replies().is_empty(),
        "selector p must never fall back to system clipboard when primary_selection is off"
    );

    // 2. When primary_selection is on (on platforms with PRIMARY), Ask labels "primary selection"
    // and Allow reads PRIMARY, never system clipboard.
    if crate::app::platform::selection::AVAILABLE {
        let mut ask_rig = Rig::new(ClipboardReadAccess::Ask);
        ask_rig.rt.state.settings.terminal.primary_selection = true;
        ask_rig
            .clipboard
            .set_content(ClipboardContent::new("SYSTEM_CLIPBOARD_SECRET"));
        select_copy::memory::set("PRIMARY_ONLY_TEXT".into());

        ask_rig.emit_query("block:a", Osc52Selector::Primary, Osc52Terminator::St);
        assert!(ask_rig.rt.state.is_clipboard_read_open());
        let modal_text: String = ask_rig
            .rt
            .elements()
            .iter()
            .filter_map(|e| e.text.as_deref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            modal_text.to_lowercase().contains("primary selection"),
            "modal must label primary selection: {modal_text}"
        );
        ask_rig.advance(SUBMIT_GUARD);
        ask_rig.rt.update(|s, tx| s.allow_clipboard_read(tx));
        ask_rig.rt.frame(1. / 60.);
        assert_eq!(
            ask_rig.take_replies(),
            vec![(
                "block:a".into(),
                7,
                format_reply(
                    Osc52Selector::Primary,
                    "PRIMARY_ONLY_TEXT",
                    Osc52Terminator::St
                )
            )]
        );

        // 3. Deferred PRIMARY read cancels if primary_selection is turned off before delivery.
        let mut toctou_rig = Rig::new(ClipboardReadAccess::Allow);
        toctou_rig.rt.state.settings.terminal.primary_selection = true;
        toctou_rig.rt.state.clipboard_read.defer_primary = true;
        select_copy::memory::set("LATE_PRIMARY".into());
        toctou_rig.emit_query("block:a", Osc52Selector::Primary, Osc52Terminator::Bel);
        assert!(toctou_rig.rt.state.clipboard_read.has_deferred_primary());
        toctou_rig.rt.state.settings.terminal.primary_selection = false;
        toctou_rig.rt.state.flush_deferred_primary_reads();
        assert!(toctou_rig.take_replies().is_empty());
    }
}

#[test]
fn settings_terminal_permissions_control_persists_and_is_searchable() {
    let mut rig = Rig::new(ClipboardReadAccess::Ask);
    rig.rt.update(|s, tx| {
        s.perform(Intent::Settings, tx);
        s.open_section(SettingsSection::Terminal);
    });
    rig.rt.frame(1. / 60.);

    // Permissions section and Clipboard read access row exist on Terminal page.
    let elements = rig.rt.elements();
    assert!(
        elements
            .iter()
            .any(|e| e.role == "heading" && e.text.as_deref() == Some("Permissions")),
        "Permissions heading missing on Terminal settings page"
    );
    assert!(
        elements
            .iter()
            .any(|e| e.path.contains("clipboard-read-access")),
        "clipboard-read-access select row missing"
    );

    // Changing setting to Allow then Deny persists and saves cleanly.
    rig.rt.update(|s, tx| {
        s.set_clipboard_read_access(ClipboardReadAccess::Allow, tx);
    });
    assert_eq!(
        Settings::load(&rig.rt.state.settings_path)
            .unwrap()
            .terminal
            .clipboard_read,
        ClipboardReadAccess::Allow
    );
    rig.rt.update(|s, tx| {
        s.set_clipboard_read_access(ClipboardReadAccess::Deny, tx);
    });
    assert_eq!(
        Settings::load(&rig.rt.state.settings_path)
            .unwrap()
            .terminal
            .clipboard_read,
        ClipboardReadAccess::Deny
    );

    // Search Settings finds Clipboard read access.
    rig.rt.update(|s, _| {
        s.settings_nav.search.text = "clipboard read".into();
        s.settings_search_changed();
    });
    assert!(
        rig.rt
            .state
            .settings_nav
            .hits()
            .iter()
            .any(|h| h.label == "Clipboard read access"),
        "Search Settings should find Clipboard read access: {:?}",
        rig.rt.state.settings_nav.hits()
    );
}

#[test]
fn allow_handler_rejects_expired_prompt_and_records_cooldown_without_reading_clipboard() {
    let mut rig = Rig::new(ClipboardReadAccess::Ask);
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(rig.rt.state.is_clipboard_read_open());

    // Advance past the 30 s timeout WITHOUT polling a frame first, then invoke Allow directly.
    rig.now += PROMPT_TIMEOUT;
    rig.rt.state.clipboard_read.test_now = Some(rig.now);
    rig.rt.update(|s, tx| s.allow_clipboard_read(tx));
    rig.rt.frame(1. / 60.);

    assert!(!rig.rt.state.is_clipboard_read_open());
    assert!(
        rig.take_replies().is_empty(),
        "expired Allow click must not read clipboard or write to PTY"
    );

    // 10 s cooldown must also be active after expired Allow dismissal.
    rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
    assert!(
        !rig.rt.state.is_clipboard_read_open(),
        "cooldown must suppress immediate re-prompt after expired dismissal"
    );
}

#[test]
fn direct_close_panel_and_settings_replacement_record_cooldown_with_zero_writes() {
    // 1. Replacing ClipboardRead with Intent::Settings records 10 s cooldown and sends zero writes.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Ask);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.is_clipboard_read_open());

        rig.rt.update(|s, tx| s.perform(Intent::Settings, tx));
        rig.rt.frame(1. / 60.);
        assert!(!rig.rt.state.is_clipboard_read_open());
        assert!(rig.take_replies().is_empty());

        // Close Settings and emit a fresh query immediately -> suppressed by 10 s cooldown.
        rig.rt.update(|s, tx| s.close_panel(tx));
        rig.rt.frame(1. / 60.);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(
            !rig.rt.state.is_clipboard_read_open(),
            "Intent::Settings replacement must record 10 s cooldown"
        );
        assert!(rig.take_replies().is_empty());

        rig.advance(DENY_COOLDOWN);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.is_clipboard_read_open());
    }

    // 2. Direct close_panel also records 10 s cooldown and sends zero writes.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Ask);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(rig.rt.state.is_clipboard_read_open());

        rig.rt.update(|s, tx| s.close_panel(tx));
        rig.rt.frame(1. / 60.);
        assert!(!rig.rt.state.is_clipboard_read_open());
        assert!(rig.take_replies().is_empty());

        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        assert!(
            !rig.rt.state.is_clipboard_read_open(),
            "direct close_panel must record 10 s cooldown"
        );
        assert!(rig.take_replies().is_empty());
    }
}

#[test]
fn in_flight_clipboard_reply_token_is_revoked_on_deny_blur_and_context_change() {
    use std::sync::atomic::Ordering;

    // 1. Policy changed to Deny revokes queued reply token immediately.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        let replies = rig.take_reply_commands();
        assert_eq!(replies.len(), 1);
        let auth = &replies[0].1;
        assert!(auth.authorized.load(Ordering::Acquire));

        rig.rt
            .update(|s, tx| s.set_clipboard_read_access(ClipboardReadAccess::Deny, tx));
        assert!(
            !auth.authorized.load(Ordering::Acquire),
            "changing policy to Deny must revoke in-flight reply tokens immediately"
        );
    }

    // 2. Window blur revokes queued reply token immediately.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        let replies = rig.take_reply_commands();
        assert_eq!(replies.len(), 1);
        let auth = &replies[0].1;
        assert!(auth.authorized.load(Ordering::Acquire));

        rig.rt.window_focus(false);
        rig.rt.frame(1. / 60.);
        assert!(
            !auth.authorized.load(Ordering::Acquire),
            "window blur must revoke in-flight reply tokens immediately"
        );
    }

    // 3. Synchronous revocation BEFORE any next frame/poll on host switch, session switch,
    // pane focus switch, copy-mode entry, and opening a panel.
    type Transition = (&'static str, Box<dyn Fn(&mut Workspace, &mut rune::Tx)>);
    let transitions: Vec<Transition> = vec![
        ("host switch", Box::new(|s, tx| s.activate_host(1, tx))),
        (
            "session switch",
            Box::new(|s, tx| s.select(0, "s2".into(), tx)),
        ),
        (
            "pane focus switch",
            Box::new(|s, _| {
                s.request(
                    "session.focus_block",
                    serde_json::json!({"block_id": "block:b"}),
                );
            }),
        ),
        ("copy mode entry", Box::new(|s, tx| s.enter_copy_mode(tx))),
        (
            "open panel",
            Box::new(|s, tx| s.perform(Intent::Settings, tx)),
        ),
        (
            "new tab (HostCommand::NewTerminal)",
            Box::new(|s, _| {
                s.send(
                    0,
                    HostCommand::NewTerminal {
                        method: "session.new_window".into(),
                        payload: serde_json::json!({"session_id": "s1"}),
                        cwd_from: "block:a".into(),
                    },
                )
            }),
        ),
        (
            "create session (HostCommand::CreateSession)",
            Box::new(|s, tx| s.create_session(0, Some("fresh".into()), tx)),
        ),
    ];
    for (name, trigger) in transitions {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        let replies = rig.take_reply_commands();
        assert_eq!(replies.len(), 1, "{name}");
        let auth = &replies[0].1;
        assert!(auth.authorized.load(Ordering::Acquire), "{name}");

        // Invoke the transition directly without running another frame/poll.
        let mut tx = rune::Tx::default();
        trigger(&mut rig.rt.state, &mut tx);
        assert!(
            !auth.authorized.load(Ordering::Acquire),
            "{name} must revoke in-flight reply synchronously before any next frame/poll"
        );
    }

    // 4. Passive add_host_as(..., show = false) must NOT revoke a valid reply on the unchanged active pane.
    {
        let mut rig = Rig::new(ClipboardReadAccess::Allow);
        rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::Bel);
        let replies = rig.take_reply_commands();
        assert_eq!(replies.len(), 1);
        let auth = &replies[0].1;
        assert!(auth.authorized.load(Ordering::Acquire));

        let mut tx = rune::Tx::default();
        rig.rt.state.add_host_as(
            Host {
                label: "passive-box".into(),
                endpoint: "unix:///nonexistent/rex-clip-passive.sock".into(),
                remote_control: false,
                prompts: true,
                pause_retries: false,
                collapsed: false,
                shell: None,
                shared: None,
            },
            false,
            &mut tx,
        );
        assert!(
            auth.authorized.load(Ordering::Acquire),
            "passive add_host_as(show = false) must keep active pane's valid reply token authorized"
        );
    }
}

#[test]
fn a_plugin_block_is_refused_the_clipboard_even_when_reads_are_allowed() {
    use rexrs::api::session::ViewResponse;
    fn creator(view: &mut ViewResponse, name: Option<&str>) {
        let block = &mut view.windows[0].layers[0].blocks[0];
        block.creator_name = name.map(Into::into);
        block.ui = vec!["terminal".into()];
    }
    // Either the view or the pane saying it is a plugin is enough to refuse it.
    for (name, pane_is_terminal, allowed) in [
        (Some("com.superlogical.terminal"), true, true),
        (Some("com.superlogical.terminal"), false, false),
        (Some("com.superlogical.fs"), true, false),
        (Some("com.superlogical.fs"), false, false),
        (None, true, false),
    ] {
        for policy in [ClipboardReadAccess::Allow, ClipboardReadAccess::Ask] {
            let mut rig = Rig::new(policy);
            let key = rig.key("block:a");
            rig.rt.update(|s, _| {
                creator(s.hosts[0].model.views.get_mut("s1").expect("view"), name);
                s.terminals[&key]
                    .connection
                    .model
                    .lock()
                    .unwrap()
                    .terminal_creator = pane_is_terminal;
            });
            rig.emit_query("block:a", Osc52Selector::Clipboard, Osc52Terminator::St);
            let case = format!("{name:?} {pane_is_terminal} {policy:?}");
            let ask = policy == ClipboardReadAccess::Ask;
            assert_eq!(
                rig.rt.state.is_clipboard_read_open(),
                allowed && ask,
                "{case}"
            );
            assert_eq!(
                rig.take_replies().len(),
                usize::from(allowed && !ask),
                "{case}"
            );
        }
    }
}
