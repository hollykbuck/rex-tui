//! Settings -> Server's built-in Tailscale controls: who may change it, what each control
//! sends, the confirmations and the sign-in link.
use super::*;
use crate::app::server_tailscale::{self, Unmanaged};
use rex_rune::connection::tailscale::TailscaleAction;

const LINK: &str = "https://login.tailscale.com/a/1a2b3c";

fn reported(ws: &mut Workspace) -> &mut rexrs::api::server::Tailscale {
    let Answer::Reported(p) = &mut ws.hosts[0].model.server_info.process else {
        panic!("process");
    };
    p.tailscale.as_mut().unwrap()
}

/// The fixture's SSH host, with built-in Tailscale in `state`.
fn with_state(state: &str, allow: bool) -> Workspace {
    let mut ws = fixture();
    ws.hosts[0].model.connection_epoch = 4;
    let t = reported(&mut ws);
    t.state = state.into();
    t.allow_tailnet_members = allow;
    t.auth_url = None;
    t.error = None;
    if state != "running" {
        t.https = None;
    }
    ws
}

fn changes(rx: &flume::Receiver<HostCommand>) -> Vec<(u64, TailscaleAction)> {
    rx.try_iter()
        .filter_map(|c| match c {
            HostCommand::Tailscale { epoch, action } => Some((epoch, action)),
            _ => None,
        })
        .collect()
}

fn confirm_method(ws: &Workspace) -> Option<&str> {
    match &ws.panel.as_ref()?.kind {
        PanelKind::Confirm { method, .. } => Some(method),
        _ => None,
    }
}

fn confirm_words(ws: &Workspace) -> &str {
    let PanelKind::Confirm { description, .. } = &ws.panel.as_ref().unwrap().kind else {
        panic!("confirm");
    };
    description
}

fn on_settings(ws: &Workspace) -> bool {
    matches!(
        ws.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Settings)
    ) && ws.settings_page() == SettingsSection::Server
}

#[test]
fn only_a_connected_unix_or_ssh_host_reporting_tailscale_is_manageable() {
    let base = with_state("running", false);
    for (endpoint, connected, tailscale, expected) in [
        ("unix:///run/rex.sock", true, true, Ok(())),
        ("ssh://me@box/run/rex.sock", true, true, Ok(())),
        (
            "https://box.tail1234.ts.net",
            true,
            true,
            Err(Unmanaged::Endpoint),
        ),
        (
            "http://127.0.0.1:7297",
            true,
            true,
            Err(Unmanaged::Endpoint),
        ),
        (
            "https://box.tail1234.ts.net",
            false,
            true,
            Err(Unmanaged::Endpoint),
        ),
        (
            "unix:///run/rex.sock",
            false,
            true,
            Err(Unmanaged::Disconnected),
        ),
        (
            "unix:///run/rex.sock",
            true,
            false,
            Err(Unmanaged::NotReported),
        ),
    ] {
        let mut model = base.hosts[0].model.clone();
        model.connected = connected;
        if !tailscale && let Answer::Reported(p) = &mut model.server_info.process {
            p.tailscale = None;
        }
        assert_eq!(
            server_tailscale::manageable(&model, endpoint).map(|_| ()),
            expected,
            "{endpoint} {connected} {tailscale}"
        );
    }
    let mut model = base.hosts[0].model.clone();
    model.server_info.process = Answer::Pending;
    assert_eq!(
        server_tailscale::manageable(&model, "unix:///run/rex.sock").map(|_| ()),
        Err(Unmanaged::NotReported)
    );
}

#[test]
fn turning_on_sends_at_once_keeps_member_access_and_leaves_outbound_to_rex() {
    let _families = rune::text::with_families("Inter", "Inter");
    for allow in [true, false] {
        // As Rex reports it while off: no `outbound`.
        let mut ws = with_state("disabled", allow);
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(shows(&rt, "Disabled"));
        assert!(shows(
            &rt,
            "Turning built-in Tailscale on uses Rex's default outbound setting."
        ));
        assert!(
            !has(&rt, "server-tailscale-sign-out"),
            "nothing to sign out of"
        );
        tap(&mut rt, "server-tailscale-switch");
        assert_eq!(
            changes(&sent),
            [(
                4,
                TailscaleAction::Enable {
                    allow_tailnet_members: allow,
                }
            )]
        );
        assert!(on_settings(&rt.state), "turning on needs no confirmation");
    }
}

#[test]
fn turning_off_is_confirmed_and_cancelling_sends_nothing() {
    let _families = rune::text::with_families("Inter", "Inter");
    for state in [
        "running",
        "starting",
        "needs_login",
        "needs_machine_approval",
        "future",
    ] {
        let ws = with_state(state, false);
        let mut ws = ws;
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        for cancel in [true, false] {
            tap(&mut rt, "server-tailscale-switch");
            assert_eq!(confirm_method(&rt.state), Some(server_tailscale::DISABLE));
            let words = confirm_words(&rt.state);
            for phrase in [
                "Build machine",
                "Every connection that came in over the tailnet closes",
                "Sessions keep running.",
                "The sign-in is kept",
            ] {
                assert!(words.contains(phrase), "{words}");
            }
            if cancel {
                click(&mut rt, "cancel-close");
            } else {
                press(&mut rt, Key::Escape);
            }
            settle(&mut rt);
            assert!(on_settings(&rt.state));
        }
        // Enter is Cancel, never the destructive choice.
        tap(&mut rt, "server-tailscale-switch");
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(on_settings(&rt.state));
        assert!(changes(&sent).is_empty(), "{state}");
    }
}

#[test]
fn a_confirmed_turn_off_goes_only_to_the_same_host_connection_and_endpoint() {
    for change in 0..6 {
        let mut ws = workspace_hosts(2);
        for i in 0..2 {
            ws.settings.hosts[i].endpoint = format!("unix:///private/{i}.sock");
            ws.hosts[i].model.connected = true;
            ws.hosts[i].model.connection_epoch = 9;
            ws.hosts[i].model.server_info = with_state("running", true).hosts[0]
                .model
                .server_info
                .clone();
        }
        let a = capture_host(&mut ws, 0);
        let b = capture_host(&mut ws, 1);
        prepare(&mut ws, (640., 480.));
        ws.toggle_tailscale();
        assert_eq!(confirm_method(&ws), Some(server_tailscale::DISABLE));
        match change {
            1 => ws.active = 1,
            2 => ws.hosts[0].model.connection_epoch += 1,
            3 => ws.hosts[0].model.connected = false,
            4 => ws.settings.hosts[0].endpoint = "unix:///private/replaced.sock".into(),
            5 => {
                if let Answer::Reported(p) = &mut ws.hosts[0].model.server_info.process {
                    p.tailscale.as_mut().unwrap().state = "disabled".into();
                }
            }
            _ => {}
        }
        ws.submit(&mut rune::Tx::default());
        let sent = changes(&a);
        if change == 0 {
            assert_eq!(sent, [(9, TailscaleAction::Disable)]);
        } else {
            assert!(sent.is_empty(), "change {change}");
        }
        assert!(changes(&b).is_empty());
        ws.submit(&mut rune::Tx::default());
        assert!(changes(&a).is_empty(), "confirmation consumed");
    }
}

#[test]
fn pressing_turn_off_and_sign_out_sends_one_change_each() {
    let _families = rune::text::with_families("Inter", "Inter");
    for (key, method, action, phrase) in [
        (
            "server-tailscale-switch",
            server_tailscale::DISABLE,
            TailscaleAction::Disable,
            "The sign-in is kept",
        ),
        (
            "server-tailscale-sign-out",
            server_tailscale::LOGOUT,
            TailscaleAction::Logout,
            "Turning it on again will need a new sign-in.",
        ),
    ] {
        let mut ws = with_state("running", true);
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        tap(&mut rt, key);
        assert_eq!(confirm_method(&rt.state), Some(method));
        assert!(confirm_words(&rt.state).contains(phrase));
        assert!(changes(&sent).is_empty(), "opening never sends");
        click(&mut rt, "confirm-close");
        settle(&mut rt);
        assert_eq!(changes(&sent), [(4, action)]);
        assert!(on_settings(&rt.state));
        press(&mut rt, Key::Enter);
        settle(&mut rt);
        assert!(changes(&sent).is_empty());
    }
}

#[test]
fn member_access_changes_only_while_on_untagged_and_manageable() {
    let _families = rune::text::with_families("Inter", "Inter");
    // On and untagged: a member-access change, never a turn-on. The worker adds outbound.
    for allow in [false, true] {
        let mut ws = with_state("running", allow);
        reported(&mut ws).outbound = Some(true);
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(
            !shows(
                &rt,
                "Turning built-in Tailscale on uses Rex's default outbound setting."
            ),
            "only while it is off"
        );
        assert!(shows(
            &rt,
            if allow {
                "Anyone your tailnet's access rules allow may connect."
            } else {
                "Only the Tailscale account that signed this device in may connect."
            }
        ));
        tap(&mut rt, "server-tailscale-members");
        assert_eq!(
            changes(&sent),
            [(
                4,
                TailscaleAction::SetMemberAccess {
                    allow_tailnet_members: !allow,
                }
            )]
        );
    }
    // Tagged, off, or not manageable: shown, never sent.
    for (state, tags, endpoint, words) in [
        (
            "running",
            vec!["tag:rex".to_owned()],
            "ssh://me@box/run/rex.sock",
            "This device is tagged, so it has no owner and needs tailnet member access.",
        ),
        (
            "disabled",
            vec![],
            "ssh://me@box/run/rex.sock",
            "Applies while built-in Tailscale is on. Turning it on keeps this choice.",
        ),
        (
            "running",
            vec![],
            "https://box.tail1234.ts.net",
            "Who on the tailnet may connect, as last reported.",
        ),
    ] {
        let mut ws = with_state(state, true);
        reported(&mut ws).tags = tags;
        ws.settings.hosts[0].endpoint = endpoint.into();
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(shows(&rt, words), "{}", page_text(&rt));
        tap(&mut rt, "server-tailscale-members");
        rt.update(|s, _| s.toggle_tailnet_members());
        assert!(changes(&sent).is_empty(), "{state} {endpoint}");
        assert!(
            state != "disabled" || shows(&rt, "Disabled"),
            "flipping members while off sends nothing"
        );
    }
}

#[test]
fn a_valid_sign_in_link_is_offered_and_opened_only_when_pressed() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = with_state("needs_login", false);
    reported(&mut ws).auth_url = Some(LINK.into());
    let sent = capture_host(&mut ws, 0);
    let mut rt = open(ws, (1024., 700.));
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    assert!(shows(&rt, "Needs sign-in"));
    assert!(!has(&rt, "server-tailscale-login"));
    // A report arriving again does not open anything.
    rt.update(|s, _| s.hosts[0].model.status = "Connected".into());
    settle(&mut rt);
    assert!(rt.state.opened_links.is_empty(), "never opened by itself");
    assert!(
        !page_text(&rt).contains("login.tailscale.com"),
        "the link is acted on, not printed"
    );
    if crate::app::platform::open::URL_SUPPORTED {
        tap(&mut rt, "server-tailscale-open-sign-in");
        assert_eq!(std::mem::take(&mut rt.state.opened_links), [LINK]);
    }
    tap(&mut rt, "server-tailscale-copy-sign-in");
    assert_eq!(clipboard.text().as_ref().map(|v| v.as_str()), Some(LINK));
    assert!(changes(&sent).is_empty(), "opening a link sends nothing");
}

#[test]
fn a_failed_browser_opener_never_shows_the_sign_in_token() {
    use crate::app::platform::open::LaunchUrlError;
    let _families = rune::text::with_families("Inter", "Inter");
    let failures: [fn() -> Result<(), LaunchUrlError>; 3] = [
        || {
            Err(LaunchUrlError::Io(std::io::Error::other(
                "xdg-open https://login.tailscale.com/a/1a2b3c failed",
            )))
        },
        || Err(LaunchUrlError::Io(std::io::ErrorKind::NotFound.into())),
        || Err(LaunchUrlError::Busy),
    ];
    for fails in failures {
        let mut ws = with_state("needs_login", false);
        reported(&mut ws).auth_url = Some(LINK.into());
        ws.url_opener_result = Some(fails);
        let clipboard = rune::clipboard::memory();
        let mut rt = open(ws, (1024., 700.));
        rt.use_clipboard(&clipboard);
        rt.update(|s, _| s.open_tailscale_sign_in());
        settle(&mut rt);
        assert!(rt.state.opened_links.is_empty());
        tap(&mut rt, "server-tailscale-copy-sign-in");
        assert_eq!(clipboard.text().as_ref().map(|v| v.as_str()), Some(LINK));
        let notices: Vec<String> = rt.state.notices.iter().map(|n| n.text.clone()).collect();
        assert!(
            notices
                .iter()
                .any(|n| n.starts_with("Couldn't open the Tailscale sign-in link")),
            "{notices:?}"
        );
        let page = page_text(&rt);
        for text in notices.iter().map(String::as_str).chain([page.as_str()]) {
            assert!(!text.contains("1a2b3c"), "{text}");
            assert!(!text.contains("login.tailscale.com"), "{text}");
        }
    }
}

#[test]
fn without_a_valid_link_get_sign_in_link_asks_rex_for_one() {
    let _families = rune::text::with_families("Inter", "Inter");
    for link in [
        None,
        Some("http://login.tailscale.com/a/1"),
        Some("javascript:alert(1)"),
        Some("file:///etc/passwd"),
        Some("https://user:pw@login.tailscale.com/a/1"),
        Some("https://login.tailscale.com/a/\u{202e}1"),
    ] {
        let mut ws = with_state("needs_login", false);
        reported(&mut ws).auth_url = link.map(str::to_owned);
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(!has(&rt, "server-tailscale-open-sign-in"), "{link:?}");
        assert!(!has(&rt, "server-tailscale-copy-sign-in"));
        rt.update(|s, _| s.open_tailscale_sign_in());
        assert!(rt.state.opened_links.is_empty());
        tap(&mut rt, "server-tailscale-login");
        assert_eq!(changes(&sent), [(4, TailscaleAction::Login)]);
        assert!(rt.state.opened_links.is_empty());
    }
    // Over HTTPS the link may still be offered, but Rex cannot be asked for one.
    let mut ws = with_state("needs_login", false);
    ws.settings.hosts[0].endpoint = "https://box.tail1234.ts.net".into();
    let sent = capture_host(&mut ws, 0);
    let mut rt = open(ws, (1024., 700.));
    assert!(!has(&rt, "server-tailscale-login"));
    assert!(shows(
        &rt,
        "Waiting for this server to offer a sign-in link."
    ));
    rt.update(|s, _| s.request_tailscale_sign_in());
    assert!(changes(&sent).is_empty());
}

#[test]
fn ineligible_hosts_say_why_and_never_send() {
    let _families = rune::text::with_families("Inter", "Inter");
    for (endpoint, connected, tailscale, why) in [
        (
            "https://box.tail1234.ts.net",
            true,
            true,
            Unmanaged::Endpoint,
        ),
        ("unix:///run/rex.sock", false, true, Unmanaged::Disconnected),
        ("unix:///run/rex.sock", true, false, Unmanaged::NotReported),
    ] {
        let mut ws = with_state("running", false);
        ws.settings.hosts[0].endpoint = endpoint.into();
        ws.hosts[0].model.connected = connected;
        if !tailscale && let Answer::Reported(p) = &mut ws.hosts[0].model.server_info.process {
            p.tailscale = None;
        }
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (640., 480.));
        assert!(shows(&rt, why.why()), "{endpoint}: {}", page_text(&rt));
        for key in [
            "server-tailscale-switch",
            "server-tailscale-sign-out",
            "server-tailscale-login",
        ] {
            assert!(!has(&rt, key), "{endpoint} {key}");
        }
        rt.update(|s, _| {
            s.toggle_tailscale();
            s.toggle_tailnet_members();
            s.request_tailscale_sign_in();
            s.sign_out_tailscale();
        });
        assert!(
            rt.state
                .panel
                .as_ref()
                .is_some_and(|_| on_settings(&rt.state))
        );
        assert!(changes(&sent).is_empty());
    }
}

#[test]
fn a_change_in_flight_holds_the_controls_and_outcomes_stay_on_the_page() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = with_state("running", false);
    ws.hosts[0].model.tailscale_in_flight = true;
    let sent = capture_host(&mut ws, 0);
    let mut rt = open(ws, (1024., 700.));
    assert!(shows(
        &rt,
        "Waiting for Rex to finish the last built-in Tailscale change."
    ));
    rt.update(|s, _| {
        s.toggle_tailscale();
        s.toggle_tailnet_members();
        s.sign_out_tailscale();
    });
    assert!(
        on_settings(&rt.state),
        "no confirmation while one is waiting"
    );
    assert!(changes(&sent).is_empty());
    for result in [
        "Done. Built-in Tailscale is running. Only the signed-in account may connect.",
        "Could not turn off built-in Tailscale: conflict: shutting down. Nothing was retried.",
    ] {
        rt.update(|s, _| {
            s.hosts[0].model.tailscale_in_flight = false;
            s.hosts[0].model.tailscale_result = Some(result.into());
        });
        settle(&mut rt);
        assert!(shows(&rt, &format!("Last Tailscale request: {result}")));
    }
}

#[test]
fn the_reported_error_shows_sanitized_once_tailscale_turned_itself_off() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = with_state("disabled", false);
    reported(&mut ws).error = Some("listener\u{1b}[2J failed:\n\u{202e}port in use".into());
    let mut rt = open(ws, (1024., 700.));
    assert!(
        shows(&rt, "listener[2J failed: port in use"),
        "{}",
        page_text(&rt)
    );
    rt.update(|s, _| {
        if let Answer::Reported(p) = &mut s.hosts[0].model.server_info.process {
            p.tailscale.as_mut().unwrap().state = "running".into();
        }
    });
    settle(&mut rt);
    assert!(
        !page_text(&rt).contains("port in use"),
        "only while it is off"
    );
}

#[test]
fn every_control_fits_the_minimum_window_and_search_finds_them() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = with_state("needs_login", false);
    reported(&mut ws).auth_url = Some(LINK.into());
    let mut rt = open(ws, (640., 480.));
    let mut keys = vec![
        "server-tailscale-switch",
        "server-tailscale-members",
        "server-tailscale-outbound-switch",
        "server-tailscale-copy-sign-in",
        "server-tailscale-sign-out",
    ];
    if crate::app::platform::open::URL_SUPPORTED {
        keys.push("server-tailscale-open-sign-in");
    }
    for key in keys {
        rt.update(|_, tx| tx.scroll_center(key));
        settle(&mut rt);
        let r = rect(&rt, key);
        assert!(
            r[0] >= 0. && r[1] >= 0. && r[0] + r[2] <= 640. && r[1] + r[3] <= 480.,
            "{key} at {r:?}"
        );
    }
    for (query, label) in [
        ("tailscale", "Built-in Tailscale"),
        ("tailnet members", "Allow tailnet members"),
        ("connect through", "Connect through this server's Tailscale"),
        ("sign in", "Sign in to Tailscale"),
        ("sign out", "Sign out of Tailscale…"),
    ] {
        rt.update(|s, _| {
            s.settings_nav.search = rune::TextEdit::new(query);
            s.settings_search_changed();
        });
        assert!(
            rt.state
                .settings_nav
                .hits()
                .iter()
                .any(|h| h.page == SettingsSection::Server && h.label == label),
            "{query}: {:?}",
            rt.state.settings_nav.hits()
        );
    }
}

#[test]
fn server_tailscale_draw() {
    let Some(mut camera) = Camera::new() else {
        return;
    };
    let fonts = crate::app::fonts::load("IBM Plex Mono", &[]);
    let _families = rune::text::with_families("Inter", "IBM Plex Mono");
    let size = if std::env::var_os("REX_M33_MINIMUM").is_some() {
        (640., 480.)
    } else {
        (1024., 700.)
    };
    let mut ws = with_state("needs_login", false);
    reported(&mut ws).auth_url = Some(LINK.into());
    ws.hosts[0].model.tailscale_result =
        Some("Done. Built-in Tailscale is waiting for a sign-in link. Only the signed-in account may connect.".into());
    prepare(&mut ws, size);
    let mut rt = Runtime::with_text(
        ws,
        page_view,
        size,
        Env::new(true, 1.),
        rune::text::TextSystem::new(fonts.files, fonts.families),
    );
    rt.on_key = Some(crate::app::input::on_key);
    settle(&mut rt);
    rt.update(|_, tx| tx.scroll_center("server-tailscale-members"));
    settle(&mut rt);
    camera.snap(&mut rt, "server-tailscale-sign-in");
    tap(&mut rt, "server-tailscale-switch");
    let dialog = rect(&rt, "settings-modal");
    let off = rect(&rt, "confirm-close");
    assert!(dialog[1] >= 0. && dialog[1] + dialog[3] <= size.1);
    assert!(off[1] + off[3] <= dialog[1] + dialog[3]);
    camera.snap(&mut rt, "server-tailscale-off-confirm");
}

/// The SSH fixture at `revision`, running with `outbound` as reported.
fn outbound_state(revision: u32, outbound: Option<bool>) -> Workspace {
    let mut ws = with_state("running", false);
    ws.hosts[0].model.protocol.api_revision = Some(revision);
    reported(&mut ws).outbound = outbound;
    ws
}

#[test]
fn connecting_through_this_servers_tailscale_is_one_switch_from_api_32() {
    let _families = rune::text::with_families("Inter", "Inter");
    const KEY: &str = "server-tailscale-outbound-switch";
    // Before API 32 it is shown, explained and inert.
    let mut ws = outbound_state(31, None);
    let sent = capture_host(&mut ws, 0);
    let mut rt = open(ws, (1024., 700.));
    assert!(shows(&rt, "Connect through this server's Tailscale"));
    assert!(shows(&rt, "Needs Rex API 32 or newer on this server."));
    tap(&mut rt, KEY);
    rt.update(|s, _| s.toggle_tailscale_outbound());
    assert!(changes(&sent).is_empty());
    // API 32 and newer: a report without `outbound` reads as off and turns on at once,
    // keeping member access, tagged device or not; on turns off.
    for (revision, outbound, tagged, expected) in [
        (32, None, false, true),
        (34, Some(false), false, true),
        (37, Some(true), false, false),
        (41, None, true, true),
        (46, Some(true), true, false),
    ] {
        let mut ws = outbound_state(revision, outbound);
        if tagged {
            reported(&mut ws).tags = vec!["tag:rex".into()];
            reported(&mut ws).allow_tailnet_members = true;
        }
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(
            page_text(&rt).contains("does not carry this client's connections"),
            "an SSH host's machine, not this client"
        );
        tap(&mut rt, KEY);
        assert_eq!(
            changes(&sent),
            [(4, TailscaleAction::SetOutbound { outbound: expected })],
            "API {revision} {outbound:?} tagged {tagged}"
        );
        assert!(on_settings(&rt.state), "no confirmation");
    }
}

#[test]
fn connecting_through_waits_for_a_fresh_report_an_idle_writer_and_tailscale_on() {
    let _families = rune::text::with_families("Inter", "Inter");
    for (case, words) in [
        ("disabled", "Applies while built-in Tailscale is on."),
        (
            "stale",
            "Waiting for Rex to report the latest built-in Tailscale change.",
        ),
        (
            "busy",
            "Waiting for Rex to finish the last built-in Tailscale change.",
        ),
        ("disconnected", "Available while this host is connected"),
        (
            "https",
            "Rex accepts built-in Tailscale changes only over its own Unix socket",
        ),
    ] {
        let mut ws = outbound_state(41, None);
        match case {
            "disabled" => reported(&mut ws).state = "disabled".into(),
            "stale" => ws.hosts[0].model.server_info.tailscale_stale = true,
            "busy" => ws.hosts[0].model.tailscale_in_flight = true,
            "disconnected" => {
                // A lost connection forgets its revision, not what Rex last reported.
                ws.hosts[0].model.connected = false;
                ws.hosts[0].model.protocol.api_revision = None;
            }
            _ => ws.settings.hosts[0].endpoint = "https://box.tail1234.ts.net".into(),
        }
        let sent = capture_host(&mut ws, 0);
        let mut rt = open(ws, (1024., 700.));
        assert!(page_text(&rt).contains(words), "{case}: {}", page_text(&rt));
        if matches!(case, "disconnected" | "https") {
            assert!(
                shows(
                    &rt,
                    "Whether programs on this server's machine connect out through it, as last reported."
                ),
                "{case}: {}",
                page_text(&rt)
            );
            assert!(!page_text(&rt).contains("Needs Rex API 32"), "{case}");
        }
        tap(&mut rt, "server-tailscale-outbound-switch");
        if case != "busy" {
            rt.update(|s, _| s.toggle_tailscale_outbound());
        }
        assert!(changes(&sent).is_empty(), "{case}");
    }
}

#[cfg(unix)]
#[test]
fn this_computers_server_says_rex_rune_connects_through_it() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = outbound_state(41, Some(true));
    ws.settings.hosts[0].endpoint = ws.home.endpoint.clone();
    let rt = open(ws, (640., 480.));
    assert!(
        page_text(&rt).contains("Rex Rune included"),
        "{}",
        page_text(&rt)
    );
    assert!(page_text(&rt).contains("each must also be in this server's host list"));
    let mut ws = outbound_state(41, Some(true));
    ws.settings.hosts[0].endpoint = "unix:///private/other.sock".into();
    let rt = open(ws, (640., 480.));
    assert!(
        page_text(&rt).contains("Programs on this server's machine")
            && !page_text(&rt).contains("Rex Rune included"),
        "another socket is not this computer's server"
    );
}

/// Where the relay is not available (Windows), this computer's server never offers it and
/// says what it says for any other server.
#[cfg(not(unix))]
#[test]
fn without_unix_sockets_nothing_is_offered_through_this_computers_server() {
    let _families = rune::text::with_families("Inter", "Inter");
    let mut ws = home_relay(41, Some(true));
    ws.publish_tailnet_relay();
    assert_eq!(ws.tailnet_relay.current(), None);
    assert_eq!(ws.tailnet_relay.owner(), None);
    assert_eq!(ws.relay_home(), None);
    let tailnet = "https://studio.tail1234.ts.net";
    assert!(ws.tailnet_relay.dial_for(tailnet).route(tailnet).is_none());
    let rt = open(home_relay(41, Some(true)), (640., 480.));
    assert!(!page_text(&rt).contains("Rex Rune included"));
}

/// The host on this user's own socket, connected on `revision` with built-in Tailscale
/// running and `outbound` as given.
fn home_relay(revision: u32, outbound: Option<bool>) -> Workspace {
    let mut ws = outbound_state(revision, outbound);
    ws.settings.hosts[0].endpoint = ws.home.endpoint.clone();
    ws.hosts[0].model.connection_epoch = 7;
    ws
}

#[cfg(unix)]
#[test]
fn only_this_computers_server_publishes_the_relay_and_only_while_it_may() {
    let mut ws = home_relay(34, Some(true));
    ws.publish_tailnet_relay();
    let relay = ws.tailnet_relay.current().expect("offered");
    assert_eq!(
        relay.socket_path,
        std::path::Path::new(ws.home.endpoint.strip_prefix("unix://").unwrap())
    );
    assert_eq!((relay.api_revision, relay.epoch), (34, 7));
    assert_eq!(ws.tailnet_relay.owner(), Some(ws.hosts[0].id));
    for (case, change) in [
        (
            "outbound off",
            (|ws: &mut Workspace| reported(ws).outbound = Some(false)) as fn(&mut Workspace),
        ),
        ("outbound left out", |ws| reported(ws).outbound = None),
        ("needs sign-in", |ws| {
            reported(ws).state = "needs_login".into()
        }),
        ("disabled", |ws| reported(ws).state = "disabled".into()),
        ("stale", |ws| {
            ws.hosts[0].model.server_info.tailscale_stale = true
        }),
        ("disconnected", |ws| ws.hosts[0].model.connected = false),
        ("API 31", |ws| {
            ws.hosts[0].model.protocol.api_revision = Some(31)
        }),
        ("not reported", |ws| {
            if let Answer::Reported(p) = &mut ws.hosts[0].model.server_info.process {
                p.tailscale = None;
            }
        }),
        ("another socket", |ws| {
            ws.settings.hosts[0].endpoint = "unix:///private/rex.sock".into()
        }),
        ("an SSH forward", |ws| {
            ws.settings.hosts[0].endpoint = "ssh://me@box/run/rex.sock".into()
        }),
        ("a shared row", |ws| {
            ws.settings.hosts[0].shared = Some(rex_rune::settings::SharedLink {
                id: "host:1".into(),
                from: "unix:///elsewhere".into(),
            })
        }),
    ] {
        let mut ws = home_relay(34, Some(true));
        ws.publish_tailnet_relay();
        assert!(ws.tailnet_relay.current().is_some());
        change(&mut ws);
        ws.publish_tailnet_relay();
        assert_eq!(ws.tailnet_relay.current(), None, "{case}");
        assert_eq!(ws.tailnet_relay.owner(), None, "{case}");
    }
    // A new connection publishes it again with its own epoch.
    ws.hosts[0].model.connection_epoch = 8;
    ws.publish_tailnet_relay();
    assert_eq!(ws.tailnet_relay.current().unwrap().epoch, 8);
}

#[cfg(unix)]
#[test]
fn removing_or_replacing_this_computers_host_withdraws_the_relay_at_once() {
    let mut ws = home_relay(41, Some(true));
    ws.publish_tailnet_relay();
    assert!(ws.tailnet_relay.current().is_some());
    let other = crate::app::workspace::HostId(ws.hosts[0].id.0 + 100);
    ws.tailnet_relay.forget(other);
    assert!(
        ws.tailnet_relay.current().is_some(),
        "another host leaving changes nothing"
    );
    let state = ws.hosts.remove(0);
    ws.forget_host(state);
    assert_eq!(ws.tailnet_relay.current(), None);
}

#[cfg(unix)]
#[test]
fn only_saved_tailnet_hosts_dial_through_the_relay() {
    let mut ws = home_relay(41, Some(true));
    ws.publish_tailnet_relay();
    let saved = ws.tailnet_relay.dial_for("https://studio.tail1234.ts.net");
    assert!(saved.route("https://studio.tail1234.ts.net").is_some());
    assert!(saved.route("https://example.com").is_none());
    assert!(
        saved
            .route("ssh://me@studio.tail1234.ts.net/run/rex.sock")
            .is_none()
    );
    // A host named only for this launch never has one, while saved hosts do.
    ws.tailnet_relay =
        crate::app::tailnet_relay::Relay::new(vec!["https://studio.tail1234.ts.net".into()]);
    ws.publish_tailnet_relay();
    assert!(ws.tailnet_relay.current().is_some());
    assert!(
        ws.tailnet_relay
            .dial_for("https://studio.tail1234.ts.net")
            .route("https://studio.tail1234.ts.net")
            .is_none()
    );
    assert!(
        ws.tailnet_relay
            .dial_for("https://other.tail1234.ts.net")
            .route("https://other.tail1234.ts.net")
            .is_some()
    );
}

#[cfg(unix)]
#[test]
fn a_host_named_only_at_launch_never_dials_through_the_relay() {
    let tailnet = "https://studio.tail1234.ts.net";
    for (args, env) in [
        (&["rex-rune", "--endpoint", tailnet][..], None),
        (&["rex-rune"][..], Some(tailnet)),
    ] {
        let scratch = crate::app::scratch::Folder::new("tailnet-launch");
        let path = scratch.join("workspace.json");
        let settings = Settings {
            hosts: vec![Host {
                label: "This computer".into(),
                endpoint: rex_rune::platform::local::default_socket_endpoint(),
                remote_control: false,
                prompts: true,
                pause_retries: false,
                collapsed: false,
                shell: None,
                shared: None,
            }],
            ..Settings::default()
        };
        let (mut ws, _) = offline_launch(args, settings, path, env);
        assert!(ws.settings.hosts.iter().any(|h| h.endpoint == tailnet));
        let home = ws.home_index().unwrap();
        ws.hosts[home].model = home_relay(41, Some(true)).hosts[0].model.clone();
        ws.publish_tailnet_relay();
        assert!(ws.tailnet_relay.current().is_some(), "{args:?} {env:?}");
        assert!(
            ws.tailnet_relay.dial_for(tailnet).route(tailnet).is_none(),
            "{args:?} {env:?}"
        );
        // The same name saved by the person on a later launch does.
        let saved = "https://other.tail1234.ts.net";
        assert!(ws.tailnet_relay.dial_for(saved).route(saved).is_some());
    }
}

#[cfg(unix)]
#[test]
fn this_computers_socket_named_only_at_launch_never_offers_the_relay() {
    let local = rex_rune::platform::local::default_socket_endpoint();
    let host = |endpoint: &str| Host {
        label: "A host".into(),
        endpoint: endpoint.into(),
        remote_control: false,
        prompts: true,
        pause_retries: false,
        collapsed: false,
        shell: None,
        shared: None,
    };
    let other = || vec![host("unix:///private/other.sock")];
    // (arguments, REX_SERVER, a settings file exists, its hosts, offers the relay)
    for (args, env, file, hosts, offers) in [
        (
            &["rex-rune", "--endpoint", &local][..],
            None,
            true,
            other(),
            false,
        ),
        (
            &["rex-rune"][..],
            Some(local.as_str()),
            true,
            other(),
            false,
        ),
        // First run: without a file the default host list is REX_SERVER's, not a saved one.
        (
            &["rex-rune"][..],
            Some(local.as_str()),
            false,
            vec![host(&local)],
            false,
        ),
        (
            &["rex-rune", "--endpoint", &local][..],
            None,
            false,
            vec![host(&local)],
            false,
        ),
        // Saved in the file, it offers it whichever way it was named.
        (
            &["rex-rune"][..],
            Some(local.as_str()),
            true,
            vec![host(&local)],
            true,
        ),
        (
            &["rex-rune", "--endpoint", &local][..],
            None,
            true,
            vec![host(&local)],
            true,
        ),
        // A first run that names nothing keeps its default host, as it always has.
        (&["rex-rune"][..], None, false, vec![host(&local)], true),
    ] {
        let scratch = crate::app::scratch::Folder::new("tailnet-home-launch");
        let path = scratch.join("workspace.json");
        if file {
            std::fs::write(&path, "{}").unwrap();
        }
        let settings = Settings {
            hosts,
            hosts_read: file,
            ..Settings::default()
        };
        let (mut ws, _) = offline_launch(args, settings, path, env);
        let home = ws.home_index().expect("this computer's socket is listed");
        ws.hosts[home].model = home_relay(41, Some(true)).hosts[0].model.clone();
        ws.active = home;
        ws.publish_tailnet_relay();
        let case = format!("{args:?} REX_SERVER={env:?} file={file}");
        assert_eq!(ws.tailnet_relay.current().is_some(), offers, "{case}");
        assert_eq!(ws.relay_home().is_some(), offers, "{case}");
    }
}

#[cfg(unix)]
#[test]
fn a_settings_file_without_hosts_leaves_rex_server_unsaved() {
    let local = rex_rune::platform::local::default_socket_endpoint();
    // Without `hosts` in the file the default list is this process's REX_SERVER's.
    if rex_rune::transport::local_endpoint() != local {
        return;
    }
    for args in [
        &["rex-rune"][..],
        &["rex-rune", "--endpoint", "unix:///private/o.sock"],
    ] {
        let scratch = crate::app::scratch::Folder::new("tailnet-no-hosts");
        let path = scratch.join("workspace.json");
        std::fs::write(&path, "{}").unwrap();
        let settings = Settings::load(&path).unwrap();
        assert!(!settings.hosts_read);
        let (mut ws, _) = offline_launch(args, settings, path, Some(&local));
        let home = ws
            .home_index()
            .expect("the default list has this computer's socket");
        ws.hosts[home].model = home_relay(41, Some(true)).hosts[0].model.clone();
        ws.publish_tailnet_relay();
        assert_eq!(ws.tailnet_relay.current(), None, "{args:?}");
        assert_eq!(ws.relay_home(), None, "{args:?}");
    }
    let scratch = crate::app::scratch::Folder::new("tailnet-hosts");
    let path = scratch.join("workspace.json");
    std::fs::write(
        &path,
        format!(r#"{{"hosts":[{{"label":"Here","endpoint":"{local}"}}]}}"#),
    )
    .unwrap();
    assert!(
        Settings::load(&path).unwrap().hosts_read,
        "saved hosts are read"
    );
}

#[cfg(unix)]
#[test]
fn linking_this_computers_socket_to_a_shared_row_withdraws_the_relay_at_once() {
    let mut ws = home_relay(41, Some(true));
    ws.publish_tailnet_relay();
    assert!(ws.tailnet_relay.current().is_some());
    ws.settings.hosts[0].shared = Some(rex_rune::settings::SharedLink {
        id: "host:1".into(),
        from: "unix:///elsewhere".into(),
    });
    ws.settings.sync_shared_hosts = true;
    let mut rt = runtime(ws);
    // Turning the shared list off unlinks every row: this computer's socket offers it again.
    rt.update(|s, tx| {
        s.publish_tailnet_relay();
        assert_eq!(s.tailnet_relay.current(), None);
        s.set_sync_shared_hosts(false, tx);
        assert!(s.tailnet_relay.current().is_some(), "republished on unlink");
    });
}
