//! Keyboard/mouse routing, copy mode, search, pane actions, and key encoding.
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use crossterm::{
    cursor::SetCursorStyle,
    event::{
        DisableMouseCapture, EnableMouseCapture, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
        MouseButton, MouseEvent, MouseEventKind,
    },
    execute,
    terminal::SetTitle,
};
use ratatui::{layout::Rect, widgets::ListState};
use rex_rune::{
    connection::{
        Command, HostCommand, HostConnection, HumanClose, LayoutDrop, OwnMode,
        tailscale::TailscaleAction, tunnels::TunnelMode,
    },
    hosts::canonical_endpoint,
    layout,
    settings::{Host, terminal::CursorStyle as RexCursorStyle, validate_host},
    terminal::{
        CursorShape,
        copy_mode::{CopyModeInput, CopyModeOp, CopyMotion, CopyUnit},
        selection::{
            Geometry as SelectionGeometry, Input as SelectionInput, Phase as SelectionPhase,
        },
    },
};
use rexrs::api::session;
use serde_json::json;
use std::io::{self, Write};
use std::time::{Duration, Instant};

use crate::{
    modals::{
        ServerAction, TreePickerTarget, execute_tab_menu_action, forward_panel_rows, open_tab_menu,
        server_panel_items, settings_rows, sync_forward_panel, tree_picker_rows,
    },
    render::{activate_sidebar_row, set_sidebar_collapsed, tab_drop_target},
    snapshot::{Snapshot, pane_content_rect},
    state::{
        CloseConfirm, CopyModeState, ForwardField, ForwardFormState, ForwardPanelState,
        HostEditState, HostEntry, HostSwitcherState, MouseDragState, SearchState, SelectionState,
        ServerPanelState, SettingId, SettingsModalState, SettingsSection, SidebarAction,
        TabDragState, ToastLevel, TreePickerState, TuiHostConfig, TuiState,
        host_label_from_endpoint, parse_prefix_spec,
    },
    theme::{
        ThemePickerKind, apply_theme_picker_entry, filtered_theme_entries, open_theme_picker,
        revert_theme_picker, step_theme_setting,
    },
    ui::move_list_selection,
};

pub(crate) fn handle_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    key: KeyEvent,
) {
    if let Some(confirm) = state.confirm_close.take() {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                send_close(host, confirm);
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {}
            _ => {
                state.confirm_close = Some(confirm);
            }
        }
        return;
    }

    if state.tab_drag.is_some() {
        if key.code == KeyCode::Esc {
            state.tab_drag = None;
        }
        return;
    }

    if let Some(menu) = state.tab_menu.take() {
        handle_tab_menu_key(host, snap, state, menu, key);
        return;
    }

    if state.help_open {
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') | KeyCode::Enter
        ) {
            state.help_open = false;
        }
        return;
    }

    if state.settings_modal.is_some() {
        handle_settings_key(host, state, key);
        return;
    }

    if let Some(panel) = state.server_panel.take() {
        handle_server_panel_key(host, snap, state, panel, key);
        return;
    }

    if let Some(panel) = state.forward_panel.take() {
        handle_forward_panel_key(host, snap, state, panel, key);
        return;
    }

    if let Some(switcher) = state.host_switcher.take() {
        handle_host_switcher_key(host, snap, state, switcher, key);
        return;
    }

    if state.session_picker.is_some() {
        handle_session_picker_key(host, snap, state, key);
        return;
    }

    if state.display_panes_until.take().is_some() {
        if let Some(idx) = pane_index_from_key(key) {
            focus_pane_by_index(host, snap, idx);
        }
        return;
    }

    if state.search.as_ref().is_some_and(|s| s.editing) {
        handle_search_edit_key(host, state, key);
        return;
    }

    if state.copy_mode.is_some() {
        handle_copy_mode_key(host, snap, state, key);
        return;
    }

    if let Some(search) = &state.search {
        match key.code {
            KeyCode::Esc => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::Search(String::new()),
                });
                state.search = None;
                return;
            }
            KeyCode::Char('n') => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::SearchStep(true),
                });
                return;
            }
            KeyCode::Char('N') => {
                let _ = host.commands.send(HostCommand::Terminal {
                    session: search.session.clone(),
                    block: search.block.clone(),
                    command: Command::SearchStep(false),
                });
                return;
            }
            KeyCode::Char('/') => {
                if let Some(s) = &mut state.search {
                    s.editing = true;
                }
                return;
            }
            _ => {}
        }
    }

    if state.sidebar_focused && !state.prefix_active {
        handle_sidebar_key(host, snap, state, key);
        return;
    }

    state.copy_notice = None;

    if state.prefix_active {
        state.prefix_active = false;
        handle_prefix_key(host, snap, state, key);
        return;
    }

    if is_prefix_key(&state.prefix, key) {
        state.prefix_active = true;
        return;
    }

    send_key_to_focused(host, snap, key);
}

fn is_prefix_key(prefix: &crate::state::PrefixKey, key: KeyEvent) -> bool {
    key.code == prefix.code && key.modifiers == prefix.modifiers
}

fn handle_tab_menu_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mut menu: crate::state::TabMenuState,
    key: KeyEvent,
) {
    if let Some(buf) = &mut menu.renaming {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter => {
                let trimmed = buf.trim().to_string();
                if !trimmed.is_empty() {
                    if let Some(window) = &menu.window {
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.set_window_label".into(),
                            payload: json!({
                                "session_id": menu.session,
                                "window_id": window,
                                "label": trimmed,
                            }),
                        });
                    } else {
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.set_label".into(),
                            payload: json!({
                                "session_id": menu.session,
                                "label": trimmed,
                            }),
                        });
                    }
                }
            }
            KeyCode::Backspace => {
                buf.pop();
                state.tab_menu = Some(menu);
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                buf.push(c);
                state.tab_menu = Some(menu);
            }
            _ => {
                state.tab_menu = Some(menu);
            }
        }
        return;
    }

    let item_count = if menu.window.is_some() { 4 } else { 5 };
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {}
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut menu.list, item_count, -1);
            state.tab_menu = Some(menu);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut menu.list, item_count, 1);
            state.tab_menu = Some(menu);
        }
        KeyCode::Enter => {
            let idx = menu.list.selected().unwrap_or(0);
            execute_tab_menu_action(host, snap, state, menu, idx);
        }
        _ => {
            state.tab_menu = Some(menu);
        }
    }
}

fn handle_settings_key(host: &HostConnection, state: &mut TuiState, key: KeyEvent) {
    let Some(modal) = &mut state.settings_modal else {
        return;
    };

    if let Some(picker) = &mut modal.theme_picker {
        let filtered_len = filtered_theme_entries(picker).len();
        let preview_at =
            |picker: &mut crate::theme::ThemePickerState, state: &mut TuiState, idx: usize| {
                picker.list.select(Some(idx));
                let entry = filtered_theme_entries(picker).get(idx).cloned().cloned();
                let kind = picker.kind;
                if let Some(entry) = entry {
                    apply_theme_picker_entry(state, host, kind, &entry);
                }
            };
        let _ = preview_at;

        match key.code {
            KeyCode::Esc => {
                if let Some(taken) = modal.theme_picker.take() {
                    revert_theme_picker(state, host, taken);
                }
            }
            KeyCode::Enter => {
                modal.theme_picker = None;
                state.save_settings();
            }
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => {
                if filtered_len > 0 {
                    let next = match key.code {
                        KeyCode::Up => picker.list.selected().map_or(0, |i| i.saturating_sub(1)),
                        KeyCode::Down => picker
                            .list
                            .selected()
                            .map_or(0, |i| (i + 1).min(filtered_len - 1)),
                        KeyCode::PageUp => {
                            picker.list.selected().map_or(0, |i| i.saturating_sub(8))
                        }
                        KeyCode::PageDown => picker
                            .list
                            .selected()
                            .map_or(0, |i| (i + 8).min(filtered_len - 1)),
                        KeyCode::Home => 0,
                        KeyCode::End => filtered_len - 1,
                        _ => 0,
                    };
                    picker.list.select(Some(next));
                    let entry = filtered_theme_entries(picker).get(next).cloned().cloned();
                    let kind = picker.kind;
                    if let Some(entry) = entry {
                        apply_theme_picker_entry(state, host, kind, &entry);
                    }
                }
            }
            KeyCode::Backspace => {
                picker.filter.pop();
                let first = filtered_theme_entries(picker).first().cloned().cloned();
                if let Some(entry) = first {
                    picker.list.select(Some(0));
                    let kind = picker.kind;
                    apply_theme_picker_entry(state, host, kind, &entry);
                } else {
                    picker.list.select(None);
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                picker.filter.push(c);
                let first = filtered_theme_entries(picker).first().cloned().cloned();
                if let Some(entry) = first {
                    picker.list.select(Some(0));
                    let kind = picker.kind;
                    apply_theme_picker_entry(state, host, kind, &entry);
                } else {
                    picker.list.select(None);
                }
            }
            _ => {}
        }
        return;
    }

    if let Some(buf) = &mut modal.editing_prefix {
        match key.code {
            KeyCode::Esc => {
                modal.editing_prefix = None;
            }
            KeyCode::Enter => {
                let spec = buf.trim().to_string();
                match parse_prefix_spec(&spec) {
                    Ok(parsed) => {
                        state.prefix = parsed;
                        state.tui_config.prefix = Some(spec);
                        let _ = state.tui_config.save();
                        state.copy_notice = Some(format!("Prefix set to {}", state.prefix.label));
                        modal.editing_prefix = None;
                    }
                    Err(err) => {
                        state.copy_notice = Some(format!("Invalid prefix: {err}"));
                    }
                }
            }
            KeyCode::Backspace => {
                buf.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                buf.push(c);
            }
            _ => {}
        }
        return;
    }

    let section = state
        .settings_modal
        .as_ref()
        .map_or(SettingsSection::General, |m| m.section);
    let rows = settings_rows(state, section);
    let row_count = rows.len();
    let Some(modal) = &mut state.settings_modal else {
        return;
    };
    let selected = modal
        .list
        .selected()
        .unwrap_or(0)
        .min(row_count.saturating_sub(1));
    let setting_id = rows.get(selected).map(|r| r.0);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.settings_modal = None;
        }
        KeyCode::Tab => {
            modal.section = modal.section.step(1);
            modal.list.select(Some(0));
        }
        KeyCode::BackTab => {
            modal.section = modal.section.step(-1);
            modal.list.select(Some(0));
        }
        KeyCode::Char(c @ '1'..='4') => {
            let idx = (c as usize) - ('1' as usize);
            modal.section = SettingsSection::ALL[idx];
            modal.list.select(Some(0));
        }
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut modal.list, row_count, -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut modal.list, row_count, 1);
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if let Some(id) = setting_id {
                step_theme_setting(state, host, id, -1);
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Some(id) = setting_id {
                step_theme_setting(state, host, id, 1);
            }
        }
        KeyCode::Enter | KeyCode::Char(' ') => match setting_id {
            Some(SettingId::PrefixKey) => {
                let cur = state
                    .tui_config
                    .prefix
                    .clone()
                    .unwrap_or_else(|| "ctrl+b".into());
                modal.editing_prefix = Some(cur);
            }
            Some(SettingId::MouseCapture) => {
                state.tui_config.mouse_capture = !state.tui_config.mouse_capture;
                let mut stdout = io::stdout();
                if state.tui_config.mouse_capture {
                    let _ = execute!(stdout, EnableMouseCapture);
                } else {
                    let _ = execute!(stdout, DisableMouseCapture);
                }
                state.save_tui_config();
            }
            Some(SettingId::ScrollStep) => {
                state.tui_config.scroll_step = match state.tui_config.scroll_step {
                    6 => 12,
                    12 => 24,
                    24 => 48,
                    _ => 6,
                };
                state.save_tui_config();
            }
            Some(SettingId::StatusBar) => {
                state.tui_config.show_status_bar = !state.tui_config.show_status_bar;
                state.save_tui_config();
            }
            Some(SettingId::Sidebar) => {
                state.settings.sidebar_open = !state.settings.sidebar_open;
                if !state.settings.sidebar_open {
                    state.sidebar_focused = false;
                }
                state.save_settings();
            }
            Some(SettingId::SyncSharedHosts) => {
                state.settings.sync_shared_hosts = !state.settings.sync_shared_hosts;
                if state.settings.sync_shared_hosts {
                    let _ = host.commands.send(HostCommand::WatchSharedHosts);
                }
                state.save_settings();
            }
            Some(SettingId::LocalRexConfig) => {
                state.settings.local_rex_config = !state.settings.local_rex_config;
                state.save_settings();
            }
            Some(SettingId::GeneratedTitles) => {
                state.settings.generated_titles = !state.settings.generated_titles;
                state.save_settings();
            }
            Some(SettingId::AgentSessionNaming) => {
                state.settings.agent_session_naming = !state.settings.agent_session_naming;
                state.save_settings();
            }
            Some(SettingId::ForceCursorStyle) => {
                state.settings.terminal.cursor_force = !state.settings.terminal.cursor_force;
                state.last_cursor_style = None;
                state.save_settings();
            }
            Some(SettingId::CursorStyle) => {
                state.settings.terminal.cursor_style = match state.settings.terminal.cursor_style {
                    RexCursorStyle::Block => RexCursorStyle::Bar,
                    RexCursorStyle::Bar => RexCursorStyle::Underline,
                    RexCursorStyle::Underline => RexCursorStyle::Block,
                };
                state.last_cursor_style = None;
                state.save_settings();
            }
            Some(SettingId::ChromeTheme) => {
                let picker = open_theme_picker(state, ThemePickerKind::Chrome);
                if let Some(modal) = &mut state.settings_modal {
                    modal.theme_picker = Some(picker);
                }
            }
            Some(SettingId::TerminalTheme) => {
                let picker = open_theme_picker(state, ThemePickerKind::Terminal);
                if let Some(modal) = &mut state.settings_modal {
                    modal.theme_picker = Some(picker);
                }
            }
            Some(SettingId::ToastDelivery) => {
                state.tui_config.toast_delivery = state.tui_config.toast_delivery.next();
                state.save_tui_config();
                state.push_toast(
                    "Toast Delivery",
                    state.tui_config.toast_delivery.label(),
                    ToastLevel::Info,
                );
            }
            Some(SettingId::ToastPosition) => {
                state.tui_config.toast_position = state.tui_config.toast_position.toggle();
                state.save_tui_config();
                state.push_toast(
                    "Toast Position",
                    state.tui_config.toast_position.label(),
                    ToastLevel::Info,
                );
            }
            Some(SettingId::ToastDuration) => {
                state.tui_config.toast_seconds = match state.tui_config.toast_seconds {
                    2 => 4,
                    4 => 6,
                    6 => 8,
                    _ => 2,
                };
                state.save_tui_config();
            }
            Some(SettingId::SoundMode) => {
                state.tui_config.sound_mode = state.tui_config.sound_mode.toggle();
                state.save_tui_config();
            }
            Some(SettingId::PlaySounds) => {
                state.settings.notifications.play_sounds =
                    !state.settings.notifications.play_sounds;
                state.save_settings();
            }
            Some(SettingId::SystemNotifications) => {
                state.settings.notifications.system_notifications =
                    !state.settings.notifications.system_notifications;
                state.save_settings();
            }
            Some(SettingId::ShowInTabs) => {
                state.settings.notifications.show_in_tabs =
                    !state.settings.notifications.show_in_tabs;
                state.save_settings();
            }
            Some(SettingId::ShowWorkingInTabs) => {
                state.settings.notifications.show_working_in_tabs =
                    !state.settings.notifications.show_working_in_tabs;
                state.save_settings();
            }
            Some(SettingId::NotifyDone) => {
                state.settings.notifications.done = !state.settings.notifications.done;
                state.save_settings();
            }
            Some(SettingId::NotifyBlocked) => {
                state.settings.notifications.blocked = !state.settings.notifications.blocked;
                state.save_settings();
            }
            Some(SettingId::NotifyError) => {
                state.settings.notifications.error = !state.settings.notifications.error;
                state.save_settings();
            }
            Some(SettingId::NotifyWorking) => {
                state.settings.notifications.working = !state.settings.notifications.working;
                state.save_settings();
            }
            Some(SettingId::ProgramMessages) => {
                state.settings.notifications.program_messages =
                    !state.settings.notifications.program_messages;
                state.save_settings();
            }
            _ => {}
        },
        _ => {}
    }
}

fn close_forward_panel(host: &HostConnection, snap: &Snapshot, state: &mut TuiState) {
    let _ = host.commands.send(HostCommand::WatchTunnels {
        epoch: snap.server.epoch,
        session: None,
        all: false,
    });
    state.forward_panel = None;
}

fn submit_forward_form(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    form: &mut ForwardFormState,
) -> bool {
    let result = (|| -> Result<rex_rune::connection::tunnels::TunnelRequest, String> {
        let Some(session) = snap.session_id.as_deref() else {
            return Err("No session is selected".into());
        };
        let request = form.build_request(session)?;
        request.validate(snap.api_revision.unwrap_or(0))?;
        Ok(request)
    })();
    match result {
        Ok(request) => {
            let summary = format!("Creating forward: {}", form.mode.label());
            let _ = host.commands.send(HostCommand::CreateTunnel {
                epoch: snap.server.epoch,
                request,
            });
            state.copy_notice = Some(summary);
            true
        }
        Err(message) => {
            form.error = Some(message);
            false
        }
    }
}

fn handle_forward_panel_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mut panel: ForwardPanelState,
    key: KeyEvent,
) {
    if panel.form.is_some() {
        if panel.form.as_ref().is_some_and(|f| f.editing) {
            let field = panel.form.as_ref().and_then(|f| f.current_field());
            let Some(field) = field else {
                if let Some(form) = panel.form.as_mut() {
                    form.editing = false;
                }
                state.forward_panel = Some(panel);
                return;
            };
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    if let Some(form) = panel.form.as_mut() {
                        form.editing = false;
                    }
                }
                KeyCode::Backspace => {
                    if let Some(form) = panel.form.as_mut()
                        && let Some(text) = form.text_mut(field)
                    {
                        text.pop();
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if let Some(form) = panel.form.as_mut()
                        && let Some(text) = form.text_mut(field)
                        && text.chars().count() < 255
                    {
                        text.push(c);
                    }
                }
                _ => {}
            }
            if let Some(form) = panel.form.as_mut() {
                form.error = None;
            }
            state.forward_panel = Some(panel);
            return;
        }

        let current = panel.form.as_ref().and_then(|f| f.current_field());
        let submit = match key.code {
            KeyCode::Char('s') => true,
            KeyCode::Enter | KeyCode::Char(' ') => current == Some(ForwardField::Submit),
            _ => false,
        };
        if submit {
            let started = if let Some(form) = panel.form.as_mut() {
                submit_forward_form(host, snap, state, form)
            } else {
                false
            };
            if started {
                panel.form = None;
            }
            state.forward_panel = Some(panel);
            return;
        }
        match key.code {
            KeyCode::Esc => {
                panel.form = None;
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => {
                if let Some(form) = panel.form.as_mut() {
                    form.move_field(-1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => {
                if let Some(form) = panel.form.as_mut() {
                    form.move_field(1);
                }
            }
            KeyCode::Left | KeyCode::Right => {
                if let Some(form) = panel.form.as_mut()
                    && let Some(field) = form.current_field()
                {
                    if field.is_toggle() {
                        form.change_toggle(field, key.code == KeyCode::Right);
                        form.error = None;
                    } else if key.code == KeyCode::Left {
                        form.move_field(-1);
                    } else {
                        form.move_field(1);
                    }
                }
            }
            KeyCode::Char(' ') => {
                if let Some(form) = panel.form.as_mut()
                    && let Some(field) = form.current_field()
                    && field.is_toggle()
                {
                    form.change_toggle(field, true);
                    form.error = None;
                }
            }
            KeyCode::Enter => {
                if let Some(form) = panel.form.as_mut()
                    && let Some(field) = form.current_field()
                {
                    if field.is_text() {
                        form.editing = true;
                        form.error = None;
                    } else if field.is_toggle() {
                        form.change_toggle(field, true);
                        form.error = None;
                    }
                }
            }
            _ => {}
        }
        state.forward_panel = Some(panel);
        return;
    }

    if panel.editing_filter {
        match key.code {
            KeyCode::Esc => {
                panel.filter.clear();
                panel.editing_filter = false;
                panel.list.select(Some(0));
                panel.last_keys.clear();
            }
            KeyCode::Enter => {
                panel.editing_filter = false;
            }
            KeyCode::Backspace => {
                panel.filter.pop();
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && panel.filter.chars().count() < 128 =>
            {
                panel.filter.push(c);
            }
            _ => {}
        }
        state.forward_panel = Some(panel);
        sync_forward_panel(snap, state);
        return;
    }

    let rows = forward_panel_rows(snap, panel.all_sessions, &panel.filter);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            if key.code == KeyCode::Esc && !panel.filter.trim().is_empty() {
                panel.filter.clear();
                panel.editing_filter = false;
                panel.list.select(Some(0));
                panel.last_keys.clear();
            } else {
                close_forward_panel(host, snap, state);
                return;
            }
        }
        KeyCode::Char('/') => {
            panel.editing_filter = true;
        }
        KeyCode::Backspace => {
            if !panel.filter.is_empty() {
                panel.filter.pop();
                panel.last_keys.clear();
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut panel.list, rows.len(), -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut panel.list, rows.len(), 1);
        }
        KeyCode::Char('n') => {
            panel.form = Some(ForwardFormState::new(TunnelMode::Local));
        }
        KeyCode::Char('s') => {
            panel.form = Some(ForwardFormState::new(TunnelMode::SshAgent));
        }
        KeyCode::Char('a') => {
            panel.all_sessions = !panel.all_sessions;
            panel.list.select(Some(0));
            panel.last_keys.clear();
            panel.watch = None;
        }
        KeyCode::Char('r') | KeyCode::Char('R') => {
            let _ = host.commands.send(HostCommand::RefreshTunnels {
                epoch: snap.server.epoch,
            });
            state.copy_notice = Some("Refreshing forwards...".into());
        }
        KeyCode::Enter => {
            if let Some(index) = panel.list.selected()
                && let Some(view) = rows.get(index)
            {
                let listen = view.listen_display();
                if listen != "-" {
                    copy_to_clipboard_osc52(&listen);
                    let msg = format!("Copied {}", listen);
                    state.push_toast("Forward", msg.clone(), ToastLevel::Success);
                    state.copy_notice = Some(msg);
                }
            }
        }
        KeyCode::Char('f') | KeyCode::Char('c') | KeyCode::Delete => {
            if let Some(index) = panel.list.selected()
                && let Some(view) = rows.get(index)
            {
                let _ = host.commands.send(HostCommand::CloseTunnel {
                    epoch: snap.server.epoch,
                    session: view.session.clone(),
                    block: view.block_id.clone(),
                });
                state.copy_notice = Some(format!("Closing {} forward...", view.role.label()));
            }
        }
        KeyCode::Char('t') => {
            if let Some(index) = panel.list.selected()
                && let Some(view) = rows.get(index)
            {
                if view.state == rex_rune::connection::tunnels::TunnelState::Active
                    && view.owner.is_some()
                {
                    state.copy_notice =
                        Some("Forward is active; close it before taking it over.".into());
                } else {
                    let _ = host.commands.send(HostCommand::TakeoverTunnel {
                        epoch: snap.server.epoch,
                        session: view.session.clone(),
                        block: view.block_id.clone(),
                    });
                    state.copy_notice =
                        Some(format!("Taking over {} forward...", view.role.label()));
                }
            }
        }
        _ => {}
    }
    state.forward_panel = Some(panel);
    sync_forward_panel(snap, state);
}

fn handle_server_panel_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mut panel: ServerPanelState,
    key: KeyEvent,
) {
    if panel.show_qr {
        if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter) {
            panel.show_qr = false;
        }
        state.server_panel = Some(panel);
        return;
    }
    if panel.confirm_stop {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                let _ = host.commands.send(HostCommand::StopServer {
                    epoch: snap.server.epoch,
                });
                state.copy_notice = Some("Sent StopServer".into());
                return;
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {
                panel.confirm_stop = false;
                state.server_panel = Some(panel);
            }
            _ => {
                state.server_panel = Some(panel);
            }
        }
        return;
    }

    let rows = server_panel_items(snap);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return,
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut panel.list, rows.len(), -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut panel.list, rows.len(), 1);
        }
        KeyCode::Enter | KeyCode::Char(' ') => {
            if let Some(idx) = panel.list.selected()
                && let Some(action) = rows.get(idx).map(|(_, a)| *a)
            {
                let epoch = snap.server.epoch;
                let ts = snap
                    .server
                    .server_info
                    .process
                    .reported()
                    .and_then(|p| p.tailscale.as_ref());
                match action {
                    ServerAction::InfoOnly => {}
                    ServerAction::ReloadConfig => {
                        let _ = host.commands.send(HostCommand::ReloadConfig { epoch });
                        state.copy_notice = Some("Reloading server config...".into());
                    }
                    ServerAction::ToggleTailscale => {
                        if let Some(ts) = ts {
                            let act = if ts.state == "disabled" || ts.state == "off" {
                                TailscaleAction::Enable {
                                    allow_tailnet_members: ts.allow_tailnet_members,
                                }
                            } else {
                                TailscaleAction::Disable
                            };
                            let _ = host
                                .commands
                                .send(HostCommand::Tailscale { epoch, action: act });
                        }
                    }
                    ServerAction::ToggleTailnetMembers => {
                        if let Some(ts) = ts {
                            let _ = host.commands.send(HostCommand::Tailscale {
                                epoch,
                                action: TailscaleAction::SetMemberAccess {
                                    allow_tailnet_members: !ts.allow_tailnet_members,
                                },
                            });
                        }
                    }
                    ServerAction::ToggleOutbound => {
                        if let Some(ts) = ts
                            && let Some(outbound) = ts.outbound
                        {
                            let _ = host.commands.send(HostCommand::Tailscale {
                                epoch,
                                action: TailscaleAction::SetOutbound {
                                    outbound: !outbound,
                                },
                            });
                        }
                    }
                    ServerAction::TailscaleLogin => {
                        let _ = host.commands.send(HostCommand::Tailscale {
                            epoch,
                            action: TailscaleAction::Login,
                        });
                    }
                    ServerAction::OpenPairing => {
                        if snap.server.pairing_active && !snap.server.pairing_qr_lines.is_empty() {
                            panel.show_qr = true;
                        } else {
                            let _ = host.commands.send(HostCommand::OpenPairing { epoch });
                            panel.show_qr = true;
                        }
                    }
                    ServerAction::ClosePairing => {
                        let _ = host.commands.send(HostCommand::ClosePairing { epoch });
                    }
                    ServerAction::StopServer => {
                        panel.confirm_stop = true;
                    }
                }
            }
        }
        _ => {}
    }
    state.server_panel = Some(panel);
}

fn handle_host_switcher_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mut switcher: HostSwitcherState,
    key: KeyEvent,
) {
    if let Some(edit) = &mut switcher.edit {
        if edit.editing_text {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    edit.editing_text = false;
                }
                KeyCode::Backspace => match edit.field {
                    0 => {
                        edit.label.pop();
                    }
                    1 => {
                        edit.endpoint.pop();
                    }
                    2 => {
                        edit.shell.pop();
                    }
                    _ => {}
                },
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    match edit.field {
                        0 => edit.label.push(c),
                        1 => edit.endpoint.push(c),
                        2 => edit.shell.push(c),
                        _ => {}
                    }
                }
                _ => {}
            }
            state.host_switcher = Some(switcher);
            return;
        }

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                switcher.edit = None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                edit.field = edit.field.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                edit.field = (edit.field + 1).min(4);
            }
            KeyCode::Enter | KeyCode::Char(' ') => match edit.field {
                0..=2 => edit.editing_text = true,
                3 => edit.remote_control = !edit.remote_control,
                4 => edit.prompts = !edit.prompts,
                _ => {}
            },
            KeyCode::Char('s') => {
                let new_label = edit.label.trim().to_string();
                let new_ep = edit.endpoint.trim().to_string();
                let new_shell =
                    (!edit.shell.trim().is_empty()).then(|| edit.shell.trim().to_string());
                if !new_label.is_empty() && !new_ep.is_empty() {
                    let orig_canon = canonical_endpoint(&edit.original_endpoint);
                    if let Some(saved) = state
                        .settings
                        .hosts
                        .iter_mut()
                        .find(|h| canonical_endpoint(&h.endpoint) == orig_canon)
                    {
                        saved.label = new_label.clone();
                        saved.endpoint = new_ep.clone();
                        saved.shell = new_shell;
                        saved.remote_control = edit.remote_control;
                        saved.prompts = edit.prompts;
                        state.save_settings();
                    } else if validate_host(&new_label, &new_ep).is_ok() {
                        state.settings.hosts.push(Host {
                            label: new_label.clone(),
                            endpoint: new_ep.clone(),
                            remote_control: edit.remote_control,
                            prompts: edit.prompts,
                            pause_retries: false,
                            collapsed: false,
                            shell: new_shell,
                            shared: None,
                        });
                        state.save_settings();
                    }
                    if let Some(base) = state
                        .base_hosts
                        .iter_mut()
                        .find(|h| canonical_endpoint(&h.endpoint) == orig_canon)
                    {
                        base.label = new_label.clone();
                        base.endpoint = new_ep.clone();
                    }
                    if canonical_endpoint(&state.current_endpoint) == orig_canon {
                        state.current_host_label = new_label;
                    }
                    switcher.hosts = state.merged_hosts(&snap.shared_hosts);
                    switcher.edit = None;
                    state.copy_notice = Some("Saved host changes".into());
                }
            }
            _ => {}
        }
        state.host_switcher = Some(switcher);
        return;
    }

    if let Some(input) = &mut switcher.custom_input {
        match key.code {
            KeyCode::Esc => {
                switcher.custom_input = None;
            }
            KeyCode::Enter => {
                let ep = input.trim().to_string();
                if !ep.is_empty() {
                    let label = host_label_from_endpoint(&ep);
                    let mut saved_to_workspace = false;
                    if validate_host(&label, &ep).is_ok()
                        && !state
                            .settings
                            .hosts
                            .iter()
                            .any(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
                    {
                        state.settings.hosts.push(Host {
                            label: label.clone(),
                            endpoint: ep.clone(),
                            remote_control: false,
                            prompts: true,
                            pause_retries: false,
                            collapsed: false,
                            shell: None,
                            shared: None,
                        });
                        state.save_settings();
                        saved_to_workspace = true;
                    } else if !state
                        .tui_config
                        .hosts
                        .iter()
                        .any(|h| canonical_endpoint(&h.endpoint) == canonical_endpoint(&ep))
                    {
                        state.tui_config.hosts.push(TuiHostConfig {
                            label: label.clone(),
                            endpoint: ep.clone(),
                        });
                        state.save_tui_config();
                    }
                    let entry = HostEntry {
                        label,
                        endpoint: ep,
                        source: if saved_to_workspace { "saved" } else { "tui" },
                    };
                    if !state.base_hosts.iter().any(|h| {
                        canonical_endpoint(&h.endpoint) == canonical_endpoint(&entry.endpoint)
                    }) {
                        state.base_hosts.push(entry.clone());
                    }
                    state.pending_switch = Some(entry);
                }
                return;
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
            }
            _ => {}
        }
        state.host_switcher = Some(switcher);
        return;
    }

    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return,
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut switcher.list, switcher.hosts.len(), -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut switcher.list, switcher.hosts.len(), 1);
        }
        KeyCode::Enter => {
            if let Some(idx) = switcher.list.selected()
                && let Some(entry) = switcher.hosts.get(idx).cloned()
                && canonical_endpoint(&entry.endpoint)
                    != canonical_endpoint(&state.current_endpoint)
            {
                state.pending_switch = Some(entry);
            }
            return;
        }
        KeyCode::Char('a') | KeyCode::Char('c') => {
            switcher.custom_input = Some(String::new());
        }
        KeyCode::Char('e') => {
            if let Some(idx) = switcher.list.selected()
                && let Some(entry) = switcher.hosts.get(idx).cloned()
            {
                let canon = canonical_endpoint(&entry.endpoint);
                let saved = state
                    .settings
                    .hosts
                    .iter()
                    .find(|h| canonical_endpoint(&h.endpoint) == canon);
                switcher.edit = Some(HostEditState {
                    original_endpoint: entry.endpoint.clone(),
                    field: 0,
                    label: saved.map_or(entry.label, |h| h.label.clone()),
                    endpoint: saved.map_or(entry.endpoint, |h| h.endpoint.clone()),
                    shell: saved.and_then(|h| h.shell.clone()).unwrap_or_default(),
                    remote_control: saved.is_some_and(|h| h.remote_control),
                    prompts: saved.is_none_or(|h| h.prompts),
                    editing_text: false,
                });
            }
        }
        KeyCode::Char('p') => {
            if let Some(idx) = switcher.list.selected()
                && let Some(entry) = switcher.hosts.get(idx).cloned()
            {
                let id = state.next_write_id;
                state.next_write_id += 1;
                let _ = host.commands.send(HostCommand::PutSharedHost {
                    id,
                    epoch: snap.server.epoch,
                    host: json!({
                        "label": entry.label,
                        "endpoints": [entry.endpoint],
                    }),
                });
                state.copy_notice = Some(format!("Synced {} to server hosts", entry.label));
            }
        }
        KeyCode::Char('d') => {
            if let Some(idx) = switcher.list.selected()
                && let Some(entry) = switcher.hosts.get(idx).cloned()
            {
                let target_canon = canonical_endpoint(&entry.endpoint);
                if entry.source == "shared" {
                    if let Some(shared) = snap.server.shared_raw.iter().find(|sh| {
                        sh.first_valid_endpoint()
                            .is_some_and(|ep| canonical_endpoint(&ep) == target_canon)
                    }) {
                        let id = state.next_write_id;
                        state.next_write_id += 1;
                        let _ = host.commands.send(HostCommand::RemoveSharedHost {
                            id,
                            epoch: snap.server.epoch,
                            host_id: shared.id.clone(),
                        });
                        state.copy_notice = Some(format!("Removing shared host {}", entry.label));
                    }
                } else if entry.source == "saved" || entry.source == "tui" {
                    state
                        .settings
                        .hosts
                        .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                    let _ = state.settings.save_merged(&state.settings_path);
                    state
                        .tui_config
                        .hosts
                        .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                    let _ = state.tui_config.save();
                    state
                        .base_hosts
                        .retain(|h| canonical_endpoint(&h.endpoint) != target_canon);
                    switcher.hosts.remove(idx);
                    if switcher.hosts.is_empty() {
                        switcher.list.select(None);
                    } else {
                        switcher
                            .list
                            .select(Some(idx.min(switcher.hosts.len() - 1)));
                    }
                    state.copy_notice = Some(format!("Removed host {}", entry.label));
                }
            }
        }
        _ => {}
    }
    state.host_switcher = Some(switcher);
}

fn handle_session_picker_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    key: KeyEvent,
) {
    let Some(picker) = &mut state.session_picker else {
        return;
    };
    let rows = tree_picker_rows(snap, &picker.expanded);
    let selected = picker.list.selected().unwrap_or(0);
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            state.session_picker = None;
        }
        KeyCode::Up | KeyCode::Char('k') => {
            move_list_selection(&mut picker.list, rows.len(), -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            move_list_selection(&mut picker.list, rows.len(), 1);
        }
        KeyCode::Right | KeyCode::Char('l') => {
            if let Some(key) = rows.get(selected).and_then(|r| r.fold_key.as_ref()) {
                picker.expanded.insert(key.clone());
            }
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if let Some(row) = rows.get(selected) {
                let collapsed_self = row
                    .fold_key
                    .as_ref()
                    .is_some_and(|k| picker.expanded.remove(k));
                if !collapsed_self
                    && let Some(parent_key) = row.parent_key.clone()
                    && picker.expanded.remove(&parent_key)
                {
                    let next_rows = tree_picker_rows(snap, &picker.expanded);
                    if let Some(parent_idx) = next_rows
                        .iter()
                        .position(|r| r.fold_key.as_deref() == Some(parent_key.as_str()))
                    {
                        picker.list.select(Some(parent_idx));
                    }
                }
            }
        }
        KeyCode::Enter => {
            if let Some(row) = rows.get(selected) {
                match &row.target {
                    TreePickerTarget::Session(sid) => {
                        let _ = host.commands.send(HostCommand::Select(sid.clone()));
                        state
                            .settings
                            .sessions
                            .insert(canonical_endpoint(&state.current_endpoint), sid.clone());
                        state.save_settings();
                    }
                    TreePickerTarget::Tab { session, window } => {
                        if snap.session_id.as_deref() != Some(session.as_str()) {
                            let _ = host.commands.send(HostCommand::Select(session.clone()));
                            state.settings.sessions.insert(
                                canonical_endpoint(&state.current_endpoint),
                                session.clone(),
                            );
                            state.save_settings();
                        }
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.focus_window".into(),
                            payload: json!({"session_id": session, "window_id": window}),
                        });
                    }
                    TreePickerTarget::Pane {
                        session,
                        window,
                        block,
                    } => {
                        if snap.session_id.as_deref() != Some(session.as_str()) {
                            let _ = host.commands.send(HostCommand::Select(session.clone()));
                            state.settings.sessions.insert(
                                canonical_endpoint(&state.current_endpoint),
                                session.clone(),
                            );
                            state.save_settings();
                        }
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.focus_window".into(),
                            payload: json!({"session_id": session, "window_id": window}),
                        });
                        let _ = host.commands.send(HostCommand::Request {
                            method: "session.focus_block".into(),
                            payload: json!({"session_id": session, "block_id": block}),
                        });
                    }
                }
            }
            state.session_picker = None;
        }
        KeyCode::Char('c') => {
            let _ = host.commands.send(HostCommand::CreateSession {
                label: None,
                shell: None,
            });
            state.session_picker = None;
        }
        _ => {}
    }
}

fn handle_sidebar_key(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, key: KeyEvent) {
    if is_prefix_key(&state.prefix, key) {
        state.prefix_active = true;
        return;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Tab | KeyCode::Char('q') => {
            state.sidebar_focused = false;
        }
        KeyCode::Left | KeyCode::Char('h') => {
            if let Some(idx) = state.sidebar_list.selected() {
                set_sidebar_collapsed(snap, state, idx, Some(true));
            }
        }
        KeyCode::Right | KeyCode::Char('l') => {
            let expanded = state
                .sidebar_list
                .selected()
                .is_some_and(|idx| set_sidebar_collapsed(snap, state, idx, Some(false)));
            if !expanded {
                state.sidebar_focused = false;
            }
        }
        KeyCode::Char(' ') => {
            if let Some(idx) = state.sidebar_list.selected() {
                set_sidebar_collapsed(snap, state, idx, None);
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            let len = state.last_sidebar_rows.len();
            move_list_selection(&mut state.sidebar_list, len, -1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let len = state.last_sidebar_rows.len();
            move_list_selection(&mut state.sidebar_list, len, 1);
        }
        KeyCode::Enter => {
            if let Some(idx) = state.sidebar_list.selected() {
                activate_sidebar_row(host, snap, state, idx);
            }
        }
        KeyCode::Char('b') => {
            state.settings.sidebar_open = false;
            state.sidebar_focused = false;
            state.save_settings();
        }
        KeyCode::Char('n') => new_tab(host, snap),
        KeyCode::Char('c') => {
            let _ = host.commands.send(HostCommand::CreateSession {
                label: None,
                shell: None,
            });
        }
        _ => {}
    }
}

fn handle_prefix_key(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, key: KeyEvent) {
    if is_prefix_key(&state.prefix, key) {
        send_key_to_focused(host, snap, key);
        return;
    }

    match key.code {
        KeyCode::Char('d') => {
            state.should_quit = true;
        }
        KeyCode::Char('q') => {
            if !snap.panes.is_empty() {
                state.display_panes_until = Some(Instant::now() + Duration::from_secs(3));
            }
        }
        KeyCode::Char('[') => enter_copy_mode(host, snap, state),
        KeyCode::Char('/') => enter_search(host, snap, state, true),
        KeyCode::PageUp => scroll_focused(host, snap, -(state.tui_config.scroll_step as isize)),
        KeyCode::PageDown => scroll_focused(host, snap, state.tui_config.scroll_step as isize),
        KeyCode::Char(',') => {
            let mut list = ListState::default();
            list.select(Some(0));
            state.settings_modal = Some(SettingsModalState {
                section: SettingsSection::General,
                list,
                editing_prefix: None,
                theme_picker: None,
                tab_hits: Vec::new(),
            });
        }
        KeyCode::Char('b') => {
            state.settings.sidebar_open = !state.settings.sidebar_open;
            if !state.settings.sidebar_open {
                state.sidebar_focused = false;
            }
            state.save_settings();
        }
        KeyCode::Char('e') => {
            if !state.settings.sidebar_open {
                state.settings.sidebar_open = true;
                state.save_settings();
            }
            state.sidebar_focused = !state.sidebar_focused;
        }
        KeyCode::Char('?') => {
            state.help_open = true;
        }
        KeyCode::Char('f') => {
            state.forward_panel = Some(ForwardPanelState::new(false));
        }
        KeyCode::Char('F') => {
            state.forward_panel = Some(ForwardPanelState::new(true));
        }
        KeyCode::Char('H') => {
            let hosts = state.merged_hosts(&snap.shared_hosts);
            let active_canon = canonical_endpoint(&state.current_endpoint);
            let selected = hosts
                .iter()
                .position(|h| canonical_endpoint(&h.endpoint) == active_canon)
                .or_else(|| (!hosts.is_empty()).then_some(0));
            let mut list = ListState::default();
            list.select(selected);
            state.host_switcher = Some(HostSwitcherState {
                list,
                hosts,
                custom_input: None,
                edit: None,
            });
        }
        KeyCode::Char('I') => {
            let mut list = ListState::default();
            list.select(Some(0));
            state.server_panel = Some(ServerPanelState {
                list,
                confirm_stop: false,
                show_qr: false,
            });
        }
        KeyCode::Char('s') => {
            let mut expanded = std::collections::HashSet::new();
            if let Some(sid) = &snap.session_id {
                expanded.insert(sid.clone());
            }
            let mut list = ListState::default();
            let current_idx = snap
                .session_id
                .as_deref()
                .and_then(|id| snap.sessions.iter().position(|s| s.id == id))
                .or_else(|| (!snap.sessions.is_empty()).then_some(0));
            list.select(current_idx);
            state.session_picker = Some(TreePickerState {
                list,
                expanded,
                expand_all_tabs: false,
            });
        }
        KeyCode::Char('w') => {
            let expanded: std::collections::HashSet<String> =
                snap.sessions.iter().map(|s| s.id.clone()).collect();
            let mut list = ListState::default();
            list.select((!snap.sessions.is_empty()).then_some(0));
            state.session_picker = Some(TreePickerState {
                list,
                expanded,
                expand_all_tabs: true,
            });
        }
        KeyCode::Char('c') | KeyCode::Char('t') => new_tab(host, snap),
        KeyCode::Char('C') => {
            let _ = host.commands.send(HostCommand::CreateSession {
                label: None,
                shell: None,
            });
        }
        KeyCode::Char('%') => split_pane(host, snap, "horizontal"),
        KeyCode::Char('"') => split_pane(host, snap, "vertical"),
        KeyCode::Char('z') => toggle_zoom(host, snap),
        KeyCode::Char('x') => {
            if let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) {
                state.confirm_close = Some(CloseConfirm::Pane {
                    session: session.clone(),
                    block: block.clone(),
                });
            }
        }
        KeyCode::Char('&') => {
            if let (Some(session), Some(window)) = (&snap.session_id, &snap.active_window_id) {
                let label = snap
                    .tabs
                    .iter()
                    .find(|t| t.id == *window)
                    .map_or_else(|| "tab".into(), |t| t.label.clone());
                state.confirm_close = Some(CloseConfirm::Tab {
                    session: session.clone(),
                    window: window.clone(),
                    label,
                });
            }
        }
        KeyCode::Char('n') => cycle_tab(host, snap, 1),
        KeyCode::Char('p') => cycle_tab(host, snap, -1),
        KeyCode::Char(d @ '1'..='9') => {
            select_tab(host, snap, (d as u8 - b'1') as usize);
        }
        KeyCode::Char('o') => cycle_pane(host, snap),
        KeyCode::Left | KeyCode::Char('h') => focus_neighbour(host, snap, 0),
        KeyCode::Down | KeyCode::Char('j') => focus_neighbour(host, snap, 1),
        KeyCode::Up | KeyCode::Char('k') => focus_neighbour(host, snap, 2),
        KeyCode::Right | KeyCode::Char('l') => focus_neighbour(host, snap, 3),
        _ if key.code == state.prefix.code && key.modifiers == state.prefix.modifiers => {
            send_key_to_focused(host, snap, key);
        }
        _ => {}
    }
}

pub(crate) fn split_pane(host: &HostConnection, snap: &Snapshot, direction: &str) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    let payload = json!({
        "session_id": session,
        "anchor_id": block,
        "direction": direction,
        "side": "after",
        "layout": layout::shell_layout(None, None),
        "focus": true,
    });
    let _ = host.commands.send(HostCommand::NewTerminal {
        method: "session.new_split".into(),
        payload,
        cwd_from: block.clone(),
    });
}

pub(crate) fn new_tab_in_session(host: &HostConnection, session: &str, cwd_from: Option<&str>) {
    let payload = json!({
        "session_id": session,
        "layout": layout::shell_layout(None, None),
        "focus": true,
    });
    let cmd = match cwd_from {
        Some(block) => HostCommand::NewTerminal {
            method: "session.new_window".into(),
            payload,
            cwd_from: block.to_owned(),
        },
        None => HostCommand::Request {
            method: "session.new_window".into(),
            payload,
        },
    };
    let _ = host.commands.send(cmd);
}

pub(crate) fn new_tab(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    new_tab_in_session(host, session, snap.focused_block.as_deref());
}

fn toggle_zoom(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    let _ = host.commands.send(HostCommand::Request {
        method: "session.zoom_block".into(),
        payload: json!({
            "session_id": session,
            "block_id": block,
            "zoomed": !snap.zoomed,
        }),
    });
}

fn send_close(host: &HostConnection, confirm: CloseConfirm) {
    let (kind, payload) = match confirm {
        CloseConfirm::Pane { session, block } => (
            HumanClose::Pane,
            json!({"session_id": session, "block_id": block}),
        ),
        CloseConfirm::Tab {
            session, window, ..
        } => (
            HumanClose::Tab,
            json!({"session_id": session, "window_id": window}),
        ),
        CloseConfirm::Session { session, .. } => {
            (HumanClose::Session, json!({"session_id": session}))
        }
    };
    let _ = host.commands.send(HostCommand::Close {
        kind,
        payload,
        epoch: None,
        undo_for_secs: None,
    });
}

fn select_tab(host: &HostConnection, snap: &Snapshot, index: usize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if let Some(tab) = snap.tabs.get(index) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_window".into(),
            payload: json!({"session_id": session, "window_id": tab.id}),
        });
    }
}

fn focus_neighbour(host: &HostConnection, snap: &Snapshot, dir_idx: usize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if let Some(target) = snap.neighbours.get(dir_idx).and_then(|n| n.as_ref()) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_block".into(),
            payload: json!({"session_id": session, "block_id": target}),
        });
    }
}

fn cycle_tab(host: &HostConnection, snap: &Snapshot, delta: isize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if snap.tabs.len() <= 1 {
        return;
    }
    let current = snap.tabs.iter().position(|t| t.active).unwrap_or(0) as isize;
    let len = snap.tabs.len() as isize;
    let next = ((current + delta).rem_euclid(len)) as usize;
    if let Some(tab) = snap.tabs.get(next) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_window".into(),
            payload: json!({"session_id": session, "window_id": tab.id}),
        });
    }
}

fn cycle_pane(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if snap.panes.len() <= 1 {
        return;
    }
    let current = snap
        .focused_block
        .as_deref()
        .and_then(|id| snap.panes.iter().position(|p| p.block_id == id))
        .unwrap_or(0);
    let next = (current + 1) % snap.panes.len();
    if let Some(pane) = snap.panes.get(next) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_block".into(),
            payload: json!({"session_id": session, "block_id": pane.block_id}),
        });
    }
}

fn pane_index_from_key(key: KeyEvent) -> Option<usize> {
    if !key.modifiers.is_empty() {
        return None;
    }
    match key.code {
        KeyCode::Char(d @ '0'..='9') => Some((d as u8 - b'0') as usize),
        _ => None,
    }
}

fn focus_pane_by_index(host: &HostConnection, snap: &Snapshot, idx: usize) {
    let Some(session) = &snap.session_id else {
        return;
    };
    if let Some(pane) = snap.panes.get(idx) {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_block".into(),
            payload: json!({"session_id": session, "block_id": pane.block_id}),
        });
    }
}

fn pointer_cell(content: Rect, cols: u16, rows: u16, mouse: &MouseEvent) -> (u16, u16) {
    let cols = cols.max(1);
    let rows = rows.max(1);
    let x = i32::from(mouse.column) - i32::from(content.x);
    let y = i32::from(mouse.row) - i32::from(content.y);
    (
        x.clamp(0, i32::from(cols) - 1) as u16,
        y.clamp(0, i32::from(rows) - 1) as u16,
    )
}

fn mouse_payload(action: &str, cell: (u16, u16), modifiers: KeyModifiers) -> serde_json::Value {
    json!({
        "action": action,
        "button": "left",
        "x": cell.0,
        "y": cell.1,
        "mods": mods_string(modifiers),
    })
}

fn send_selection_phase(
    host: &HostConnection,
    state: &mut TuiState,
    session: &str,
    pane: &crate::snapshot::PaneView,
    content: Rect,
    mouse: &MouseEvent,
    phase: SelectionPhase,
) -> Option<u64> {
    let frame = pane.frame.as_ref()?;
    let cols = frame.cols.max(1);
    let rows = frame.rows.max(1);
    let visible_rows = content.height.max(1).min(rows).max(1);
    let local_x = f64::from(mouse.column) - f64::from(content.x);
    let local_y = f64::from(mouse.row) - f64::from(content.y);
    let col = (local_x.max(0.).floor() as u16).min(cols.saturating_sub(1));
    let row = (local_y.max(0.).floor() as u16).min(visible_rows.saturating_sub(1));
    let revision = state.next_selection_revision;
    state.next_selection_revision = state.next_selection_revision.wrapping_add(1).max(1);
    let input = SelectionInput {
        generation: pane.restore_generation,
        revision,
        phase,
        at: (col, row),
        position: (local_x, local_y),
        geometry: SelectionGeometry {
            columns: u32::from(cols),
            cell_width: 1,
            padding_left: 0,
            screen_height: u32::from(content.height.max(1)),
        },
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: session.to_owned(),
        block: pane.block_id.clone(),
        command: Command::Selection(input),
    });
    Some(revision)
}

fn clear_selection(host: &HostConnection, snap: &Snapshot, state: &mut TuiState) {
    state.pending_selection_copy = None;
    let Some(selection) = state.selection.take() else {
        return;
    };
    let pane = snap
        .panes
        .iter()
        .find(|pane| {
            pane.block_id == selection.block
                && snap.session_id.as_deref() == Some(selection.session.as_str())
        })
        .or_else(|| {
            snap.panes
                .iter()
                .find(|pane| pane.block_id == selection.block)
        });
    let Some(pane) = pane else {
        return;
    };
    let Some(frame) = pane.frame.as_ref() else {
        return;
    };
    let revision = state.next_selection_revision;
    state.next_selection_revision = state.next_selection_revision.wrapping_add(1).max(1);
    let cols = frame.cols.max(1);
    let rows = frame.rows.max(1);
    let input = SelectionInput {
        generation: pane.restore_generation,
        revision,
        phase: SelectionPhase::Clear,
        at: (0, 0),
        position: (0., 0.),
        geometry: SelectionGeometry {
            columns: u32::from(cols),
            cell_width: 1,
            padding_left: 0,
            screen_height: u32::from(rows),
        },
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: selection.session,
        block: selection.block,
        command: Command::Selection(input),
    });
}

fn update_pointer_drag(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mouse: &MouseEvent,
    release: bool,
) {
    if let Some(drag) = state.mouse_drag.take() {
        let current = snap.panes.iter().find(|pane| {
            pane.block_id == drag.block && snap.session_id.as_deref() == Some(drag.session.as_str())
        });
        let (content, cols, rows) = current
            .and_then(|pane| {
                pane.frame.as_ref().map(|frame| {
                    let content = if snap.panes.len() > 1 {
                        pane_content_rect(pane, true)
                    } else {
                        pane.rect
                    };
                    (content, frame.cols.max(1), frame.rows.max(1))
                })
            })
            .unwrap_or((drag.content, drag.cols, drag.rows));
        let cell = pointer_cell(content, cols, rows, mouse);
        let action = if release { "release" } else { "motion" };
        let _ = host.commands.send(HostCommand::Terminal {
            session: drag.session.clone(),
            block: drag.block.clone(),
            command: Command::Mouse(mouse_payload(action, cell, mouse.modifiers)),
        });
        if !release {
            state.mouse_drag = Some(MouseDragState {
                session: drag.session,
                block: drag.block,
                content,
                cols,
                rows,
            });
        }
        return;
    }

    let Some(selection) = state.selection.clone() else {
        return;
    };
    if !selection.dragging {
        return;
    }
    let Some(pane) = snap.panes.iter().find(|pane| {
        pane.block_id == selection.block
            && snap.session_id.as_deref() == Some(selection.session.as_str())
    }) else {
        state.selection = None;
        state.pending_selection_copy = None;
        return;
    };
    if pane.restore_generation != selection.generation {
        state.selection = None;
        state.pending_selection_copy = None;
        return;
    }
    let multi = snap.panes.len() > 1;
    let content = pane_content_rect(pane, multi);
    let phase = if release {
        SelectionPhase::Up
    } else {
        SelectionPhase::Move
    };
    if let Some(revision) =
        send_selection_phase(host, state, &selection.session, pane, content, mouse, phase)
    {
        if release {
            state.selection = Some(SelectionState {
                session: selection.session.clone(),
                block: selection.block.clone(),
                generation: selection.generation,
                dragging: false,
                moved: selection.moved,
            });
            if selection.moved && state.settings.terminal.copy_on_selection {
                state.pending_selection_copy = Some((
                    selection.session,
                    selection.block,
                    revision,
                    selection.generation,
                ));
            }
        } else {
            state.selection = Some(SelectionState {
                session: selection.session,
                block: selection.block,
                generation: selection.generation,
                dragging: true,
                moved: true,
            });
        }
    } else {
        state.selection = None;
    }
}

fn sidebar_arrow_column(label: &str, sidebar: Rect) -> Option<u16> {
    let leading = label.chars().take_while(|c| *c == ' ').count();
    let arrow = label.chars().nth(leading)?;
    matches!(arrow, '▸' | '▾').then_some(sidebar.x + 1 + leading as u16)
}

const TAB_DRAG_SLOP: u16 = 2;

fn finish_tab_drag(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    drag: TabDragState,
    mouse: &MouseEvent,
) {
    if drag.epoch != snap.server.epoch || snap.session_id.as_deref() != Some(drag.session.as_str())
    {
        return;
    }
    if !drag.moved {
        let _ = host.commands.send(HostCommand::Request {
            method: "session.focus_window".into(),
            payload: json!({"session_id": drag.session, "window_id": drag.window}),
        });
        return;
    }
    let Some(bar) = state.last_tab_bar_rect else {
        return;
    };
    let Some(target) = tab_drop_target(
        &snap.tabs,
        &state.last_tab_hits,
        bar,
        &drag.window,
        mouse.column,
        mouse.row,
    ) else {
        return;
    };
    let mut operation = session::MoveWindow::new(drag.session, drag.window);
    operation.before_window_id = target.before_window_id;
    let _ = host.commands.send(HostCommand::LayoutDrop {
        epoch: drag.epoch,
        operation: LayoutDrop::MoveWindow(operation),
    });
}

pub(crate) fn handle_mouse(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    mouse: MouseEvent,
) {
    if let Some(menu) = state.tab_menu.take() {
        if menu.renaming.is_some() {
            state.tab_menu = Some(menu);
            return;
        }
        let p = menu.popup;
        let inside = mouse.column >= p.x
            && mouse.column < p.right()
            && mouse.row >= p.y
            && mouse.row < p.bottom();
        if inside && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
            if mouse.row > p.y && mouse.row + 1 < p.bottom() {
                let idx = (mouse.row - p.y - 1) as usize;
                execute_tab_menu_action(host, snap, state, menu, idx);
            } else {
                state.tab_menu = Some(menu);
            }
        } else if !matches!(mouse.kind, MouseEventKind::Down(_)) {
            state.tab_menu = Some(menu);
        }
        return;
    }

    if let Some(modal) = &mut state.settings_modal {
        if modal.theme_picker.is_none()
            && modal.editing_prefix.is_none()
            && matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
            && let Some((_, sec)) = modal.tab_hits.iter().find(|(r, _)| {
                mouse.column >= r.x
                    && mouse.column < r.right()
                    && mouse.row >= r.y
                    && mouse.row < r.bottom()
            })
        {
            modal.section = *sec;
            modal.list.select(Some(0));
        }
        return;
    }

    if state.has_overlay() {
        return;
    }

    if let Some(mut drag) = state.tab_drag.take() {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if mouse.column.abs_diff(drag.start_column) >= TAB_DRAG_SLOP {
                    drag.moved = true;
                }
                drag.column = mouse.column;
                drag.row = mouse.row;
                state.tab_drag = Some(drag);
            }
            MouseEventKind::Up(MouseButton::Left) => {
                finish_tab_drag(host, snap, state, drag, &mouse);
            }
            _ => {
                state.tab_drag = Some(drag);
            }
        }
        return;
    }

    if state.mouse_drag.is_some() || state.selection.as_ref().is_some_and(|s| s.dragging) {
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                update_pointer_drag(host, snap, state, &mouse, false);
                return;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                update_pointer_drag(host, snap, state, &mouse, true);
                return;
            }
            MouseEventKind::Moved => return,
            _ => {}
        }
    }

    if let Some(hit) = state
        .last_tab_hits
        .iter()
        .find(|h| {
            mouse.column >= h.rect.x
                && mouse.column < h.rect.right()
                && mouse.row >= h.rect.y
                && mouse.row < h.rect.bottom()
        })
        .cloned()
    {
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                state.tab_drag = Some(TabDragState {
                    session: hit.session,
                    window: hit.window,
                    start_column: mouse.column,
                    column: mouse.column,
                    row: mouse.row,
                    moved: false,
                    epoch: snap.server.epoch,
                });
            }
            MouseEventKind::Down(MouseButton::Right) => {
                open_tab_menu(
                    state,
                    hit.session,
                    Some(hit.window),
                    hit.label,
                    hit.default_title,
                    mouse.column,
                    mouse.row,
                );
            }
            _ => {}
        }
        return;
    }

    if let Some(sb) = state.last_sidebar_rect
        && mouse.column >= sb.x
        && mouse.column < sb.right()
        && mouse.row >= sb.y
        && mouse.row < sb.bottom()
    {
        if matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left | MouseButton::Right)
        ) {
            state.sidebar_focused = true;
            if mouse.row > sb.y && mouse.row + 1 < sb.bottom() {
                let rel_row = (mouse.row - sb.y - 1) as usize;
                let idx = state.sidebar_list.offset() + rel_row;
                if idx < state.last_sidebar_rows.len() {
                    state.sidebar_list.select(Some(idx));
                    let on_session_arrow = state.last_sidebar_rows.get(idx).is_some_and(|row| {
                        matches!(row.action, SidebarAction::SelectSession(_))
                            && sidebar_arrow_column(&row.label, sb) == Some(mouse.column)
                    });
                    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right)) {
                        if let Some(row) = state.last_sidebar_rows.get(idx).cloned() {
                            match row.action {
                                SidebarAction::SelectTab { session, window } => {
                                    let label = row.label.trim().to_string();
                                    open_tab_menu(
                                        state,
                                        session,
                                        Some(window),
                                        label,
                                        row.default_title,
                                        mouse.column,
                                        mouse.row,
                                    );
                                }
                                SidebarAction::SelectSession(session) => {
                                    let label = row
                                        .label
                                        .trim()
                                        .trim_start_matches(['▸', '▾'])
                                        .trim()
                                        .to_string();
                                    open_tab_menu(
                                        state,
                                        session,
                                        None,
                                        label,
                                        false,
                                        mouse.column,
                                        mouse.row,
                                    );
                                }
                                SidebarAction::SwitchHost(_) => {}
                            }
                        }
                    } else if on_session_arrow {
                        set_sidebar_collapsed(snap, state, idx, None);
                    } else {
                        activate_sidebar_row(host, snap, state, idx);
                    }
                }
            }
        }
        return;
    }
    if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left)) {
        state.sidebar_focused = false;
        state.display_panes_until = None;
    }
    let Some(session) = &snap.session_id else {
        return;
    };
    let multi = snap.panes.len() > 1;
    let Some((pane, content)) = snap.panes.iter().find_map(|pane| {
        let r = pane.rect;
        (mouse.column >= r.x
            && mouse.column < r.right()
            && mouse.row >= r.y
            && mouse.row < r.bottom())
        .then(|| (pane, pane_content_rect(pane, multi)))
    }) else {
        return;
    };
    let block_id = pane.block_id.clone();
    let frame_cols = pane
        .frame
        .as_ref()
        .map_or(content.width.max(1), |frame| frame.cols.max(1));
    let frame_rows = pane
        .frame
        .as_ref()
        .map_or(content.height.max(1), |frame| frame.rows.max(1));
    let cell = pointer_cell(content, frame_cols, frame_rows, &mouse);
    let tracking = pane
        .frame
        .as_ref()
        .is_some_and(|frame| frame.mouse_tracking);
    let shift = mouse.modifiers.contains(KeyModifiers::SHIFT);
    let accepts_input = snap.pane_accepts_input(&block_id);

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if snap.focused_block.as_deref() != Some(block_id.as_str()) {
                let _ = host.commands.send(HostCommand::Request {
                    method: "session.focus_block".into(),
                    payload: json!({"session_id": session, "block_id": block_id}),
                });
            }
            if !accepts_input {
                return;
            }
            if tracking && !shift {
                clear_selection(host, snap, state);
                state.mouse_drag = Some(MouseDragState {
                    session: session.clone(),
                    block: block_id.clone(),
                    content,
                    cols: frame_cols,
                    rows: frame_rows,
                });
                let _ = host.commands.send(HostCommand::Terminal {
                    session: session.clone(),
                    block: block_id,
                    command: Command::Mouse(mouse_payload("press", cell, mouse.modifiers)),
                });
                return;
            }
            let different_selection = state.selection.as_ref().is_some_and(|selection| {
                selection.session != *session || selection.block != block_id
            });
            if different_selection {
                clear_selection(host, snap, state);
            }
            state.mouse_drag = None;
            state.pending_selection_copy = None;
            if !pane.owner {
                let _ = host.commands.send(HostCommand::Claim {
                    session: session.clone(),
                    blocks: vec![block_id.clone()],
                    mode: OwnMode::Take,
                });
            }
            if send_selection_phase(
                host,
                state,
                session,
                pane,
                content,
                &mouse,
                SelectionPhase::Down(1),
            )
            .is_some()
            {
                state.selection = Some(SelectionState {
                    session: session.clone(),
                    block: block_id,
                    generation: pane.restore_generation,
                    dragging: true,
                    moved: false,
                });
            } else {
                state.selection = None;
            }
        }
        MouseEventKind::Up(MouseButton::Left) => {}
        MouseEventKind::ScrollUp => {
            if !accepts_input {
                return;
            }
            let command = if tracking {
                Command::Wheel(json!({
                    "x": cell.0,
                    "y": cell.1,
                    "delta_x": 0,
                    "delta_y": -3,
                }))
            } else {
                Command::Scroll(-3)
            };
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command,
            });
        }
        MouseEventKind::ScrollDown => {
            if !accepts_input {
                return;
            }
            let command = if tracking {
                Command::Wheel(json!({
                    "x": cell.0,
                    "y": cell.1,
                    "delta_x": 0,
                    "delta_y": 3,
                }))
            } else {
                Command::Scroll(3)
            };
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command,
            });
        }
        _ => {}
    }
}

pub(crate) fn send_key_to_focused(host: &HostConnection, snap: &Snapshot, key: KeyEvent) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
    if !snap.pane_accepts_input(block) {
        return;
    }
    if let KeyCode::Char(c) = key.code
        && !c.is_ascii()
        && !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        if key.kind != KeyEventKind::Release {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block.clone(),
                command: Command::Paste(c.to_string()),
            });
        }
        return;
    }
    let Some(payload) = crossterm_key_payload(key) else {
        return;
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: session.clone(),
        block: block.clone(),
        command: Command::Key(payload),
    });
}

fn crossterm_key_payload(key: KeyEvent) -> Option<serde_json::Value> {
    let (name, text, unshifted) = match key.code {
        KeyCode::Enter => ("enter".to_owned(), "\n".to_owned(), 0u32),
        KeyCode::Tab => ("tab".to_owned(), "\t".to_owned(), 0u32),
        KeyCode::BackTab => ("tab".to_owned(), String::new(), 0u32),
        KeyCode::Backspace => ("backspace".to_owned(), String::new(), 0u32),
        KeyCode::Delete => ("delete".to_owned(), String::new(), 0u32),
        KeyCode::Esc => ("escape".to_owned(), String::new(), 0u32),
        KeyCode::Left => ("arrow_left".to_owned(), String::new(), 0u32),
        KeyCode::Right => ("arrow_right".to_owned(), String::new(), 0u32),
        KeyCode::Up => ("arrow_up".to_owned(), String::new(), 0u32),
        KeyCode::Down => ("arrow_down".to_owned(), String::new(), 0u32),
        KeyCode::Home => ("home".to_owned(), String::new(), 0u32),
        KeyCode::End => ("end".to_owned(), String::new(), 0u32),
        KeyCode::PageUp => ("page_up".to_owned(), String::new(), 0u32),
        KeyCode::PageDown => ("page_down".to_owned(), String::new(), 0u32),
        KeyCode::Insert => ("insert".to_owned(), String::new(), 0u32),
        KeyCode::F(n) => (format!("f{n}"), String::new(), 0u32),
        KeyCode::Char(c) => {
            let name = char_key_name(c)?;
            let plain = !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
            let text = if plain { c.to_string() } else { String::new() };
            (name, text, c.to_ascii_lowercase() as u32)
        }
        _ => return None,
    };

    let mut mods = key.modifiers;
    if key.code == KeyCode::BackTab {
        mods |= KeyModifiers::SHIFT;
    }

    let action = match key.kind {
        KeyEventKind::Press => "press",
        KeyEventKind::Repeat => "repeat",
        KeyEventKind::Release => "release",
    };
    let text = if key.kind == KeyEventKind::Release {
        String::new()
    } else {
        text
    };
    let consumed_mods = if matches!(key.code, KeyCode::Char(_))
        && mods.contains(KeyModifiers::SHIFT)
        && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SUPER)
    {
        "shift"
    } else {
        ""
    };

    Some(json!({
        "key": name,
        "mods": mods_string(mods),
        "consumed_mods": consumed_mods,
        "text": text,
        "unshifted_codepoint": unshifted,
        "composing": false,
        "action": action,
    }))
}

fn char_key_name(c: char) -> Option<String> {
    let lower = c.to_ascii_lowercase();
    Some(match lower {
        'a'..='z' => format!("key_{lower}"),
        '0' | ')' => "digit_0".into(),
        '1' | '!' => "digit_1".into(),
        '2' | '@' => "digit_2".into(),
        '3' | '#' => "digit_3".into(),
        '4' | '$' => "digit_4".into(),
        '5' | '%' => "digit_5".into(),
        '6' | '^' => "digit_6".into(),
        '7' | '&' => "digit_7".into(),
        '8' | '*' => "digit_8".into(),
        '9' | '(' => "digit_9".into(),
        '-' | '_' => "minus".into(),
        '=' | '+' => "equal".into(),
        '[' | '{' => "bracket_left".into(),
        ']' | '}' => "bracket_right".into(),
        '\\' | '|' => "backslash".into(),
        ';' | ':' => "semicolon".into(),
        '\'' | '"' => "quote".into(),
        ',' | '<' => "comma".into(),
        '.' | '>' => "period".into(),
        '/' | '?' => "slash".into(),
        '`' | '~' => "backquote".into(),
        ' ' => "space".into(),
        _ => return None,
    })
}

fn mods_string(mods: KeyModifiers) -> String {
    [
        (mods.contains(KeyModifiers::SHIFT), "shift"),
        (mods.contains(KeyModifiers::CONTROL), "ctrl"),
        (mods.contains(KeyModifiers::ALT), "alt"),
        (mods.contains(KeyModifiers::SUPER), "super"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect::<Vec<_>>()
    .join("+")
}

pub(crate) fn copy_to_clipboard_osc52(text: &str) {
    let encoded = BASE64.encode(text.as_bytes());
    let mut stdout = io::stdout();
    let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
    let _ = stdout.flush();
}

pub(crate) fn sync_terminal_chrome(snap: &Snapshot, state: &mut TuiState) {
    let active_tab = snap
        .tabs
        .iter()
        .find(|t| t.active)
        .map(|t| t.label.as_str());
    let title = match active_tab {
        Some(tab) => format!(
            "[{}] {} - {}",
            state.current_host_label, snap.session_label, tab
        ),
        None => format!("[{}] {}", state.current_host_label, snap.session_label),
    };
    if title != state.last_title {
        state.last_title = title.clone();
        let mut stdout = io::stdout();
        let _ = execute!(stdout, SetTitle(title));
    }

    let focused_cursor = if state.settings.terminal.cursor_force {
        let shape = match state.settings.terminal.cursor_style {
            RexCursorStyle::Block => CursorShape::Block,
            RexCursorStyle::Bar => CursorShape::Bar,
            RexCursorStyle::Underline => CursorShape::Underline,
        };
        Some((shape, false))
    } else {
        snap.panes
            .iter()
            .find(|p| p.focused)
            .and_then(|p| p.frame.as_ref())
            .map(|f| (f.cursor_shape, f.cursor_steady))
    };
    if focused_cursor != state.last_cursor_style {
        state.last_cursor_style = focused_cursor;
        if let Some((shape, steady)) = focused_cursor {
            let style = match (shape, steady) {
                (CursorShape::Bar, true) => SetCursorStyle::SteadyBar,
                (CursorShape::Bar, false) => SetCursorStyle::BlinkingBar,
                (CursorShape::Underline, true) => SetCursorStyle::SteadyUnderScore,
                (CursorShape::Underline, false) => SetCursorStyle::BlinkingUnderScore,
                (CursorShape::Block | CursorShape::Hollow, true) => SetCursorStyle::SteadyBlock,
                (CursorShape::Block | CursorShape::Hollow, false) => SetCursorStyle::BlinkingBlock,
            };
            let mut stdout = io::stdout();
            let _ = execute!(stdout, style);
        }
    }
}

fn scroll_focused(host: &HostConnection, snap: &Snapshot, delta: isize) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    let _ = host.commands.send(HostCommand::Terminal {
        session: session.clone(),
        block: block.clone(),
        command: Command::Scroll(delta),
    });
}

fn enter_search(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, editing: bool) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    if let Some(prev) = &state.search
        && (prev.session != *session || prev.block != *block)
    {
        let _ = host.commands.send(HostCommand::Terminal {
            session: prev.session.clone(),
            block: prev.block.clone(),
            command: Command::Search(String::new()),
        });
    }
    state.search = Some(SearchState {
        session: session.clone(),
        block: block.clone(),
        query: String::new(),
        editing,
    });
}

fn handle_search_edit_key(host: &HostConnection, state: &mut TuiState, key: KeyEvent) {
    let Some(search) = &mut state.search else {
        return;
    };
    match key.code {
        KeyCode::Esc => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(String::new()),
            });
            state.search = None;
        }
        KeyCode::Enter => {
            search.editing = false;
            if state.copy_mode.is_some() {
                let session = search.session.clone();
                let block = search.block.clone();
                let _ = host.commands.send(HostCommand::Terminal {
                    session,
                    block,
                    command: Command::SearchStep(false),
                });
            }
        }
        KeyCode::Backspace => {
            search.query.pop();
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(search.query.clone()),
            });
        }
        KeyCode::Char(c)
            if !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
        {
            search.query.push(c);
            let _ = host.commands.send(HostCommand::Terminal {
                session: search.session.clone(),
                block: search.block.clone(),
                command: Command::Search(search.query.clone()),
            });
        }
        _ => {}
    }
}

fn enter_copy_mode(host: &HostConnection, snap: &Snapshot, state: &mut TuiState) {
    let (Some(session), Some(block)) = (&snap.session_id, &snap.focused_block) else {
        return;
    };
    let Some(pane) = snap.panes.iter().find(|p| p.block_id == *block) else {
        return;
    };
    let epoch = state.next_copy_epoch;
    state.next_copy_epoch += 1;
    let cm = CopyModeState {
        session: session.clone(),
        block: block.clone(),
        epoch,
        revision: 1,
        count_buf: String::new(),
        pending_g: false,
    };
    let multi = snap.panes.len() > 1;
    let rows = pane_content_rect(pane, multi).height.max(1);
    let _ = host.commands.send(HostCommand::Terminal {
        session: cm.session.clone(),
        block: cm.block.clone(),
        command: Command::CopyMode(CopyModeInput {
            generation: pane.restore_generation,
            epoch: cm.epoch,
            revision: cm.revision,
            visible_rows: Some(rows),
            op: CopyModeOp::Begin,
        }),
    });
    state.copy_mode = Some(cm);
}

fn send_copy_op(host: &HostConnection, snap: &Snapshot, cm: &mut CopyModeState, op: CopyModeOp) {
    let Some(pane) = snap.panes.iter().find(|p| p.block_id == cm.block) else {
        return;
    };
    cm.revision += 1;
    let multi = snap.panes.len() > 1;
    let rows = pane_content_rect(pane, multi).height.max(1);
    let _ = host.commands.send(HostCommand::Terminal {
        session: cm.session.clone(),
        block: cm.block.clone(),
        command: Command::CopyMode(CopyModeInput {
            generation: pane.restore_generation,
            epoch: cm.epoch,
            revision: cm.revision,
            visible_rows: Some(rows),
            op,
        }),
    });
}

fn handle_copy_mode_key(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    key: KeyEvent,
) {
    let Some(mut cm) = state.copy_mode.take() else {
        return;
    };
    let take_count = |cm: &mut CopyModeState| -> u32 {
        if cm.count_buf.is_empty() {
            1
        } else {
            let c = cm.count_buf.parse::<u32>().unwrap_or(1).max(1);
            cm.count_buf.clear();
            c
        }
    };

    if cm.pending_g {
        cm.pending_g = false;
        if key.code == KeyCode::Char('g') {
            let op = if cm.count_buf.is_empty() {
                CopyModeOp::Move {
                    motion: CopyMotion::Top,
                    count: 1,
                }
            } else {
                let line = cm.count_buf.parse::<usize>().unwrap_or(1).max(1);
                cm.count_buf.clear();
                CopyModeOp::Move {
                    motion: CopyMotion::LineNumber(line),
                    count: 1,
                }
            };
            send_copy_op(host, snap, &mut cm, op);
            state.copy_mode = Some(cm);
            return;
        }
    }

    match key.code {
        KeyCode::Char('q') => {
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Esc => {
            let has_sel = snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .and_then(|p| p.frame.as_ref())
                .and_then(|f| f.copy)
                .is_some_and(|c| c.unit.is_some());
            if has_sel {
                send_copy_op(host, snap, &mut cm, CopyModeOp::ClearSelection);
                state.copy_mode = Some(cm);
            } else {
                send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            }
            return;
        }
        KeyCode::Char('g') => {
            cm.pending_g = true;
        }
        KeyCode::Char('G') => {
            let op = if cm.count_buf.is_empty() {
                CopyModeOp::Move {
                    motion: CopyMotion::Bottom,
                    count: 1,
                }
            } else {
                let line = cm.count_buf.parse::<usize>().unwrap_or(1).max(1);
                cm.count_buf.clear();
                CopyModeOp::Move {
                    motion: CopyMotion::LineNumber(line),
                    count: 1,
                }
            };
            send_copy_op(host, snap, &mut cm, op);
        }
        KeyCode::Char(d @ '1'..='9') => {
            if cm.count_buf.len() < 4 {
                cm.count_buf.push(d);
            }
        }
        KeyCode::Char('0') if !cm.count_buf.is_empty() => {
            if cm.count_buf.len() < 4 {
                cm.count_buf.push('0');
            }
        }
        KeyCode::Char('0') => {
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::LineStart,
                    count: 1,
                },
            );
        }
        KeyCode::Char('^') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::FirstNonBlank,
                    count: 1,
                },
            );
        }
        KeyCode::Char('$') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::LineEnd,
                    count: 1,
                },
            );
        }
        KeyCode::Char('h') | KeyCode::Left => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Left,
                    count,
                },
            );
        }
        KeyCode::Char('j') | KeyCode::Down => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Down,
                    count,
                },
            );
        }
        KeyCode::Char('k') | KeyCode::Up => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Up,
                    count,
                },
            );
        }
        KeyCode::Char('l') | KeyCode::Right => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::Right,
                    count,
                },
            );
        }
        KeyCode::Char('w') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordForward,
                    count,
                },
            );
        }
        KeyCode::Char('b') if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordBackward,
                    count,
                },
            );
        }
        KeyCode::Char('e') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::WordEnd,
                    count,
                },
            );
        }
        KeyCode::Char('W') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordForward,
                    count,
                },
            );
        }
        KeyCode::Char('B') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordBackward,
                    count,
                },
            );
        }
        KeyCode::Char('E') => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::BigWordEnd,
                    count,
                },
            );
        }
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::HalfPageUp,
                    count,
                },
            );
        }
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::HalfPageDown,
                    count,
                },
            );
        }
        KeyCode::PageUp | KeyCode::Char('b')
            if key.modifiers.contains(KeyModifiers::CONTROL) || key.code == KeyCode::PageUp =>
        {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::PageUp,
                    count,
                },
            );
        }
        KeyCode::PageDown | KeyCode::Char('f')
            if key.modifiers.contains(KeyModifiers::CONTROL) || key.code == KeyCode::PageDown =>
        {
            let count = take_count(&mut cm);
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::PageDown,
                    count,
                },
            );
        }
        KeyCode::Char('H') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportTop,
                    count: 1,
                },
            );
        }
        KeyCode::Char('M') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportMiddle,
                    count: 1,
                },
            );
        }
        KeyCode::Char('L') => {
            cm.count_buf.clear();
            send_copy_op(
                host,
                snap,
                &mut cm,
                CopyModeOp::Move {
                    motion: CopyMotion::ViewportBottom,
                    count: 1,
                },
            );
        }
        KeyCode::Char('v') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Block));
        }
        KeyCode::Char('v') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Char));
        }
        KeyCode::Char('V') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::Select(CopyUnit::Line));
        }
        KeyCode::Char('o') => {
            cm.count_buf.clear();
            send_copy_op(host, snap, &mut cm, CopyModeOp::SwapEnds);
        }
        KeyCode::Char('y') | KeyCode::Enter => {
            let has_sel = snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .and_then(|p| p.frame.as_ref())
                .and_then(|f| f.copy)
                .is_some_and(|c| c.unit.is_some());
            if has_sel {
                cm.count_buf.clear();
                send_copy_op(host, snap, &mut cm, CopyModeOp::Yank);
            } else {
                let count = take_count(&mut cm);
                send_copy_op(host, snap, &mut cm, CopyModeOp::YankLine { count });
            }
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Char('Y') => {
            let count = take_count(&mut cm);
            send_copy_op(host, snap, &mut cm, CopyModeOp::YankLine { count });
            send_copy_op(host, snap, &mut cm, CopyModeOp::End);
            return;
        }
        KeyCode::Char('/') => {
            state.copy_mode = Some(cm);
            enter_search(host, snap, state, true);
            return;
        }
        KeyCode::Char('n') if state.search.is_some() => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: cm.session.clone(),
                block: cm.block.clone(),
                command: Command::SearchStep(true),
            });
            send_copy_op(host, snap, &mut cm, CopyModeOp::ToMatch);
        }
        KeyCode::Char('N') if state.search.is_some() => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: cm.session.clone(),
                block: cm.block.clone(),
                command: Command::SearchStep(false),
            });
            send_copy_op(host, snap, &mut cm, CopyModeOp::ToMatch);
        }
        _ => {}
    }

    state.copy_mode = Some(cm);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_char_payload_omits_text() {
        let ev = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL);
        let p = crossterm_key_payload(ev).expect("payload");
        assert_eq!(p["key"], "key_d");
        assert_eq!(p["mods"], "ctrl");
        assert_eq!(p["consumed_mods"], "");
        assert_eq!(p["text"], "");
        assert_eq!(p["unshifted_codepoint"], 'd' as u32);
    }

    #[test]
    fn plain_char_payload_keeps_text() {
        let ev = KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE);
        let p = crossterm_key_payload(ev).expect("payload");
        assert_eq!(p["key"], "key_d");
        assert_eq!(p["mods"], "");
        assert_eq!(p["text"], "d");
    }

    #[test]
    fn prefix_key_requires_exact_modifiers() {
        let prefix = crate::state::PrefixKey::default();
        assert!(is_prefix_key(
            &prefix,
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL)
        ));
        assert!(!is_prefix_key(
            &prefix,
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE)
        ));
    }

    #[test]
    fn pane_index_digit_parses_zero_through_nine() {
        assert_eq!(
            pane_index_from_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE)),
            Some(0)
        );
        assert_eq!(
            pane_index_from_key(KeyEvent::new(KeyCode::Char('9'), KeyModifiers::NONE)),
            Some(9)
        );
        assert_eq!(
            pane_index_from_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::CONTROL)),
            None
        );
        assert_eq!(
            pane_index_from_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)),
            None
        );
    }
}
