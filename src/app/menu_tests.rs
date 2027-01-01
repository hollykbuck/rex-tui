//! Menu structure: groups and separators, destructive rows, the selection, and shortcut hints
//! and tooltips that follow the effective keymap.
use super::*;
use crate::app::{
    actions,
    keycaps::spell,
    theme::{MIDNIGHT, danger_on_popover, ink, muted_on_popover, rgb, selection, set_palette},
};
use rex_rune::keymap::Overrides;
use rune::ElementInfo;
use serde_json::json;

fn rebind(rt: &mut Runtime<Workspace>, value: serde_json::Value) {
    rt.update(|s, _| {
        s.settings.shortcut_file.overrides = Overrides::parse(&value);
        s.local_keymap = actions::resolve(&s.settings.shortcut_file.overrides);
        s.keymap_generation += 1;
    });
    settle(rt);
}

/// Long enough for colours to ease and for removed elements to leave.
fn settle(rt: &mut Runtime<Workspace>) {
    for _ in 0..60 {
        rt.frame(1. / 60.);
    }
}

fn element(rt: &Runtime<Workspace>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
}

fn help(rt: &Runtime<Workspace>, key: &str) -> String {
    element(rt, key).help.unwrap_or_default()
}

/// The separators drawn in the open menu.
fn separators(rt: &Runtime<Workspace>) -> usize {
    rt.elements()
        .iter()
        .filter(|e| !e.exiting && e.role == "separator")
        .count()
}

/// Each row of the open menu as (label, group, destructive).
fn rows(rt: &Runtime<Workspace>) -> Vec<(String, u8, bool)> {
    rt.state
        .entries()
        .into_iter()
        .map(|e| (e.label, e.section, e.danger))
        .collect()
}

/// A menu's groups never interleave, and its destructive rows are its last group, ending with
/// `close`: nothing else is in that group and nothing destructive is in another.
fn assert_structured(rt: &Runtime<Workspace>, menu: &str, close: &str) {
    let rows = rows(rt);
    assert!(
        rows.windows(2).all(|w| w[0].1 <= w[1].1),
        "{menu}: groups in order: {rows:?}"
    );
    let groups = rows
        .iter()
        .map(|r| r.1)
        .collect::<std::collections::BTreeSet<_>>();
    assert!(groups.len() > 1, "{menu}: more than one group");
    assert_eq!(
        separators(rt),
        groups.len() - 1,
        "{menu}: a line a boundary"
    );
    let (last, others) = rows.split_last().unwrap();
    assert_eq!((last.0.as_str(), last.2), (close, true), "{menu}: last row");
    assert!(
        others.iter().all(|r| r.2 == (r.1 == last.1)),
        "{menu}: the last group is the destructive rows and only them: {rows:?}"
    );
}

/// A label's colour once it has settled (colours ease between states).
fn label_color(rt: &mut Runtime<Workspace>, label: &str) -> rune::Color {
    settle(rt);
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some(label))
        .and_then(|e| e.text_color)
        .unwrap_or_else(|| panic!("no text {label}"))
}

#[test]
fn every_menu_separates_its_groups_and_ends_with_its_destructive_row() {
    set_palette(MIDNIGHT.clone());
    let (mut ws, _rx) = tabbed_workspace("split");
    ws.sidebar.toggle();
    ws.settings.hosts.push(Host {
        label: "other".into(),
        endpoint: "unix:///nonexistent/rex-test-other.sock".into(),
        remote_control: false,
        prompts: true,
        pause_retries: false,
        collapsed: false,
        shell: None,
        shared: None,
    });
    ws.hosts[0].model.sessions = vec![session("s"), session("next")];
    let mut rt = runtime(ws);

    rt.update(|s, _| s.pane_menu("block:b".into(), Some((300., 200.))));
    rt.frame(1. / 60.);
    assert_structured(&rt, "pane", "Close pane…");
    assert_eq!(
        rows(&rt).iter().map(|r| r.1).collect::<Vec<_>>(),
        [0, 0, 0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 4],
        "clipboard, layout (four sides and Zoom), the pane itself, its terminal, Close"
    );
    assert_eq!(
        label_color(&mut rt, "Close pane…"),
        rgb(danger_on_popover())
    );
    assert_popup_shadow(&rt, "menu-surface", "menu-content");
    assert_eq!(label_color(&mut rt, "Split right"), rgb(ink()));
    press(&mut rt, Key::Escape);

    secondary_click(&mut rt, "tab:split");
    assert_structured(&rt, "tab", "Close tab…");
    assert_eq!(label_color(&mut rt, "Close tab…"), rgb(danger_on_popover()));
    assert_eq!(
        label_color(&mut rt, "Close other tabs…"),
        rgb(danger_on_popover())
    );
    press(&mut rt, Key::Escape);

    secondary_click(&mut rt, "session:0:next");
    assert_structured(&rt, "session", "Close session…");
    assert_eq!(
        label_color(&mut rt, "Close session…"),
        rgb(danger_on_popover())
    );
    press(&mut rt, Key::Escape);

    secondary_click(&mut rt, "host:0");
    assert_structured(&rt, "host", "Remove host…");
    assert_eq!(
        label_color(&mut rt, "Remove host…"),
        rgb(danger_on_popover())
    );
    press(&mut rt, Key::Escape);
    assert_eq!(separators(&rt), 0, "a closed menu leaves no line behind");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_destructive_row_that_cannot_run_is_muted_not_red() {
    set_palette(MIDNIGHT.clone());
    let mut ws = workspace();
    ws.sidebar.toggle();
    ws.hosts[0].model.connected = true;
    let mut rt = runtime(ws);
    secondary_click(&mut rt, "host:0");
    let remove = rt.state.entries().pop().unwrap();
    assert_eq!(
        (remove.label.as_str(), remove.danger, remove.enabled),
        ("Remove host…", true, false),
        "the only host cannot be removed"
    );
    assert_eq!(
        label_color(&mut rt, "Remove host…"),
        rgb(muted_on_popover())
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn commands_keep_destructive_rows_last_and_a_filtered_list_is_flat() {
    let (ws, _rx) = tabbed_workspace("split");
    let mut rt = runtime(ws);
    rt.update(|s, _| s.picker(false));
    rt.frame(1. / 60.);
    let entries = rt.state.entries();
    let destructive: Vec<&str> = entries
        .iter()
        .filter(|e| e.danger)
        .map(|e| e.label.as_str())
        .collect();
    assert_eq!(
        destructive,
        [
            "Close session…",
            "Close other tabs…",
            "Close tab…",
            "Close pane or tab…",
            "Close other panes…",
            "Close pane…",
            "Close floating layer…",
            "Stop server…",
            "Remove host test-0…",
        ]
    );
    // Under each heading the rows that end something come last, after a hairline, and no
    // group interleaves its sections.
    let mut headings: Vec<&str> = Vec::new();
    for entry in &entries {
        if headings.last() != Some(&entry.group.as_str()) {
            headings.push(&entry.group);
        }
    }
    let mut lines = 0;
    for heading in headings {
        let group: Vec<_> = entries.iter().filter(|e| e.group == heading).collect();
        assert!(
            group.windows(2).all(|w| w[0].section <= w[1].section),
            "{heading}: sections in order"
        );
        let ends = group.last().unwrap().section;
        assert!(
            group
                .iter()
                .all(|e| e.danger == (e.danger && e.section == ends)),
            "{heading}: destructive rows are the last section"
        );
        if group.iter().any(|e| e.danger) {
            assert!(
                group.iter().all(|e| e.danger == (e.section == ends)),
                "{heading}: and nothing else is in it"
            );
        }
        lines += group
            .windows(2)
            .filter(|w| w[0].section != w[1].section)
            .count();
    }
    // A line a boundary inside a group; none across a group header.
    assert_eq!(separators(&rt), lines);
    assert!(lines >= 9, "session, tab, host and the pane's six: {lines}");

    rt.update(|s, _| {
        s.panel.as_mut().unwrap().inputs[0].text = "pane".into();
        s.query_changed();
    });
    rt.frame(1. / 60.);
    let labels: Vec<String> = rt.state.entries().into_iter().map(|e| e.label).collect();
    assert!(
        labels.contains(&"Zoom pane".to_owned()) && labels.contains(&"Close pane…".to_owned()),
        "matches from several groups: {labels:?}"
    );
    assert_eq!(separators(&rt), 0, "matches are a flat list");
    assert_eq!(
        label_color(&mut rt, "Close pane…"),
        rgb(danger_on_popover()),
        "still destructive"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_selected_row_is_tinted_and_outlined_and_a_destructive_one_in_danger() {
    set_palette(MIDNIGHT.clone());
    let (ws, _rx) = tabbed_workspace("split");
    let mut rt = runtime(ws);
    rt.update(|s, _| s.pane_menu("block:b".into(), Some((300., 200.))));
    for _ in 0..30 {
        rt.frame(1. / 60.);
    }
    let highlights = |rt: &Runtime<Workspace>, destructive: bool| {
        let row = element(
            rt,
            &format!("entry:{}", rt.state.panel.as_ref().unwrap().selected),
        );
        rt.elements()
            .into_iter()
            .filter(|e| !e.exiting && e.fill == selection(destructive).0)
            .inspect(|e| assert_eq!(e.rect, row.rect, "the highlight covers its row"))
            .count()
    };
    let (fill, outline) = selection(false);
    assert!(
        fill.a > 0. && outline.a > fill.a,
        "a tint under a stronger outline"
    );
    assert_ne!(fill, selection(true).0);
    assert_eq!(highlights(&rt, false), 1, "one selected row");
    assert_eq!(highlights(&rt, true), 0);

    let close = rt
        .state
        .entries()
        .iter()
        .position(|e| e.label == "Close pane…")
        .unwrap();
    rt.update(|s, _| s.panel.as_mut().unwrap().selected = close);
    for _ in 0..60 {
        rt.frame(1. / 60.);
    }
    assert_eq!(
        highlights(&rt, true),
        1,
        "the destructive row selects in danger"
    );
    assert_eq!(highlights(&rt, false), 0);
    assert_eq!(
        label_color(&mut rt, "Close pane…"),
        rgb(ink()),
        "on its tint the label is ink"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn hints_end_on_one_line_with_or_without_a_chevron() {
    for revision in [12, 13] {
        let (mut ws, _rx) = tabbed_workspace("split");
        ws.hosts[0].model.protocol.api_revision = Some(revision);
        ws.hosts[0].model.views.get_mut("s").unwrap().windows[1].layers[0].layer_id =
            Some("tiled".into());
        let mut rt = runtime(ws);
        rt.update(|s, _| s.pane_menu("block:b".into(), Some((300., 200.))));
        settle(&mut rt);
        let entries = rt.state.entries();
        let right = |key: String| {
            let r = element(&rt, &key).rect;
            r[0] + r[2]
        };
        let edges: Vec<f32> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.keys.is_empty())
            .map(|(i, _)| right(format!("entry:{i}:keys")))
            .collect();
        assert!(
            edges.len() >= 4,
            "split, split, zoom and reconnect are bound"
        );
        assert!(
            edges.iter().all(|e| (e - edges[0]).abs() < 0.01),
            "{edges:?}"
        );
        // Only the API 13 menu has a Floating layer submenu.
        let rename = entries.iter().position(|e| e.followup).unwrap();
        let row = element(&rt, &format!("entry:{rename}")).rect;
        let inset = row[0] + row[2] - edges[0];
        let expected = if revision == 13 {
            9. + 8. + crate::app::widgets::CHEVRON_COLUMN
        } else {
            9.
        };
        assert!(
            (inset - expected).abs() < 0.1,
            "revision {revision}: {inset}"
        );
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

#[test]
fn tooltips_and_hints_follow_a_rebound_or_removed_shortcut() {
    let (mut ws, _rx) = tabbed_workspace("single");
    ws.sidebar.toggle();
    let mut rt = runtime(ws);
    assert_eq!(
        help(&rt, "identity"),
        "Choose session · test-0 · Switch session · Ctrl K"
    );
    assert_eq!(help(&rt, "toggle-sidebar"), "Toggle sidebar · Ctrl Shift B");
    assert_eq!(
        help(&rt, "commands"),
        "Commands, sessions and tabs · Ctrl Shift P"
    );
    assert_eq!(help(&rt, "new-tab"), "New tab · Ctrl Shift T");
    assert_eq!(help(&rt, "settings"), "Settings · Ctrl ,");
    assert_eq!(element_text(&rt, "session-search-keys"), ["Ctrl", "K"]);

    rebind(
        &mut rt,
        json!([
            {"keys":"ctrl+k","action":null},
            {"keys":"ctrl+j","action":"session.switch"},
            {"keys":"ctrl+shift+t","action":null},
            {"keys":"ctrl+b>c","action":"client.tab.new"},
            {"keys":"ctrl+shift+p","action":null}
        ]),
    );
    assert_eq!(
        help(&rt, "identity"),
        "Choose session · test-0 · Switch session · Ctrl J"
    );
    assert_eq!(element_text(&rt, "session-search-keys"), ["Ctrl", "J"]);
    assert_eq!(help(&rt, "new-tab"), "New tab · Ctrl B, C");
    assert_eq!(
        help(&rt, "commands"),
        "Commands, sessions and tabs",
        "an unbound action names no key"
    );
    assert_eq!(
        element(&rt, "commands").label.as_deref(),
        Some("Commands"),
        "the accessible name never carried the key"
    );

    // The same keys in the switcher's rows and Commands, as keycaps.
    rt.update(|s, _| s.picker(false));
    rt.frame(1. / 60.);
    let entries = rt.state.entries();
    let switch = entries
        .iter()
        .position(|e| e.label == "Switch session…")
        .unwrap();
    assert_eq!(entries[switch].keys, [["Ctrl", "J"]]);
    assert_eq!(entries[switch].detail, spell(&entries[switch].keys));
    assert_eq!(
        element_text(&rt, &format!("entry:{switch}:keys")),
        ["Ctrl", "J"]
    );
    let tab = entries.iter().position(|e| e.label == "New tab").unwrap();
    assert_eq!(
        element_text(&rt, &format!("entry:{tab}:keys")),
        ["Ctrl", "B", "then", "C"],
        "a sequence reads in order"
    );
    press(&mut rt, Key::Escape);

    rebind(&mut rt, json!([{"keys":"ctrl+k","action":null}]));
    assert_eq!(
        help(&rt, "identity"),
        "Choose session · test-0 · Switch session"
    );
    assert!(
        element_text(&rt, "session-search-keys").is_empty(),
        "no hint for an unbound switcher"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_empty_workspace_names_the_switchers_key_only_while_it_has_one() {
    let mut ws = workspace();
    ws.hosts[0].model.connected = true;
    ws.hosts[0].model.sessions = vec![session("a")];
    let mut rt = runtime(ws);
    assert!(shown(
        &rt,
        "Select a session in the sidebar or press Ctrl K."
    ));
    rebind(&mut rt, json!([{"keys":"ctrl+k","action":null}]));
    assert!(shown(&rt, "Select a session in the sidebar."));
    rt.update(|s, _| s.set_tab_position(rex_rune::settings::TabPosition::ByState));
    rebind(
        &mut rt,
        json!([{"keys":"ctrl+k","action":null},{"keys":"ctrl+j","action":"session.switch"}]),
    );
    assert!(shown(
        &rt,
        "Select a terminal in the sidebar or press Ctrl J."
    ));
    let chord = KeyEvent {
        key: Key::Command('j'),
        mods: Mods {
            ctrl: true,
            ..Mods::default()
        },
    };
    rt.key(chord.clone());
    settle(&mut rt);
    assert!(matches!(
        rt.state.panel.as_ref().unwrap().kind,
        PanelKind::Terminals
    ));
    rt.update(|s, tx| {
        s.close_panel(tx);
        s.toggle_sidebar();
    });
    settle(&mut rt);
    rt.key(chord);
    settle(&mut rt);
    assert!(matches!(
        rt.state.panel.as_ref().unwrap().kind,
        PanelKind::Picker(true)
    ));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_hint_spells_chords_and_sequences_one_way() {
    let caps = |keys: &[&[&str]]| -> Vec<Vec<String>> {
        keys.iter()
            .map(|chord| chord.iter().map(|k| (*k).to_owned()).collect())
            .collect()
    };
    assert_eq!(spell(&[]), "");
    assert_eq!(spell(&caps(&[&["Ctrl", "Shift", "D"]])), "Ctrl Shift D");
    assert_eq!(spell(&caps(&[&["Ctrl", "B"], &["C"]])), "Ctrl B, C");

    let (mut ws, _rx) = tabbed_workspace("single");
    let null = serde_json::Value::Null;
    assert_eq!(ws.shortcut_chords("session.switch", &null), [["Ctrl", "K"]]);
    assert_eq!(
        ws.shortcut_chords("pane.split", &json!({"direction":"down"})),
        [["Ctrl", "Alt", "D"]]
    );
    assert!(
        ws.shortcut_chords("pane.split", &null).is_empty(),
        "arguments must match"
    );
    assert!(ws.shortcut_chords("no.such.action", &null).is_empty());
    assert_eq!(ws.shortcut_help("Zoom", "no.such.action"), "Zoom");
    ws.settings.shortcut_file.overrides =
        Overrides::parse(&json!([{"keys":"ctrl+b>c","action":"session.switch"}]));
    ws.local_keymap = actions::resolve(&ws.settings.shortcut_file.overrides);
    ws.keymap_generation += 1;
    assert_eq!(
        ws.shortcut_chords("session.switch", &null),
        [vec!["Ctrl", "B"], vec!["C"]],
        "an override is tried before the default"
    );
    std::fs::remove_file(&ws.settings_path).ok();
}

#[test]
fn commands_align_pointer_hints_and_clamp_at_the_window_edge() {
    for size in [(640., 480.), (1280., 800.)] {
        let (mut ws, _host) = tabbed_workspace("split");
        ws.hosts[0].model.protocol.api_revision = Some(21);
        ws.viewport = [size.0, size.1];
        ws.picker(false);
        let mut rt = polled_runtime_at(ws, size);
        settle(&mut rt);
        let surface = element(&rt, "menu-surface").rect;
        assert_eq!(surface[2], 420.);
        assert!(
            surface[3] <= 500. && surface[1] + surface[3] <= size.1 - 8.,
            "{surface:?}"
        );
        assert_eq!(element(&rt, "popup-search-well").rect[3], 34.);
        let entries = rt.state.entries();
        let key = entries
            .iter()
            .position(|entry| !entry.keys.is_empty())
            .unwrap();
        let right = |rect: [f32; 4]| rect[0] + rect[2];
        let edge = right(element(&rt, &format!("entry:{key}:keys")).rect);
        for hint in ["Mouse Back", "Mouse Forward"] {
            let words = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && e.text.as_deref() == Some(hint))
                .unwrap();
            assert!(
                (right(words.rect) - edge).abs() < 0.1,
                "{hint} {:?} should end at {edge}",
                words.rect
            );
        }
        rt.ime(rune::Ime::Commit("Undo close".into()));
        settle(&mut rt);
        let undo = rt
            .state
            .entries()
            .iter()
            .position(|e| e.id.as_deref() == Some(actions::UNDO_CLOSE))
            .unwrap();
        assert!(
            element_text(&rt, &format!("entry:{undo}"))
                .iter()
                .any(|text| text.starts_with("Last restorable close on "))
        );
        press(&mut rt, Key::Escape);
        rt.update(|s, _| s.pane_menu("block:b".into(), Some((size.0, size.1))));
        settle(&mut rt);
        let [x, y, w, h] = element(&rt, "menu-surface").rect;
        assert!((200. ..=260.).contains(&w));
        assert!(
            x >= 8. && y >= 8. && x + w <= size.0 - 8. && y + h <= size.1 - 8.,
            "{x} {y} {w} {h}"
        );
        assert_eq!(element(&rt, "menu-title-rule").rect[3], 1.);
    }
}

#[test]
fn move_pane_names_its_target_and_offers_immediate_destinations() {
    let (mut ws, rx) = tabbed_workspace("split");
    assert!(actions::run(
        &mut ws,
        "pane.move_to_tab",
        &serde_json::Value::Null,
        &mut rune::Tx::default()
    ));
    let pane = &ws.panel.as_ref().unwrap().target.as_ref().unwrap().name;
    let title = format!("Move {pane} to tab");
    let mut rt = runtime_at(ws, (640., 480.));
    settle(&mut rt);
    assert_eq!(element_text(&rt, "menu-title"), [title]);
    assert!(!rt.state.entries()[0].followup);
    click(&mut rt, "entry:0");
    let sent = requests(&rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "session.move_block");
    assert_eq!(sent[0].2["block_id"], "block:b");
}

#[test]
fn host_pickers_expose_status_and_keep_offline_creation_disabled() {
    let mut ws = workspace_hosts(2);
    ws.hosts[0].model.connected = true;
    ws.settings.hosts[0].label = "Local".into();
    ws.settings.hosts[1].label = "Build host".into();
    ws.settings.hosts[1].endpoint = "ssh://build".into();
    ws.open_panel(PanelKind::Hosts(String::new()), "Choose host", &[]);
    let mut rt = runtime_at(ws, (640., 480.));
    settle(&mut rt);
    assert!(element_text(&rt, "entry:0").contains(&rt.state.settings.hosts[0].endpoint));
    assert!(element_text(&rt, "entry:1").iter().any(|s| s == "Offline"));
    assert!(!rt.state.entries()[1].enabled);
    press(&mut rt, Key::Escape);
    rt.update(|s, tx| {
        actions::run(s, "client.host.switch", &serde_json::Value::Null, tx);
    });
    settle(&mut rt);
    rt.ime(rune::Ime::Commit("bui".into()));
    settle(&mut rt);
    let entries = rt.state.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].label, "Build host");
    assert_eq!(entries[0].detail, "Offline");
    assert!(entries[0].enabled);
}
