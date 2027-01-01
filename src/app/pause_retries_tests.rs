//! Pausing automatic retries for an `ssh://` host (#506): the host menu, the host forms, and
//! what a paused host says and offers.
use super::*;
use rex_rune::connection::Command;
use rex_rune::hosts::SharedHost;
use rex_rune::settings::SharedLink;

const SSH: &str = "ssh://me@touch.example";
const HINT: &str = "Automatic retries paused. Press Retry to connect.";

fn settle(rt: &mut Runtime<Workspace>) {
    for _ in 0..60 {
        rt.frame(1. / 60.);
    }
}

/// Two hosts with the second reached over SSH, its worker's commands, and an open sidebar.
fn fixture() -> (Workspace, flume::Receiver<HostCommand>) {
    let mut ws = workspace_hosts(2);
    ws.settings.hosts[1].endpoint = SSH.into();
    ws.sidebar.toggle();
    capture_host(&mut ws, 0);
    let rx = capture_host(&mut ws, 1);
    (ws, rx)
}

/// What the worker reports once a paused host is waiting.
fn wait_for_retry(ws: &mut Workspace, host: usize, status: &str) {
    ws.hosts[host].model.connected = false;
    ws.hosts[host].model.retries_paused = true;
    ws.hosts[host].model.status = status.into();
}

fn pauses(rx: &flume::Receiver<HostCommand>) -> Vec<bool> {
    rx.try_iter()
        .filter_map(|command| match command {
            HostCommand::PauseRetries(pause) => Some(pause),
            _ => None,
        })
        .collect()
}

fn reconnects(rx: &flume::Receiver<HostCommand>) -> usize {
    rx.try_iter()
        .filter(|command| matches!(command, HostCommand::Reconnect))
        .count()
}

fn on_disk(ws: &Workspace) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(&ws.settings_path).unwrap()).unwrap()
}

/// Types over one of the open form's fields.
fn fill(rt: &mut Runtime<Workspace>, field: usize, text: &str) {
    rt.update(|s, _| s.panel.as_mut().unwrap().inputs[field] = rune::TextEdit::new(text));
}

fn choose(rt: &mut Runtime<Workspace>, label: &str) {
    secondary_click(rt, "host:1");
    settle(rt);
    let index = rt
        .state
        .entries()
        .iter()
        .position(|entry| entry.label == label)
        .unwrap_or_else(|| panic!("no {label}"));
    click(rt, &format!("entry:{index}"));
    settle(rt);
}

#[test]
fn the_host_menu_pauses_and_resumes_an_ssh_host_in_one_click() {
    let (ws, rx) = fixture();
    let mut rt = runtime(ws);
    choose(&mut rt, "Pause automatic retries");
    assert!(rt.state.panel.is_none());
    assert_eq!(pauses(&rx), [true]);
    assert!(rt.state.settings.hosts[1].pause_retries);
    assert_eq!(on_disk(&rt.state)["hosts"][1]["pause_retries"], true);
    let loaded = Settings::load(&rt.state.settings_path).unwrap();
    assert!(loaded.hosts[1].pauses_retries());

    // A live connection keeps the row too: pausing is about what happens after it drops.
    rt.state.hosts[1].model.connected = true;
    choose(&mut rt, "Resume automatic retries");
    assert_eq!(pauses(&rx), [false]);
    assert!(
        on_disk(&rt.state)["hosts"][1]
            .get("pause_retries")
            .is_none()
    );

    // Only SSH hosts have it.
    for endpoint in ["https://touch.example", "unix:///run/rex.sock"] {
        rt.state.settings.hosts[1].endpoint = endpoint.into();
        secondary_click(&mut rt, "host:1");
        assert!(
            rt.state
                .entries()
                .iter()
                .all(|entry| !entry.label.contains("automatic retries")),
            "{endpoint}"
        );
        press(&mut rt, Key::Escape);
    }
}

#[test]
fn a_menu_row_acts_on_the_host_it_was_opened_for() {
    let (mut ws, rx) = fixture();
    let id = ws.hosts[1].id;
    let mut tx = rune::Tx::default();
    ws.perform(Intent::PauseRetries(id, true), &mut tx);
    ws.perform(Intent::PauseRetries(id, true), &mut tx);
    assert_eq!(pauses(&rx), [true]);
    assert!(ws.settings.hosts[1].pauses_retries());
    assert!(!ws.settings.hosts[0].pause_retries);
}

#[test]
fn a_paused_host_says_so_and_offers_one_retry() {
    let (mut ws, rx) = fixture();
    ws.active = 1;
    wait_for_retry(
        &mut ws,
        1,
        "Disconnected · ssh touch.example: Permission denied (publickey).",
    );
    let mut rt = runtime(ws);
    settle(&mut rt);
    assert_eq!(element_text(&rt, "host-offline:1"), ["Paused"]);
    assert_eq!(element_text(&rt, "host-offline:0"), ["Offline"]);
    assert_eq!(element_text(&rt, "identity-host"), ["· Paused"]);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    let line = format!("{HINT} Last error: ssh touch.example: Permission denied (publickey).");
    assert!(texts.contains(&line), "{texts:?}");
    assert!(texts.iter().any(|text| text == "Automatic retries paused"));
    assert!(texts.iter().all(|text| !text.contains("Reconnecting")));
    let retry = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("retry-host:1"))
        .unwrap();
    assert_eq!(retry.label.as_deref(), Some("Retry connection to test-1"));

    click(&mut rt, "retry-host:1");
    assert_eq!(reconnects(&rx), 1);
    click(&mut rt, "empty-action");
    assert_eq!(reconnects(&rx), 1);
    // Choosing the host is not a request to connect: only Retry can prompt the key.
    click(&mut rt, "host-label:1");
    assert_eq!(reconnects(&rx), 0);

    // Nothing was tried yet, as after a launch with another host in front.
    rt.update(|s, _| wait_for_retry(s, 1, ""));
    settle(&mut rt);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|text| text == HINT), "{texts:?}");
}

#[test]
fn a_panes_retry_reaches_a_host_that_waits_for_it() {
    let (mut ws, rx) = tabbed_workspace("split");
    ws.settings.hosts[0].endpoint = SSH.into();
    wait_for_retry(&mut ws, 0, "Disconnected · ssh touch.example: closed");
    let key = ws
        .terminals
        .keys()
        .next()
        .cloned()
        .unwrap_or_else(|| ws.term_key("block:a"));
    ws.terminal_command(&key, Command::Reconnect);
    assert_eq!(reconnects(&rx), 1);
    crate::app::actions::run(
        &mut ws,
        "pane.reconnect",
        &serde_json::Value::Null,
        &mut rune::Tx::default(),
    );
    assert_eq!(reconnects(&rx), 1);
    // A host that reconnects by itself keeps the pane's own request.
    ws.hosts[0].model.retries_paused = false;
    ws.terminal_command(&key, Command::Reconnect);
    assert_eq!(reconnects(&rx), 0);
}

#[test]
fn edit_host_offers_the_switch_only_while_the_endpoint_is_ssh() {
    let (ws, rx) = fixture();
    let mut rt = runtime(ws);
    rt.update(|s, tx| s.perform(Intent::EditHost(1), tx));
    settle(&mut rt);
    click(&mut rt, "pause-retries");
    settle(&mut rt);
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(texts.iter().any(|t| t.contains("hardware security keys")));

    // The switch follows the endpoint as it is typed, and a hidden choice is not saved.
    fill(&mut rt, 1, "https://touch.example");
    settle(&mut rt);
    assert!(!has(&rt, "pause-retries"));
    fill(&mut rt, 1, SSH);
    settle(&mut rt);
    assert!(has(&rt, "pause-retries"));
    click(&mut rt, "save-form");
    assert_eq!(pauses(&rx), [true]);
    assert_eq!(on_disk(&rt.state)["hosts"][1]["pause_retries"], true);

    // It opens on what is saved, and saving something else leaves it alone.
    rt.update(|s, tx| s.perform(Intent::EditHost(1), tx));
    assert!(rt.state.panel.as_ref().unwrap().pause_retries);
    fill(&mut rt, 0, "renamed");
    settle(&mut rt);
    click(&mut rt, "save-form");
    assert_eq!(rt.state.settings.hosts[1].label, "renamed");
    assert!(rt.state.settings.hosts[1].pause_retries);
    assert!(pauses(&rx).is_empty());

    // The other host's form has no switch, and moving a host off SSH drops the choice.
    rt.update(|s, tx| s.perform(Intent::EditHost(0), tx));
    settle(&mut rt);
    assert!(!has(&rt, "pause-retries"));
    press(&mut rt, Key::Escape);
    rt.update(|s, tx| s.perform(Intent::EditHost(1), tx));
    fill(&mut rt, 1, "https://touch.example.invalid");
    settle(&mut rt);
    click(&mut rt, "save-form");
    assert!(!rt.state.settings.hosts[1].pause_retries);
}

#[test]
fn add_host_saves_the_choice_with_a_new_ssh_host() {
    let mut rt = runtime(workspace());
    rt.update(|s, tx| s.perform(Intent::AddHostManually, tx));
    settle(&mut rt);
    assert!(!has(&rt, "pause-retries"), "no endpoint yet");
    fill(&mut rt, 0, "touch");
    fill(&mut rt, 1, "ssh://touch-key.invalid");
    rt.update(|s, _| s.panel.as_mut().unwrap().save_shared = false);
    settle(&mut rt);
    click(&mut rt, "pause-retries");
    click(&mut rt, "save-form");
    let host = rt.state.settings.hosts.last().unwrap();
    assert_eq!(host.endpoint, "ssh://touch-key.invalid");
    assert!(host.pauses_retries());
    let saved = on_disk(&rt.state);
    let saved = saved["hosts"].as_array().unwrap().last().unwrap();
    assert_eq!(saved["pause_retries"], true);
}

#[test]
fn a_launch_leaves_a_paused_host_behind_the_active_one_alone() {
    if rex_rune::platform::local::require_ssh().is_err() {
        return;
    }
    let mut ws = workspace_hosts(2);
    ws.settings.hosts[1].endpoint = "ssh://touch-key.invalid".into();
    ws.settings.hosts[1].pause_retries = true;
    ws.hosts.truncate(1);
    ws.launch_host(1, false);
    let model = ws.hosts[1].connection.model.clone();
    let started = std::time::Instant::now();
    while !model.lock().unwrap().awaits_retry() {
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // An empty reason: nothing was tried.
    assert_eq!(model.lock().unwrap().status_line(), HINT);
}

#[test]
fn a_shared_host_keeps_the_choice_on_this_client() {
    let (mut ws, _rx) = fixture();
    let source = ws.settings.hosts[0].endpoint.clone();
    let shared = capture_host(&mut ws, 0);
    ws.shared_hosts.source_override = Some(source.clone());
    ws.hosts[0].model.connected = true;
    let record = serde_json::json!({"id": "host:touch", "label": "test-1", "endpoints": [SSH]});
    ws.hosts[0].model.shared =
        rex_rune::connection::hosts::SharedHostState::Loaded(rex_rune::hosts::SharedHostList {
            hash: "h".into(),
            hosts: vec![SharedHost::from_value(&record).unwrap()],
            ..Default::default()
        });
    ws.settings.hosts[1].shared = Some(SharedLink {
        id: "host:touch".into(),
        from: source,
    });
    assert!(ws.is_shared_managed(1));

    // On its own it is this client's: the shared list hears nothing.
    let mut tx = rune::Tx::default();
    ws.perform(Intent::PauseRetries(ws.hosts[1].id, true), &mut tx);
    assert!(shared.is_empty());
    assert!(ws.settings.hosts[1].pause_retries);

    // With a rename, the write carries the record's own fields only.
    ws.perform(Intent::EditHost(1), &mut tx);
    ws.panel.as_mut().unwrap().inputs[0] = rune::TextEdit::new("Renamed");
    ws.submit(&mut tx);
    let Ok(HostCommand::PutSharedHost { host, .. }) = shared.try_recv() else {
        panic!("the rename goes to the shared list");
    };
    assert_eq!(
        host,
        serde_json::json!({"id": "host:touch", "label": "Renamed", "endpoints": [SSH]})
    );
}

#[test]
fn a_shared_add_pauses_the_unlinked_host_it_joins() {
    let (mut ws, rx) = fixture();
    let source = ws.settings.hosts[0].endpoint.clone();
    ws.settings.hosts[1].endpoint = "https://other.example".into();
    let shared = capture_host(&mut ws, 0);
    ws.shared_hosts.source_override = Some(source);
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.shared =
        rex_rune::connection::hosts::SharedHostState::Loaded(Default::default());
    let mut tx = rune::Tx::default();
    ws.perform(Intent::AddHostManually, &mut tx);
    {
        let panel = ws.panel.as_mut().unwrap();
        panel.inputs[0] = rune::TextEdit::new("touch");
        panel.inputs[1] = rune::TextEdit::new(SSH);
        panel.save_shared = true;
        panel.pause_retries = true;
    }
    ws.submit(&mut tx);
    let Ok(HostCommand::PutSharedHost { id, epoch, .. }) = shared.try_recv() else {
        panic!("the host goes to the shared list");
    };

    // A host with that endpoint was saved here before the server answered.
    ws.settings.hosts[1].endpoint = SSH.into();
    let record = serde_json::json!({"id": "host:touch", "label": "touch", "endpoints": [SSH]});
    let result = rex_rune::connection::hosts::WriteResult {
        id,
        epoch,
        kind: rex_rune::connection::hosts::WriteKind::Put,
        outcome: rex_rune::connection::hosts::WriteOutcome::Put {
            host: SharedHost::from_value(&record).unwrap(),
            hash: "h".into(),
        },
    };
    ws.apply_shared_writes(vec![result], &mut tx);
    assert_eq!(ws.settings.hosts.len(), 2);
    assert!(ws.is_shared_managed(1));
    assert!(ws.settings.hosts[1].pauses_retries());
    assert_eq!(pauses(&rx), [true]);
}

/// `REX_TEST_SNAP_DIR=… cargo test pause_retries_draw`, by itself.
#[test]
fn pause_retries_draw() {
    let Some(mut camera) = super::pane_verb_tests::Camera::new() else {
        return;
    };
    let _families = rune::text::with_families("Inter", "IBM Plex Mono");
    let (mut ws, _rx) = fixture();
    ws.active = 1;
    ws.settings.hosts[1].label = "touch".into();
    ws.settings.hosts[1].pause_retries = true;
    wait_for_retry(
        &mut ws,
        1,
        "Disconnected · ssh me@touch.example: Permission denied (publickey).",
    );
    let mut rt = super::pane_verb_tests::studio(ws, (900., 620.), Env::new(true, 1.), true);
    settle(&mut rt);
    camera.snap(&mut rt, "pause-retries-waiting");
    secondary_click(&mut rt, "host:1");
    settle(&mut rt);
    camera.snap(&mut rt, "pause-retries-menu");
    press(&mut rt, Key::Escape);
    rt.update(|s, tx| s.perform(Intent::EditHost(1), tx));
    settle(&mut rt);
    camera.snap(&mut rt, "pause-retries-edit");
}
