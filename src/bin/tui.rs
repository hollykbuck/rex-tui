//! Terminal UI client for Rex servers.
use anyhow::Result;
use clap::Parser;
use crossterm::{
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
        MouseEventKind,
    },
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ghostty_vt::style::Underline;
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
};
use rex_rune::{
    connection::{Command, HostCommand, HostConnection, HumanClose, NewSession},
    layout::{self, Side},
    terminal::{Cell, Frame},
    transport,
};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{self, Stdout},
    sync::Arc,
    time::Duration,
};

#[derive(Debug, Parser)]
#[command(name = "rex-tui", version, about = "TUI client for Rex servers")]
struct Args {
    /// Rex server endpoint (unix://, npipe://, wss://, ssh://). Defaults to REX_SERVER or local socket.
    #[arg(long)]
    endpoint: Option<String>,
    /// Initially select a session by ID or exact label.
    #[arg(long)]
    session: Option<String>,
    /// Initially focus this terminal block.
    #[arg(long)]
    block: Option<String>,
    /// Create a new persistent session with this label on connect.
    #[arg(long, conflicts_with = "session")]
    new: Option<String>,
}

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        )?;
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen
        );
        let _ = disable_raw_mode();
    }
}

#[derive(Clone)]
struct PaneView {
    block_id: String,
    rect: Rect,
    focused: bool,
    frame: Option<Arc<Frame>>,
}

struct SessionSummary {
    id: String,
    label: String,
}

struct TabSummary {
    id: String,
    label: String,
    active: bool,
}

struct Snapshot {
    connected: bool,
    status: String,
    notice: Option<String>,
    session_id: Option<String>,
    session_label: String,
    sessions: Vec<SessionSummary>,
    active_window_id: Option<String>,
    tabs: Vec<TabSummary>,
    panes: Vec<PaneView>,
    focused_block: Option<String>,
    zoomed: bool,
    /// Neighbour block IDs in order: [Left, Down, Up, Right].
    neighbours: [Option<String>; 4],
}

enum CloseConfirm {
    Pane {
        session: String,
        block: String,
    },
    Tab {
        session: String,
        window: String,
        label: String,
    },
}

struct TuiState {
    prefix_active: bool,
    session_picker: Option<ListState>,
    confirm_close: Option<CloseConfirm>,
    last_sizes: HashMap<String, (u16, u16)>,
    last_rects: Vec<(String, Rect)>,
    should_quit: bool,
}

impl TuiState {
    fn new() -> Self {
        Self {
            prefix_active: false,
            session_picker: None,
            confirm_close: None,
            last_sizes: HashMap::new(),
            last_rects: Vec::new(),
            should_quit: false,
        }
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let endpoint = args
        .endpoint
        .or_else(|| std::env::var("REX_SERVER").ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(transport::local_endpoint);
    let create = args.new.map(|label| NewSession {
        label: Some(label),
        ..Default::default()
    });

    let _guard = TerminalGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    terminal.clear()?;

    let host = HostConnection::spawn(
        endpoint.clone(),
        args.session,
        create,
        args.block,
        true,
        None,
    );

    let mut state = TuiState::new();
    let res = run_loop(&mut terminal, &host, &endpoint, &mut state);
    drop(host);
    res
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    host: &HostConnection,
    endpoint: &str,
    state: &mut TuiState,
) -> Result<()> {
    while !state.should_quit {
        while host.wake.try_recv().is_ok() {}

        let term_size = terminal.size()?;
        let area = Rect::new(0, 0, term_size.width, term_size.height);
        let snap = capture_snapshot(host, area);

        sync_pane_sizes(host, &snap.panes, &mut state.last_sizes);
        state.last_rects = snap
            .panes
            .iter()
            .map(|p| (p.block_id.clone(), p.rect))
            .collect();

        terminal.draw(|f| render(f, &snap, endpoint, state))?;

        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    handle_key(host, &snap, state, key);
                }
                Event::Paste(text) => {
                    if state.session_picker.is_none()
                        && state.confirm_close.is_none()
                        && let Some(block) = &snap.focused_block
                        && let Some(session) = &snap.session_id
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

fn capture_snapshot(host: &HostConnection, area: Rect) -> Snapshot {
    let body = if area.height > 1 {
        Rect::new(area.x, area.y, area.width, area.height - 1)
    } else {
        area
    };

    let model = host.model.lock().expect("host model");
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
                    let label = w
                        .label
                        .clone()
                        .unwrap_or_else(|| format!("tab {}", idx + 1));
                    let active = active_window_id.as_deref() == Some(id.as_str());
                    Some(TabSummary { id, label, active })
                })
                .collect()
        })
        .unwrap_or_default();

    let mut panes = Vec::new();
    let mut focused_block = None;
    let mut zoomed = false;
    let mut neighbours = [None, None, None, None];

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
            let frame = model.terminals.get(&placement.block).and_then(|conn| {
                let term = conn.model.lock().expect("terminal model");
                term.frame.clone()
            });
            let inner = if multi && rect.width >= 3 && rect.height >= 3 {
                Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, rect.height - 2)
            } else {
                rect
            };
            panes.push(PaneView {
                block_id: placement.block,
                rect: if multi { rect } else { inner },
                focused: is_focused,
                frame,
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

    Snapshot {
        connected,
        status,
        notice,
        session_id,
        session_label,
        sessions,
        active_window_id,
        tabs,
        panes,
        focused_block,
        zoomed,
        neighbours,
    }
}

fn normalized_to_rect(norm: [f64; 4], area: Rect) -> Rect {
    let x0 = area.x + (norm[0] * area.width as f64).round() as u16;
    let y0 = area.y + (norm[1] * area.height as f64).round() as u16;
    let x1 = area.x + ((norm[0] + norm[2]) * area.width as f64).round() as u16;
    let y1 = area.y + ((norm[1] + norm[3]) * area.height as f64).round() as u16;
    let w = x1.saturating_sub(x0).max(1).min(area.width);
    let h = y1.saturating_sub(y0).max(1).min(area.height);
    Rect::new(x0.min(area.right().saturating_sub(1)), y0.min(area.bottom().saturating_sub(1)), w, h)
}

fn pane_content_rect(pane: &PaneView, multi: bool) -> Rect {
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

fn sync_pane_sizes(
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
                command: Command::Resize(size.0, size.1, 0, 0),
            });
        }
    }
}

fn render(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &mut TuiState,
) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);

    let main_area = chunks[0];
    let status_area = chunks[1];

    if snap.panes.is_empty() {
        let msg = if snap.connected {
            "Connected, waiting for session/pane...".to_string()
        } else {
            format!("{} ({endpoint})", snap.status)
        };
        let empty = Paragraph::new(msg).style(Style::default().fg(Color::Gray));
        f.render_widget(empty, main_area);
    } else {
        let multi = snap.panes.len() > 1;
        for pane in &snap.panes {
            let content = if multi {
                let border_style = if pane.focused {
                    Style::default().fg(Color::Cyan)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                let block = Block::default()
                    .borders(Borders::ALL)
                    .border_style(border_style);
                let inner = block.inner(pane.rect);
                f.render_widget(block, pane.rect);
                inner
            } else {
                pane.rect
            };

            if let Some(frame) = &pane.frame {
                let show_cursor = pane.focused
                    && state.session_picker.is_none()
                    && state.confirm_close.is_none();
                render_vt_frame(f, frame, content, show_cursor);
            } else {
                let loading = Paragraph::new("Attaching terminal stream...")
                    .style(Style::default().fg(Color::DarkGray));
                f.render_widget(loading, content);
            }
        }
    }

    render_status_bar(f, snap, endpoint, state, status_area);

    if let Some(picker_state) = &mut state.session_picker {
        render_session_picker(f, snap, picker_state, main_area);
    }

    if let Some(confirm) = &state.confirm_close {
        render_close_confirm(f, confirm, main_area);
    }
}

fn render_vt_frame(
    f: &mut ratatui::Frame<'_>,
    frame: &Frame,
    area: Rect,
    show_cursor: bool,
) {
    let default_fg = rgb_color(frame.fg);
    let default_bg = rgb_color(frame.bg);
    let buf = f.buffer_mut();

    let rows = area.height.min(frame.rows);
    let cols = area.width.min(frame.cols);

    for r in 0..rows {
        let Some(row_cells) = frame.cells.get(r as usize) else {
            continue;
        };
        let y = area.y + r;
        for c in 0..cols {
            let Some(cell) = row_cells.get(c as usize) else {
                continue;
            };
            if cell.spacer_tail {
                continue;
            }
            let x = area.x + c;
            let Some(buf_cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            let symbol = if cell.text.is_empty() {
                " "
            } else {
                cell.text.as_str()
            };
            buf_cell.set_symbol(symbol);
            buf_cell.set_style(cell_style(cell, default_fg, default_bg));
        }
    }

    if show_cursor
        && let Some((cx, cy)) = frame.cursor
        && cx < area.width
        && cy < area.height
    {
        f.set_cursor_position((area.x + cx, area.y + cy));
    }
}

fn cell_style(cell: &Cell, default_fg: Color, default_bg: Color) -> Style {
    let mut fg = rgb_color(cell.fg);
    let mut bg = if cell.explicit_bg {
        rgb_color(cell.bg)
    } else {
        default_bg
    };
    if cell.style.inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if fg == Color::Reset {
        fg = default_fg;
    }

    let mut mods = Modifier::empty();
    if cell.style.bold {
        mods |= Modifier::BOLD;
    }
    if cell.style.italic {
        mods |= Modifier::ITALIC;
    }
    if cell.style.faint {
        mods |= Modifier::DIM;
    }
    if cell.style.underline != Underline::None {
        mods |= Modifier::UNDERLINED;
    }
    if cell.style.strikethrough {
        mods |= Modifier::CROSSED_OUT;
    }

    Style::default().fg(fg).bg(bg).add_modifier(mods)
}

fn rgb_color(rgb: u32) -> Color {
    Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

fn render_status_bar(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &TuiState,
    area: Rect,
) {
    let mut spans = Vec::new();
    if state.prefix_active {
        spans.push(Span::styled(
            " PREFIX ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    } else if snap.connected {
        spans.push(Span::styled(
            " REX ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled(
            " OFFLINE ",
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if snap.zoomed {
        spans.push(Span::styled(
            " ZOOM ",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
    }

    spans.push(Span::raw(format!(" {} ", snap.session_label)));

    for (i, tab) in snap.tabs.iter().enumerate() {
        let style = if tab.active {
            Style::default()
                .fg(Color::Black)
                .bg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray).bg(Color::DarkGray)
        };
        spans.push(Span::styled(format!(" {}:{} ", i + 1, tab.label), style));
        spans.push(Span::raw(" "));
    }

    let right_text = if state.prefix_active {
        "%:split-h  \":split-v  t:tab  x:close  z:zoom  1-9:tab  hjkl:pane  s:sess  q:quit"
    } else if let Some(notice) = &snap.notice {
        notice.as_str()
    } else {
        endpoint
    };

    let left_len: usize = spans.iter().map(|s| s.width()).sum();
    let avail = area.width as usize;
    if avail > left_len + 1 {
        let pad = avail.saturating_sub(left_len + right_text.len() + 1);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            right_text,
            Style::default().fg(Color::DarkGray),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(Color::Black));
    f.render_widget(bar, area);
}

fn render_session_picker(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    picker_state: &mut ListState,
    area: Rect,
) {
    let width = area.width.min(56).max(24);
    let height = area.height.min((snap.sessions.len() as u16 + 4).max(6));
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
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
            Block::default()
                .title(" Sessions (Enter: switch, c: new, Esc: close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Cyan)),
        )
        .highlight_style(
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        );
    f.render_stateful_widget(list, popup, picker_state);
}

fn render_close_confirm(f: &mut ratatui::Frame<'_>, confirm: &CloseConfirm, area: Rect) {
    let prompt = match confirm {
        CloseConfirm::Pane { block, .. } => format!("Close pane {block}?"),
        CloseConfirm::Tab { label, .. } => format!("Close tab \"{label}\"?"),
    };
    let width = area.width.min((prompt.len() as u16 + 10).max(38)).max(24);
    let height = 5.min(area.height);
    let popup = Rect::new(
        area.x + (area.width.saturating_sub(width)) / 2,
        area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    );
    f.render_widget(Clear, popup);

    let text = vec![
        Line::from(Span::styled(
            prompt,
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "y / Enter: confirm   n / Esc: cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ];
    let dialog = Paragraph::new(text).block(
        Block::default()
            .title(" Confirm Close ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Red)),
    );
    f.render_widget(dialog, popup);
}

fn handle_key(host: &HostConnection, snap: &Snapshot, state: &mut TuiState, key: KeyEvent) {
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

    if let Some(picker) = &mut state.session_picker {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                state.session_picker = None;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let len = snap.sessions.len();
                if len > 0 {
                    let next = picker.selected().map_or(0, |i| i.saturating_sub(1));
                    picker.select(Some(next));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let len = snap.sessions.len();
                if len > 0 {
                    let next = picker.selected().map_or(0, |i| (i + 1).min(len - 1));
                    picker.select(Some(next));
                }
            }
            KeyCode::Enter => {
                if let Some(idx) = picker.selected()
                    && let Some(session) = snap.sessions.get(idx)
                {
                    let _ = host.commands.send(HostCommand::Select(session.id.clone()));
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
        return;
    }

    if state.prefix_active {
        state.prefix_active = false;
        match key.code {
            KeyCode::Char('q') => {
                state.should_quit = true;
            }
            KeyCode::Char('s') => {
                let mut list = ListState::default();
                let current_idx = snap
                    .session_id
                    .as_deref()
                    .and_then(|id| snap.sessions.iter().position(|s| s.id == id))
                    .or_else(|| (!snap.sessions.is_empty()).then_some(0));
                list.select(current_idx);
                state.session_picker = Some(list);
            }
            KeyCode::Char('c') => {
                let _ = host.commands.send(HostCommand::CreateSession {
                    label: None,
                    shell: None,
                });
            }
            KeyCode::Char('%') => split_pane(host, snap, "horizontal"),
            KeyCode::Char('"') => split_pane(host, snap, "vertical"),
            KeyCode::Char('t') => new_tab(host, snap),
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
            KeyCode::Char('b') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                send_key_to_focused(host, snap, key);
            }
            KeyCode::Char('b') => {
                send_key_to_focused(
                    host,
                    snap,
                    KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
                );
            }
            _ => {}
        }
        return;
    }

    if key.code == KeyCode::Char('b') && key.modifiers == KeyModifiers::CONTROL {
        state.prefix_active = true;
        return;
    }

    send_key_to_focused(host, snap, key);
}

fn split_pane(host: &HostConnection, snap: &Snapshot, direction: &str) {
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

fn new_tab(host: &HostConnection, snap: &Snapshot) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let payload = json!({
        "session_id": session,
        "window_label": rex_rune::connection::DEFAULT_TAB_LABEL,
        "layout": layout::shell_layout(None, None),
        "focus": true,
    });
    let cmd = match &snap.focused_block {
        Some(block) => HostCommand::NewTerminal {
            method: "session.new_window".into(),
            payload,
            cwd_from: block.clone(),
        },
        None => HostCommand::Request {
            method: "session.new_window".into(),
            payload,
        },
    };
    let _ = host.commands.send(cmd);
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

fn handle_mouse(host: &HostConnection, snap: &Snapshot, state: &TuiState, mouse: MouseEvent) {
    if state.session_picker.is_some() || state.confirm_close.is_some() {
        return;
    }
    let Some(session) = &snap.session_id else {
        return;
    };
    let target = state
        .last_rects
        .iter()
        .find(|(_, r)| {
            mouse.column >= r.x
                && mouse.column < r.right()
                && mouse.row >= r.y
                && mouse.row < r.bottom()
        })
        .map(|(id, r)| (id.clone(), *r));

    let Some((block_id, rect)) = target else {
        return;
    };

    let rel_x = mouse.column.saturating_sub(rect.x);
    let rel_y = mouse.row.saturating_sub(rect.y);

    match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            if snap.focused_block.as_deref() != Some(block_id.as_str()) {
                let _ = host.commands.send(HostCommand::Request {
                    method: "session.focus_block".into(),
                    payload: json!({"session_id": session, "block_id": block_id}),
                });
            }
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Mouse(json!({
                    "action": "press",
                    "button": "left",
                    "x": rel_x,
                    "y": rel_y,
                    "mods": mods_string(mouse.modifiers),
                })),
            });
        }
        MouseEventKind::Up(MouseButton::Left) => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Mouse(json!({
                    "action": "release",
                    "button": "left",
                    "x": rel_x,
                    "y": rel_y,
                    "mods": mods_string(mouse.modifiers),
                })),
            });
        }
        MouseEventKind::ScrollUp => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Wheel(json!({
                    "x": rel_x,
                    "y": rel_y,
                    "delta_x": 0,
                    "delta_y": -3,
                })),
            });
        }
        MouseEventKind::ScrollDown => {
            let _ = host.commands.send(HostCommand::Terminal {
                session: session.clone(),
                block: block_id,
                command: Command::Wheel(json!({
                    "x": rel_x,
                    "y": rel_y,
                    "delta_x": 0,
                    "delta_y": 3,
                })),
            });
        }
        _ => {}
    }
}

fn send_key_to_focused(host: &HostConnection, snap: &Snapshot, key: KeyEvent) {
    let Some(session) = &snap.session_id else {
        return;
    };
    let Some(block) = &snap.focused_block else {
        return;
    };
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
    let (name, text) = match key.code {
        KeyCode::Enter => ("enter".to_owned(), "\n".to_owned()),
        KeyCode::Tab => ("tab".to_owned(), "\t".to_owned()),
        KeyCode::BackTab => ("tab".to_owned(), String::new()),
        KeyCode::Backspace => ("backspace".to_owned(), String::new()),
        KeyCode::Delete => ("delete".to_owned(), String::new()),
        KeyCode::Esc => ("escape".to_owned(), String::new()),
        KeyCode::Left => ("arrow_left".to_owned(), String::new()),
        KeyCode::Right => ("arrow_right".to_owned(), String::new()),
        KeyCode::Up => ("arrow_up".to_owned(), String::new()),
        KeyCode::Down => ("arrow_down".to_owned(), String::new()),
        KeyCode::Home => ("home".to_owned(), String::new()),
        KeyCode::End => ("end".to_owned(), String::new()),
        KeyCode::PageUp => ("page_up".to_owned(), String::new()),
        KeyCode::PageDown => ("page_down".to_owned(), String::new()),
        KeyCode::Insert => ("insert".to_owned(), String::new()),
        KeyCode::F(n) => (format!("f{n}"), String::new()),
        KeyCode::Char(c) => {
            let name = char_key_name(c)?;
            let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER);
            let text = if plain || key.modifiers.contains(KeyModifiers::CONTROL) {
                c.to_string()
            } else {
                String::new()
            };
            (name, text)
        }
        _ => return None,
    };

    let mut mods = key.modifiers;
    if key.code == KeyCode::BackTab {
        mods |= KeyModifiers::SHIFT;
    }

    Some(json!({
        "key": name,
        "mods": mods_string(mods),
        "text": text,
        "action": "press",
        "composing": false,
    }))
}

fn char_key_name(c: char) -> Option<String> {
    let lower = c.to_ascii_lowercase();
    Some(match lower {
        'a'..='z' => format!("key_{lower}"),
        '0'..='9' => format!("digit_{lower}"),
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
