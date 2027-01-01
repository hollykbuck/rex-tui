//! Modal overlays and popup action helpers (session picker, host switcher, server panel, settings, help, tab menu, close confirm).
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};
use rex_rune::{
    connection::{
        HostCommand, HostConnection,
        tunnels::{TunnelMode, TunnelRole, TunnelState, TunnelView},
    },
    hosts::canonical_endpoint,
    settings::terminal::CursorStyle as RexCursorStyle,
};
use std::collections::HashSet;

use crate::{
    input::{new_tab, new_tab_in_session},
    render::{format_tab_program_tag, render_vt_frame, switch_to_tab, tab_indicator_suffix},
    snapshot::{PickerPaneEntry, Snapshot, normalized_to_rect},
    state::{
        CloseConfirm, ForwardField, ForwardPanelState, HostSwitcherState, ServerPanelState,
        SettingId, SettingsModalState, SettingsSection, TabMenuState, TreePickerState, TuiState,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TreePickerTarget {
    Session(String),
    Tab {
        session: String,
        window: String,
    },
    Pane {
        session: String,
        window: String,
        block: String,
    },
}

pub(crate) struct TreePickerRow {
    pub(crate) display: String,
    pub(crate) preview_title: String,
    pub(crate) active: bool,
    pub(crate) preview_panes: Vec<PickerPaneEntry>,
    pub(crate) target: TreePickerTarget,
    pub(crate) fold_key: Option<String>,
    pub(crate) parent_key: Option<String>,
}

pub(crate) fn picker_tab_fold_key(session_id: &str, window_id: &str) -> String {
    format!("tab:{session_id}:{window_id}")
}

pub(crate) fn tree_picker_rows(snap: &Snapshot, expanded: &HashSet<String>) -> Vec<TreePickerRow> {
    let mut rows = Vec::new();
    for sess in &snap.picker_sessions {
        let is_exp = expanded.contains(&sess.id);
        let arrow = if sess.tabs.is_empty() {
            " "
        } else if is_exp {
            "▾"
        } else {
            "▸"
        };
        let mark = if sess.active { "*" } else { " " };
        let count = if sess.tabs.is_empty() {
            String::new()
        } else {
            format!(" ({})", sess.tabs.len())
        };
        rows.push(TreePickerRow {
            display: format!(" {arrow}{mark} {}{count}", sess.label),
            preview_title: sess.label.clone(),
            active: sess.active,
            preview_panes: sess.preview_panes.clone(),
            target: TreePickerTarget::Session(sess.id.clone()),
            fold_key: (!sess.tabs.is_empty()).then(|| sess.id.clone()),
            parent_key: None,
        });
        if is_exp {
            for tab in &sess.tabs {
                let tmark = if tab.active { "*" } else { " " };
                let suffix = tab_indicator_suffix(tab.indicator);
                let tag = format_tab_program_tag(&tab.label, tab.program.as_deref(), false)
                    .map(|t| format!("{t} "))
                    .unwrap_or_default();
                let multi_pane = tab.panes.len() > 1;
                let tab_key = picker_tab_fold_key(&sess.id, &tab.id);
                let tab_exp = multi_pane && expanded.contains(&tab_key);
                let tarrow = if !multi_pane {
                    " "
                } else if tab_exp {
                    "▾"
                } else {
                    "▸"
                };
                let pane_count = if multi_pane {
                    format!(" [{}p]", tab.panes.len())
                } else {
                    String::new()
                };
                rows.push(TreePickerRow {
                    display: format!(
                        "   {tarrow}{tmark} {tag}{}{}{}",
                        tab.label, pane_count, suffix
                    ),
                    preview_title: format!("{} / {}", sess.label, tab.label),
                    active: sess.active && tab.active,
                    preview_panes: tab.panes.clone(),
                    target: TreePickerTarget::Tab {
                        session: sess.id.clone(),
                        window: tab.id.clone(),
                    },
                    fold_key: multi_pane.then(|| tab_key.clone()),
                    parent_key: Some(sess.id.clone()),
                });
                if tab_exp {
                    for (pidx, pane) in tab.panes.iter().enumerate() {
                        let pmark = if pane.focused { "*" } else { " " };
                        let prog = pane.program.as_deref().unwrap_or("shell");
                        let dims = pane
                            .frame
                            .as_ref()
                            .map(|f| format!(" [{}x{}]", f.cols, f.rows))
                            .unwrap_or_default();
                        let mut single = pane.clone();
                        single.rect = [0.0, 0.0, 1.0, 1.0];
                        rows.push(TreePickerRow {
                            display: format!("      {pmark} ({pidx}) {prog}{dims}"),
                            preview_title: format!(
                                "{} / {} / ({pidx}) {prog}",
                                sess.label, tab.label
                            ),
                            active: sess.active && tab.active && pane.focused,
                            preview_panes: vec![single],
                            target: TreePickerTarget::Pane {
                                session: sess.id.clone(),
                                window: tab.id.clone(),
                                block: pane.block_id.clone(),
                            },
                            fold_key: None,
                            parent_key: Some(tab_key.clone()),
                        });
                    }
                }
            }
        }
    }
    rows
}

pub(crate) fn render_session_picker(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    picker: &mut TreePickerState,
    theme: &TuiTheme,
    area: Rect,
) {
    if picker.expand_all_tabs && !snap.picker_sessions.is_empty() {
        picker.expand_all_tabs = false;
        for s in &snap.picker_sessions {
            for t in &s.tabs {
                if t.panes.len() > 1 {
                    picker.expanded.insert(picker_tab_fold_key(&s.id, &t.id));
                }
            }
        }
    }
    let rows = tree_picker_rows(snap, &picker.expanded);
    if rows.is_empty() {
        picker.list.select(None);
    } else if picker.list.selected().is_none_or(|i| i >= rows.len()) {
        picker.list.select(Some(0));
    }

    let width = (area.width * 85 / 100).max(48).min(area.width);
    let height = (area.height * 82 / 100).max(14).min(area.height);
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
        .split(popup);

    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| {
            let style = if row.active {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.ink)
            };
            ListItem::new(row.display.as_str()).style(style)
        })
        .collect();

    let list = List::new(items)
        .block(
            modal_block(
                " Tree Picker (↑/↓: move, ←/→: fold, Enter: switch, c: new, Esc: close) ",
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        )
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, chunks[0], &mut picker.list);

    let selected_row = picker.list.selected().and_then(|i| rows.get(i));
    let preview_title = selected_row
        .map(|r| format!(" Preview: {} ", r.preview_title))
        .unwrap_or_else(|| " Preview ".to_string());
    let preview_block = modal_block(preview_title, theme.border_subtle, theme.ground)
        .style(Style::default().bg(theme.ground).fg(theme.ink));
    let inner_preview = preview_block.inner(chunks[1]);
    f.render_widget(preview_block, chunks[1]);

    if let Some(row) = selected_row {
        render_picker_preview(f, &row.preview_panes, theme, inner_preview);
    }
}

fn render_picker_preview(
    f: &mut ratatui::Frame<'_>,
    panes: &[PickerPaneEntry],
    theme: &TuiTheme,
    area: Rect,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if panes.is_empty() {
        let msg = Paragraph::new(Line::from(Span::styled(
            "  (no cached terminal frame — press Enter to attach)",
            Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
        )));
        f.render_widget(msg, area);
        return;
    }
    if panes.len() == 1 {
        if let Some(frame) = &panes[0].frame {
            render_vt_frame(f, frame, area, false);
        } else {
            let msg = Paragraph::new(Line::from(Span::styled(
                "  (no cached terminal frame — press Enter to attach)",
                Style::default().fg(theme.muted),
            )));
            f.render_widget(msg, area);
        }
        return;
    }
    for (idx, pane) in panes.iter().enumerate() {
        let rect = normalized_to_rect(pane.rect, area);
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        let border_style = if pane.focused {
            Style::default().fg(theme.accent)
        } else {
            Style::default().fg(theme.border_subtle)
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(border_style)
            .title(format!(" ({idx}) "));
        let inner = block.inner(rect);
        f.render_widget(block, rect);
        if inner.width == 0 || inner.height == 0 {
            continue;
        }
        if let Some(frame) = &pane.frame {
            render_vt_frame(f, frame, inner, false);
        } else {
            let msg = Paragraph::new(Line::from(Span::styled(
                " (no cached frame)",
                Style::default().fg(theme.muted),
            )));
            f.render_widget(msg, inner);
        }
    }
}

pub(crate) fn render_host_switcher(
    f: &mut ratatui::Frame<'_>,
    switcher: &mut HostSwitcherState,
    current_endpoint: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(edit) = &switcher.edit {
        let popup = centered_rect(area, area.width.clamp(34, 68), 9);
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
        let popup = centered_rect(area, area.width.clamp(32, 68), 5);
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

    let width = area.width.clamp(32, 72);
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
            ListItem::new(format!(
                "{mark}{:<16} [{}]  {}",
                h.label, h.source, h.endpoint
            ))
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
        let popup = centered_rect(area, area.width.clamp(26, 48), 5);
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
            modal_block(
                format!(" Rename \"{}\" ", menu.label),
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    let items = if menu.window.is_some() {
        vec![
            ListItem::new("  Switch to Tab"),
            ListItem::new("  Rename Tab"),
            ListItem::new("  New Tab"),
            ListItem::new("  Close Tab"),
        ]
    } else {
        vec![
            ListItem::new("  Select Session"),
            ListItem::new("  New Tab"),
            ListItem::new("  Rename Session"),
            ListItem::new("  Expand / Collapse"),
            ListItem::new("  Kill Session"),
        ]
    };
    let width = 24u16.min(area.width);
    let height = (items.len() as u16 + 2).min(area.height);
    let x = menu.anchor_x.min(area.right().saturating_sub(width));
    let y = if menu.window.is_some() {
        menu.anchor_y
            .saturating_sub(height)
            .max(area.y)
            .min(area.bottom().saturating_sub(height))
    } else {
        menu.anchor_y
            .max(area.y)
            .min(area.bottom().saturating_sub(height))
    };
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
    let platform_str = build.and_then(|b| b.platform.as_deref()).unwrap_or("-");
    items.push((
        format!("Version: {version_str} ({platform_str})"),
        ServerAction::InfoOnly,
    ));

    let pid_str = proc_info
        .and_then(|p| p.pid)
        .map_or_else(|| "-".into(), |p| p.to_string());
    let listeners = proc_info.map_or(0, |p| p.listeners.len());
    items.push((
        format!(
            "PID: {pid_str}   Listeners: {listeners}   Epoch: {}",
            snap.server.epoch
        ),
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
                if ts.allow_tailnet_members {
                    "allowed"
                } else {
                    "owner-only"
                }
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
            modal_block(
                " Device Pairing QR (Esc: back) ",
                theme.accent,
                theme.popover,
            )
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(dialog, popup);
        return;
    }

    if panel.confirm_stop {
        let popup = centered_rect(area, area.width.clamp(30, 48), 5);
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
    let width = area.width.clamp(40, 76);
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
    if let Some(window) = menu.window.clone() {
        match idx {
            0 => {
                switch_to_tab(host, snap, state, &menu.session, &window);
            }
            1 => {
                let label = if menu.default_title {
                    String::new()
                } else {
                    menu.label.clone()
                };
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
                    window,
                    label: menu.label,
                });
            }
            _ => {}
        }
        return;
    }

    match idx {
        0 => {
            state.collapsed_sessions.remove(&menu.session);
            let _ = host
                .commands
                .send(HostCommand::Select(menu.session.clone()));
            state
                .settings
                .sessions
                .insert(canonical_endpoint(&state.current_endpoint), menu.session);
            state.save_settings();
        }
        1 => {
            state.collapsed_sessions.remove(&menu.session);
            let _ = host
                .commands
                .send(HostCommand::Select(menu.session.clone()));
            let cwd_from = (snap.session_id.as_deref() == Some(menu.session.as_str()))
                .then_some(snap.focused_block.as_deref())
                .flatten();
            new_tab_in_session(host, &menu.session, cwd_from);
        }
        2 => {
            let label = menu.label.clone();
            state.tab_menu = Some(TabMenuState {
                renaming: Some(label),
                ..menu
            });
        }
        3 => {
            if !state.collapsed_sessions.remove(&menu.session) {
                state.collapsed_sessions.insert(menu.session);
            }
        }
        4 => {
            state.confirm_close = Some(CloseConfirm::Session {
                session: menu.session,
                label: menu.label,
            });
        }
        _ => {}
    }
}

pub(crate) fn open_tab_menu(
    state: &mut TuiState,
    session: String,
    window: Option<String>,
    label: String,
    default_title: bool,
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
        default_title,
    });
}

pub(crate) fn settings_rows(
    state: &TuiState,
    section: SettingsSection,
) -> Vec<(SettingId, &'static str, String, &'static str)> {
    let cursor_style = match state.settings.terminal.cursor_style {
        RexCursorStyle::Block => "block",
        RexCursorStyle::Bar => "bar",
        RexCursorStyle::Underline => "underline",
    };
    let on_off = |b: bool| if b { "on" } else { "off" }.to_string();
    match section {
        SettingsSection::General => vec![
            (
                SettingId::PrefixKey,
                "Prefix Key",
                state.prefix.label.clone(),
                "tui.json",
            ),
            (
                SettingId::MouseCapture,
                "Mouse Capture",
                on_off(state.tui_config.mouse_capture),
                "tui.json",
            ),
            (
                SettingId::ScrollStep,
                "Scroll Step",
                format!("{} lines", state.tui_config.scroll_step),
                "tui.json",
            ),
            (
                SettingId::StatusBar,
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
                SettingId::Sidebar,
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
                SettingId::SyncSharedHosts,
                "Sync Shared Hosts",
                on_off(state.settings.sync_shared_hosts),
                "workspace.json",
            ),
            (
                SettingId::LocalRexConfig,
                "Local Rex Config",
                on_off(state.settings.local_rex_config),
                "workspace.json",
            ),
            (
                SettingId::GeneratedTitles,
                "Generated Titles",
                on_off(state.settings.generated_titles),
                "workspace.json",
            ),
            (
                SettingId::AgentSessionNaming,
                "Agent Session Naming",
                on_off(state.settings.agent_session_naming),
                "workspace.json",
            ),
        ],
        SettingsSection::Appearance => vec![
            (
                SettingId::ForceCursorStyle,
                "Force Cursor Style",
                on_off(state.settings.terminal.cursor_force),
                "workspace.json",
            ),
            (
                SettingId::CursorStyle,
                "Cursor Style",
                cursor_style.into(),
                "workspace.json",
            ),
            (
                SettingId::ChromeTheme,
                "Chrome Theme",
                state.settings.chrome_theme.name().to_string(),
                "workspace.json",
            ),
            (
                SettingId::TerminalTheme,
                "Terminal Theme",
                terminal_theme_label(&state.settings.terminal_theme),
                "workspace.json",
            ),
        ],
        SettingsSection::ToastSound => vec![
            (
                SettingId::ToastDelivery,
                "Toast Delivery",
                state.tui_config.toast_delivery.label().to_string(),
                "tui.json",
            ),
            (
                SettingId::ToastPosition,
                "Toast Position",
                state.tui_config.toast_position.label().to_string(),
                "tui.json",
            ),
            (
                SettingId::ToastDuration,
                "Toast Duration",
                format!("{}s", state.tui_config.toast_seconds),
                "tui.json",
            ),
            (
                SettingId::SoundMode,
                "Sound Mode",
                state.tui_config.sound_mode.label().to_string(),
                "tui.json",
            ),
            (
                SettingId::PlaySounds,
                "Play Sounds",
                on_off(state.settings.notifications.play_sounds),
                "workspace.json",
            ),
        ],
        SettingsSection::Notifications => vec![
            (
                SettingId::SystemNotifications,
                "System Notifications",
                on_off(state.settings.notifications.system_notifications),
                "workspace.json",
            ),
            (
                SettingId::ShowInTabs,
                "Show in Tabs",
                on_off(state.settings.notifications.show_in_tabs),
                "workspace.json",
            ),
            (
                SettingId::ShowWorkingInTabs,
                "Show Working in Tabs",
                on_off(state.settings.notifications.show_working_in_tabs),
                "workspace.json",
            ),
            (
                SettingId::NotifyDone,
                "Notify Done",
                on_off(state.settings.notifications.done),
                "workspace.json",
            ),
            (
                SettingId::NotifyBlocked,
                "Notify Blocked",
                on_off(state.settings.notifications.blocked),
                "workspace.json",
            ),
            (
                SettingId::NotifyError,
                "Notify Error",
                on_off(state.settings.notifications.error),
                "workspace.json",
            ),
            (
                SettingId::NotifyWorking,
                "Notify Working",
                on_off(state.settings.notifications.working),
                "workspace.json",
            ),
            (
                SettingId::ProgramMessages,
                "Program Messages",
                on_off(state.settings.notifications.program_messages),
                "workspace.json",
            ),
        ],
    }
}

pub(crate) fn render_settings_modal(
    f: &mut ratatui::Frame<'_>,
    rows: &[(SettingId, &'static str, String, &'static str)],
    modal: &mut SettingsModalState,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(picker) = &mut modal.theme_picker {
        let filtered = filtered_theme_entries(picker);
        let popup = centered_rect(area, area.width.clamp(36, 68), area.height.clamp(10, 22));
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
        let popup = centered_rect(area, area.width.clamp(28, 54), 5);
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

    let width = area.width.clamp(40, 72);
    let height = area.height.clamp(9, 15);
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let block = modal_block(
        " Settings (Tab/1-4: section, Enter/←/→: change, Esc: close) ",
        theme.accent,
        theme.popover,
    )
    .style(Style::default().bg(theme.popover).fg(theme.ink));
    let inner = block.inner(popup);
    f.render_widget(block, popup);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .split(inner);

    modal.tab_hits.clear();
    let mut tab_spans = Vec::new();
    let mut cursor_x = chunks[0].x;
    for &sec in &SettingsSection::ALL {
        let active = sec == modal.section;
        let pill_style = if active {
            Style::default()
                .fg(theme.on_accent)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.muted).bg(theme.sidebar)
        };
        let pill = Span::styled(format!(" {} ", sec.label()), pill_style);
        let pill_w = pill.width() as u16;
        if cursor_x < chunks[0].right() {
            modal.tab_hits.push((
                Rect::new(
                    cursor_x,
                    chunks[0].y,
                    pill_w.min(chunks[0].right() - cursor_x),
                    1,
                ),
                sec,
            ));
        }
        cursor_x = cursor_x.saturating_add(pill_w + 1);
        tab_spans.push(pill);
        tab_spans.push(Span::raw(" "));
    }
    f.render_widget(
        Paragraph::new(Line::from(tab_spans)).style(Style::default().bg(theme.popover)),
        chunks[0],
    );

    let divider = "─".repeat(chunks[1].width as usize);
    f.render_widget(
        Paragraph::new(Span::styled(
            divider,
            Style::default().fg(theme.border_subtle),
        ))
        .style(Style::default().bg(theme.popover)),
        chunks[1],
    );

    let items: Vec<ListItem> = rows
        .iter()
        .map(|(_, name, value, src)| {
            ListItem::new(format!("  {:<22} {:<18} [{}]", name, value, src))
        })
        .collect();

    let list = List::new(items)
        .style(Style::default().bg(theme.popover).fg(theme.ink))
        .highlight_style(list_highlight_style(theme));
    f.render_stateful_widget(list, chunks[2], &mut modal.list);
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
        Line::from("  o / q          Cycle panes / display pane numbers (0..9)"),
        Line::from("  z              Toggle pane zoom"),
        Line::from("  x / &          Close pane / tab (with confirmation)"),
        Line::from("  c / t          New tab"),
        Line::from("  n / p / 1..9   Next / prev / jump to tab"),
        Line::from("  [              Enter Vim Copy Mode (v/V/C-v, y, /, n/N)"),
        Line::from("  /              Search scrollback"),
        Line::from("  PgUp / PgDn    Scroll up / down"),
        Line::from("  s / w          Tree picker (sessions / tabs + preview)"),
        Line::from("  C              New session"),
        Line::from("  H              Host switcher (saved + shared + custom)"),
        Line::from("  I              Server info, Tailscale, & Device Pairing"),
        Line::from("  f / F          Forward list (current session / all sessions)"),
        Line::from("  b / e          Toggle sidebar / focus sidebar"),
        Line::from("  ,              Settings (tui.json + workspace.json)"),
        Line::from("  ? / d          This help / detach & quit"),
    ];
    let width = area.width.clamp(36, 68);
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
        CloseConfirm::Session { label, .. } => format!("Kill session \"{label}\"?"),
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

fn tunnel_matches_filter(view: &TunnelView, filter: &str) -> bool {
    let tokens: Vec<String> = filter.split_whitespace().map(str::to_lowercase).collect();
    if tokens.is_empty() {
        return true;
    }
    let mut haystack = String::new();
    let fields = [
        Some(view.role.label()),
        Some(view.state.label()),
        Some(view.label.as_str()),
        Some(view.session.as_str()),
        Some(view.block_id.as_str()),
        view.owner.as_deref(),
        view.last_owner.as_deref(),
        view.target.as_deref(),
        view.address.as_deref(),
        view.client_address.as_deref(),
        view.client_target.as_deref(),
        view.requested_path.as_deref(),
        view.error.as_deref(),
    ];
    for field in fields.into_iter().flatten() {
        haystack.push_str(&field.to_lowercase());
        haystack.push(' ');
    }
    haystack.push_str(&view.listen_display().to_lowercase());
    haystack.push(' ');
    haystack.push_str(&view.connect_display().to_lowercase());
    tokens.iter().all(|token| haystack.contains(token))
}

pub(crate) fn forward_panel_rows(
    snap: &Snapshot,
    all_sessions: bool,
    filter: &str,
) -> Vec<TunnelView> {
    snap.tunnels
        .iter()
        .filter(|v| all_sessions || snap.session_id.as_deref().is_some_and(|s| v.session == s))
        .filter(|v| tunnel_matches_filter(v, filter))
        .cloned()
        .collect()
}

/// Keep the Forward panel's selection on the same forward across refreshes and removals.
pub(crate) fn sync_forward_panel(snap: &Snapshot, state: &mut TuiState) {
    let Some(panel) = state.forward_panel.as_mut() else {
        return;
    };
    let rows = forward_panel_rows(snap, panel.all_sessions, &panel.filter);
    let previous = panel
        .list
        .selected()
        .and_then(|index| panel.last_keys.get(index).cloned());
    let selected = if rows.is_empty() {
        None
    } else {
        previous
            .and_then(|(session, block)| {
                rows.iter()
                    .position(|v| v.session == session && v.block_id == block)
            })
            .or_else(|| panel.list.selected().map(|index| index.min(rows.len() - 1)))
            .or(Some(0))
    };
    panel.list.select(selected);
    panel.last_keys = rows
        .iter()
        .map(|v| (v.session.clone(), v.block_id.clone()))
        .collect();
}

fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn readable_on(color: Color, bg: Color, floor: f32) -> Color {
    if let (Color::Rgb(r, g, b), Color::Rgb(br, bg_, bb)) = (color, bg) {
        let ink = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        let background = (u32::from(br) << 16) | (u32::from(bg_) << 8) | u32::from(bb);
        if rex_rune::color::contrast(ink, background) >= floor {
            return color;
        }
        let dark = !rex_rune::color::is_light(background);
        crate::theme::rgb_color(rex_rune::color::readable_tone(
            ink,
            &[background],
            dark,
            floor,
        ))
    } else {
        color
    }
}

fn forward_state_style(state: TunnelState, theme: &TuiTheme) -> Style {
    match state {
        TunnelState::Active => Style::default()
            .fg(readable_on(theme.live, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
        TunnelState::Away => Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
        TunnelState::Orphaned => Style::default()
            .fg(readable_on(theme.warning, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
        TunnelState::Failed => Style::default()
            .fg(readable_on(theme.danger, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
    }
}

fn forward_role_style(role: TunnelRole, theme: &TuiTheme) -> Style {
    match role {
        TunnelRole::Local => Style::default()
            .fg(readable_on(theme.accent, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
        TunnelRole::Remote => Style::default()
            .fg(readable_on(theme.accent2, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
        TunnelRole::SshAgent => Style::default()
            .fg(readable_on(theme.warning, theme.popover, 4.5))
            .add_modifier(Modifier::BOLD),
    }
}

pub(crate) fn render_forward_panel(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    panel: &mut ForwardPanelState,
    session_label: &str,
    theme: &TuiTheme,
    area: Rect,
) {
    if let Some(form) = &panel.form {
        render_forward_form(f, form, theme, area);
        return;
    }
    let rows = forward_panel_rows(snap, panel.all_sessions, &panel.filter);
    if rows.is_empty() {
        panel.list.select(None);
    } else if panel
        .list
        .selected()
        .is_none_or(|index| index >= rows.len())
    {
        panel.list.select(Some(0));
    }
    let width = (area.width * 86 / 100).max(48).min(area.width);
    let height = (area.height * 78 / 100).max(12).min(area.height);
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);

    let scope = if panel.all_sessions {
        "all sessions".to_owned()
    } else {
        format!("session {session_label}")
    };
    let title = format!(
        " Forwards: {} (/ filter, Enter: copy listen, n: new, s: ssh-agent, f/c: close, t: take over, a: all, r: refresh, Esc: close) ",
        truncate_chars(&scope, width.saturating_sub(20) as usize)
    );
    let outer = modal_block(
        truncate_chars(&title, width.saturating_sub(2) as usize),
        theme.accent,
        theme.popover,
    )
    .style(Style::default().bg(theme.popover).fg(theme.ink));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(3)])
        .split(inner);
    let body = chunks[0];
    let footer = chunks[1];

    let supported = snap
        .api_revision
        .is_none_or(|rev| rev >= rex_rune::connection::tunnels::MIN_API_REVISION);
    if !snap.connected && rows.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Offline — connect to the host to manage forwards.",
                Style::default().fg(readable_on(theme.warning, theme.popover, 4.5)),
            )))
            .style(Style::default().bg(theme.popover)),
            body,
        );
    } else if !supported {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(
                    "  This server does not support tunnel blocks (requires Rex Server API {} or newer).",
                    rex_rune::connection::tunnels::MIN_API_REVISION
                ),
                Style::default().fg(readable_on(theme.warning, theme.popover, 4.5)),
            )))
            .style(Style::default().bg(theme.popover)),
            body,
        );
    } else if rows.is_empty() && (snap.tunnels_loading || !snap.tunnels_loaded) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Loading forwards…",
                Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
            )))
            .style(Style::default().bg(theme.popover)),
            body,
        );
    } else if rows.is_empty() && !panel.filter.trim().is_empty() {
        let text = format!(
            "  No forwards match \"{}\". Press / to edit the filter or Esc to clear it.",
            panel.filter.trim()
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_chars(&text, body.width as usize),
                Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
            )))
            .style(Style::default().bg(theme.popover)),
            body,
        );
    } else if rows.is_empty() {
        let text = format!(
            "  No forwards in {scope}. Press n to create one or s for an SSH agent forward."
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate_chars(&text, body.width as usize),
                Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
            )))
            .style(Style::default().bg(theme.popover)),
            body,
        );
    } else {
        let address_room = (body.width as usize).saturating_sub(34).max(8);
        let detail_room = (body.width as usize).saturating_sub(8).max(8);
        let selected_index = panel.list.selected();
        let selected_style = Style::default()
            .fg(theme.on_accent)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD);
        let selected_plain = Style::default().fg(theme.on_accent).bg(theme.accent);
        let items: Vec<ListItem> = rows
            .iter()
            .enumerate()
            .map(|(index, view)| {
                let selected = selected_index == Some(index);
                let role_style = if selected {
                    selected_style
                } else {
                    forward_role_style(view.role, theme)
                };
                let state_style = if selected {
                    selected_style
                } else {
                    forward_state_style(view.state, theme)
                };
                let ink_style = if selected {
                    selected_plain
                } else {
                    Style::default().fg(theme.ink)
                };
                let muted_style = if selected {
                    selected_plain
                } else {
                    Style::default().fg(readable_on(theme.muted, theme.popover, 4.5))
                };
                let listen = truncate_chars(&view.listen_display(), address_room / 2 + 2);
                let connect = truncate_chars(&view.connect_display(), address_room / 2 + 2);
                let conn_word = if view.connections == 1 {
                    "conn"
                } else {
                    "conns"
                };
                let line1 = Line::from(vec![
                    Span::styled(format!(" {} ", view.role.label()), role_style),
                    Span::styled(format!("[{}] ", view.state.label()), state_style),
                    Span::styled(format!("{listen} → {connect}"), ink_style),
                    Span::styled(format!("  {} {conn_word}", view.connections), muted_style),
                ]);
                let mut detail_text = format!("    {}", view.label);
                if view.state == TunnelState::Orphaned {
                    detail_text.push_str("  ! orphaned: no owner; press c to close");
                } else if let Some(error) = &view.error {
                    detail_text.push_str("  ! ");
                    detail_text.push_str(error);
                } else if let Some(owner) = &view.owner {
                    detail_text.push_str("  owner: ");
                    detail_text.push_str(owner);
                }
                if view.role == TunnelRole::SshAgent && view.ssh_agent {
                    detail_text.push_str("  [ssh-agent]");
                }
                let detail_style = if selected {
                    selected_plain
                } else if view.state == TunnelState::Orphaned || view.error.is_some() {
                    Style::default().fg(readable_on(theme.warning, theme.popover, 4.5))
                } else {
                    muted_style
                };
                let line2 = Line::from(Span::styled(
                    truncate_chars(&detail_text, detail_room),
                    detail_style,
                ));
                ListItem::new(vec![line1, line2])
            })
            .collect();
        let list = List::new(items)
            .style(Style::default().bg(theme.popover).fg(theme.ink))
            .highlight_style(list_highlight_style(theme));
        f.render_stateful_widget(list, body, &mut panel.list);
    }

    let mut footer_lines = Vec::new();
    if panel.editing_filter {
        footer_lines.push(Line::from(Span::styled(
            truncate_chars(
                &format!("  /{}\u{258f}  (Enter: apply  Esc: clear)", panel.filter),
                footer.width as usize,
            ),
            Style::default()
                .fg(readable_on(theme.accent, theme.popover, 4.5))
                .add_modifier(Modifier::BOLD),
        )));
    } else if !panel.filter.trim().is_empty() {
        footer_lines.push(Line::from(Span::styled(
            truncate_chars(
                &format!("  Filter: {}  (/ edit  Esc clear)", panel.filter.trim()),
                footer.width as usize,
            ),
            Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
        )));
    } else {
        footer_lines.push(Line::from(""));
    }
    if let Some(error) = &snap.tunnels_error {
        footer_lines.push(Line::from(Span::styled(
            truncate_chars(&format!("  Error: {error}"), footer.width as usize),
            Style::default()
                .fg(readable_on(theme.danger, theme.popover, 4.5))
                .add_modifier(Modifier::BOLD),
        )));
    } else if !snap.connected {
        footer_lines.push(Line::from(Span::styled(
            "  Offline: showing last known forwards.",
            Style::default().fg(readable_on(theme.warning, theme.popover, 4.5)),
        )));
    } else {
        footer_lines.push(Line::from(""));
    }
    let scope_hint = if panel.all_sessions {
        "a: current session"
    } else {
        "a: all sessions"
    };
    footer_lines.push(Line::from(Span::styled(
        format!("  /: filter  n: new  s: agent  f/c: close  t: take over  Enter: copy  {scope_hint}  r: refresh  Esc: close"),
        Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
    )));
    f.render_widget(
        Paragraph::new(footer_lines).style(Style::default().bg(theme.popover)),
        footer,
    );
}

fn render_forward_form(
    f: &mut ratatui::Frame<'_>,
    form: &crate::state::ForwardFormState,
    theme: &TuiTheme,
    area: Rect,
) {
    let fields = form.fields();
    let width = area.width.clamp(40, 76);
    let height = area.height.min((fields.len() as u16 + 5).max(9));
    let popup = centered_rect(area, width, height);
    f.render_widget(Clear, popup);
    let mut lines: Vec<Line> = Vec::new();
    for (index, field) in fields.iter().enumerate() {
        let current = index == form.field;
        let marker = if current { ">" } else { " " };
        let label = field.label();
        let value = match field {
            ForwardField::Mode => form.mode.description().to_owned(),
            ForwardField::ListenType => {
                if form.listen_unix {
                    "Unix socket".into()
                } else {
                    "TCP".into()
                }
            }
            ForwardField::TargetType => {
                if form.target_unix {
                    "Unix socket".into()
                } else {
                    "TCP".into()
                }
            }
            ForwardField::Submit => "[ Create forward ]".into(),
            _ => form.text(*field).cloned().unwrap_or_default(),
        };
        let shown = if current && form.editing && field.is_text() {
            format!("{value}_")
        } else {
            value
        };
        let line_text = if *field == ForwardField::Submit {
            format!("{marker} {label}{shown}")
        } else {
            format!("{marker} {label:<15} {shown}")
        };
        let style = if current {
            Style::default()
                .fg(readable_on(theme.accent, theme.popover, 4.5))
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme.ink)
        };
        lines.push(Line::from(Span::styled(
            truncate_chars(&line_text, width.saturating_sub(4) as usize),
            style,
        )));
    }
    lines.push(Line::from(""));
    if let Some(error) = &form.error {
        lines.push(Line::from(Span::styled(
            truncate_chars(&format!("! {error}"), width.saturating_sub(4) as usize),
            Style::default()
                .fg(readable_on(theme.danger, theme.popover, 4.5))
                .add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            if form.editing {
                "Type text   Enter/Esc: confirm field   ↑/↓: next field"
            } else {
                "↑/↓: field   ←/→/Space: toggle   Enter: edit/create   s: create   Esc: back"
            },
            Style::default().fg(readable_on(theme.muted, theme.popover, 4.5)),
        )));
    }
    let title = format!(
        " New Forward — {} ",
        match form.mode {
            TunnelMode::Local => "Local (-L)",
            TunnelMode::Remote => "Remote (-R)",
            TunnelMode::SshAgent => "SSH agent",
        }
    );
    let dialog = Paragraph::new(lines).block(
        modal_block(title, theme.accent, theme.popover)
            .style(Style::default().bg(theme.popover).fg(theme.ink)),
    );
    f.render_widget(dialog, popup);
}

#[cfg(test)]
mod tests {
    use super::{SettingsSection, forward_role_style, forward_state_style};
    use crate::theme::TuiTheme;
    use ratatui::style::Color;
    use rex_rune::{
        chrome_theme::BUILTINS,
        color::contrast,
        connection::tunnels::{TunnelRole, TunnelState},
    };

    fn rgb(color: Color) -> u32 {
        match color {
            Color::Rgb(r, g, b) => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
            other => panic!("expected RGB, got {other:?}"),
        }
    }

    #[test]
    fn forward_panel_state_and_role_colors_meet_contrast_on_every_builtin_theme() {
        for builtin in BUILTINS {
            let theme = TuiTheme::from_chrome(&builtin.chrome);
            let popover = rgb(theme.popover);
            for state in [
                TunnelState::Active,
                TunnelState::Away,
                TunnelState::Orphaned,
                TunnelState::Failed,
            ] {
                let fg = forward_state_style(state, &theme).fg.expect("state colour");
                let ratio = contrast(rgb(fg), popover);
                assert!(
                    ratio >= 4.5,
                    "{}: state {state:?} ratio {ratio:.2}",
                    builtin.name
                );
            }
            for role in [TunnelRole::Local, TunnelRole::Remote, TunnelRole::SshAgent] {
                let fg = forward_role_style(role, &theme).fg.expect("role colour");
                let ratio = contrast(rgb(fg), popover);
                assert!(
                    ratio >= 4.5,
                    "{}: role {role:?} ratio {ratio:.2}",
                    builtin.name
                );
            }
            let muted = super::readable_on(theme.muted, theme.popover, 4.5);
            let ratio = contrast(rgb(muted), popover);
            assert!(
                ratio >= 4.5,
                "{}: muted footer ratio {ratio:.2}",
                builtin.name
            );
            for warning in [theme.warning, theme.danger] {
                let adjusted = super::readable_on(warning, theme.popover, 4.5);
                assert!(
                    contrast(rgb(adjusted), popover) >= 4.5,
                    "{}: warning/danger ratio",
                    builtin.name
                );
            }
            assert!(
                contrast(rgb(theme.on_accent), rgb(theme.accent)) >= 4.5,
                "{}: selected row contrast",
                builtin.name
            );
        }
    }

    #[test]
    fn settings_section_steps_wrap_around() {
        assert_eq!(
            SettingsSection::General.step(1),
            SettingsSection::Appearance
        );
        assert_eq!(
            SettingsSection::General.step(-1),
            SettingsSection::Notifications
        );
        assert_eq!(
            SettingsSection::Notifications.step(1),
            SettingsSection::General
        );
    }
}
