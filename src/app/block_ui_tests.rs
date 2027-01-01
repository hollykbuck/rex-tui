//! Pane fallbacks for terminal-UI plugin blocks: unsupported interfaces, availability, and
//! old-server creator fallback.
use super::*;
use crate::app::panel::PaneAction;
use rexrs::api::session::Availability;

fn block(ws: &mut Workspace) -> &mut rexrs::api::session::LayerBlock {
    &mut ws.hosts[0].model.views.get_mut("s").expect("view").windows[0].layers[0].blocks[0]
}

fn set_block(
    ws: &mut Workspace,
    creator: Option<&str>,
    ui: &[&str],
    availability: Option<Availability>,
) {
    let b = block(ws);
    b.creator_name = creator.map(Into::into);
    b.ui = ui.iter().map(|kind| (*kind).to_owned()).collect();
    b.availability = availability;
}

fn availability(state: &str, reason: &str, message: Option<&str>) -> Availability {
    Availability {
        state: state.into(),
        reason: reason.into(),
        message: message.map(Into::into),
        retry_at: None,
    }
}

fn pane_text(rt: &Runtime<Workspace>, kind: &str) -> String {
    element_text(rt, &format!("{kind}:block:a")).join(" | ")
}

#[test]
fn unsupported_interface_explains_itself_and_keeps_availability_detail() {
    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(
        &mut ws,
        Some("com.superlogical.onboarding"),
        &["graphics"],
        None,
    );
    let rt = runtime(ws);
    assert_eq!(
        pane_text(&rt, "pane-unsupported"),
        "Unsupported interface | Rex Rune can't display this block's interface yet."
    );
    assert!(!has(&rt, "pane-opening:block:a"));

    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(
        &mut ws,
        Some("com.superlogical.onboarding"),
        &["graphics"],
        Some(availability(
            "unavailable",
            "plugin_crashed",
            Some("The onboarding plugin crashed."),
        )),
    );
    let rt = runtime(ws);
    assert_eq!(
        pane_text(&rt, "pane-unsupported"),
        "Unsupported interface | The onboarding plugin crashed."
    );
}

#[test]
fn terminal_ui_plugin_keeps_its_place_while_starting_unavailable_or_opening() {
    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(
        &mut ws,
        Some("com.superlogical.fs"),
        &["terminal"],
        Some(availability("starting", "plugin_starting", None)),
    );
    let rt = runtime(ws);
    assert_eq!(
        pane_text(&rt, "pane-availability"),
        "Starting block… | plugin_starting"
    );

    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(
        &mut ws,
        Some("com.superlogical.viewer"),
        &["terminal"],
        Some(availability(
            "unavailable",
            "plugin_crashed",
            Some("The viewer plugin crashed."),
        )),
    );
    let rt = runtime(ws);
    assert_eq!(
        pane_text(&rt, "pane-availability"),
        "Block unavailable | The viewer plugin crashed."
    );

    // An old server leaves `ui` empty: the terminal creator still decides.
    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(
        &mut ws,
        Some(rex_rune::connection::activity::TERMINAL),
        &[],
        None,
    );
    let rt = runtime(ws);
    assert_eq!(pane_text(&rt, "pane-opening"), "Opening terminal…");

    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(&mut ws, Some("com.superlogical.fs"), &["terminal"], None);
    let rt = runtime(ws);
    assert_eq!(pane_text(&rt, "pane-opening"), "Opening terminal…");

    // A disconnected host says why nothing is drawn, even for a supported plugin.
    let (mut ws, _rx) = tabbed_workspace("single");
    set_block(&mut ws, Some("com.superlogical.fs"), &["terminal"], None);
    ws.hosts[0].model.connected = false;
    let rt = runtime(ws);
    assert_eq!(pane_text(&rt, "pane-waiting"), "Waiting for host…");
}

/// The strip's words, and its help.
fn strip(rt: &Runtime<Workspace>) -> (String, String) {
    let words = element_text(rt, "strip").join(" | ");
    let help = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some(words.as_str()) && e.help.is_some())
        .and_then(|e| e.help)
        .unwrap_or_default();
    (words, help)
}

const PLUGIN: &str = "com.superlogical.fs";

/// A plugin's live pane alone in its tab, with what its host and its terminal are sent.
fn plugin_pane() -> (
    Workspace,
    flume::Receiver<HostCommand>,
    flume::Receiver<HostCommand>,
) {
    let (mut ws, host) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    pane_verb_tests::framed_terminal(&mut ws, "block:a", &sender, b"$ prompt");
    set_block(&mut ws, Some(PLUGIN), &["terminal"], None);
    ws.terminals[&ws.term_key("block:a")]
        .connection
        .model
        .lock()
        .unwrap()
        .terminal_creator = false;
    (ws, host, sent)
}

#[test]
fn an_open_stream_says_its_block_is_down_without_offering_retry() {
    for connected in [true, false] {
        let (mut ws, _host, sent) = plugin_pane();
        {
            let term = &ws.terminals[&ws.term_key("block:a")];
            let mut m = term.connection.model.lock().unwrap();
            m.connected = connected;
            m.unavailable = true;
        }
        set_block(
            &mut ws,
            Some(PLUGIN),
            &["terminal"],
            Some(availability(
                "unavailable",
                "plugin_crashed",
                Some("The files\u{202e} plugin\n\u{1b}[31mcrashed."),
            )),
        );
        let mut rt = runtime(ws);
        rt.frame(1. / 60.);
        let (words, help) = strip(&rt);
        assert_eq!(words, "Block unavailable · input paused");
        assert_eq!(
            help,
            "Block unavailable · input paused · The files plugin [31mcrashed."
        );
        assert!(!has(&rt, "strip-action:block:a"), "nothing to retry");
        rt.key(KeyEvent {
            key: Key::Text("x".into()),
            mods: Mods::default(),
        });
        rt.frame(1. / 60.);
        assert!(
            !sent.try_iter().any(|c| matches!(
                c,
                HostCommand::Terminal {
                    command: rex_rune::connection::Command::Key(_),
                    ..
                }
            )),
            "input is paused"
        );

        rt.update(|s, _| {
            set_block(
                s,
                Some(PLUGIN),
                &["terminal"],
                Some(availability("starting", "plugin_starting", None)),
            );
        });
        rt.frame(1. / 60.);
        let (words, help) = strip(&rt);
        assert_eq!(words, "Starting block · input paused");
        assert!(help.ends_with("plugin_starting"), "{help}");

        // Back: a live pane has no strip, and one without a stream has the usual one.
        rt.update(|s, tx| {
            let key = s.term_key("block:a");
            s.terminals[&key]
                .connection
                .model
                .lock()
                .unwrap()
                .unavailable = false;
            set_block(s, Some(PLUGIN), &["terminal"], None);
            s.terminal_woke(&key, tx);
        });
        rt.frame(1. / 60.);
        assert_eq!(has(&rt, "strip-action:block:a"), !connected);
    }
}

fn claims(host: &flume::Receiver<HostCommand>) -> Vec<Vec<String>> {
    host.try_iter()
        .filter_map(|c| match c {
            HostCommand::Claim { blocks, .. } => Some(blocks),
            _ => None,
        })
        .collect()
}

#[test]
fn only_blocks_that_can_be_drawn_and_reached_are_claimed() {
    for (ui, state) in [
        (&["graphics"][..], None),
        (&[], None),
        (&["terminal"], Some("unavailable")),
        (&["terminal"], Some("a_later_state")),
        (&["terminal"], Some("starting")),
    ] {
        let (mut ws, host) = tabbed_workspace("single");
        ws.window_focused = true;
        set_block(
            &mut ws,
            Some(PLUGIN),
            ui,
            state.map(|state| availability(state, "why", None)),
        );
        ws.claimed.clear();
        claims(&host);
        ws.claim_visible();
        assert!(claims(&host).is_empty(), "{ui:?} {state:?}");

        // It is claimed as soon as it can be, in the same focus period.
        set_block(&mut ws, Some(PLUGIN), &["terminal"], None);
        ws.claim_visible();
        assert_eq!(claims(&host), [["block:a"]], "{ui:?} {state:?}");
    }
}

#[test]
fn shell_only_actions_are_disabled_and_refused_on_a_plugin_pane() {
    let shell_only = [
        ("pane.download", PaneAction::Download),
        ("pane.insert_path", PaneAction::InsertPath),
        ("pane.go_to_directory", PaneAction::GoToDirectory),
    ];
    let (mut ws, host, sent) = plugin_pane();
    let target = ws.target("block:a").unwrap();
    let row = |ws: &Workspace, id: &str| {
        ws.commands()
            .into_iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("no {id}"))
            .entry
            .enabled
    };
    for (id, action) in shell_only {
        assert!(!row(&ws, id), "{id}");
        assert!(!ws.pane_verb_available(&target, action), "{id}");
    }
    assert!(!ws.pane_verb_available(&target, PaneAction::ProgramResume));
    for id in [
        "pane.clear",
        "pane.reset",
        "pane.select_all",
        "pane.copy_id",
    ] {
        assert!(row(&ws, id), "{id}");
    }
    host.drain();
    for action in shell_only
        .map(|(_, action)| action)
        .into_iter()
        .chain([PaneAction::ProgramResume])
    {
        ws.notices.clear();
        ws.perform(
            Intent::Pane(target.clone(), action),
            &mut rune::Tx::default(),
        );
        assert!(ws.panel.is_none(), "{action:?}");
        assert_eq!(ws.notices.len(), 1, "{action:?} says why");
    }
    ws.notices.clear();
    ws.drop_files("block:a", &["/etc/hostname".into()]);
    assert_eq!(ws.notices.len(), 1);
    assert!(
        !host
            .try_iter()
            .chain(sent.try_iter())
            .any(|c| matches!(c, HostCommand::Upload { .. } | HostCommand::Terminal { .. }))
    );

    // The terminal's own verbs still reach it.
    for action in [PaneAction::Clear, PaneAction::Reset] {
        ws.perform(
            Intent::Pane(target.clone(), action),
            &mut rune::Tx::default(),
        );
    }
    assert_eq!(
        pane_verb_tests::sent_verbs(&sent),
        [
            ("block:a".to_owned(), "clear".to_owned()),
            ("block:a".to_owned(), "reset".to_owned())
        ]
    );

    // The same rows on one of Rex's own terminals.
    set_block(
        &mut ws,
        Some(rex_rune::connection::activity::TERMINAL),
        &["terminal"],
        None,
    );
    for (id, action) in shell_only {
        assert!(row(&ws, id), "{id}");
        assert!(ws.pane_verb_available(&target, action), "{id}");
    }
}

#[test]
fn a_plugin_pane_never_echoes_locally() {
    use rex_rune::settings::terminal::LocalEcho;
    let (mut ws, _host, _sent) = plugin_pane();
    let key = ws.term_key("block:a");
    ws.set_local_echo(LocalEcho::Always);
    assert_eq!(ws.terminals[&key].local_echo_mode(), LocalEcho::Off);
    ws.terminals[&key]
        .connection
        .model
        .lock()
        .unwrap()
        .terminal_creator = true;
    ws.set_local_echo(LocalEcho::Always);
    assert_eq!(ws.terminals[&key].local_echo_mode(), LocalEcho::Always);
}

#[test]
fn reconnect_is_offered_only_while_the_block_takes_calls() {
    let (mut ws, _host, _sent) = plugin_pane();
    let target = ws.target("block:a").unwrap();
    for creator in [PLUGIN, rex_rune::connection::activity::TERMINAL] {
        for (state, offered) in [
            (None, true),
            (Some("starting"), false),
            (Some("unavailable"), false),
            (Some("a_later_state"), false),
        ] {
            set_block(
                &mut ws,
                Some(creator),
                &["terminal"],
                state.map(|state| availability(state, "why", None)),
            );
            assert_eq!(
                ws.pane_verb_available(&target, PaneAction::Reconnect),
                offered,
                "{creator} {state:?}"
            );
            let row = ws
                .commands()
                .into_iter()
                .find(|c| c.id == "pane.reconnect")
                .unwrap();
            assert_eq!(row.entry.enabled, offered, "{creator} {state:?}");
        }
    }
}
