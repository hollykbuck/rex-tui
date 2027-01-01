//! Command launching (#311): the command line xdg-terminal-exec builds, and the one
//! `session.create` a launch sends for it.
use super::*;

fn parse(args: &[&str]) -> std::result::Result<Options, clap::Error> {
    Options::try_from_arguments(args, false)
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

#[test]
fn everything_after_exec_is_the_command_word_for_word() {
    let htop = parse(&["rex-rune", "-e", "htop"]).unwrap();
    assert_eq!(htop.exec, ["htop"]);
    assert!(htop.creates_session());

    let nano = parse(&[
        "rex-rune", "--exec", "nano", "a b", "-x", "--", "--y", "--help",
    ])
    .unwrap();
    assert_eq!(
        nano.exec,
        strings(&["nano", "a b", "-x", "--", "--y", "--help"])
    );
    assert!(
        nano.rune.is_empty(),
        "a `--` after the command is the command's"
    );

    let equals = parse(&["rex-rune", "--exec=vim", "-e", "x"]).unwrap();
    assert_eq!(equals.exec, strings(&["vim", "-e", "x"]));

    let hyphen = parse(&["rex-rune", "-e", "-weird", "--session", "x"]).unwrap();
    assert_eq!(hyphen.exec, strings(&["-weird", "--session", "x"]));
    assert_eq!(
        hyphen.session, None,
        "the command's own words are never Rex Rune's"
    );
}

#[test]
fn the_xdg_terminal_exec_shape_parses_into_one_new_session() {
    let options = parse(&[
        "rex-rune",
        "--app-id=org.example.Htop",
        "--title=Htop",
        "--dir=/srv/app",
        "--hold",
        "-e",
        "htop",
        "-d",
        "5",
    ])
    .unwrap();
    assert_eq!(options.app_id.as_deref(), Some("org.example.Htop"));
    assert_eq!(
        options.new_session(Some("zsh".into())),
        Some(NewSession {
            label: Some("Htop".into()),
            tab_label: Some("Htop".into()),
            shell: Some("zsh".into()),
            command: strings(&["htop", "-d", "5"]),
            cwd: Some("/srv/app".into()),
            hold: true,
        })
    );
}

#[test]
fn title_dir_and_hold_shape_the_session_without_a_command() {
    let title = parse(&["rex-rune", "--title", "Notes"]).unwrap();
    assert_eq!(
        title.new_session(None),
        Some(NewSession {
            label: Some("Notes".into()),
            tab_label: Some("Notes".into()),
            ..Default::default()
        })
    );
    let untitled = parse(&["rex-rune", "-e", "htop"])
        .unwrap()
        .new_session(None)
        .unwrap();
    assert_eq!(
        (untitled.label.as_deref(), untitled.tab_label.as_deref()),
        (None, None),
        "the server names the session and its tab, which shows its program's title (#523)"
    );
    let parse_new = parse(&["rex-rune", "--new", "work"]).unwrap();
    assert_eq!(
        parse_new.new_session(None).unwrap().tab_label,
        None,
        "--new names the session, never its tab"
    );
    assert!(
        !parse_new.creates_launch_session(),
        "--new sessions are remembered"
    );
    assert!(
        parse(&["rex-rune", "--dir", "/d"])
            .unwrap()
            .creates_launch_session()
    );
    let named = parse(&["rex-rune", "--new", "work", "--title", "Logs"]).unwrap();
    let named = named.new_session(None).unwrap();
    assert_eq!(
        (named.label.as_deref(), named.tab_label.as_deref()),
        (Some("work"), Some("Logs")),
        "--new names the session and --title its tab"
    );
    let long = "é".repeat(MAX_LABEL_CHARS + 5);
    let cut = parse(&["rex-rune", "--title", &long])
        .unwrap()
        .title
        .unwrap();
    assert_eq!(
        cut,
        "é".repeat(MAX_LABEL_CHARS),
        "cut on a character boundary"
    );
    let controls = parse(&["rex-rune", "--title", "\ta\nb\u{1b}[1m\r"]).unwrap();
    assert_eq!(
        controls.title.as_deref(),
        Some("a b [1m"),
        "Rex refuses control characters in a label"
    );
    let blank = parse(&["rex-rune", "--title", "\n\t"]).unwrap();
    assert_eq!(
        blank.new_session(None).unwrap().label,
        None,
        "a blank title names nothing"
    );

    let relative = parse(&["rex-rune", "--dir", "src/app"]).unwrap();
    let expected = std::env::current_dir().unwrap().join("src/app");
    assert_eq!(relative.dir.as_deref(), expected.to_str());
    assert!(std::path::Path::new(relative.dir.as_deref().unwrap()).is_absolute());
    for unix in ["/srv/app", "/"] {
        assert_eq!(
            parse(&["rex-rune", "--dir", unix]).unwrap().dir.as_deref(),
            Some(unix),
            "a server path is sent as given, even from a client whose paths have drives"
        );
    }

    for args in [&["rex-rune", "--hold"][..], &["rex-rune", "--app-id", "x"]] {
        let options = parse(args).unwrap();
        assert!(!options.creates_session(), "{args:?}");
        assert_eq!(options.new_session(None), None, "{args:?}");
    }
}

#[test]
fn a_plain_launch_and_runes_own_flags_are_unchanged() {
    let plain = parse(&["rex-rune"]).unwrap();
    assert!(plain.exec.is_empty() && plain.dir.is_none() && plain.title.is_none());
    assert!(!plain.hold && plain.app_id.is_none() && !plain.creates_session());

    let snap = parse(&[
        "rex-rune",
        "--session",
        "work",
        "--",
        "--snap",
        "out.png",
        "-e",
    ])
    .unwrap();
    assert_eq!(snap.rune, ["--snap", "out.png", "-e"]);
    assert!(snap.exec.is_empty(), "an -e after `--` is Rune's");
    assert_eq!(snap.session.as_deref(), Some("work"));
}

#[test]
fn a_missing_command_and_conflicting_flags_are_usage_errors() {
    use clap::error::ErrorKind;
    for args in [
        &["rex-rune", "-e"][..],
        &["rex-rune", "--title", "T", "--exec"],
        &["rex-rune", "-e", ""],
        &["rex-rune", "--exec="],
    ] {
        let error = parse(args)
            .err()
            .unwrap_or_else(|| panic!("{args:?} parsed"));
        assert_eq!(error.exit_code(), 2, "{args:?}");
        assert!(error.to_string().contains("--exec"), "{args:?}: {error}");
    }
    for flag in [
        &["-e", "htop"][..],
        &["--dir", "/d"],
        &["--title", "T"],
        &["--hold"],
    ] {
        for other in ["--session", "--block"] {
            let mut args = vec!["rex-rune", other, "x"];
            args.extend(flag);
            let error = parse(&args)
                .err()
                .unwrap_or_else(|| panic!("{args:?} parsed"));
            assert_eq!(error.kind(), ErrorKind::ArgumentConflict, "{args:?}");
            assert_eq!(error.exit_code(), 2);
        }
    }
    assert_eq!(
        parse(&["rex-rune", "--dir", ""]).err().map(|e| e.kind()),
        Some(ErrorKind::ValueValidation)
    );
}

#[test]
fn a_command_that_is_not_unicode_is_refused_by_name() {
    let bad = crate::platform::not_unicode("a");
    for args in [
        vec!["rex-rune".into(), "-e".into(), "cat".into(), bad.clone()],
        vec!["rex-rune".into(), "-e".into(), bad],
        vec!["rex-rune".into(), crate::platform::not_unicode("-e")],
    ] {
        let error = Options::try_from_arguments(args, false).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidUtf8);
        assert_eq!(error.exit_code(), 2);
    }
}

#[test]
fn every_spelling_of_exec_starts_the_command() {
    for flag in [
        &["-e", "htop"][..],
        &["-ehtop"],
        &["-e=htop"],
        &["--exec", "htop"],
        &["--exec=htop"],
    ] {
        let mut args = vec!["rex-rune", "--title", "T"];
        args.extend(flag);
        args.extend(["-d", "5", "--", "--snap"]);
        let options = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        assert_eq!(
            options.exec,
            strings(&["htop", "-d", "5", "--", "--snap"]),
            "{args:?}"
        );
        assert!(options.rune.is_empty(), "{args:?}");
        for word in flag.iter().take(1) {
            assert!(is_exec_flag(std::ffi::OsStr::new(word)), "{word}");
        }
    }
    for word in ["--exe", "--execute", "-x", "e", "--", "--title=-e"] {
        assert!(!is_exec_flag(std::ffi::OsStr::new(word)), "{word}");
    }
    for args in [
        &["rex-rune", "-e="][..],
        &["rex-rune", "--session", "s", "-etrue"],
    ] {
        assert_eq!(
            parse(args).err().map(|e| e.exit_code()),
            Some(2),
            "{args:?}"
        );
    }
}

#[test]
fn help_lists_the_launch_flags() {
    use clap::CommandFactory as _;
    let help = Options::command().render_long_help().to_string();
    for flag in [
        "-e, --exec <COMMAND>",
        "--dir <DIR>",
        "--title <TITLE>",
        "--hold",
        "--app-id <APP>",
    ] {
        assert!(help.contains(flag), "{flag} in\n{help}");
    }
}

#[test]
fn session_create_params_carry_only_what_was_given() {
    assert_eq!(
        NewSession::default().params(None),
        json!({"initial_windows":[{"layout":{"block":{"flavor":"com.superlogical.terminal.shell"}}}]}),
        "the server names the session and its tab"
    );
    let theme = SetTheme::new().background("#001528");
    let full = NewSession {
        label: Some("work".into()),
        tab_label: Some("Logs".into()),
        shell: Some("zsh".into()),
        command: strings(&["tail", "-f", "a b"]),
        cwd: Some("/srv/app".into()),
        hold: true,
    };
    assert_eq!(
        full.params(Some(&theme)),
        json!({"label":"work","initial_windows":[{"window_label":"Logs","layout":{"block":{
            "flavor":"com.superlogical.terminal.shell","options":{
                "shell":"zsh","theme":{"background":"#001528"},
                "command":["tail","-f","a b"],"exit":{"on_completion":false},"cwd":"/srv/app"}}}}]})
    );
}

#[test]
fn only_a_title_labels_the_tab_of_a_launched_session() {
    // #523: a label sent for an untitled tab, "Shell" included, reads as a chosen name in
    // the official clients, which then stop showing the tab's directory or program.
    for args in [
        &["rex-rune", "-e", "htop"][..],
        &["rex-rune", "--hold", "-e", "htop"],
        &["rex-rune", "--dir", "/srv/app"],
        &["rex-rune", "--new", "work"],
        &["rex-rune", "--new", "work", "-e", "htop"],
        &["rex-rune", "--title", "  "],
    ] {
        let params = parse(args).unwrap().new_session(None).unwrap().params(None);
        let windows = params["initial_windows"].as_array().unwrap();
        assert_eq!(windows.len(), 1, "{args:?}");
        assert_eq!(
            windows[0].get("window_label"),
            None,
            "{args:?}: the server labels an untitled tab"
        );
    }
    for (args, tab) in [
        (&["rex-rune", "--title", "Notes"][..], "Notes"),
        (&["rex-rune", "--title", "Htop", "-e", "htop"], "Htop"),
        (&["rex-rune", "--new", "work", "--title", "Logs"], "Logs"),
        // A person may ask for the old default by name.
        (&["rex-rune", "--title", "Shell"], "Shell"),
    ] {
        let params = parse(args).unwrap().new_session(None).unwrap().params(None);
        assert_eq!(
            params["initial_windows"][0]["window_label"], tab,
            "{args:?}"
        );
    }
}

#[tokio::test]
async fn a_session_created_from_the_app_leaves_its_tab_unlabelled() {
    let mut server = ThemeServer::start(&[("block:a", None)], None).await;
    let host = HostConnection::spawn(server.endpoint.clone(), None, None, None, true, None);
    until(&host, |m| m.connected).await;
    for label in [None, Some("work")] {
        host.commands
            .send(HostCommand::CreateSession {
                label: label.map(str::to_owned),
                shell: None,
            })
            .unwrap();
        let sent = methods_until(&mut server, "session.create").await;
        let mut expected = json!({"initial_windows": [
            {"layout": {"block": {"flavor": "com.superlogical.terminal.shell"}}}]});
        if let Some(label) = label {
            expected["label"] = json!(label);
        }
        assert_eq!(sent.last().unwrap().1, expected, "{label:?}");
    }
    drop(host);
}

/// The methods the client sends, in order, up to and including the next `method`.
async fn methods_until(server: &mut ThemeServer, method: &str) -> Vec<(String, Value)> {
    let mut seen = Vec::new();
    loop {
        let (name, payload) = tokio::time::timeout(Duration::from_secs(8), server.requests.recv())
            .await
            .unwrap_or_else(|_| panic!("no {method} after {seen:?}"))
            .unwrap();
        let done = name == method;
        seen.push((name, payload));
        if done {
            return seen;
        }
    }
}

#[tokio::test]
async fn a_launch_creates_its_session_once_and_selects_it() {
    let mut server = ThemeServer::start(&[("block:a", None)], None).await;
    let theme = SetTheme::new().background("#111111");
    let new = NewSession {
        label: Some("Htop".into()),
        tab_label: Some("Htop".into()),
        shell: None,
        command: strings(&["htop", "-d", "5"]),
        cwd: Some("/srv/app".into()),
        hold: true,
    };
    let host = HostConnection::spawn(
        server.endpoint.clone(),
        None,
        Some(new.clone()),
        None,
        true,
        Some(theme.clone()),
    );
    let sent = methods_until(&mut server, "session.create").await;
    assert_eq!(sent[0].0, "session.bootstrap");
    assert_eq!(sent.last().unwrap().1, new.params(Some(&theme)));
    until(&host, |m| m.selected.as_deref() == Some(OTHER)).await;

    // A reconnect attaches again but never creates a second session.
    host.commands.send(HostCommand::Reconnect).unwrap();
    methods_until(&mut server, "session.bootstrap").await;
    until(&host, |m| m.connected).await;
    host.commands
        .send(HostCommand::Request {
            method: "test.sentinel".into(),
            payload: json!({}),
        })
        .unwrap();
    let after = methods_until(&mut server, "test.sentinel").await;
    assert!(
        after.iter().all(|(name, _)| name != "session.create"),
        "{after:?}"
    );
    drop(host);
}

#[test]
fn a_session_link_is_read_on_the_command_line() {
    use crate::session_link::{LinkHost, SessionLink};
    let link = "rex://session?host=ssh://box&session=s&tab=w";
    for args in [
        &["rex-rune", link][..],
        &["rex-rune", "--config", "/private/workspace.json", link],
        &[
            "rex-rune",
            link,
            "--font-size=18",
            "--",
            "--snap",
            "out.png",
        ],
    ] {
        let options = parse(args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        assert_eq!(
            options.session_link,
            Some(SessionLink {
                host: LinkHost::Endpoint("ssh://box".into()),
                session: "s".into(),
                window: Some("w".into()),
            }),
            "{args:?}"
        );
        assert!(!options.creates_session());
    }
    assert_eq!(parse(&["rex-rune"]).unwrap().session_link, None);
    let snapped = parse(&["rex-rune", "--", "rex://session?host=local&session=s"]).unwrap();
    assert_eq!(snapped.session_link, None, "after `--` it is Rune's");
}

#[test]
fn a_link_does_not_mix_with_flags_that_choose_or_create_a_session() {
    use clap::error::ErrorKind;
    let link = "rex://session?host=local&session=s";
    for flag in [
        &["--endpoint", "ssh://box"][..],
        &["--session", "s"],
        &["--block", "b"],
        &["--new", "n"],
        &["--dir", "/d"],
        &["--title", "T"],
        &["--hold"],
        &["--check-update"],
        &["-e", "htop"],
    ] {
        let mut args = vec!["rex-rune", link];
        args.extend(flag);
        let error = parse(&args)
            .err()
            .unwrap_or_else(|| panic!("{args:?} parsed"));
        assert_eq!(error.kind(), ErrorKind::ArgumentConflict, "{args:?}");
        assert_eq!(error.exit_code(), 2);
    }
}

#[test]
fn a_refused_link_is_a_usage_error_that_never_repeats_it() {
    for (link, words) in [
        (
            "rex://pair?code=123456&token=s3cr3t",
            "does not support pairing links",
        ),
        (
            "rex://session?host=local&session=s&token=s3cr3t",
            "does not know",
        ),
        ("https://s3cr3t.example", "not a Rex link"),
    ] {
        let error = parse(&["rex-rune", link]).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::ValueValidation);
        assert_eq!(error.exit_code(), 2);
        let said = error.to_string();
        assert!(said.contains(words), "{said}");
        assert!(!said.contains("s3cr3t"), "{said}");
    }
}
