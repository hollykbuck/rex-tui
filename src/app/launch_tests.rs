//! Command launching (#311): a launch with `--exec`, `--dir` or `--title` creates exactly one
//! session and opens it instead of the saved workspace, and `--app-id` falls back to Rex
//! Rune's own id when a desktop could not use it. No Rex server.
use super::*;
use rex_rune::settings::workspaces::{SavedLayout, SavedSlot, SavedWorkspace};

/// One saved host with a saved session and a saved multi-server workspace that shows it.
fn saved(scratch: &crate::app::scratch::Folder) -> (Settings, std::path::PathBuf) {
    let mut settings = Settings::default();
    let endpoint = "ssh://user@example.invalid".to_owned();
    settings.hosts[0].endpoint = endpoint.clone();
    settings.hosts[0].shell = Some("fish".into());
    settings.last_host = Some(endpoint.clone());
    settings
        .sessions
        .insert(endpoint.clone(), "previous".into());
    settings.experimental.multi_server_workspaces = true;
    settings.workspaces = vec![SavedWorkspace {
        id: "saved".into(),
        name: "Saved".into(),
        layout: Some(SavedLayout::Slot(SavedSlot {
            endpoint,
            session: "previous".into(),
            window: Some("w".into()),
            label: "previous".into(),
        })),
    }];
    settings.last_workspace = Some("saved".into());
    (settings, scratch.join("workspace.json"))
}

#[test]
fn a_command_launch_creates_one_session_instead_of_restoring_the_workspace() {
    let scratch = crate::app::scratch::Folder::new("launch-command");
    let (settings, path) = saved(&scratch);
    let launch = |args: &[&str]| offline_launch(args, settings.clone(), path.clone(), None);

    for args in [
        &["rex-rune"][..],
        &["rex-rune", "--app-id=org.example.App"],
        &["rex-rune", "--hold"],
    ] {
        let (ws, startup) = launch(args);
        assert_eq!(startup, [selecting("previous")], "{args:?}");
        assert_eq!(
            ws.slots.workspace_id(),
            Some("saved"),
            "{args:?} restores the workspace"
        );
    }

    let here = std::env::current_dir().unwrap();
    let cases = [
        (
            &[
                "rex-rune",
                "--app-id=org.example.Htop",
                "--title=Htop",
                "--dir=/srv/app",
                "--hold",
                "-e",
                "htop",
                "-d",
                "5",
            ][..],
            NewSession {
                label: Some("Htop".into()),
                tab_label: Some("Htop".into()),
                shell: Some("fish".into()),
                command: ["htop", "-d", "5"].map(String::from).into(),
                cwd: Some("/srv/app".into()),
                hold: true,
            },
        ),
        (
            &[
                "rex-rune", "--new", "work", "--title", "Logs", "-e", "tail", "-f", "log",
            ],
            NewSession {
                label: Some("work".into()),
                tab_label: Some("Logs".into()),
                shell: Some("fish".into()),
                command: ["tail", "-f", "log"].map(String::from).into(),
                ..Default::default()
            },
        ),
        (
            &["rex-rune", "--dir", "src"],
            NewSession {
                shell: Some("fish".into()),
                cwd: Some(here.join("src").into_os_string().into_string().unwrap()),
                ..Default::default()
            },
        ),
        (
            &["rex-rune", "--title", "Notes"],
            NewSession {
                label: Some("Notes".into()),
                tab_label: Some("Notes".into()),
                shell: Some("fish".into()),
                ..Default::default()
            },
        ),
    ];
    for (args, created) in cases {
        let (ws, startup) = launch(args);
        assert_eq!(
            startup,
            [StartupSession {
                preferred: None,
                create: Some(created),
            }],
            "{args:?}"
        );
        assert_eq!(
            ws.slots.workspace_id(),
            None,
            "{args:?} opens only its new session"
        );
    }
}

#[test]
fn a_command_launch_leaves_the_hosts_remembered_session_alone() {
    let scratch = crate::app::scratch::Folder::new("launch-remembered");
    let (settings, path) = saved(&scratch);
    let endpoint = settings.hosts[0].endpoint.clone();
    let mut disk = settings.clone();
    disk.save_merged(&path).unwrap();
    let selects = |args: &[&str]| {
        let (mut ws, _) = offline_launch(args, Settings::load(&path).unwrap(), path.clone(), None);
        let mut model = ws.hosts[0].model.clone();
        model.connected = true;
        model.sessions = vec![rexrs::api::session::Session {
            session_id: "created".into(),
            label: "created".into(),
        }];
        model.selected = Some("created".into());
        *ws.hosts[0].connection.model.lock().unwrap() = model;
        ws.sync(0, &mut rune::Tx::default());
        ws.save();
        (
            ws.settings.sessions.get(&endpoint).cloned(),
            Settings::load(&path)
                .unwrap()
                .sessions
                .get(&endpoint)
                .cloned(),
        )
    };
    for args in [
        &["rex-rune", "-e", "htop"][..],
        &["rex-rune", "--dir", "/d"],
        &["rex-rune", "--title", "T"],
    ] {
        assert_eq!(
            selects(args),
            (Some("previous".into()), Some("previous".into())),
            "{args:?}: the next plain launch reopens the session it would have"
        );
    }
    assert_eq!(
        selects(&["rex-rune", "--new", "work", "-e", "htop"]),
        (Some("created".into()), Some("created".into())),
        "a session made with --new is remembered as before"
    );
}

#[test]
fn an_unusable_app_id_falls_back_to_rex_runes_own() {
    let id = |requested: Option<&str>| {
        let mut log = Vec::new();
        let id = super::super::app_id(requested, &mut log);
        (id, String::from_utf8(log).unwrap())
    };
    assert_eq!(id(None), (super::super::APP_ID.into(), String::new()));
    assert_eq!(
        id(Some("org.example.Htop")),
        ("org.example.Htop".into(), String::new())
    );
    let longest = "a".repeat(255);
    assert_eq!(id(Some(&longest)), (longest.clone(), String::new()));
    for bad in [
        "",
        "tab\there",
        "line\nbreak",
        "\u{1b}[31m",
        &format!("{longest}a"),
    ] {
        let (chosen, log) = id(Some(bad));
        assert_eq!(chosen, super::super::APP_ID, "{bad:?}");
        assert_eq!(log.lines().count(), 1, "one warning for {bad:?}");
        assert!(log.contains("--app-id") && !log.contains('\u{1b}'), "{log}");
    }
}
