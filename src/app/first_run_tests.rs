//! The first launch's setup view (`first_run.rs`): no failure words on screen until the
//! person asks to connect, a host connects or the host list changes.
use super::*;
use crate::app::first_run;
use rex_rune::{platform::local::default_socket_endpoint, settings::TabPosition};

/// Words that say something went wrong, in any element's text, name or tooltip.
const FAILURE_WORDS: &[&str] = &[
    "unavailable",
    "disconnected",
    "error",
    "fail",
    "os error",
    "offline",
    "reconnecting",
    "retry",
    "no such",
    "not found",
    "unable",
    "cannot",
    "can't",
    "could not",
    "missing",
    "refused",
    "denied",
    "problem",
    "warning",
    "\u{2014}",
];

/// A status like the worker's when no server listens on the socket.
const REFUSED: &str = "Disconnected · No such file or directory (os error 2)";

/// A launch with no settings file and no endpoint, as a new install's first start is. The
/// host never connects: the connector records nothing and starts no worker.
fn first_launch(args: &[&str], env_endpoint: Option<&str>) -> Workspace {
    let scratch = crate::app::scratch::Folder::new("first-run");
    let path = scratch.join("workspace.json");
    let mut settings = Settings::load(&path).unwrap();
    assert!(settings.fresh_install);
    // The built-in host, whatever REX_SERVER says where the tests run.
    settings.hosts[0].endpoint = default_socket_endpoint();
    let (mut ws, _) = offline_launch(args, settings, path, env_endpoint);
    ws.test_folder = Some(scratch);
    ws.hosts[0].model.status = REFUSED.into();
    ws
}

fn words(rt: &Runtime<Workspace>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .flat_map(|e| [e.text, e.label, e.help, e.accessible_name])
        .flatten()
        .collect()
}

fn failure_words(rt: &Runtime<Workspace>) -> Vec<String> {
    words(rt)
        .into_iter()
        .filter(|w| {
            let lower = w.to_lowercase();
            FAILURE_WORDS.iter().any(|bad| lower.contains(bad))
        })
        .collect()
}

fn texts(rt: &Runtime<Workspace>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

#[test]
fn a_first_launch_shows_the_setup_view_with_no_failure_words() {
    // At 1440 pt the toolbar has room for the identity chip's connection word.
    for (position, size) in [
        (TabPosition::Top, (1440., 900.)),
        (TabPosition::Top, (1024., 700.)),
        (TabPosition::Sidebar, (1440., 900.)),
        (TabPosition::ByState, (1440., 900.)),
    ] {
        let mut ws = first_launch(&["rex-rune"], None);
        ws.settings.set_tab_position(position);
        if !ws.sidebar.is_open() {
            ws.sidebar.toggle();
        }
        assert!(ws.first_run());
        let rt = runtime_at(ws, size);
        for key in [
            "first-run",
            "first-run-add-host",
            "first-run-use-this-computer",
            "first-run-footer",
        ] {
            assert!(has(&rt, key), "{key} under {position:?}");
        }
        let texts = texts(&rt);
        for line in [
            first_run::TITLE,
            first_run::BODY,
            first_run::ADD_HOST,
            first_run::USE_THIS_COMPUTER,
            first_run::FOOTER,
        ] {
            assert!(texts.iter().any(|t| t == line), "{line:?} is drawn");
        }
        assert_eq!(
            failure_words(&rt),
            Vec::<String>::new(),
            "no failure words in the pane, toolbar or sidebar under {position:?}"
        );
        assert!(
            !has(&rt, "retry-host:0") && !has(&rt, "host-offline:0"),
            "{position:?}"
        );
    }
}

#[test]
fn the_setup_view_fits_the_smallest_window() {
    for sidebar in [false, true] {
        let mut ws = first_launch(&["rex-rune"], None);
        if sidebar {
            ws.sidebar.toggle();
        }
        let rt = runtime_at(ws, (640., 480.));
        let elements = rt.elements();
        let area = elements
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some("empty"))
            .unwrap()
            .rect;
        for key in [
            "first-run",
            "empty-title",
            "first-run-body",
            "first-run-add-host",
            "first-run-use-this-computer",
            "first-run-footer",
        ] {
            let e = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("{key}"));
            let [x, y, w, h] = e.rect;
            assert!(
                x >= area[0] - 0.5
                    && y >= area[1] - 0.5
                    && x + w <= area[0] + area[2] + 0.5
                    && y + h <= area[1] + area[3] + 0.5,
                "{key} {:?} inside {area:?} (sidebar {sidebar})",
                e.rect
            );
            assert!(!e.text_cut, "{key} is not cut (sidebar {sidebar})");
        }
        assert_eq!(failure_words(&rt), Vec::<String>::new());
    }
}

#[test]
fn use_this_computer_asks_to_connect_and_a_failure_shows_after() {
    let mut ws = first_launch(&["rex-rune"], None);
    let rx = capture_host(&mut ws, 0);
    ws.hosts[0].model.status = REFUSED.into();
    let mut rt = runtime_at(ws, (1440., 900.));
    click(&mut rt, "first-run-use-this-computer");
    assert!(
        rx.try_iter().any(|c| matches!(c, HostCommand::Reconnect)),
        "Use this computer reconnects the built-in host"
    );
    rt.frame(1. / 60.);
    assert!(!rt.state.first_run());
    assert!(!has(&rt, "first-run"));
    let texts = texts(&rt);
    assert!(
        texts.iter().any(|t| t.ends_with(" unavailable")),
        "the failure shows as it always did: {texts:?}"
    );
    assert!(texts.iter().any(|t| t == "· Reconnecting"), "{texts:?}");
}

#[test]
fn a_host_that_connected_once_shows_its_failure_when_it_drops() {
    let mut ws = first_launch(&["rex-rune"], None);
    ws.hosts[0].connection.model.lock().unwrap().connected = true;
    ws.sync(0, &mut rune::Tx::default());
    assert!(!ws.first_run(), "connected");
    {
        let mut shared = ws.hosts[0].connection.model.lock().unwrap();
        shared.connected = false;
        shared.status = REFUSED.into();
    }
    ws.sync(0, &mut rune::Tx::default());
    assert!(
        !ws.first_run(),
        "a drop after connecting is a failure to show"
    );
    let rt = runtime(ws);
    assert!(!has(&rt, "first-run"));
    assert!(texts(&rt).iter().any(|t| t.ends_with(" unavailable")));
}

#[test]
fn add_host_opens_the_list_and_a_changed_host_list_ends_the_setup_view() {
    let ws = first_launch(&["rex-rune"], None);
    let mut rt = runtime(ws);
    click(&mut rt, "first-run-add-host");
    assert!(matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Discover)
    ));
    assert!(rt.state.first_run(), "the list alone changes nothing");
    rt.update(|s, tx| s.close_panel(tx));

    let mut added = rt.state.settings.hosts[0].clone();
    added.label = "box".into();
    added.endpoint = "unix:///nonexistent/rex-first-run-box.sock".into();
    rt.update(|s, _| {
        s.settings.hosts.push(added);
        s.save();
    });
    assert!(!rt.state.first_run());
    rt.update(|s, _| {
        s.settings.hosts.truncate(1);
        s.save();
    });
    assert!(
        !rt.state.first_run(),
        "it ends for good, even with the host list back as it was"
    );

    // A host form over the view leaves it calm; only the saved change ends it.
    let mut ws = first_launch(&["rex-rune"], None);
    ws.perform(Intent::EditHost(0), &mut rune::Tx::default());
    assert!(matches!(
        ws.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Form(Form::EditHost(0)))
    ));
    assert!(ws.first_run(), "an open form ends nothing");
    let mut rt = runtime_at(ws, (1440., 900.));
    assert!(has(&rt, "first-run"), "the view stays behind the form");
    assert_eq!(failure_words(&rt), Vec::<String>::new());
    rt.update(|s, tx| {
        s.close_panel(tx);
        s.settings.hosts[0].label = "Desk".into();
        s.save();
    });
    assert!(!rt.state.first_run(), "a saved edit ends it");
}

#[test]
fn a_launch_that_names_a_server_shows_the_failure() {
    let local = default_socket_endpoint();
    let named = first_launch(&["rex-rune", "--endpoint", &local], None);
    assert!(!named.first_run(), "--endpoint");
    let env = first_launch(&["rex-rune"], Some(&local));
    assert!(!env.first_run(), "REX_SERVER");
    let session = first_launch(&["rex-rune", "--session", "work"], None);
    assert!(!session.first_run(), "--session");
    let block = first_launch(&["rex-rune", "--block", "b1"], None);
    assert!(!block.first_run(), "--block");

    // A file with something chosen in it is no first launch.
    let scratch = crate::app::scratch::Folder::new("first-run-saved");
    let path = scratch.join("workspace.json");
    let mut settings = Settings::default();
    settings.hosts[0].endpoint = local.clone();
    settings.hosts.push(Host {
        label: "box".into(),
        endpoint: "unix:///nonexistent/rex-first-run-saved.sock".into(),
        remote_control: false,
        prompts: true,
        pause_retries: false,
        collapsed: false,
        shell: None,
        shared: None,
    });
    settings.save(&path).unwrap();
    let settings = Settings::load(&path).unwrap();
    assert!(!settings.fresh_install);
    let (mut saved, _) = offline_launch(&["rex-rune"], settings, path, None);
    saved.test_folder = Some(scratch);
    saved.hosts[0].model.status = REFUSED.into();
    assert!(!saved.first_run());
    let rt = runtime(saved);
    assert!(!has(&rt, "first-run"));
}

#[test]
fn an_unchanged_file_from_an_earlier_launch_still_shows_the_setup_view() {
    let scratch = crate::app::scratch::Folder::new("first-run-again");
    let path = scratch.join("workspace.json");
    let mut settings = Settings::load(&path).unwrap();
    settings.hosts[0].endpoint = default_socket_endpoint();
    settings.save(&path).unwrap();
    let settings = Settings::load(&path).unwrap();
    assert!(!settings.fresh_install);
    let (mut ws, _) = offline_launch(&["rex-rune"], settings, path, None);
    ws.test_folder = Some(scratch);
    assert!(
        ws.first_run(),
        "a second launch before any server or host still has nothing to show"
    );
}
