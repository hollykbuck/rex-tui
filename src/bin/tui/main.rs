//! Terminal UI client for Rex servers.
mod input;
mod modals;
mod notifications;
mod render;
mod snapshot;
mod state;
mod theme;
mod ui;

use anyhow::Result;
use clap::Parser;
use crossterm::{
    cursor::SetCursorStyle,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{
        EnterAlternateScreen, LeaveAlternateScreen, SetTitle, disable_raw_mode, enable_raw_mode,
        supports_keyboard_enhancement,
    },
};
use ratatui::{Terminal, backend::CrosstermBackend, layout::Rect};
use rex_rune::{
    connection::{Command, HostCommand, HostConnection, NewSession},
    hosts::canonical_endpoint,
    settings::Settings,
};
use serde_json::json;
use std::{
    collections::HashSet,
    io::{self, Stdout},
    time::{Duration, Instant},
};

use crate::{
    input::{
        copy_to_clipboard_osc52, handle_key, handle_mouse, send_key_to_focused,
        sync_terminal_chrome,
    },
    modals::sync_forward_panel,
    notifications::process_notifications,
    render::{build_sidebar_rows, keep_sidebar_selection, render},
    snapshot::{capture_snapshot, compute_layout, sync_pane_sizes},
    state::{
        Args, CliCommand, ToastLevel, TuiConfig, TuiState, build_base_hosts, parse_prefix_spec,
        resolve_initial_host,
    },
    theme::resolve_set_theme,
};

struct TerminalGuard {
    keyboard_enhanced: bool,
}

impl TerminalGuard {
    fn enter(mouse_capture: bool) -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
        if mouse_capture {
            execute!(stdout, EnableMouseCapture)?;
        }
        let keyboard_enhanced = supports_keyboard_enhancement().unwrap_or(false)
            && execute!(
                stdout,
                PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::REPORT_EVENT_TYPES)
            )
            .is_ok();
        Ok(Self { keyboard_enhanced })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        if self.keyboard_enhanced {
            let _ = execute!(stdout, PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            stdout,
            SetCursorStyle::DefaultUserShape,
            SetTitle(""),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

fn run_list_mode(endpoint: &str, host_label: &str, json_output: bool) -> Result<()> {
    let host = HostConnection::spawn(endpoint.to_string(), None, None, None, false, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut connected_at: Option<Instant> = None;

    loop {
        let (connected, status, sessions_snapshot) = {
            let model = host.model.lock().expect("host model");
            let list: Vec<(String, String, usize, bool)> = model
                .sessions
                .iter()
                .map(|s| {
                    let windows = model
                        .views
                        .get(&s.session_id)
                        .map_or(0, |v| v.windows.len());
                    let active = model.selected.as_deref() == Some(s.session_id.as_str());
                    (
                        s.session_id.clone(),
                        if s.label.is_empty() {
                            s.session_id.clone()
                        } else {
                            s.label.clone()
                        },
                        windows,
                        active,
                    )
                })
                .collect();
            (model.connected, model.status.clone(), list)
        };

        if connected {
            let since = *connected_at.get_or_insert_with(Instant::now);
            if !sessions_snapshot.is_empty() || since.elapsed() >= Duration::from_millis(250) {
                if json_output {
                    let items: Vec<_> = sessions_snapshot
                        .iter()
                        .map(|(id, label, windows, active)| {
                            json!({
                                "session_id": id,
                                "label": label,
                                "windows": windows,
                                "active": active,
                            })
                        })
                        .collect();
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&json!({
                            "host": host_label,
                            "endpoint": endpoint,
                            "sessions": items,
                        }))?
                    );
                } else if sessions_snapshot.is_empty() {
                    println!("No sessions on {host_label} ({endpoint})");
                } else {
                    println!("{:<18} {:<24} TABS", "SESSION ID", "LABEL");
                    for (id, label, windows, active) in sessions_snapshot {
                        let mark = if active { "*" } else { " " };
                        println!("{mark}{:<17} {:<24} {}", id, label, windows);
                    }
                }
                return Ok(());
            }
        }

        if Instant::now() >= deadline {
            anyhow::bail!("timed out connecting to {host_label} ({endpoint}): {status}");
        }

        let _ = host.wake.recv_timeout(Duration::from_millis(50));
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let tui_config = TuiConfig::load();
    let (settings, settings_path) =
        Settings::load_default().unwrap_or_else(|_| (Settings::default(), Settings::path()));
    let base_hosts = build_base_hosts(Some(&settings), &tui_config, args.endpoint.as_deref());
    let (endpoint, host_label) = resolve_initial_host(&args, &base_hosts)?;

    if args.list || matches!(args.cmd, Some(CliCommand::Ls)) {
        return run_list_mode(&endpoint, &host_label, args.json);
    }

    let prefix_spec = args
        .prefix
        .or_else(|| {
            std::env::var("REX_TUI_PREFIX")
                .ok()
                .filter(|v| !v.trim().is_empty())
        })
        .or_else(|| tui_config.prefix.clone())
        .unwrap_or_else(|| "ctrl+b".into());
    let prefix = parse_prefix_spec(&prefix_spec)?;

    let create = args.new.map(|label| NewSession {
        label: Some(label),
        ..Default::default()
    });

    let _guard = TerminalGuard::enter(tui_config.mouse_capture)?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let initial_session = args.session.or_else(|| {
        if create.is_some() {
            None
        } else {
            settings
                .sessions
                .get(&canonical_endpoint(&endpoint))
                .cloned()
        }
    });

    let initial_theme = resolve_set_theme(&settings);
    let mut host = HostConnection::spawn(
        endpoint.clone(),
        initial_session,
        create,
        args.block,
        true,
        initial_theme,
    );
    if settings.sync_shared_hosts {
        let _ = host.commands.send(HostCommand::WatchSharedHosts);
    }

    let mut state = TuiState::new(
        prefix,
        tui_config,
        settings,
        settings_path,
        base_hosts,
        endpoint,
        host_label,
    );
    let res = run_loop(&mut terminal, &mut host, &mut state);
    drop(host);
    res
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    host: &mut HostConnection,
    state: &mut TuiState,
) -> Result<()> {
    while !state.should_quit {
        if let Some(target) = state.pending_switch.take() {
            let saved_session = state
                .settings
                .sessions
                .get(&canonical_endpoint(&target.endpoint))
                .cloned();
            let switch_theme = resolve_set_theme(&state.settings);
            *host = HostConnection::spawn(
                target.endpoint.clone(),
                saved_session,
                None,
                None,
                true,
                switch_theme,
            );
            if state.settings.sync_shared_hosts {
                let _ = host.commands.send(HostCommand::WatchSharedHosts);
            }
            state.settings.last_host = Some(target.endpoint.clone());
            state.save_settings();
            state.current_endpoint = target.endpoint;
            state.current_host_label = target.label.clone();
            state.last_sizes.clear();
            state.copy_mode = None;
            state.search = None;
            state.selection = None;
            state.mouse_drag = None;
            state.tab_drag = None;
            state.pending_selection_copy = None;
            state.confirm_close = None;
            state.session_picker = None;
            state.forward_panel = None;
            state.host_switcher = None;
            state.settings_modal = None;
            state.help_open = false;
            state.prev_tab_indicators.clear();
            state.prefetched_views.clear();
            let msg = format!("Switched to {}", target.label);
            state.push_toast("Host Switched", msg.clone(), ToastLevel::Info);
            state.copy_notice = Some(msg);
        }

        while host.wake.try_recv().is_ok() {}

        let term_size = terminal.size()?;
        let area = Rect::new(0, 0, term_size.width, term_size.height);
        let show_bar = state.tui_config.show_status_bar
            || state.prefix_active
            || state.copy_mode.is_some()
            || state.search.is_some()
            || state.copy_notice.is_some();
        let layout = compute_layout(area, show_bar, state);
        let snap = capture_snapshot(
            host,
            layout.panes,
            state.settings.generated_titles,
            state.session_picker.is_some(),
        );
        sync_forward_panel(&snap, state);
        if let Some(panel) = state.forward_panel.as_mut() {
            let desired = if snap.connected {
                snap.session_id
                    .clone()
                    .map(|session| (snap.server.epoch, session, panel.all_sessions))
            } else {
                None
            };
            if desired != panel.watch {
                match &desired {
                    Some((epoch, session, all)) => {
                        let _ = host.commands.send(HostCommand::WatchTunnels {
                            epoch: *epoch,
                            session: Some(session.clone()),
                            all: *all,
                        });
                    }
                    None => {
                        if snap.connected {
                            let _ = host.commands.send(HostCommand::WatchTunnels {
                                epoch: snap.server.epoch,
                                session: None,
                                all: false,
                            });
                        }
                    }
                }
                panel.watch = desired;
            }
        }
        let desired_prefetch: HashSet<String> = if layout.sidebar.is_some() {
            snap.sessions.iter().map(|s| s.id.clone()).collect()
        } else {
            HashSet::new()
        };
        if desired_prefetch != state.prefetched_views {
            let _ = host
                .commands
                .send(HostCommand::PrefetchViews(desired_prefetch.clone()));
            state.prefetched_views = desired_prefetch;
        }
        let previous_sidebar_selection = state
            .sidebar_list
            .selected()
            .and_then(|idx| state.last_sidebar_rows.get(idx))
            .map(|row| row.action.key());
        state.last_sidebar_rect = layout.sidebar;
        state.last_sidebar_rows = if layout.sidebar.is_some() {
            build_sidebar_rows(&snap, state)
        } else {
            Vec::new()
        };
        state.sidebar_list.select(keep_sidebar_selection(
            &state.last_sidebar_rows,
            previous_sidebar_selection.as_ref(),
        ));

        if let Some((session, block, revision, generation)) = state.pending_selection_copy.clone() {
            if snap.session_id.as_deref() != Some(session.as_str()) {
                state.pending_selection_copy = None;
            } else if let Some(pane) = snap.panes.iter().find(|p| p.block_id == block) {
                if pane.restore_generation != generation {
                    state.pending_selection_copy = None;
                } else if let Some(frame) = &pane.frame {
                    if frame.selection_revision == revision {
                        state.pending_selection_copy = None;
                        if let Some(text) = frame
                            .selection_text
                            .as_deref()
                            .filter(|text| !text.is_empty())
                        {
                            copy_to_clipboard_osc52(text);
                            let msg = format!("Copied {} chars", text.chars().count());
                            state.push_toast("Clipboard", msg.clone(), ToastLevel::Success);
                            state.copy_notice = Some(msg);
                        }
                    } else if frame.selection_revision > revision {
                        state.pending_selection_copy = None;
                    }
                }
            } else {
                state.pending_selection_copy = None;
            }
        }

        if let Some(text) = &snap.clipboard_text {
            copy_to_clipboard_osc52(text);
            let msg = format!("Copied {} chars", text.chars().count());
            state.push_toast("Clipboard", msg.clone(), ToastLevel::Success);
            state.copy_notice = Some(msg);
        }

        for yanked in &snap.yanked_texts {
            copy_to_clipboard_osc52(yanked);
            let msg = format!("Copied {} chars", yanked.chars().count());
            state.push_toast("Clipboard", msg.clone(), ToastLevel::Success);
            state.copy_notice = Some(msg);
        }
        process_notifications(&snap, state);
        if let Some(cm) = &state.copy_mode
            && snap
                .panes
                .iter()
                .find(|p| p.block_id == cm.block)
                .is_some_and(|p| p.copy_ended_epoch >= cm.epoch)
        {
            state.copy_mode = None;
        }

        sync_pane_sizes(host, &snap.panes, &mut state.last_sizes);

        let endpoint_display = state.current_endpoint.clone();
        terminal.draw(|f| render(f, &snap, &endpoint_display, state, layout))?;
        sync_terminal_chrome(&snap, state);

        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Release => {
                    if !state.prefix_active
                        && !state.has_overlay()
                        && state.copy_mode.is_none()
                        && !state.search.as_ref().is_some_and(|s| s.editing)
                    {
                        send_key_to_focused(host, &snap, key);
                    }
                }
                Event::Key(key) => {
                    handle_key(host, &snap, state, key);
                }
                Event::Paste(text) => {
                    if !state.has_overlay()
                        && let Some(block) = &snap.focused_block
                        && let Some(session) = &snap.session_id
                        && snap.pane_accepts_input(block)
                    {
                        let _ = host.commands.send(HostCommand::Terminal {
                            session: session.clone(),
                            block: block.clone(),
                            command: Command::Paste(text),
                        });
                    }
                }
                Event::Mouse(mouse) => {
                    handle_mouse(host, &snap, state, mouse);
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
    }
    Ok(())
}
