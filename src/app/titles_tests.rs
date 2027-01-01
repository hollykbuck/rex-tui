//! Generated names are display-only and agree across every chrome surface.
use super::*;
use crate::app::panel::SettingsSection;
use rex_rune::connection::{activity::TERMINAL, titles::Place};

/// A window ID as a server makes them. Its default label ends with the ID's last eight
/// characters, which is what a tab created without a label is given (#523).
const SERVER_WINDOW: &str = "window:01a1aa89-4009-757a-a7b9-1ce89dcd0a4c";
const SERVER_LABEL: &str = "Window 9dcd0a4c";

/// The second tab of `tabbed_workspace`, on screen, with `id` and `label`.
fn workspace_with_tab(id: &str, label: Option<&str>) -> (Workspace, flume::Receiver<HostCommand>) {
    let (mut ws, rx) = tabbed_workspace(id);
    let tab = &mut ws.hosts[0].model.views.get_mut("s").unwrap().windows[1];
    tab.window_id = Some(id.into());
    tab.label = label.map(str::to_owned);
    (ws, rx)
}

#[test]
fn saving_an_untouched_tab_rename_keeps_the_server_label_not_the_generated_name() {
    for (id, label) in [
        ("split", Some("Shell")),
        (SERVER_WINDOW, Some(SERVER_LABEL)),
        ("split", Some("work")),
        // The server's default for another window is a name someone typed here.
        ("split", Some(SERVER_LABEL)),
        ("split", None),
    ] {
        let named = label.filter(|_| id == "split" && label != Some("Shell"));
        let (mut ws, rx) = workspace_with_tab(id, label);
        ws.settings.generated_titles = true;
        let model = &mut ws.hosts[0].model;
        model.programs.insert("block:b".into(), "vim".into());
        model.places.insert(
            "block:b".into(),
            Place {
                cwd: Some("/home/u/rex".into()),
                home: Some("/home/u".into()),
                shell: Some(1),
            },
        );
        let display = ws.active_tab().unwrap().name;
        assert_eq!(display, named.unwrap_or("vim - ~/rex"), "{id} {label:?}");
        let mut rt = runtime(ws);
        rt.update(|s, tx| s.perform(Intent::RenameWindow(id.into()), tx));
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        // A default label is not a name, so the field has nothing to start from: neither
        // the generated display name nor "Shell" or "Window 9dcd0a4c".
        assert_eq!(
            rt.state.panel.as_ref().unwrap().inputs[0].text,
            named.unwrap_or_default(),
            "{id} {label:?}"
        );
        assert_eq!(has(&rt, "default-title"), named.is_some(), "{id} {label:?}");
        assert!(requests(&rx).is_empty());
        click(&mut rt, "save-form");
        let calls = requests(&rx);
        let Some(named) = named else {
            assert!(
                calls.is_empty(),
                "{id} {label:?}: an empty rename is not submitted"
            );
            continue;
        };
        assert_eq!(calls.len(), 1, "{label:?}");
        assert_eq!(calls[0].0, "session.set_window_label");
        assert_eq!(calls[0].2["label"], named);
    }
}

#[test]
fn a_new_tab_is_created_without_a_label() {
    // #523: any label sent with a new tab, "Shell" included, reads as a chosen name in the
    // official clients, which then show it instead of the tab's directory or program.
    let (ws, rx) = tabbed_workspace("split");
    let target = ws.tab_target(0, "s", "single").unwrap();
    let mut rt = runtime(ws);
    for _ in 0..4 {
        rt.frame(1. / 60.);
    }
    rt.update(|s, tx| {
        assert!(crate::app::actions::run(
            s,
            "client.tab.new",
            &serde_json::Value::Null,
            tx
        ));
    });
    click(&mut rt, "new-tab");
    rt.update(|s, tx| {
        s.perform(
            Intent::Window(target.clone(), crate::app::tabs::TabAction::New),
            tx,
        )
    });
    let sent = requests(&rx);
    assert_eq!(sent.len(), 3, "{sent:?}");
    for (method, session, payload) in sent {
        assert_eq!(
            (method.as_str(), session.as_str()),
            ("session.new_window", "s")
        );
        assert_eq!(
            payload.get("window_label"),
            None,
            "the server labels the tab: {payload}"
        );
        assert_eq!(
            payload["layout"]["block"]["flavor"],
            "com.superlogical.terminal.shell"
        );
        assert_eq!(payload["focus"], true);
    }
}

#[test]
fn an_untitled_tab_shows_its_programs_title_or_shell_whatever_its_default_label() {
    // What a server can hold for a tab nobody named: its own default (every new tab since
    // #523), the "Shell" older versions sent, or nothing.
    for label in [Some(SERVER_LABEL), Some("Shell"), Some(""), None] {
        let (ws, _rx) = workspace_with_tab(SERVER_WINDOW, label);
        let mut rt = runtime(ws);
        let pill = |rt: &Runtime<Workspace>| {
            rt.elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some(&format!("tab:{SERVER_WINDOW}")))
                .and_then(|e| e.label)
        };
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        assert_eq!(pill(&rt).as_deref(), Some("Shell"), "{label:?}");
        assert_eq!(rt.state.active_tab().unwrap().name, "Shell", "{label:?}");

        rt.update(|s, _| {
            s.hosts[0]
                .model
                .titles
                .insert("block:b".into(), ("~/src/rex".into(), None));
        });
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        assert_eq!(pill(&rt).as_deref(), Some("~/src/rex"), "{label:?}");
        assert_eq!(rt.state.active_tab().unwrap().name, "~/src/rex");
    }
}

#[test]
fn generated_names_agree_and_the_setting_saves_without_server_requests() {
    let (mut ws, rx) = tabbed_workspace("split");
    let model = &mut ws.hosts[0].model;
    let tab = &mut model.views.get_mut("s").unwrap().windows[1];
    tab.label = Some("Shell".into());
    for block in &mut tab.layers[0].blocks {
        block.label = Some("shell".into());
        block.creator_name = Some(TERMINAL.into());
        block.flavor = Some(format!("{TERMINAL}.shell"));
    }
    model.programs.insert("block:b".into(), "vim".into());
    model.places.insert(
        "block:b".into(),
        Place {
            cwd: Some("/home/u/rex".into()),
            home: Some("/home/u".into()),
            shell: Some(1),
        },
    );
    model
        .titles
        .insert("block:b".into(), ("shell title".into(), Some(1)));
    model.foreground.insert("block:b".into(), vec![7, 1]);
    let original = model.views.clone();
    let mut rt = runtime_at(ws, (1440., 1000.));
    rt.update(|s, tx| s.prefer_generated_titles(true, tx));
    for _ in 0..90 {
        rt.frame(1. / 60.);
    }
    let name = "vim - ~/rex";
    assert!(element_text(&rt, "tab:split").iter().any(|t| t == name));
    assert!(
        element_text(&rt, "pane-header:block:b")
            .iter()
            .any(|t| t == name)
    );
    assert!(rt.state.title.starts_with(name));
    assert_eq!(rt.state.active_tab().unwrap().name, name);
    assert_eq!(rt.state.pane_name("block:b"), name);
    rt.update(|s, _| {
        s.settings.vertical_tabs = true;
        s.sidebar.toggle();
    });
    for _ in 0..90 {
        rt.frame(1. / 60.);
    }
    assert!(
        element_text(&rt, "sidebar-tab:0:s:split")
            .iter()
            .any(|t| t == name)
    );
    rt.update(|s, _| s.pane_menu("block:b".into(), None));
    assert_eq!(
        rt.state
            .panel
            .as_ref()
            .unwrap()
            .target
            .as_ref()
            .unwrap()
            .name,
        name
    );
    assert_eq!(
        rt.state
            .panel
            .as_ref()
            .unwrap()
            .target
            .as_ref()
            .unwrap()
            .tab,
        name
    );
    assert_eq!(
        rt.state.panel.as_ref().unwrap().title,
        format!("{name} · {name}")
    );
    assert!(relaunch(&rt.state).generated_titles());

    rt.update(|s, tx| {
        s.close_panel(tx);
        s.perform(Intent::Settings, tx);
        s.open_section(SettingsSection::Terminal);
        tx.scroll_center("generated-titles");
    });
    for _ in 0..90 {
        rt.frame(1. / 60.);
    }
    assert!(has(&rt, "generated-titles"));
    click(&mut rt, "generated-titles");
    assert!(!rt.state.generated_titles());
    assert!(!relaunch(&rt.state).generated_titles());
    assert!(rt.state.title.starts_with("shell title"));
    assert_eq!(rt.state.pane_name("block:b"), "shell title");
    assert_eq!(
        rt.state.hosts[0].model.views, original,
        "no label/layout mutations"
    );
    assert!(
        requests(&rx).is_empty(),
        "a preference sends no server requests"
    );
    std::fs::remove_file(&rt.state.settings_path).unwrap();
}
