//! Modal overlays and popup action helpers (session picker, host switcher, server panel, settings, help, tab menu, close confirm).
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, List, ListItem, ListState, Paragraph},
};
use rex_rune::{
    connection::{HostCommand, HostConnection},
    hosts::canonical_endpoint,
    settings::terminal::CursorStyle as RexCursorStyle,
};
use serde_json::json;

use crate::{
    input::new_tab,
    snapshot::Snapshot,
    state::{
        CloseConfirm, HostSwitcherState, ServerPanelState, SettingsModalState, TabMenuState,
        TuiState,
    },
    theme::{ThemePickerKind, TuiTheme, filtered_theme_entries, terminal_theme_label},
    ui::{centered_rect, modal_block},
};

#[derive(Clone, Copy)]
pub(crate) enum ServerAction {
    InfoOnly,
    ReloadConfig,
    ToggleTailscale,
    ToggleTailnetMembers,
    ToggleOutbound,
    TailscaleLogin,
    OpenPairing,
    ClosePairing,
    StopServer,
}

fn list_highlight_style(theme: &TuiTheme) -> Style {
    Style::default()
        .fg(theme.on_accent)
        .bg(theme.accent)
        .add_modifier(Modifier::BOLD)
}

pub(crate) fn render_session_picker(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    picker_state: &mut ListState,
    theme: &TuiTheme,
    area: Rect,
) {
    let width = area.width.min(56).max(24);
    let height = area.height.min((snap.sessions.len() as u16 + 4).max(6));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = snap
        .sessions
        .iter()
        .map(|s| {
            let mark = if snap.session_id.as_deref() == Some(s.id.as_str()) {
                "* "
            } else {
                "  "
            };
            ListItem::new(format!("{mark}{}", s.label))
        })
        .collect();

    let list = List::new(items)
        .block(
            modal_block(
                " Sessions (Enter: switch, c: new, Esc: close) ",
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, popup, picker_state);
}

pub(crate) fn render_host_switcher(
    f: &mut ratatui::Frame<'_>,
    switcher: &mut HostSwitcherState,
    current_endpoint: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(edit) = &switcher.edit {
        let popup = centered_rect(area, area.width.min(68).max(34), 9);
        f.render_widget(Clear, popup);
        let marker = |idx: usize| -> &'static str {
            if edit.field == idx {
                if edit.editing_text { "> " } else { "* " }
            } else {
                "  "
            }
        };
        let shell_disp = if edit.shell.is_empty() {
            "(default)"
        } else {
            edit.shell.as_str()
        };
        let lines = vec![
            Line::from(format!("{}Label:          {}", marker(0), edit.label)),
            Line::from(format!("{}Endpoint:       {}", marker(1), edit.endpoint)),
            Line::from(format!("{}Default Shell:  {}", marker(2), shell_disp)),
            Line::from(format!(
                "{}Remote Control: {}",
                marker(3),
                if edit.remote_control { "on" } else { "off" }
            )),
            Line::from(format!(
                "{}Prompts:        {}",
                marker(4),
                if edit.prompts { "on" } else { "off" }
            )),
            Line::from(""),
            Line::from(Span::styled(
                if edit.editing_text {
                    "Type text   Enter: confirm field   Esc: stop editing"
                } else {
                    "j/k: field   Enter/Space: edit/toggle   s: save   Esc: cancel"
                },
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(lines).block(
            modal_block(" Edit Host ", theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    if let Some(input) = &switcher.custom_input {
        let popup = centered_rect(area, area.width.min(68).max(32), 5);
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(format!("> {input}_")),
            Line::from(Span::styled(
                "Enter: connect (https://, ssh://, unix://, npipe://)   Esc: back",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            modal_block(" Connect to Endpoint ", theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let width = area.width.min(72).max(32);
    let height = area.height.min((switcher.hosts.len() as u16 + 4).max(6));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let active_canon = canonical_endpoint(current_endpoint);
    let items: Vec<ListItem> = switcher
        .hosts
        .iter()
        .map(|h| {
            let mark = if canonical_endpoint(&h.endpoint) == active_canon {
                "* "
            } else {
                "  "
            };
            ListItem::new(format!("{mark}{:<16} [{}]  {}", h.label, h.source, h.endpoint))
        })
        .collect();

    let list = List::new(items)
        .block(
            modal_block(
                " Hosts (Enter: switch, a: add, e: edit, d: del, p: sync, Esc: close) ",
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, popup, &mut switcher.list);
}

pub(crate) fn render_tab_menu(
    f: &mut ratatui::Frame<'_>,
    menu: &mut TabMenuState,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(buf) = &menu.renaming {
        let popup = centered_rect(area, area.width.min(48).max(26), 5);
        menu.popup = popup;
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("> {buf}_"),
                Style::default().fg(theme.ink),
            )),
            Line::from(Span::styled(
                "Enter: save   Esc: cancel",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            modal_block(format!(" Rename \"{}\" ", menu.label), theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let items = vec![
        ListItem::new("  Switch to Tab"),
        ListItem::new("  Rename Tab"),
        ListItem::new("  New Tab"),
        ListItem::new("  Close Tab"),
    ];
    let width = 24u16.min(area.width);
    let height = (items.len() as u16 + 2).min(area.height);
    let x = menu.anchor_x.min(area.right().saturating_sub(width));
    let y = menu
        .anchor_y
        .saturating_sub(height)
        .max(area.y)
        .min(area.bottom().saturating_sub(height));
    let popup = Rect::new(x, y, width, height);
    menu.popup = popup;
    f.render_widget(Clear, popup);

    let list = List::new(items)
        .block(
            modal_block(format!(" {} ", menu.label), theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, popup, &mut menu.list);
}

pub(crate) fn server_panel_items(snap: &Snapshot) -> Vec<(String, ServerAction)> {
    let mut items = Vec::new();
    let build = snap.server.server_info.build.reported();
    let proc_info = snap.server.server_info.process.reported();

    let version_str = build
        .and_then(|b| b.rex_version.as_deref())
        .unwrap_or("unknown");
    let platform_str = build
        .and_then(|b| b.platform.as_deref())
        .unwrap_or("-");
    items.push((
        format!("Version: {version_str} ({platform_str})"),
        ServerAction::InfoOnly,
    ));

    let pid_str = proc_info
        .and_then(|p| p.pid)
        .map_or_else(|| "-".into(), |p| p.to_string());
    let listeners = proc_info.map_or(0, |p| p.listeners.len());
    items.push((
        format!("PID: {pid_str}   Listeners: {listeners}   Epoch: {}", snap.server.epoch),
        ServerAction::InfoOnly,
    ));

    items.push(("Reload Server Config".into(), ServerAction::ReloadConfig));

    if let Some(ts) = proc_info.and_then(|p| p.tailscale.as_ref()) {
        let busy = if snap.server.tailscale_in_flight {
            " (busy...)"
        } else {
            ""
        };
        items.push((
            format!("Tailscale: {}{busy}  [toggle on/off]", ts.state),
            ServerAction::ToggleTailscale,
        ));
        if let Some(dns) = ts.dns_name.as_deref() {
            items.push((format!("  DNS: {dns}"), ServerAction::InfoOnly));
        }
        items.push((
            format!(
                "  Tailnet Members: {}",
                if ts.allow_tailnet_members { "allowed" } else { "owner-only" }
            ),
            ServerAction::ToggleTailnetMembers,
        ));
        if let Some(outbound) = ts.outbound {
            items.push((
                format!("  Outbound Proxy: {}", if outbound { "on" } else { "off" }),
                ServerAction::ToggleOutbound,
            ));
        }
        if ts.state == "needs_login" || ts.auth_url.is_some() {
            let suffix = ts.auth_url.as_deref().unwrap_or("request login link");
            items.push((
                format!("  Tailscale Login: {suffix}"),
                ServerAction::TailscaleLogin,
            ));
        }
    } else {
        items.push((
            "Tailscale: unavailable on this connection".into(),
            ServerAction::InfoOnly,
        ));
    }

    if proc_info.and_then(|p| p.pairing.as_ref()).is_some() {
        if snap.server.pairing_active {
            items.push(("Pairing Active (show QR)".into(), ServerAction::OpenPairing));
            items.push(("Close Pairing".into(), ServerAction::ClosePairing));
        } else {
            items.push((
                if snap.server.pairing_in_flight {
                    "Open Device Pairing (opening...)".into()
                } else {
                    "Open Device Pairing (QR)".into()
                },
                ServerAction::OpenPairing,
            ));
        }
    }

    if let Some(res) = &snap.server.tailscale_result {
        items.push((format!("  Tailscale Note: {res}"), ServerAction::InfoOnly));
    }
    if let Some(res) = &snap.server.pairing_result {
        items.push((format!("  Pairing Note: {res}"), ServerAction::InfoOnly));
    }

    items.push(("Stop Rex Server".into(), ServerAction::StopServer));
    items
}

pub(crate) fn render_server_panel(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    panel: &mut ServerPanelState,
    host_label: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    if panel.show_qr && !snap.server.pairing_qr_lines.is_empty() {
        let qr_w = snap
            .server
            .pairing_qr_lines
            .first()
            .map_or(20, |l| l.chars().count()) as u16;
        let width = area.width.min(qr_w + 6).max(32);
        let height = area
            .height
            .min(snap.server.pairing_qr_lines.len() as u16 + 6)
            .max(10);
        let popup = centered_rect(area, width, height);
        f.render_widget(Clear, popup);
        let lines: Vec<Line> = snap
            .server
            .pairing_qr_lines
            .iter()
            .map(|l| Line::from(format!("  {l}")))
            .collect();
        let dialog = Paragraph::new(lines).block(
            modal_block(" Device Pairing QR (Esc: back) ", theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    if panel.confirm_stop {
        let popup = centered_rect(area, area.width.min(48).max(30), 5);
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("Stop Rex server on {host_label}?"),
                Style::default().add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "y / Enter: stop server   n / Esc: cancel",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            modal_block(" Confirm Stop Server ", theme.danger, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let rows = server_panel_items(snap);
    let width = area.width.min(76).max(40);
    let height = area.height.min((rows.len() as u16 + 4).max(10));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = rows
        .into_iter()
        .map(|(text, _)| ListItem::new(format!("  {text}")))
        .collect();

    let title = format!(" Server: {host_label} (Enter: action, q/Esc: close) ");
    let list = List::new(items)
        .block(
            modal_block(title, theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, popup, &mut panel.list);
}

pub(crate) fn execute_tab_menu_action(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    menu: TabMenuState,
    idx: usize,
) {
    match idx {
        0 => {
            let _ = host.commands.send(HostCommand::Request {
                method: "session.focus_window".into(),
                payload: json!({"session_id": menu.session, "window_id": menu.window}),
            });
        }
        1 => {
            let label = menu.label.clone();
            state.tab_menu = Some(TabMenuState {
                renaming: Some(label),
                ..menu
            });
        }
        2 => {
            new_tab(host, snap);
        }
        3 => {
            state.confirm_close = Some(CloseConfirm::Tab {
                session: menu.session,
                window: menu.window,
                label: menu.label,
            });
        }
        _ => {}
    }
}

pub(crate) fn open_tab_menu(
    state: &mut TuiState,
    session: String,
    window: String,
    label: String,
    x: u16,
    y: u16,
) {
    let mut list = ListState::default();
    list.select(Some(0));
    state.tab_menu = Some(TabMenuState {
        session,
        window,
        label,
        anchor_x: x,
        anchor_y: y,
        popup: Rect::default(),
        list,
        renaming: None,
    });
}

pub(crate) fn settings_rows(state: &TuiState) -> Vec<(&'static str, String, &'static str)> {
    let cursor_style = match state.settings.terminal.cursor_style {
        RexCursorStyle::Block => "block",
        RexCursorStyle::Bar => "bar",
        RexCursorStyle::Underline => "underline",
    };
    vec![
        ("Prefix Key", state.prefix.label.clone(), "tui.json"),
        (
            "Mouse Capture",
            if state.tui_config.mouse_capture { "on" } else { "off" }.into(),
            "tui.json",
        ),
        (
            "Scroll Step",
            format!("{} lines", state.tui_config.scroll_step),
            "tui.json",
        ),
        (
            "Status Bar",
            if state.tui_config.show_status_bar {
                "visible"
            } else {
                "auto-hide"
            }
            .into(),
            "tui.json",
        ),
        (
            "Sidebar",
            if state.settings.sidebar_open {
                "open"
            } else {
                "closed"
            }
            .into(),
            "workspace.json",
        ),
        (
            "Sync Shared Hosts",
            if state.settings.sync_shared_hosts { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Local Rex Config",
            if state.settings.local_rex_config { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Generated Titles",
            if state.settings.generated_titles { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Agent Session Naming",
            if state.settings.agent_session_naming {
                "on"
            } else {
                "off"
            }
            .into(),
            "workspace.json",
        ),
        (
            "Force Cursor Style",
            if state.settings.terminal.cursor_force {
                "on"
            } else {
                "off"
            }
            .into(),
            "workspace.json",
        ),
        ("Cursor Style", cursor_style.into(), "workspace.json"),
        (
            "Chrome Theme",
            state.settings.chrome_theme.name().to_string(),
            "workspace.json",
        ),
        (
            "Terminal Theme",
            terminal_theme_label(&state.settings.terminal_theme),
            "workspace.json",
        ),
        (
            "Toast Delivery",
            state.tui_config.toast_delivery.label().to_string(),
            "tui.json",
        ),
        (
            "Toast Position",
            state.tui_config.toast_position.label().to_string(),
            "tui.json",
        ),
        (
            "Toast Duration",
            format!("{}s", state.tui_config.toast_seconds),
            "tui.json",
        ),
        (
            "Sound Mode",
            state.tui_config.sound_mode.label().to_string(),
            "tui.json",
        ),
        (
            "Play Sounds",
            if state.settings.notifications.play_sounds { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "System Notifications",
            if state.settings.notifications.system_notifications { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Show in Tabs",
            if state.settings.notifications.show_in_tabs { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Show Working in Tabs",
            if state.settings.notifications.show_working_in_tabs { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Notify Done",
            if state.settings.notifications.done { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Notify Blocked",
            if state.settings.notifications.blocked { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Notify Error",
            if state.settings.notifications.error { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Notify Working",
            if state.settings.notifications.working { "on" } else { "off" }.into(),
            "workspace.json",
        ),
        (
            "Program Messages",
            if state.settings.notifications.program_messages { "on" } else { "off" }.into(),
            "workspace.json",
        ),
    ]
}

pub(crate) fn render_settings_modal(
    f: &mut ratatui::Frame<'_>,
    rows: &[(&'static str, String, &'static str)],
    modal: &mut SettingsModalState,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(picker) = &mut modal.theme_picker {
        let filtered = filtered_theme_entries(picker);
        let popup = centered_rect(area, area.width.min(68).max(36), area.height.min(22).max(10));
        f.render_widget(Clear, popup);

        let kind_label = match picker.kind {
            ThemePickerKind::Chrome => "Chrome Theme",
            ThemePickerKind::Terminal => "Terminal Theme",
        };
        let title = if picker.filter.is_empty() {
            format!(" {kind_label} (↑/↓: preview, type: filter, Enter: save, Esc: cancel) ")
        } else {
            format!(" {kind_label} [filter: {}_] ", picker.filter)
        };
        let items: Vec<ListItem> = if filtered.is_empty() {
            vec![ListItem::new("  (no matching themes)").style(Style::default().fg(theme.muted))]
        } else {
            filtered
                .iter()
                .map(|entry| {
                    let is_saved = match picker.kind {
                        ThemePickerKind::Chrome => {
                            entry.chrome.as_ref() == Some(&picker.original_chrome)
                        }
                        ThemePickerKind::Terminal => {
                            entry.terminal.as_ref() == Some(&picker.original_terminal)
                        }
                    };
                    let suffix = if is_saved { " ✓" } else { "" };
                    ListItem::new(format!("  {}{}", entry.label, suffix))
                })
                .collect()
        };

        let list = List::new(items)
            .block(
                modal_block(title, theme.accent, theme.popover)
                    .style(Style::default().bg(theme.popover).fg(theme.ink)),
            )
            .highlight_style(list_highlight_style(theme));
        f.render_stateful_widget(list, popup, &mut picker.list);
        return;
    }

    if let Some(buf) = &modal.editing_prefix {
        let popup = centered_rect(area, area.width.min(54).max(28), 5);
        f.render_widget(Clear, popup);
        let text = vec![
            Line::from(Span::styled(
                format!("> {buf}_"),
                Style::default().fg(theme.ink),
            )),
            Line::from(Span::styled(
                "e.g. ctrl+b, ctrl+a, alt+a, f2   Enter: save   Esc: cancel",
                Style::default().fg(theme.muted),
            )),
        ];
        let dialog = Paragraph::new(text).block(
            modal_block(" Set Prefix Key ", theme.accent, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let width = area.width.min(72).max(36);
    let height = area.height.min((rows.len() as u16 + 4).max(8));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|(name, value, src)| {
            ListItem::new(format!("  {:<22} {:<18} [{}]", name, value, src))
        })
        .collect();

    let list = List::new(items)
        .block(
            modal_block(
                " Settings (Enter/←/→: change, Esc: close) ",
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, popup, &mut modal.list);
}

pub(crate) fn render_help_modal(
    f: &mut ratatui::Frame<'_>,
    prefix_label: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    let lines = vec![
        Line::from(Span::styled(
            format!("Prefix key: {prefix_label}  (press twice to send to pane)"),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from("  % / \"          Split pane horizontally / vertically"),
        Line::from("  h j k l / ←↓↑→ Focus neighbour pane"),
        Line::from("  o              Cycle panes"),
        Line::from("  z              Toggle pane zoom"),
        Line::from("  x / &          Close pane / tab (with confirmation)"),
        Line::from("  t              New tab"),
        Line::from("  n / p / 1..9   Next / prev / jump to tab"),
        Line::from("  [              Enter Vim Copy Mode (v/V/C-v, y, /, n/N)"),
        Line::from("  /              Search scrollback"),
        Line::from("  PgUp / PgDn    Scroll up / down"),
        Line::from("  s / c          Session picker / new session"),
        Line::from("  H              Host switcher (saved + shared + custom)"),
        Line::from("  I              Server info, Tailscale, & Device Pairing"),
        Line::from("  b / e          Toggle sidebar / focus sidebar"),
        Line::from("  ,              Settings (tui.json + workspace.json)"),
        Line::from("  ? / q          This help / detach & quit"),
    ];
    let width = area.width.min(68).max(36);
    let height = area.height.min((lines.len() as u16 + 2).max(10));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);
    let modal = Paragraph::new(lines).block(
        modal_block(
            " Keybindings Help (Esc / q / ? to close) ",
            theme.accent,
            theme.popover,
        )
        .style(Style::default().bg(theme.popover).fg(theme.ink)),
    );
    f.render_widget(modal, popup);
}

pub(crate) fn render_close_confirm(
    f: &mut ratatui::Frame<'_>,
    confirm: &CloseConfirm,
    theme: &TuiTheme,
    area: Rect,
) {
    let prompt = match confirm {
        CloseConfirm::Pane { block, .. } => format!("Close pane {block}?"),
        CloseConfirm::Tab { label, .. } => format!("Close tab \"{label}\"?"),
    };
    let width = area.width.min((prompt.len() as u16 + 10).max(38)).max(24);
    let popup = centered_rect(area, width, 5);
    f.render_widget(Clear, popup);

    let text = vec![
        Line::from(Span::styled(
            prompt,
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "y / Enter: confirm   n / Esc: cancel",
            Style::default().fg(theme.muted),
        )),
    ];
    let dialog = Paragraph::new(text).block(
        modal_block(" Confirm Close ", theme.danger, theme.popover)
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
    );
    f.render_widget(dialog, popup);
}
