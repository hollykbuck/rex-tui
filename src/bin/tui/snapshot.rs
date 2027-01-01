//! Server model snapshot capture, tab status indicators, and pane layout calculations.
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use rex_rune::{
    connection::{
        Command, DEFAULT_TAB_LABEL, HostCommand, HostConnection, HostModel,
        activity::{DesktopNotice, ProgramState, TerminalProgress},
        hosts::SharedHostState,
        server_info::ServerInfo,
    },
    hosts::SharedHost,
    layout::{self, Side},
    terminal::Frame,
};
use std::{collections::HashMap, sync::Arc};

use crate::{
    state::{HostEntry, TuiState},
    ui::{fish_shorten_path, qr_half_block_lines},
};

#[derive(Clone)]
pub(crate) struct PaneView {
    pub(crate) block_id: String,
    pub(crate) rect: Rect,
    pub(crate) focused: bool,
    pub(crate) owner: bool,
    pub(crate) frame: Option<Arc<Frame>>,
    pub(crate) restore_generation: u64,
    pub(crate) copy_ended_epoch: u64,
}

pub(crate) struct SessionSummary {
    pub(crate) id: String,
    pub(crate) label: String,
}

#[derive(Clone)]
pub(crate) struct PickerPaneEntry {
    pub(crate) block_id: String,
    pub(crate) rect: [f64; 4],
    pub(crate) focused: bool,
    pub(crate) program: Option<String>,
    pub(crate) frame: Option<Arc<Frame>>,
}

pub(crate) struct PickerTabEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) active: bool,
    pub(crate) indicator: TabIndicator,
    pub(crate) program: Option<String>,
    pub(crate) panes: Vec<PickerPaneEntry>,
}

pub(crate) struct PickerSessionEntry {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) active: bool,
    pub(crate) tabs: Vec<PickerTabEntry>,
    pub(crate) preview_panes: Vec<PickerPaneEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabIndicator {
    None,
    Done,
    Working,
    Error,
    Blocked,
    Progress(u8),
    Indeterminate,
}

pub(crate) struct TabSummary {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) active: bool,
    pub(crate) indicator: TabIndicator,
    pub(crate) program: Option<String>,
}

pub(crate) struct ServerSnapshot {
    pub(crate) epoch: u64,
    pub(crate) server_info: ServerInfo,
    pub(crate) tailscale_in_flight: bool,
    pub(crate) tailscale_result: Option<String>,
    pub(crate) pairing_in_flight: bool,
    pub(crate) pairing_result: Option<String>,
    pub(crate) pairing_active: bool,
    pub(crate) pairing_qr_lines: Vec<String>,
    pub(crate) shared_raw: Vec<SharedHost>,
}

pub(crate) struct Snapshot {
    pub(crate) connected: bool,
    pub(crate) status: String,
    pub(crate) notice: Option<String>,
    pub(crate) session_id: Option<String>,
    pub(crate) session_label: String,
    pub(crate) sessions: Vec<SessionSummary>,
    pub(crate) shared_hosts: Vec<HostEntry>,
    pub(crate) server: ServerSnapshot,
    pub(crate) active_window_id: Option<String>,
    pub(crate) tabs: Vec<TabSummary>,
    pub(crate) panes: Vec<PaneView>,
    pub(crate) focused_block: Option<String>,
    pub(crate) zoomed: bool,
    /// Neighbour block IDs in order: [Left, Down, Up, Right].
    pub(crate) neighbours: [Option<String>; 4],
    pub(crate) yanked_texts: Vec<String>,
    pub(crate) clipboard_text: Option<String>,
    pub(crate) notices: Vec<DesktopNotice>,
    pub(crate) bells: Vec<(String, String)>,
    pub(crate) picker_sessions: Vec<PickerSessionEntry>,
}

pub(crate) fn capture_snapshot(
    host: &HostConnection,
    body: Rect,
    generated_titles: bool,
    include_picker: bool,
) -> Snapshot {
    let mut model = host.model.lock().expect("host model");
    let notices = std::mem::take(&mut model.notices);
    let bells = std::mem::take(&mut model.bells);
    let clipboard_text = model.clipboard.take().map(|copy| copy.text);
    let connected = model.connected;
    let status = model.status.clone();
    let notice = model.notice.clone();
    let session_id = model.selected.clone();
    let session_label = session_id
        .as_deref()
        .and_then(|id| model.sessions.iter().find(|s| s.session_id == id))
        .map(|s| s.label.clone())
        .filter(|l| !l.is_empty())
        .or_else(|| session_id.clone())
        .unwrap_or_else(|| "(no session)".into());

    let sessions = model
        .sessions
        .iter()
        .map(|s| SessionSummary {
            id: s.session_id.clone(),
            label: if s.label.is_empty() {
                s.session_id.clone()
            } else {
                s.label.clone()
            },
        })
        .collect();

    let (shared_hosts, shared_raw) = match &model.shared {
        SharedHostState::Loaded(list) => {
            let entries = list
                .hosts
                .iter()
                .filter_map(|h| {
                    h.first_valid_endpoint().map(|endpoint| HostEntry {
                        label: h.label.clone(),
                        endpoint,
                        source: "shared",
                    })
                })
                .collect();
            (entries, list.hosts.clone())
        }
        _ => (Vec::new(), Vec::new()),
    };

    let pairing_qr_lines = model
        .pairing_symbol
        .as_ref()
        .map(qr_half_block_lines)
        .unwrap_or_default();
    let server = ServerSnapshot {
        epoch: model.connection_epoch,
        server_info: model.server_info.clone(),
        tailscale_in_flight: model.tailscale_in_flight,
        tailscale_result: model.tailscale_result.clone(),
        pairing_in_flight: model.pairing_in_flight,
        pairing_result: model.pairing_result.clone(),
        pairing_active: model.pairing_link.is_some(),
        pairing_qr_lines,
        shared_raw,
    };

    let active_window_id = session_id
        .as_deref()
        .and_then(|sid| model.active_window_id(sid))
        .map(str::to_owned);

    let tabs = session_id
        .as_deref()
        .and_then(|sid| model.views.get(sid))
        .map(|view| {
            view.windows
                .iter()
                .enumerate()
                .filter_map(|(idx, w)| {
                    let id = w.window_id.clone()?;
                    let label = tab_display_label(&model, w, idx, generated_titles);
                    let active = active_window_id.as_deref() == Some(id.as_str());
                    let indicator = tab_indicator(w, &model.activity, &model.progress);
                    let program = tab_program(&model, w);
                    Some(TabSummary {
                        id,
                        label,
                        active,
                        indicator,
                        program,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut panes = Vec::new();
    let mut focused_block = None;
    let mut zoomed = false;
    let mut neighbours = [None, None, None, None];
    let mut yanked_texts = Vec::new();

    if let Some(window) = model.window() {
        focused_block = window.focused_block_id.clone();
        zoomed = window.zoomed_block_id.is_some();
        let (placements, _) = layout::placements(window, None);
        let multi = placements.len() > 1;
        for placement in placements {
            let rect = normalized_to_rect(placement.rect, body);
            let is_focused = focused_block.as_deref() == Some(placement.block.as_str());
            if focused_block.is_none() && is_focused {
                focused_block = Some(placement.block.clone());
            }
            let (frame, restore_generation, copy_ended_epoch, owner) = model
                .terminals
                .get(&placement.block)
                .map(|conn| {
                    let mut term = conn.model.lock().expect("terminal model");
                    if let Some(yank) = term.copy_yank.take() {
                        yanked_texts.push(yank.text);
                    }
                    (
                        term.frame.clone(),
                        term.restore_generation,
                        term.copy_ended_epoch,
                        term.owner,
                    )
                })
                .unwrap_or((None, 0, 0, false));
            let inner = if multi && rect.width >= 3 && rect.height >= 3 {
                Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2)
            } else {
                rect
            };
            panes.push(PaneView {
                block_id: placement.block,
                rect: if multi { rect } else { inner },
                focused: is_focused,
                owner,
                frame,
                restore_generation,
                copy_ended_epoch,
            });
        }
        if focused_block.is_none() {
            focused_block = panes.first().map(|p| p.block_id.clone());
            if let Some(first) = panes.first_mut() {
                first.focused = true;
            }
        }
        if let Some(block) = &focused_block {
            neighbours = [
                layout::neighbour(window, block, Side::Left),
                layout::neighbour(window, block, Side::Down),
                layout::neighbour(window, block, Side::Up),
                layout::neighbour(window, block, Side::Right),
            ];
        }
    }

    let picker_sessions = if include_picker {
        model
            .sessions
            .iter()
            .map(|s| {
                let is_active_sess = session_id.as_deref() == Some(s.session_id.as_str());
                let sess_active_win = model
                    .active_window_id(&s.session_id)
                    .map(str::to_owned);
                let tabs: Vec<PickerTabEntry> = model
                    .views
                    .get(&s.session_id)
                    .map(|view| {
                        view.windows
                            .iter()
                            .enumerate()
                            .filter_map(|(idx, w)| {
                                let id = w.window_id.clone()?;
                                let label = tab_display_label(&model, w, idx, generated_titles);
                                let active = sess_active_win.as_deref() == Some(id.as_str());
                                let indicator = tab_indicator(w, &model.activity, &model.progress);
                                let program = tab_program(&model, w);
                                let (placements, _) = layout::placements(w, None);
                                let panes: Vec<PickerPaneEntry> = placements
                                    .into_iter()
                                    .map(|placement| {
                                        let focused = w.focused_block_id.as_deref()
                                            == Some(placement.block.as_str());
                                        let program = block_program(&model, &placement.block);
                                        let frame = model.terminals.get(&placement.block).and_then(
                                            |c| c.model.lock().expect("terminal model").frame.clone(),
                                        );
                                        PickerPaneEntry {
                                            block_id: placement.block,
                                            rect: placement.rect,
                                            focused,
                                            program,
                                            frame,
                                        }
                                    })
                                    .collect();
                                Some(PickerTabEntry {
                                    id,
                                    label,
                                    active,
                                    indicator,
                                    program,
                                    panes,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let preview_panes = tabs
                    .iter()
                    .find(|t| t.active)
                    .or_else(|| tabs.first())
                    .map(|t| t.panes.clone())
                    .unwrap_or_default();
                PickerSessionEntry {
                    id: s.session_id.clone(),
                    label: if s.label.is_empty() {
                        s.session_id.clone()
                    } else {
                        s.label.clone()
                    },
                    active: is_active_sess,
                    tabs,
                    preview_panes,
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    Snapshot {
        connected,
        status,
        notice,
        session_id,
        session_label,
        sessions,
        shared_hosts,
        server,
        active_window_id,
        tabs,
        panes,
        focused_block,
        zoomed,
        neighbours,
        yanked_texts,
        clipboard_text,
        notices,
        bells,
        picker_sessions,
    }
}

pub(crate) fn normalized_to_rect(norm: [f64; 4], area: Rect) -> Rect {
    let x0 = area.x + (norm[0] * area.width as f64).round() as u16;
    let y0 = area.y + (norm[1] * area.height as f64).round() as u16;
    let x1 = area.x + ((norm[0] + norm[2]) * area.width as f64).round() as u16;
    let y1 = area.y + ((norm[1] + norm[3]) * area.height as f64).round() as u16;
    let w = x1.saturating_sub(x0).max(1).min(area.width);
    let h = y1.saturating_sub(y0).max(1).min(area.height);
    Rect::new(
        x0.min(area.right().saturating_sub(1)),
        y0.min(area.bottom().saturating_sub(1)),
        w,
        h,
    )
}

pub(crate) fn pane_content_rect(pane: &PaneView, multi: bool) -> Rect {
    if multi && pane.rect.width >= 3 && pane.rect.height >= 3 {
        Rect::new(
            pane.rect.x + 1,
            pane.rect.y + 1,
            pane.rect.width - 2,
            pane.rect.height - 2,
        )
    } else {
        pane.rect
    }
}

pub(crate) fn sync_pane_sizes(
    host: &HostConnection,
    panes: &[PaneView],
    last_sizes: &mut HashMap<String, (u16, u16)>,
) {
    let multi = panes.len() > 1;
    let session = {
        let model = host.model.lock().expect("host model");
        model.selected.clone()
    };
    let Some(session) = session else {
        return;
    };
    for pane in panes {
        let content = pane_content_rect(pane, multi);
        let size = (content.width.max(1), content.height.max(1));
        if last_sizes.get(&pane.block_id) != Some(&size) {
            last_sizes.insert(pane.block_id.clone(), size);
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: pane.block_id.clone(),
                command: Command::Resize(
                    size.0,
                    size.1,
                    size.0.saturating_mul(8),
                    size.1.saturating_mul(16),
                ),
            });
        }
    }
}

pub(crate) fn compute_layout(
    area: Rect,
    show_bar: bool,
    state: &TuiState,
) -> (Option<Rect>, Rect, Option<Rect>) {
    let (body_area, status_rect) = if show_bar && area.height > 1 {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(area);
        (chunks[0], Some(chunks[1]))
    } else {
        (area, None)
    };

    if state.settings.sidebar_open && body_area.width >= 40 {
        let sb_w = state
            .tui_config
            .sidebar_width
            .clamp(18, 48)
            .min(body_area.width / 2);
        let sidebar_rect = Rect::new(body_area.x, body_area.y, sb_w, body_area.height);
        let pane_area = Rect::new(
            body_area.x + sb_w,
            body_area.y,
            body_area.width - sb_w,
            body_area.height,
        );
        (Some(sidebar_rect), pane_area, status_rect)
    } else {
        (None, body_area, status_rect)
    }
}

pub(crate) fn tab_indicator(
    window: &rexrs::api::session::Window,
    activity: &HashMap<String, std::collections::BTreeMap<String, rex_rune::connection::activity::StatusRecord>>,
    progress: &HashMap<String, TerminalProgress>,
) -> TabIndicator {
    let (placements, _) = layout::placements(window, None);
    let mut best_prog: Option<ProgramState> = None;
    let mut best_progress: Option<TerminalProgress> = None;

    for placement in placements {
        if let Some(records) = activity.get(&placement.block) {
            for rec in records.values() {
                let rank = |s: ProgramState| match s {
                    ProgramState::Idle => 0,
                    ProgramState::Done => 1,
                    ProgramState::Working => 2,
                    ProgramState::Error => 3,
                    ProgramState::Blocked => 4,
                };
                if best_prog.map_or(true, |cur| rank(rec.state) > rank(cur)) {
                    best_prog = Some(rec.state);
                }
            }
        }
        if let Some(&prog) = progress.get(&placement.block)
            && best_progress.map_or(true, |cur| prog.rank() > cur.rank())
        {
            best_progress = Some(prog);
        }
    }

    match best_prog {
        Some(ProgramState::Blocked) => return TabIndicator::Blocked,
        Some(ProgramState::Error) => return TabIndicator::Error,
        Some(ProgramState::Working) => {
            if let Some(TerminalProgress::Set(Some(p))) = best_progress {
                return TabIndicator::Progress(p);
            }
            return TabIndicator::Working;
        }
        Some(ProgramState::Done) => return TabIndicator::Done,
        _ => {}
    }

    match best_progress {
        Some(TerminalProgress::Error(_)) => TabIndicator::Error,
        Some(TerminalProgress::Set(Some(p))) | Some(TerminalProgress::Paused(Some(p))) => {
            TabIndicator::Progress(p)
        }
        Some(TerminalProgress::Indeterminate)
        | Some(TerminalProgress::Set(None))
        | Some(TerminalProgress::Paused(None)) => TabIndicator::Indeterminate,
        None => TabIndicator::None,
    }
}

fn is_default_tab_label(window: &rexrs::api::session::Window) -> bool {
    let label = window.label.as_deref().filter(|l| !l.is_empty());
    let generated_win = label
        .and_then(|l| l.strip_prefix("Window "))
        .is_some_and(|suffix| {
            suffix.len() == 8
                && window
                    .window_id
                    .as_deref()
                    .is_some_and(|id| id.ends_with(suffix))
        });
    generated_win || label.is_none_or(|l| l == DEFAULT_TAB_LABEL)
}

fn focused_block_id_of(window: &rexrs::api::session::Window) -> Option<&str> {
    window.focused_block_id.as_deref().or_else(|| {
        window
            .layers
            .iter()
            .flat_map(|l| &l.blocks)
            .find_map(|b| b.block_id.as_deref())
    })
}

pub(crate) fn normalize_program_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let basename = trimmed
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed);
    let stripped = if basename.len() > 4 && basename[basename.len() - 4..].eq_ignore_ascii_case(".exe")
    {
        &basename[..basename.len() - 4]
    } else {
        basename
    };
    let clean = stripped.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

fn block_program(model: &HostModel, block: &str) -> Option<String> {
    let from_activity = model.activity.get(block).and_then(|records| {
        let rank = |s: ProgramState| match s {
            ProgramState::Idle => 0,
            ProgramState::Done => 1,
            ProgramState::Working => 2,
            ProgramState::Error => 3,
            ProgramState::Blocked => 4,
        };
        records
            .values()
            .filter(|rec| rec.app.as_deref().is_some_and(|a| !a.trim().is_empty()))
            .max_by_key(|rec| rank(rec.state))
            .and_then(|rec| rec.app.as_deref())
    });
    let raw = from_activity.or_else(|| model.programs.get(block).map(String::as_str))?;
    normalize_program_name(raw)
}

fn tab_program(model: &HostModel, window: &rexrs::api::session::Window) -> Option<String> {
    let block = focused_block_id_of(window)?;
    block_program(model, block)
}

fn tab_display_label(
    model: &HostModel,
    window: &rexrs::api::session::Window,
    idx: usize,
    generated: bool,
) -> String {
    if !is_default_tab_label(window) {
        return window.label.clone().unwrap_or_else(|| format!("tab {}", idx + 1));
    }
    let focused = focused_block_id_of(window);
    if let Some(title) = focused.and_then(|b| model.shown_title(b, generated)) {
        return fish_shorten_path(title.as_ref());
    }
    window
        .label
        .as_deref()
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("tab {}", idx + 1))
}

#[cfg(test)]
mod tests {
    use super::normalize_program_name;

    #[test]
    fn normalize_program_strips_exe_and_whitespace() {
        assert_eq!(normalize_program_name("  agy.EXE ").as_deref(), Some("agy"));
        assert_eq!(normalize_program_name("pwsh.exe").as_deref(), Some("pwsh"));
        assert_eq!(
            normalize_program_name(r"C:\Program Files\PowerShell\7\pwsh.exe").as_deref(),
            Some("pwsh")
        );
        assert_eq!(normalize_program_name("/usr/bin/nvim").as_deref(), Some("nvim"));
        assert_eq!(normalize_program_name("   "), None);
    }
}
