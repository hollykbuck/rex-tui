//! The sidebar's host filter: which saved hosts it lists, the popover that chooses them, and
//! every way it keeps the rest reachable.
use super::pane_verb_tests::framed_terminal;
use super::*;
use rex_rune::settings::HostFilter;
use std::collections::BTreeSet;

fn settle(rt: &mut Runtime<Workspace>) {
    for _ in 0..6 {
        rt.frame(1. / 60.);
    }
}

fn rect(rt: &Runtime<Workspace>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
        .rect
}

fn label(rt: &Runtime<Workspace>, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .and_then(|e| e.label)
        .unwrap_or_default()
}

/// A sidebar workspace whose hosts are all offline until a test connects them.
fn sidebar_workspace(hosts: usize) -> Workspace {
    let mut ws = workspace_hosts(hosts);
    ws.sidebar.toggle();
    ws
}

fn connect(ws: &mut Workspace, index: usize, sessions: &[&str]) {
    ws.hosts[index].model.connected = true;
    ws.hosts[index].model.sessions = sessions.iter().map(|id| session(id)).collect();
}

fn endpoint(ws: &Workspace, index: usize) -> String {
    ws.settings.hosts[index].endpoint.clone()
}

fn selected(endpoints: &[&str]) -> HostFilter {
    HostFilter::Selected(endpoints.iter().map(|e| (*e).to_owned()).collect())
}

#[test]
fn one_host_keeps_the_quiet_default_and_a_multi_host_sidebar_shows_the_filter() {
    let mut ws = workspace_hosts(1);
    ws.sidebar.toggle();
    let rt = runtime(ws);
    assert!(has(&rt, "session-search"), "the search chip stays");
    assert!(
        !has(&rt, "sidebar-host-filter"),
        "a single-host sidebar has nothing to filter"
    );

    let mut ws = workspace_hosts(2);
    ws.sidebar.toggle();
    let rt = runtime(ws);
    assert!(has(&rt, "session-search"));
    assert!(has(&rt, "sidebar-host-filter"));
    assert_eq!(
        label(&rt, "sidebar-host-filter"),
        "Filter hosts · All Hosts"
    );
}

#[test]
fn all_and_online_apply_and_close_the_list() {
    let mut ws = sidebar_workspace(3);
    connect(&mut ws, 0, &["a"]);
    connect(&mut ws, 1, &["b"]);
    let mut rt = runtime(ws);
    // Every host is listed under All.
    for index in 0..3 {
        assert!(has(&rt, &format!("group:{index}")), "group {index}");
    }

    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    assert!(matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::HostFilter)
    ));
    let [x, _, width, _] = rect(&rt, "menu-surface");
    assert_eq!([x, width], [0., 236.], "flush to the default rail");
    assert_eq!(
        rt.state
            .entries()
            .iter()
            .map(|e| e.label.as_str())
            .collect::<Vec<_>>(),
        ["All Hosts", "Online Hosts", "test-0", "test-1", "test-2"]
    );
    assert_eq!(
        rt.state.entries()[1].detail,
        "2 online",
        "Online Hosts says how many are connected"
    );
    assert!(rt.state.entries()[0].current);

    // All applies and closes.
    click(&mut rt, "entry:0");
    settle(&mut rt);
    assert!(rt.state.panel.is_none());
    assert_eq!(rt.state.settings.sidebar_host_filter, HostFilter::All);

    // Online applies and closes, and the offline host leaves the sidebar.
    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    click(&mut rt, "entry:1");
    settle(&mut rt);
    assert!(rt.state.panel.is_none());
    assert_eq!(rt.state.settings.sidebar_host_filter, HostFilter::Online);
    assert_eq!(
        label(&rt, "sidebar-host-filter"),
        "Filter hosts · Online Hosts"
    );
    assert!(has(&rt, "group:0") && has(&rt, "group:1"));
    assert!(!has(&rt, "group:2"), "the offline host is hidden");
    assert_eq!(label(&rt, "sidebar-hidden-hosts"), "1 offline host hidden");
}

#[test]
fn a_host_checkbox_narrows_the_list_and_keeps_it_open_until_the_last_check_goes() {
    let ws = sidebar_workspace(3);
    let endpoints: Vec<String> = (0..3).map(|i| endpoint(&ws, i)).collect();
    let mut rt = runtime(ws);
    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);

    // The first check starts a selection of that host alone; the list stays open.
    click(&mut rt, "host-filter-check:1");
    settle(&mut rt);
    assert!(rt.state.panel.is_some(), "toggling keeps the list open");
    assert_eq!(
        rt.state.settings.sidebar_host_filter,
        selected(&[&endpoints[1]])
    );
    assert!(has(&rt, "group:1"), "the chosen host is listed");
    assert!(!has(&rt, "group:2"), "the unchosen host is hidden");
    assert_eq!(label(&rt, "sidebar-hidden-hosts"), "1 host hidden");
    assert_eq!(
        label(&rt, "sidebar-host-filter"),
        "Filter hosts · 1 selected"
    );

    // Space on a highlighted host row toggles it without closing.
    let host2 = rt
        .state
        .entries()
        .iter()
        .position(|entry| entry.label == "test-2")
        .expect("host 2 row");
    rt.update(|s, _| {
        let panel = s.panel.as_mut().unwrap();
        panel.selected = host2;
        panel.row = None;
    });
    press(&mut rt, Key::Text(" ".into()));
    settle(&mut rt);
    assert!(rt.state.panel.is_some(), "Space keeps the list open");
    assert_eq!(
        rt.state.settings.sidebar_host_filter,
        selected(&[&endpoints[1], &endpoints[2]])
    );
    assert!(
        !has(&rt, "sidebar-hidden-hosts"),
        "no hidden note when every host is shown"
    );

    // Unchecking down to nothing falls back to All, still with the list open.
    click(&mut rt, "host-filter-check:1");
    settle(&mut rt);
    assert_eq!(
        rt.state.settings.sidebar_host_filter,
        selected(&[&endpoints[2]])
    );
    click(&mut rt, "host-filter-check:2");
    settle(&mut rt);
    assert_eq!(rt.state.settings.sidebar_host_filter, HostFilter::All);
    assert!(rt.state.panel.is_some());
}

#[test]
fn a_host_row_solos_that_host_and_closes() {
    let ws = sidebar_workspace(3);
    let endpoints: Vec<String> = (0..3).map(|i| endpoint(&ws, i)).collect();
    let mut rt = runtime(ws);
    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    let host1 = rt
        .state
        .entries()
        .iter()
        .position(|entry| entry.label == "test-1")
        .expect("host 1 row");
    click(&mut rt, &format!("entry:{host1}"));
    settle(&mut rt);
    assert!(rt.state.panel.is_none(), "choosing a host closes the list");
    assert_eq!(
        rt.state.settings.sidebar_host_filter,
        selected(&[&endpoints[1]])
    );
    assert!(has(&rt, "group:1"));
    assert!(!has(&rt, "group:2"));
}

#[test]
fn the_active_host_is_never_hidden_and_the_hidden_line_stays_quiet() {
    let mut ws = sidebar_workspace(3);
    ws.active = 1; // offline, and not in the selection
    ws.settings.sidebar_host_filter = selected(&[&endpoint(&ws, 2)]);
    let rt = runtime(ws);
    assert!(has(&rt, "group:1"), "the active host is always listed");
    assert!(has(&rt, "group:2"), "the selected host is listed");
    assert!(!has(&rt, "group:0"));
    assert_eq!(label(&rt, "sidebar-hidden-hosts"), "1 host hidden");
    assert_eq!(
        label(&rt, "sidebar-host-filter"),
        "Filter hosts · 1 selected"
    );
}

#[test]
fn a_reconnect_brings_a_hidden_host_back_and_clears_the_hidden_line() {
    let mut ws = sidebar_workspace(3);
    connect(&mut ws, 0, &["a"]);
    ws.settings.sidebar_host_filter = HostFilter::Online;
    let mut rt = runtime(ws);
    assert!(!has(&rt, "group:1") && !has(&rt, "group:2"));
    assert_eq!(label(&rt, "sidebar-hidden-hosts"), "2 offline hosts hidden");

    rt.update(|s, _| s.hosts[1].model.connected = true);
    settle(&mut rt);
    assert!(has(&rt, "group:1"), "a reconnect reappears at once");
    assert!(!has(&rt, "group:2"));
    assert_eq!(label(&rt, "sidebar-hidden-hosts"), "1 offline host hidden");

    rt.update(|s, _| s.hosts[2].model.connected = true);
    settle(&mut rt);
    assert!(has(&rt, "group:2"));
    assert!(!has(&rt, "sidebar-hidden-hosts"), "nothing hidden, no line");
}

#[test]
fn removing_a_selected_host_prunes_while_editing_its_address_follows_it() {
    let mut ws = sidebar_workspace(3);
    ws.settings.sidebar_host_filter = selected(&[&endpoint(&ws, 2)]);
    ws.remove_host(2, &mut rune::Tx::default());
    assert_eq!(ws.settings.sidebar_host_filter, HostFilter::All);
    assert!(ws.host_visible_in_sidebar(0));

    // Editing one host in a two-host selection migrates its endpoint instead of hiding it.
    let mut ws = sidebar_workspace(3);
    let ep1 = endpoint(&ws, 1);
    let ep2 = endpoint(&ws, 2);
    ws.settings.sidebar_host_filter = selected(&[&ep1, &ep2]);
    let edited = "unix:///nonexistent/rex-filter-edited.sock";
    ws.edit_host(1, "renamed".into(), edited.into(), None);
    assert_eq!(ws.settings.sidebar_host_filter, selected(&[edited, &ep2]));
    assert!(ws.host_visible_in_sidebar(1));
    assert!(ws.host_visible_in_sidebar(2));
}

#[test]
fn shared_host_endpoint_edits_migrate_the_filter_through_both_write_and_sync_paths() {
    use crate::app::shared_hosts::PendingSharedWrite;
    use rex_rune::connection::hosts::{SharedHostState, WriteKind, WriteOutcome, WriteResult};
    use rex_rune::hosts::{SharedHost, SharedHostList};
    use rex_rune::settings::SharedLink;

    // 1. Confirmed local shared-host edit (PendingSharedWrite::Edit -> WriteOutcome::Put).
    let mut ws = sidebar_workspace(3);
    let source_ep = endpoint(&ws, 0);
    let old_ep = endpoint(&ws, 1);
    let ep2 = endpoint(&ws, 2);
    ws.settings.hosts[1].shared = Some(SharedLink {
        id: "host:one".into(),
        from: source_ep.clone(),
    });
    ws.settings.sidebar_host_filter = selected(&[&old_ep, &ep2]);
    let new_ep = "ssh://moved-host";
    ws.shared_hosts.pending_writes.insert(
        42,
        PendingSharedWrite::Edit {
            shared_id: "host:one".into(),
            source_endpoint: source_ep.clone(),
            local: None,
            shell_changed: false,
            previous_endpoint: old_ep.clone(),
            next_endpoint: new_ep.into(),
            ssh_review_endpoint: None,
        },
    );
    let put_host = SharedHost::from_value(&serde_json::json!({
        "id": "host:one",
        "label": "one-moved",
        "endpoints": [new_ep],
    }))
    .unwrap();
    ws.apply_shared_writes(
        vec![WriteResult {
            id: 42,
            epoch: 0,
            kind: WriteKind::Put,
            outcome: WriteOutcome::Put {
                host: put_host,
                hash: "h1".into(),
            },
        }],
        &mut rune::Tx::default(),
    );
    assert_eq!(ws.settings.sidebar_host_filter, selected(&[new_ep, &ep2]));
    assert!(ws.host_visible_in_sidebar(1));

    // 2. Remote shared-host address change arriving via sync_shared_hosts.
    let mut ws = sidebar_workspace(3);
    let source_ep = rex_rune::platform::local::default_endpoint();
    ws.settings.hosts[0].endpoint = source_ep.clone();
    let old_ep = endpoint(&ws, 1);
    let ep2 = endpoint(&ws, 2);
    ws.settings.hosts[1].shared = Some(SharedLink {
        id: "host:remote".into(),
        from: source_ep.clone(),
    });
    ws.settings.sync_shared_hosts = true;
    ws.settings.sidebar_host_filter = selected(&[&old_ep, &ep2]);
    let remote_new = "ssh://readdressed-by-peer";
    let synced_host = SharedHost::from_value(&serde_json::json!({
        "id": "host:remote",
        "label": "peer-edited",
        "endpoints": [remote_new],
    }))
    .unwrap();
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.shared_revision = 1;
    ws.hosts[0].model.shared = SharedHostState::Loaded(SharedHostList {
        hosts: vec![synced_host],
        hash: "h2".into(),
        diagnostics: Vec::new(),
    });
    ws.sync_shared_hosts(0, &mut rune::Tx::default());
    assert_eq!(
        ws.settings.sidebar_host_filter,
        selected(&[remote_new, &ep2])
    );
    assert!(ws.host_visible_in_sidebar(1));
}

#[test]
fn the_switcher_stays_unfiltered_and_a_hidden_host_comes_back_when_chosen() {
    let mut ws = sidebar_workspace(2);
    connect(&mut ws, 0, &["a"]);
    connect(&mut ws, 1, &["b"]);
    ws.settings.sidebar_host_filter = selected(&[&endpoint(&ws, 0)]);
    assert!(!ws.host_visible_in_sidebar(1));

    // Ctrl K lists the hidden host's sessions anyway, so the keyboard can reach them.
    ws.picker(true);
    let labels: Vec<String> = ws.entries().into_iter().map(|e| e.label).collect();
    assert!(
        labels.iter().any(|label| label == "b-label"),
        "the switcher is not filtered: {labels:?}"
    );

    ws.perform(Intent::Select(1, "b".into()), &mut rune::Tx::default());
    assert_eq!(ws.active, 1);
    assert!(
        ws.host_visible_in_sidebar(1),
        "the active host is always shown"
    );
    let rt = runtime(ws);
    assert!(has(&rt, "group:1"));
}

#[test]
fn escape_and_an_outside_press_dismiss_the_filter_without_leaking_escape() {
    let mut ws = sidebar_workspace(2);
    connect(&mut ws, 0, &["a"]);
    ws.hosts[0].model.selected = Some("a".into());
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, b"ready");
    let mut rt = runtime(ws);

    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    assert!(rt.state.panel.is_some());
    let _ = sent.try_iter();
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.panel.is_none(), "Escape closes the list");
    assert!(
        sent_keys(&sent).is_empty(),
        "Escape never reaches the program"
    );
    assert_eq!(focused(&rt), None, "the keyboard is back on the terminal");
    assert_eq!(rt.state.settings.sidebar_host_filter, HostFilter::All);

    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    assert!(rt.state.panel.is_some());
    let _ = sent.try_iter();
    rt.pointer_down(600., 400.);
    rt.pointer_up(600., 400.);
    settle(&mut rt);
    assert!(rt.state.panel.is_none(), "an outside press closes the list");
    assert!(sent_keys(&sent).is_empty());
    assert_eq!(focused(&rt), None);
}

#[test]
fn a_200_pt_sidebar_and_a_640_by_480_window_keep_the_filter_legible_and_inside() {
    let mut ws = sidebar_workspace(3);
    ws.sidebar.drag_to(200.);
    let rt_size = (640., 480.);
    let mut rt = runtime_at(ws, rt_size);
    settle(&mut rt);

    let sidebar = rect(&rt, "sidebar");
    assert!((sidebar[2] - 200.).abs() < 1., "the sidebar is 200 pt wide");
    let button = rect(&rt, "sidebar-host-filter");
    assert!(button[0] >= 0. && button[0] + button[2] <= rt_size.0);
    assert!((button[2] - 32.).abs() < 1. && (button[3] - 32.).abs() < 1.);

    // The shortcut goes first so the words stay whole.
    assert!(!has(&rt, "session-search-keys"));
    let words = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some("Find a session"))
        .expect("the search chip's words")
        .rect;
    assert!(words[2] > 60., "the words keep room: {words:?}");
    assert!(words[2] <= button[0] - words[0]);

    click(&mut rt, "sidebar-host-filter");
    settle(&mut rt);
    let popover = rect(&rt, "menu-surface");
    assert_eq!([popover[0], popover[2]], [sidebar[0], 236.]);
    let hit = rect(&rt, "host-filter-check:0");
    let visual = rect(&rt, "host-filter-box:0");
    assert_eq!(hit[2..], [28., 28.]);
    assert_eq!(visual, [hit[0] + 5., hit[1] + 5., 18., 18.]);
    assert!(
        popover[0] >= 0.
            && popover[1] >= 0.
            && popover[0] + popover[2] <= rt_size.0
            && popover[1] + popover[3] <= rt_size.1,
        "the popover stays inside a 640x480 window: {popover:?}"
    );
}

#[test]
fn the_filter_is_a_saved_setting_and_an_empty_selection_reads_as_all() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let mut settings = Settings {
        hosts: vec![
            Host {
                label: "one".into(),
                endpoint: "unix:///run/rex-filter-one.sock".into(),
                remote_control: false,
                prompts: true,
                pause_retries: false,
                collapsed: false,
                shell: None,
                shared: None,
            },
            Host {
                label: "two".into(),
                endpoint: "unix:///run/rex-filter-two.sock".into(),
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
    settings.sidebar_host_filter = selected(&["unix:///run/rex-filter-two.sock"]);
    settings.save(&path).unwrap();
    assert_eq!(
        Settings::load(&path).unwrap().sidebar_host_filter,
        selected(&["unix:///run/rex-filter-two.sock"])
    );

    let mut raw =
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap();
    raw["sidebar_host_filter"] = serde_json::json!(["", "  "]);
    std::fs::write(&path, serde_json::to_vec_pretty(&raw).unwrap()).unwrap();
    assert_eq!(
        Settings::load(&path).unwrap().sidebar_host_filter,
        HostFilter::All
    );
}

#[test]
fn a_selection_is_a_stable_sorted_array() {
    let set = |values: &[&str]| {
        HostFilter::Selected(
            values
                .iter()
                .map(|v| (*v).to_owned())
                .collect::<BTreeSet<_>>(),
        )
    };
    let one = set(&["unix:///run/b.sock", "unix:///run/a.sock"]);
    let other = set(&["unix:///run/a.sock", "unix:///run/b.sock"]);
    assert_eq!(one, other);
    assert_eq!(
        serde_json::to_value(&one).unwrap(),
        serde_json::json!(["unix:///run/a.sock", "unix:///run/b.sock"])
    );
}

#[test]
fn keyboard_enter_solos_a_host_and_space_ignores_modifiers_and_repeats() {
    let ws = sidebar_workspace(3);
    let ep0 = endpoint(&ws, 0);
    let ep1 = endpoint(&ws, 1);
    let mut rt = runtime(ws);

    // Open via Commands ("Filter sidebar hosts…") for keyboard-only users.
    rt.update(|s, tx| s.perform(Intent::OpenHostFilter, tx));
    settle(&mut rt);
    assert!(matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::HostFilter)
    ));
    // Under All, checkboxes describe filtering rather than claiming an already-visible host is hidden.
    assert_eq!(
        label(&rt, "host-filter-check:0"),
        format!("Filter sidebar to {}", rt.state.settings.hosts[0].label)
    );

    // Move down past Online Hosts onto host 0.
    press(&mut rt, Key::Down);
    press(&mut rt, Key::Down);
    settle(&mut rt);

    // Ctrl+Space must not toggle the checkbox.
    rt.key(KeyEvent {
        key: Key::Text(" ".into()),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    });
    settle(&mut rt);
    assert_eq!(rt.state.settings.sidebar_host_filter, HostFilter::All);

    // Plain Space toggles host 0 and stays open; Enter on host 1 solos host 1 and closes.
    press(&mut rt, Key::Text(" ".into()));
    settle(&mut rt);
    assert_eq!(rt.state.settings.sidebar_host_filter, selected(&[&ep0]));
    assert!(rt.state.panel.is_some());
    assert_eq!(
        label(&rt, "host-filter-check:0"),
        format!(
            "Clear {} filter to show all hosts",
            rt.state.settings.hosts[0].label
        )
    );
    assert_eq!(
        label(&rt, "host-filter-check:1"),
        format!("Add {} to host filter", rt.state.settings.hosts[1].label)
    );

    press(&mut rt, Key::Down);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(rt.state.panel.is_none());
    assert_eq!(rt.state.settings.sidebar_host_filter, selected(&[&ep1]));
}

#[test]
fn prefetch_navigation_drag_collapse_and_unfiltered_popups_follow_the_filter() {
    let mut ws = sidebar_workspace(3);
    connect(&mut ws, 0, &["s0"]);
    connect(&mut ws, 1, &["s1"]);
    connect(&mut ws, 2, &["s2"]);
    ws.hosts[0].model.selected = Some("s0".into());
    ws.settings.vertical_tabs = true;

    // Filter to host 0 alone: hosts 1 and 2 are hidden.
    ws.set_host_filter(selected(&[&endpoint(&ws, 0)]), &mut rune::Tx::default());
    assert_eq!(ws.hosts[0].prefetch.len(), 1);
    assert!(
        ws.hosts[1].prefetch.is_empty() && ws.hosts[2].prefetch.is_empty(),
        "hidden hosts do not prefetch sidebar tabs"
    );

    // Both session cycling and tab cycling stay within visible hosts.
    assert_eq!(ws.session_stop_count(), 1);
    ws.cycle_session(1, &mut rune::Tx::default());
    assert_eq!(ws.active, 0);
    ws.cycle_tab(1, &mut rune::Tx::default());
    assert_eq!(ws.active, 0);

    // Collapse other hosts is unavailable while no other visible host is expanded,
    // and once another host is visible, collapsing folds every non-active host.
    assert!(
        !ws.commands()
            .into_iter()
            .find(|c| c.id == "host.collapse_others")
            .unwrap()
            .entry
            .enabled
    );
    assert!(
        ws.commands()
            .into_iter()
            .find(|c| c.id == "host.filter")
            .unwrap()
            .entry
            .enabled
    );
    ws.set_host_filter(
        selected(&[&endpoint(&ws, 0), &endpoint(&ws, 1)]),
        &mut rune::Tx::default(),
    );
    assert_eq!(ws.hosts[1].prefetch.len(), 1);
    assert!(ws.hosts[2].prefetch.is_empty());
    assert_eq!(ws.session_stop_count(), 2);
    ws.collapse_other_hosts();
    assert!(!ws.settings.hosts[0].collapsed);
    assert!(ws.settings.hosts[1].collapsed);
    assert!(
        ws.settings.hosts[2].collapsed,
        "hidden hosts fold too so unhiding them does not surprise"
    );

    // Switch host and Choose host remain unfiltered so any saved host is reachable.
    ws.open_panel(PanelKind::Hosts(String::new()), "Switch host", &[]);
    assert_eq!(ws.entries().len(), 3);
    ws.open_panel(PanelKind::Hosts("new".into()), "Create on", &[]);
    assert_eq!(ws.entries().len(), 3);
}
