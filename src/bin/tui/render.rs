//! Frame rendering, VT cell drawing, status bar, and Explorer sidebar.
use ghostty_vt::style::Underline;
use ratatui::{
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap},
};
use rex_rune::{
    connection::{HostCommand, HostConnection},
    hosts::canonical_endpoint,
    terminal::{Cell, Frame, copy_mode::CopyUnit},
};
use serde_json::json;

use crate::{
    modals::{
        render_close_confirm, render_forward_panel, render_help_modal, render_host_switcher,
        render_server_panel, render_session_picker, render_settings_modal, render_tab_menu,
        settings_rows,
    },
    notifications::render_toasts,
    snapshot::{LayoutAreas, PaneBanner, Snapshot, TabIndicator, TabSummary},
    state::{SidebarAction, SidebarRow, SidebarRowKey, TabHit, TuiState},
    theme::rgb_color,
    ui::{centered_rect, format_status_endpoint},
};

fn is_shell_program(prog: &str) -> bool {
    matches!(
        prog.to_ascii_lowercase().as_str(),
        "pwsh"
            | "powershell"
            | "bash"
            | "zsh"
            | "sh"
            | "fish"
            | "cmd"
            | "nu"
            | "nushell"
            | "dash"
            | "ash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "elvish"
            | "xonsh"
    )
}

fn agent_emoji(prog: &str) -> Option<&'static str> {
    match prog.to_ascii_lowercase().as_str() {
        "agy" | "antigravity" => Some("🛸"),
        "claude" | "claude-code" => Some("✳️"),
        "codex" => Some("🌀"),
        "opencode" => Some("💻"),
        "pi" | "pi-coding-agent" => Some("🥧"),
        "omp" => Some("⚡"),
        "cursor" | "cursor-agent" => Some("🖱️"),
        "copilot" | "gh-copilot" => Some("🐙"),
        "kiro" | "kiro-cli" => Some("👻"),
        "gemini" => Some("♊"),
        "aider" => Some("🔧"),
        "goose" => Some("🪿"),
        _ => None,
    }
}

fn is_agent_program(prog: &str) -> bool {
    agent_emoji(prog).is_some()
}

pub(crate) fn format_tab_program_tag(
    label: &str,
    program: Option<&str>,
    include_shells: bool,
) -> Option<String> {
    let prog = program?.trim();
    if prog.is_empty() || (!include_shells && is_shell_program(prog)) {
        return None;
    }
    let label_trim = label.trim();
    if label_trim.eq_ignore_ascii_case(prog) {
        return None;
    }
    if let Some(emoji) = agent_emoji(prog) {
        return Some(emoji.to_owned());
    }
    Some(format!("[{prog}]"))
}

pub(crate) fn tab_indicator_suffix(indicator: TabIndicator) -> String {
    match indicator {
        TabIndicator::None => String::new(),
        TabIndicator::Done => " ✓".into(),
        TabIndicator::Working => " *".into(),
        TabIndicator::Error => " !".into(),
        TabIndicator::Blocked => " ?".into(),
        TabIndicator::Progress(p) => format!(" {p}%"),
        TabIndicator::Indeterminate => " …".into(),
    }
}

/// Draw a one-line availability banner over an already-open stream frame.
fn render_pane_banner(
    f: &mut ratatui::Frame<'_>,
    banner: &PaneBanner,
    area: Rect,
    theme: &crate::theme::TuiTheme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let rect = Rect::new(area.x, area.y, area.width, 1);
    f.render_widget(Clear, rect);
    let line = Line::from(Span::styled(
        format!(" {} ", banner.line()),
        Style::default()
            .fg(theme.warning)
            .bg(theme.ground)
            .add_modifier(Modifier::BOLD),
    ));
    f.render_widget(
        Paragraph::new(line)
            .alignment(Alignment::Center)
            .style(Style::default().bg(theme.ground)),
        rect,
    );
}

/// Draw the centered placeholder for a pane that has no stream yet.
fn render_pane_message(
    f: &mut ratatui::Frame<'_>,
    banner: &PaneBanner,
    area: Rect,
    theme: &crate::theme::TuiTheme,
) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let mut lines = vec![Line::from(Span::styled(
        banner.title().to_owned(),
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD),
    ))];
    if let Some(detail) = banner.detail() {
        lines.push(Line::from(Span::styled(
            detail.to_owned(),
            Style::default().fg(theme.muted),
        )));
    }
    let height = (lines.len() as u16).min(area.height).max(1);
    let rect = Rect::new(
        area.x,
        area.y + area.height.saturating_sub(height) / 2,
        area.width,
        height,
    );
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: false })
            .style(Style::default().fg(theme.muted)),
        rect,
    );
}

pub(crate) fn render(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &mut TuiState,
    layout: LayoutAreas,
) {
    let full_area = f.area();
    if let Some(sb_rect) = layout.sidebar {
        render_sidebar(f, state, sb_rect);
    }
    if let Some(tab_rect) = layout.tab_bar {
        render_tab_bar(f, snap, state, tab_rect);
    } else {
        state.last_tab_bar_rect = None;
        state.last_tab_hits.clear();
        state.tab_drag = None;
    }
    let main_area = layout.panes;

    if snap.panes.is_empty() {
        let msg = if snap.connected {
            "Connected, waiting for session/pane...".to_string()
        } else {
            format!("{} ({endpoint})", snap.status)
        };
        let empty = Paragraph::new(msg).style(Style::default().fg(state.theme.muted));
        f.render_widget(empty, main_area);
    } else {
        let multi = snap.panes.len() > 1;
        for pane in &snap.panes {
            let content = if multi {
                let border_style = if pane.focused {
                    Style::default().fg(state.theme.accent)
                } else {
                    Style::default().fg(state.theme.border_subtle)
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
                    && pane.accepts_input()
                    && !state.has_overlay()
                    && !state.sidebar_focused;
                render_vt_frame(f, frame, content, show_cursor);
                if let Some(banner) = &pane.banner {
                    render_pane_banner(f, banner, content, &state.theme);
                }
            } else if let Some(banner) = &pane.banner {
                render_pane_message(f, banner, content, &state.theme);
            } else {
                let loading = Paragraph::new("Attaching terminal stream...")
                    .style(Style::default().fg(state.theme.muted));
                f.render_widget(loading, content);
            }
        }
    }

    if state.display_panes_until.is_some() {
        render_display_panes(f, snap, &state.theme);
    }

    if let Some(status_rect) = layout.status_bar {
        render_status_bar(f, snap, endpoint, state, status_rect);
    }

    if let Some(picker_state) = &mut state.session_picker {
        render_session_picker(f, snap, picker_state, &state.theme, full_area);
    }

    if let Some(switcher) = &mut state.host_switcher {
        render_host_switcher(
            f,
            switcher,
            &state.current_endpoint,
            &state.theme,
            full_area,
        );
    }

    if let Some(panel) = &mut state.server_panel {
        render_server_panel(
            f,
            snap,
            panel,
            &state.current_host_label,
            &state.theme,
            full_area,
        );
    }

    if let Some(panel) = &mut state.forward_panel {
        render_forward_panel(f, snap, panel, &snap.session_label, &state.theme, full_area);
    }

    if let Some(section) = state.settings_modal.as_ref().map(|m| m.section) {
        let rows = settings_rows(state, section);
        let theme = state.theme;
        if let Some(modal) = &mut state.settings_modal {
            render_settings_modal(f, &rows, modal, &theme, full_area);
        }
    }

    if let Some(menu) = &mut state.tab_menu {
        render_tab_menu(f, menu, &state.theme, full_area);
    }

    if state.help_open {
        render_help_modal(f, &state.prefix.label, &state.theme, full_area);
    }

    if let Some(confirm) = &state.confirm_close {
        render_close_confirm(f, confirm, &state.theme, full_area);
    }

    if state.tui_config.toast_delivery.show_tui() && !state.toasts.is_empty() {
        render_toasts(
            f,
            &state.toasts,
            state.tui_config.toast_position,
            &state.theme,
            full_area,
        );
    }
}

pub(crate) fn render_vt_frame(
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
        let sel_range = frame.selection_rows.get(r as usize).copied().flatten();
        let search_matches = frame
            .search
            .as_ref()
            .map(|s| s.on_row(r as usize))
            .unwrap_or(&[]);
        let y = area.y + r;
        for c in 0..cols {
            let Some(cell) = row_cells.get(c as usize) else {
                continue;
            };
            let x = area.x + c;
            let Some(buf_cell) = buf.cell_mut((x, y)) else {
                continue;
            };
            if cell.spacer_tail {
                buf_cell.set_symbol("");
                continue;
            }
            let raw_symbol = if cell.text.is_empty() {
                " "
            } else {
                cell.text.as_str()
            };
            let has_tail_in_area =
                c + 1 < cols && row_cells.get(c as usize + 1).is_some_and(|n| n.spacer_tail);
            let max_width = if has_tail_in_area { 2 } else { 1 };
            let actual_width = Span::raw(raw_symbol).width();
            let symbol = if actual_width > max_width {
                if has_tail_in_area { "  " } else { " " }
            } else {
                raw_symbol
            };
            buf_cell.set_symbol(symbol);

            let mut style = cell_style(cell, default_fg, default_bg);
            let col_idx = c as usize;
            if let Some((start, end)) = sel_range
                && col_idx >= start
                && col_idx <= end
            {
                style = style.fg(Color::Black).bg(Color::LightBlue);
            } else if let Some((_, _, selected)) = search_matches
                .iter()
                .find(|&&(start, end, _)| col_idx >= start && col_idx <= end)
            {
                style = if *selected {
                    style.fg(Color::Black).bg(Color::Yellow)
                } else {
                    style.fg(Color::Black).bg(Color::DarkGray)
                };
            }
            buf_cell.set_style(style);
        }
    }

    if show_cursor {
        let cursor = frame.copy.map(|c| c.cursor).or(frame.cursor);
        if let Some((cx, cy)) = cursor
            && cx < area.width
            && cy < area.height
        {
            f.set_cursor_position((area.x + cx, area.y + cy));
        }
    }
}

fn cell_style(cell: &Cell, default_fg: Color, default_bg: Color) -> Style {
    // `terminal::Renderer` already resolves inverse video into `cell.fg`/`cell.bg`.
    // An inverse cell with no program-set background still has its background in
    // `cell.bg` (the swapped foreground), so use it instead of `default_bg`.
    let mut fg = rgb_color(cell.fg);
    let bg = if cell.explicit_bg || cell.style.inverse {
        rgb_color(cell.bg)
    } else {
        default_bg
    };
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabDropTarget {
    pub(crate) before_window_id: Option<String>,
    pub(crate) marker_x: u16,
}

pub(crate) fn tab_drop_target(
    tabs: &[TabSummary],
    hits: &[TabHit],
    bar: Rect,
    dragged_window: &str,
    column: u16,
    row: u16,
) -> Option<TabDropTarget> {
    if tabs.len() < 2 || row != bar.y || column < bar.x || column >= bar.right() {
        return None;
    }
    let dragged_idx = tabs.iter().position(|tab| tab.id == dragged_window)?;
    let mut boundary = hits
        .iter()
        .take_while(|hit| column >= hit.rect.x + hit.rect.width / 2)
        .count();
    if boundary == hits.len() && hits.len() < tabs.len() {
        boundary = tabs.len();
    }
    let final_index = if boundary > dragged_idx {
        boundary - 1
    } else {
        boundary
    };
    if final_index == dragged_idx {
        return None;
    }
    let remaining: Vec<&str> = tabs
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx != dragged_idx)
        .map(|(_, tab)| tab.id.as_str())
        .collect();
    let before_window_id = remaining.get(final_index).map(|id| (*id).to_owned());
    let marker_x = if boundary < hits.len() {
        hits[boundary].rect.x
    } else {
        hits.last()
            .map_or(bar.x, |hit| hit.rect.right().saturating_sub(1))
    }
    .min(bar.right().saturating_sub(1));
    Some(TabDropTarget {
        before_window_id,
        marker_x,
    })
}

fn render_tab_bar(f: &mut ratatui::Frame<'_>, snap: &Snapshot, state: &mut TuiState, area: Rect) {
    state.last_tab_bar_rect = Some(area);
    state.last_tab_hits.clear();
    if area.width == 0 || area.height == 0 {
        return;
    }

    let show_in_tabs = state.settings.notifications.show_in_tabs;
    let show_working = state.settings.notifications.show_working_in_tabs;
    let mut spans: Vec<Span<'_>> = Vec::new();
    for tab in &snap.tabs {
        let style = if tab.active {
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .fg(state.theme.muted)
                .bg(state.theme.sidebar)
        };
        let eff_ind = if !show_in_tabs || (tab.indicator == TabIndicator::Working && !show_working)
        {
            TabIndicator::None
        } else {
            tab.indicator
        };
        let suffix = tab_indicator_suffix(eff_ind);
        let tab_label = crate::ui::truncate_display_width(&tab.label, 24);
        let prog_tag = format_tab_program_tag(&tab_label, tab.program.as_deref(), false);
        let pill_text = if let Some(tag) = &prog_tag {
            format!(" {tag} {tab_label}{suffix} ")
        } else {
            format!(" {tab_label}{suffix} ")
        };
        let pill = Span::styled(pill_text, style);
        let pill_x = area.x + spans.iter().map(|s| s.width()).sum::<usize>() as u16;
        let pill_w = pill.width() as u16;
        if let Some(sid) = &snap.session_id
            && pill_x < area.right()
        {
            state.last_tab_hits.push(TabHit {
                rect: Rect::new(pill_x, area.y, pill_w.min(area.right() - pill_x), 1),
                session: sid.clone(),
                window: tab.id.clone(),
                label: tab.label.clone(),
                default_title: tab.default_title,
            });
        }
        spans.push(pill);
        if !tab.active && eff_ind != TabIndicator::None {
            let dot_color = match eff_ind {
                TabIndicator::Blocked | TabIndicator::Error => state.theme.danger,
                TabIndicator::Working | TabIndicator::Indeterminate => state.theme.warning,
                TabIndicator::Done => state.theme.live,
                TabIndicator::Progress(_) => state.theme.accent,
                TabIndicator::None => state.theme.muted,
            };
            spans.push(Span::styled("• ", Style::default().fg(dot_color)));
        } else {
            spans.push(Span::raw(" "));
        }
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(state.theme.ground));
    f.render_widget(bar, area);

    if let Some(drag) = &state.tab_drag
        && drag.moved
        && drag.epoch == snap.server.epoch
        && snap.session_id.as_deref() == Some(drag.session.as_str())
        && let Some(target) = tab_drop_target(
            &snap.tabs,
            &state.last_tab_hits,
            area,
            &drag.window,
            drag.column,
            drag.row,
        )
    {
        let x = target.marker_x.min(area.right().saturating_sub(1));
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "│",
                Style::default()
                    .fg(state.theme.accent)
                    .bg(state.theme.ground)
                    .add_modifier(Modifier::BOLD),
            ))),
            Rect::new(x, area.y, 1, 1),
        );
    }
}

fn render_status_bar(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    endpoint: &str,
    state: &mut TuiState,
    area: Rect,
) {
    if let Some(search) = &state.search {
        let stats = snap
            .panes
            .iter()
            .find(|p| p.block_id == search.block)
            .and_then(|p| p.frame.as_ref())
            .and_then(|frame| frame.search.as_ref())
            .map(|res| {
                if res.total == 0 {
                    " [0/0]".to_string()
                } else if let Some(idx) = res.index {
                    format!(" [{}/{}]", idx + 1, res.total)
                } else {
                    format!(" [{}]", res.total)
                }
            })
            .unwrap_or_default();
        let hint = if search.editing {
            "  (Enter: lock  Esc: clear)"
        } else {
            "  (n/N: next/prev  /: edit  Esc: clear)"
        };
        let line = Line::from(vec![
            Span::styled(
                " SEARCH ",
                Style::default()
                    .fg(state.theme.on_accent)
                    .bg(state.theme.warning)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(" /{}", search.query),
                Style::default().fg(state.theme.ink),
            ),
            Span::styled(stats, Style::default().fg(state.theme.accent)),
            Span::styled(hint, Style::default().fg(state.theme.muted)),
        ]);
        let bar = Paragraph::new(line).style(Style::default().bg(state.theme.ground));
        f.render_widget(bar, area);
        return;
    }

    let mut spans = Vec::new();
    if state.prefix_active {
        spans.push(Span::styled(
            format!(" {} ", state.prefix.label),
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.warning)
                .add_modifier(Modifier::BOLD),
        ));
    } else if let Some(cm) = &state.copy_mode {
        let unit_label = snap
            .panes
            .iter()
            .find(|p| p.block_id == cm.block)
            .and_then(|p| p.frame.as_ref())
            .and_then(|fr| fr.copy)
            .and_then(|c| c.unit)
            .map(|u| match u {
                CopyUnit::Char => " VISUAL ",
                CopyUnit::Line => " V-LINE ",
                CopyUnit::Block => " V-BLOCK ",
            })
            .unwrap_or(" COPY ");
        spans.push(Span::styled(
            unit_label,
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent2)
                .add_modifier(Modifier::BOLD),
        ));
    } else if snap.connected {
        spans.push(Span::styled(
            " REX ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        spans.push(Span::styled(
            " OFFLINE ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.danger)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if snap.zoomed {
        spans.push(Span::styled(
            " ZOOM ",
            Style::default()
                .fg(state.theme.on_accent)
                .bg(state.theme.live)
                .add_modifier(Modifier::BOLD),
        ));
    }

    spans.push(Span::styled(
        format!(" [{}] {} ", state.current_host_label, snap.session_label),
        Style::default().fg(state.theme.ink),
    ));

    let endpoint_short = format_status_endpoint(endpoint);
    let right_text = if state.prefix_active {
        "%:split  \":vsplit  [:copy  /:search  H:hosts  ,:settings  ?:help  q:quit"
    } else if state.copy_mode.is_some() {
        "hjkl/wb0$:move  v/V/C-v:sel  y:yank  /:search  n/N:match  q/Esc:exit"
    } else if let Some(notice) = state.copy_notice.as_deref().or(snap.notice.as_deref()) {
        notice
    } else {
        endpoint_short.as_str()
    };

    let left_len: usize = spans.iter().map(|s| s.width()).sum();
    let avail = area.width as usize;
    if avail > left_len + 1 {
        let pad = avail.saturating_sub(left_len + right_text.len() + 1);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.push(Span::styled(
            right_text,
            Style::default().fg(state.theme.muted),
        ));
    }

    let bar = Paragraph::new(Line::from(spans)).style(Style::default().bg(state.theme.ground));
    f.render_widget(bar, area);
}

pub(crate) fn keep_sidebar_selection(
    rows: &[SidebarRow],
    previous: Option<&SidebarRowKey>,
) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    let index = previous
        .and_then(|key| rows.iter().position(|row| row.action.key() == *key))
        .or_else(|| rows.iter().position(|row| row.active))
        .unwrap_or(0);
    Some(index)
}

pub(crate) fn build_sidebar_rows(snap: &Snapshot, state: &TuiState) -> Vec<SidebarRow> {
    let mut rows = Vec::new();
    let hosts = state.merged_hosts(&snap.shared_hosts);
    let active_canon = canonical_endpoint(&state.current_endpoint);

    for host in hosts {
        let host_canon = canonical_endpoint(&host.endpoint);
        let is_active_host = host_canon == active_canon;
        let host_expanded = is_active_host && !state.collapsed_hosts.contains(&host_canon);
        let host_prefix = if host_expanded { "▾" } else { "▸" };
        rows.push(SidebarRow {
            label: format!("{host_prefix} {}", host.label),
            indicator: TabIndicator::None,
            program: None,
            active: is_active_host && snap.session_id.is_none(),
            action: SidebarAction::SwitchHost(host),
            default_title: false,
        });

        if host_expanded {
            for sess in &snap.sessions {
                let is_active_sess = snap.session_id.as_deref() == Some(sess.id.as_str());
                let sess_expanded = if is_active_sess {
                    !state.collapsed_sessions.contains(&sess.id)
                } else {
                    state.expanded_sessions.contains(&sess.id)
                };
                let sess_prefix = if sess_expanded { "▾" } else { "▸" };
                rows.push(SidebarRow {
                    label: format!("  {sess_prefix} {}", sess.label),
                    indicator: TabIndicator::None,
                    program: None,
                    active: is_active_sess && snap.tabs.is_empty(),
                    action: SidebarAction::SelectSession(sess.id.clone()),
                    default_title: false,
                });

                if sess_expanded {
                    for tab in &sess.tabs {
                        rows.push(SidebarRow {
                            label: format!("    {}", tab.label),
                            indicator: tab.indicator,
                            program: tab.program.clone(),
                            active: tab.active,
                            action: SidebarAction::SelectTab {
                                session: sess.id.clone(),
                                window: tab.id.clone(),
                            },
                            default_title: tab.default_title,
                        });
                    }
                }
            }
        }
    }
    rows
}

fn render_sidebar(f: &mut ratatui::Frame<'_>, state: &mut TuiState, area: Rect) {
    let theme = state.theme;
    let border_style = if state.sidebar_focused {
        Style::default().fg(theme.accent)
    } else {
        Style::default().fg(theme.border_subtle)
    };
    let items: Vec<ListItem> = state
        .last_sidebar_rows
        .iter()
        .map(|row| {
            let suffix = tab_indicator_suffix(row.indicator);
            let style = if row.active {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.ink)
            };
            let mut spans = Vec::new();
            if let Some(tag) = format_tab_program_tag(&row.label, row.program.as_deref(), false) {
                let tag_color = if row.program.as_deref().is_some_and(is_agent_program) {
                    theme.live
                } else {
                    theme.muted
                };
                let leading_ws = row.label.len() - row.label.trim_start().len();
                let (indent, label) = row.label.split_at(leading_ws);
                spans.push(Span::styled(indent, style));
                spans.push(Span::styled(
                    format!("{tag} "),
                    Style::default().fg(tag_color),
                ));
                spans.push(Span::styled(label, style));
            } else {
                spans.push(Span::styled(row.label.as_str(), style));
            }
            if !suffix.is_empty() {
                spans.push(Span::styled(suffix, style));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let title = if state.sidebar_focused {
        " Explorer (Enter/Esc) "
    } else {
        " Explorer "
    };
    // The title must stay readable on every palette, including light themes where
    // `border_subtle` is close to the sidebar fill.
    let title_style = Style::default().fg(theme.ink).add_modifier(Modifier::BOLD);
    let highlight = if state.sidebar_focused {
        Style::default()
            .fg(theme.on_accent)
            .bg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let list = List::new(items)
        .block(
            Block::default()
                .title(title)
                .title_style(title_style)
                .borders(Borders::ALL)
                .border_style(border_style)
                .style(Style::default().bg(theme.sidebar).fg(theme.ink)),
        )
        .highlight_style(highlight);
    f.render_stateful_widget(list, area, &mut state.sidebar_list);
}

pub(crate) fn set_sidebar_collapsed(
    snap: &Snapshot,
    state: &mut TuiState,
    idx: usize,
    collapse: Option<bool>,
) -> bool {
    let Some(row) = state.last_sidebar_rows.get(idx).cloned() else {
        return false;
    };
    match row.action {
        SidebarAction::SwitchHost(entry) => {
            let canon = canonical_endpoint(&entry.endpoint);
            if canon != canonical_endpoint(&state.current_endpoint) {
                return false;
            }
            let currently_collapsed = state.collapsed_hosts.contains(&canon);
            let target = collapse.unwrap_or(!currently_collapsed);
            if target {
                state.collapsed_hosts.insert(canon);
            } else {
                state.collapsed_hosts.remove(&canon);
            }
            true
        }
        SidebarAction::SelectSession(session_id) => {
            let is_active = snap.session_id.as_deref() == Some(session_id.as_str());
            let currently_collapsed = if is_active {
                state.collapsed_sessions.contains(&session_id)
            } else {
                !state.expanded_sessions.contains(&session_id)
            };
            let target = collapse.unwrap_or(!currently_collapsed);
            if is_active {
                if target {
                    state.expanded_sessions.remove(&session_id);
                    state.collapsed_sessions.insert(session_id);
                } else {
                    state.collapsed_sessions.remove(&session_id);
                }
            } else if target {
                state.expanded_sessions.remove(&session_id);
            } else {
                state.collapsed_sessions.remove(&session_id);
                state.expanded_sessions.insert(session_id);
            }
            true
        }
        SidebarAction::SelectTab { .. } => false,
    }
}

pub(crate) fn activate_sidebar_row(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    idx: usize,
) {
    let Some(row) = state.last_sidebar_rows.get(idx).cloned() else {
        return;
    };
    match row.action {
        SidebarAction::SwitchHost(entry) => {
            let canon = canonical_endpoint(&entry.endpoint);
            if canon != canonical_endpoint(&state.current_endpoint) {
                state.collapsed_hosts.remove(&canon);
                state.pending_switch = Some(entry);
            } else {
                set_sidebar_collapsed(snap, state, idx, None);
            }
        }
        SidebarAction::SelectSession(session_id) => {
            if snap.session_id.as_deref() == Some(session_id.as_str()) {
                set_sidebar_collapsed(snap, state, idx, None);
            } else {
                state.collapsed_sessions.remove(&session_id);
                state.expanded_sessions.remove(&session_id);
                let _ = host.commands.send(HostCommand::Select(session_id.clone()));
                state
                    .settings
                    .sessions
                    .insert(canonical_endpoint(&state.current_endpoint), session_id);
                state.save_settings();
            }
        }
        SidebarAction::SelectTab { session, window } => {
            switch_to_tab(host, snap, state, &session, &window);
        }
    }
}

pub(crate) fn switch_to_tab(
    host: &HostConnection,
    snap: &Snapshot,
    state: &mut TuiState,
    session: &str,
    window: &str,
) {
    if snap.session_id.as_deref() != Some(session) {
        state.collapsed_sessions.remove(session);
        state.expanded_sessions.remove(session);
        let _ = host.commands.send(HostCommand::Select(session.to_owned()));
        state.settings.sessions.insert(
            canonical_endpoint(&state.current_endpoint),
            session.to_owned(),
        );
        state.save_settings();
    }
    let _ = host.commands.send(HostCommand::Request {
        method: "session.focus_window".into(),
        payload: json!({"session_id": session, "window_id": window}),
    });
}

fn big_digit_lines(digit: usize) -> Option<[&'static str; 5]> {
    match digit {
        0 => Some(["███", "█ █", "█ █", "█ █", "███"]),
        1 => Some([" █ ", "██ ", " █ ", " █ ", "███"]),
        2 => Some(["███", "  █", "███", "█  ", "███"]),
        3 => Some(["███", "  █", "███", "  █", "███"]),
        4 => Some(["█ █", "█ █", "███", "  █", "  █"]),
        5 => Some(["███", "█  ", "███", "  █", "███"]),
        6 => Some(["███", "█  ", "███", "█ █", "███"]),
        7 => Some(["███", "  █", "  █", "  █", "  █"]),
        8 => Some(["███", "█ █", "███", "█ █", "███"]),
        9 => Some(["███", "█ █", "███", "  █", "███"]),
        _ => None,
    }
}

fn render_display_panes(
    f: &mut ratatui::Frame<'_>,
    snap: &Snapshot,
    theme: &crate::theme::TuiTheme,
) {
    for (idx, pane) in snap.panes.iter().enumerate() {
        if pane.rect.width < 3 || pane.rect.height < 1 {
            continue;
        }
        let color = if pane.focused {
            theme.accent
        } else {
            theme.warning
        };
        let style = Style::default().fg(color).bg(theme.popover);
        if let Some(rows) = big_digit_lines(idx)
            && pane.rect.width >= 9
            && pane.rect.height >= 7
        {
            let badge = centered_rect(pane.rect, 7, 7);
            f.render_widget(Clear, badge);
            let lines: Vec<Line<'_>> = rows
                .iter()
                .map(|r| {
                    Line::from(Span::styled(
                        format!(" {r} "),
                        style.add_modifier(Modifier::BOLD),
                    ))
                })
                .collect();
            let widget = Paragraph::new(lines).block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(color))
                    .style(Style::default().bg(theme.popover)),
            );
            f.render_widget(widget, badge);
        } else {
            let text = format!(" {idx} ");
            let w = (text.len() as u16 + 2).min(pane.rect.width);
            let h = 3.min(pane.rect.height);
            let badge = centered_rect(pane.rect, w, h);
            f.render_widget(Clear, badge);
            let line = Line::from(Span::styled(text, style.add_modifier(Modifier::BOLD)));
            let widget = if h >= 3 {
                Paragraph::new(line).block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(color))
                        .style(Style::default().bg(theme.popover)),
                )
            } else {
                Paragraph::new(line).style(style.add_modifier(Modifier::BOLD))
            };
            f.render_widget(widget, badge);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        activate_sidebar_row, build_sidebar_rows, cell_style, format_tab_program_tag,
        is_agent_program, keep_sidebar_selection, render_pane_banner, render_pane_message,
        render_sidebar, render_tab_bar, set_sidebar_collapsed, tab_drop_target,
    };
    use crate::{
        snapshot::{PaneBanner, TabSummary, capture_snapshot},
        state::{HostEntry, PrefixKey, SidebarAction, TabHit, TuiConfig, TuiState},
        theme::{TuiTheme, rgb_color},
    };
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use ratatui::{Terminal, backend::TestBackend, layout::Rect};
    use rex_rune::{
        chrome_theme::ChromeTheme,
        connection::{HostCommand, HostConnection, HostModel, LayoutDrop},
        settings::Settings,
        terminal::Cell,
    };
    use rexrs::api::session::{Session, ViewResponse, Window};
    use std::{
        path::PathBuf,
        sync::{Arc, Mutex},
        time::{SystemTime, UNIX_EPOCH},
    };

    struct TempSettings(PathBuf);

    impl TempSettings {
        fn new() -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "rex-tui-sidebar-test-{}-{nanos}.json",
                std::process::id()
            )))
        }
    }

    impl Drop for TempSettings {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn screen_text(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn inactive_sidebar_sessions_expand_without_switching() {
        let (commands, receiver) = flume::unbounded();
        let (_wake_tx, wake) = flume::bounded(1);
        let mut model = HostModel {
            selected: Some("s1".into()),
            sessions: vec![
                Session {
                    session_id: "s1".into(),
                    label: "one".into(),
                },
                Session {
                    session_id: "s2".into(),
                    label: "two".into(),
                },
            ],
            ..Default::default()
        };
        model.views.insert(
            "s1".into(),
            ViewResponse {
                session_id: Some("s1".into()),
                active_window_id: Some("w1".into()),
                windows: vec![
                    Window {
                        window_id: Some("w1".into()),
                        label: Some("alpha".into()),
                        ..Default::default()
                    },
                    Window {
                        window_id: Some("w2".into()),
                        label: Some("beta".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        model.views.insert(
            "s2".into(),
            ViewResponse {
                session_id: Some("s2".into()),
                active_window_id: Some("w4".into()),
                windows: vec![
                    Window {
                        window_id: Some("w3".into()),
                        label: Some("gamma".into()),
                        ..Default::default()
                    },
                    Window {
                        window_id: Some("w4".into()),
                        label: Some("delta".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let host = HostConnection {
            model: Arc::new(Mutex::new(model)),
            commands,
            wake,
        };
        let settings_path = TempSettings::new();
        let mut state = TuiState::new(
            PrefixKey::default(),
            TuiConfig::default(),
            Settings::default(),
            settings_path.0.clone(),
            vec![HostEntry {
                label: "test-host".into(),
                endpoint: "test-endpoint".into(),
                source: "test",
            }],
            "test-endpoint".into(),
            "test-host".into(),
        );
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        assert_eq!(snap.sessions[0].tabs.len(), 2);
        assert_eq!(snap.sessions[1].tabs.len(), 2);
        assert!(!snap.sessions[1].tabs[0].active);
        assert!(snap.sessions[1].tabs[1].active);

        let rows = build_sidebar_rows(&snap, &state);
        let s2_idx = rows
            .iter()
            .position(|row| matches!(&row.action, SidebarAction::SelectSession(id) if id == "s2"))
            .expect("session s2 row");
        assert_eq!(rows[s2_idx].label, "  ▸ two");
        assert!(
            rows.iter().all(|row| !row.label.contains("gamma")),
            "inactive sessions start collapsed"
        );
        assert!(
            rows.iter().all(|row| !row.label.contains("1:")),
            "tab labels have no ordinal prefix"
        );
        let sidebar = Rect::new(0, 0, 40, 12);
        state.last_sidebar_rect = Some(sidebar);
        state.sidebar_list.select(Some(s2_idx));
        state.last_sidebar_rows = rows.clone();
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(
                MouseEventKind::Down(MouseButton::Left),
                3,
                sidebar.y + 1 + s2_idx as u16,
            ),
        );
        assert!(
            receiver.try_recv().is_err(),
            "clicking the session arrow must not switch sessions"
        );
        let rows = build_sidebar_rows(&snap, &state);
        assert_eq!(rows[s2_idx].label, "  ▾ two");
        state.last_sidebar_rows = rows;
        assert!(set_sidebar_collapsed(&snap, &mut state, s2_idx, None));
        let rows = build_sidebar_rows(&snap, &state);
        assert_eq!(rows[s2_idx].label, "  ▸ two");
        state.last_sidebar_rows = rows;
        state.sidebar_list.select(Some(s2_idx));
        state.sidebar_focused = true;
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::Select(id)) if id == "s2"
        ));
        state.sidebar_focused = false;
        state.last_sidebar_rows = build_sidebar_rows(&snap, &state);

        assert!(set_sidebar_collapsed(&snap, &mut state, s2_idx, None));
        let rows = build_sidebar_rows(&snap, &state);
        assert_eq!(rows[s2_idx].label, "  ▾ two");
        assert!(
            rows.iter().any(|row| row.label.contains("gamma")),
            "expanded inactive session lists its tabs"
        );
        assert!(rows.iter().any(|row| row.label.contains("delta")));
        assert!(
            receiver.try_recv().is_err(),
            "expanding must not select or switch sessions"
        );
        state.last_sidebar_rows = rows;

        assert!(set_sidebar_collapsed(&snap, &mut state, s2_idx, None));
        let rows = build_sidebar_rows(&snap, &state);
        assert_eq!(rows[s2_idx].label, "  ▸ two");
        assert!(rows.iter().all(|row| !row.label.contains("gamma")));
        assert!(receiver.try_recv().is_err());
        state.last_sidebar_rows = rows;

        assert!(set_sidebar_collapsed(&snap, &mut state, s2_idx, None));
        let rows = build_sidebar_rows(&snap, &state);
        let tab_idx = rows
            .iter()
            .position(|row| {
                matches!(
                    &row.action,
                    SidebarAction::SelectTab { session, window }
                        if session == "s2" && window == "w4"
                )
            })
            .expect("inactive session tab row");
        state.last_sidebar_rows = rows;
        state.sidebar_list.select(Some(tab_idx));

        activate_sidebar_row(&host, &snap, &mut state, tab_idx);
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::Select(id)) if id == "s2"
        ));
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::Request { method, payload })
                if method == "session.focus_window"
                    && payload["session_id"] == "s2"
                    && payload["window_id"] == "w4"
        ));
        assert!(
            !state.expanded_sessions.contains("s2"),
            "switching to the tab makes its session active"
        );

        host.model.lock().unwrap().selected = Some("s2".into());
        let switched_snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        let switched_rows = build_sidebar_rows(&switched_snap, &state);
        let tab_activity: Vec<bool> = switched_rows
            .iter()
            .filter(|row| {
                matches!(
                    &row.action,
                    SidebarAction::SelectTab { session, .. } if session == "s2"
                )
            })
            .map(|row| row.active)
            .collect();
        assert_eq!(tab_activity, vec![false, true]);
        let previous = state
            .last_sidebar_rows
            .get(state.sidebar_list.selected().unwrap())
            .map(|row| row.action.key());
        let next = keep_sidebar_selection(&switched_rows, previous.as_ref());
        let selected = switched_rows[next.expect("selection")].action.key();
        assert_eq!(
            selected,
            SidebarAction::SelectTab {
                session: "s2".into(),
                window: "w4".into(),
            }
            .key()
        );

        // Switching from the session row keeps that row selected instead of leaving
        // the old row index on the first window of the newly active session.
        let session_key = SidebarAction::SelectSession("s2".into()).key();
        let next = keep_sidebar_selection(&switched_rows, Some(&session_key))
            .expect("session row selection");
        assert_eq!(switched_rows[next].action.key(), session_key);
        assert!(
            matches!(
                &switched_rows[next].action,
                SidebarAction::SelectSession(id) if id == "s2"
            ),
            "selection must not jump to the first tab"
        );
    }

    fn mouse_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn tab_drop_target_reorders_and_hides_noop_targets() {
        let tabs: Vec<TabSummary> = ["a", "b", "c"]
            .into_iter()
            .map(|id| TabSummary {
                id: id.into(),
                label: id.into(),
                active: id == "a",
                indicator: crate::snapshot::TabIndicator::None,
                program: None,
                default_title: false,
            })
            .collect();
        let hits: Vec<TabHit> = ["a", "b", "c"]
            .into_iter()
            .enumerate()
            .map(|(idx, window)| TabHit {
                rect: Rect::new(idx as u16 * 10, 0, 10, 1),
                session: "s".into(),
                window: window.into(),
                label: window.into(),
                default_title: false,
            })
            .collect();
        let bar = Rect::new(0, 0, 60, 1);

        let target = tab_drop_target(&tabs, &hits, bar, "a", 15, 0).unwrap();
        assert_eq!(target.before_window_id.as_deref(), Some("c"));
        assert_eq!(target.marker_x, 20);

        let target = tab_drop_target(&tabs, &hits, bar, "c", 4, 0).unwrap();
        assert_eq!(target.before_window_id.as_deref(), Some("a"));
        assert_eq!(target.marker_x, 0);

        let target = tab_drop_target(&tabs, &hits, bar, "b", 40, 0).unwrap();
        assert_eq!(target.before_window_id, None);
        assert_eq!(target.marker_x, 29);

        assert!(tab_drop_target(&tabs, &hits, bar, "b", 12, 0).is_none());
        assert!(tab_drop_target(&tabs, &hits, bar, "b", 12, 1).is_none());
    }

    #[test]
    fn dragging_a_tab_sends_move_window_and_click_still_focuses() {
        let (commands, receiver) = flume::unbounded();
        let (_wake_tx, wake) = flume::bounded(1);
        let mut model = HostModel {
            selected: Some("s1".into()),
            sessions: vec![Session {
                session_id: "s1".into(),
                label: "one".into(),
            }],
            ..Default::default()
        };
        model.views.insert(
            "s1".into(),
            ViewResponse {
                session_id: Some("s1".into()),
                active_window_id: Some("w1".into()),
                windows: vec![
                    Window {
                        window_id: Some("w1".into()),
                        label: Some("alpha".into()),
                        ..Default::default()
                    },
                    Window {
                        window_id: Some("w2".into()),
                        label: Some("beta".into()),
                        ..Default::default()
                    },
                    Window {
                        window_id: Some("w3".into()),
                        label: Some("gamma".into()),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let host = HostConnection {
            model: Arc::new(Mutex::new(model)),
            commands,
            wake,
        };
        let settings_path = TempSettings::new();
        let mut state = TuiState::new(
            PrefixKey::default(),
            TuiConfig::default(),
            Settings::default(),
            settings_path.0.clone(),
            vec![HostEntry {
                label: "test-host".into(),
                endpoint: "test-endpoint".into(),
                source: "test",
            }],
            "test-endpoint".into(),
            "test-host".into(),
        );
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        let mut terminal = Terminal::new(TestBackend::new(80, 1)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                render_tab_bar(f, &snap, &mut state, area);
            })
            .unwrap();
        assert_eq!(state.last_tab_hits.len(), 3);
        let bar_text = screen_text(&terminal);
        assert!(bar_text.contains("alpha"), "{bar_text:?}");
        assert!(!bar_text.contains("1:"), "{bar_text:?}");
        let hits = state.last_tab_hits.clone();
        let row = state.last_tab_bar_rect.unwrap().y;

        let start_x = hits[0].rect.x;
        let end_x = hits[2].rect.right().saturating_sub(1);
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(MouseEventKind::Down(MouseButton::Left), start_x, row),
        );
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(MouseEventKind::Drag(MouseButton::Left), end_x, row),
        );
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(MouseEventKind::Up(MouseButton::Left), end_x, row),
        );
        match receiver.try_recv() {
            Ok(HostCommand::LayoutDrop {
                epoch,
                operation: LayoutDrop::MoveWindow(operation),
            }) => {
                assert_eq!(epoch, snap.server.epoch);
                assert_eq!(operation.session_id, "s1");
                assert_eq!(operation.window_id.as_deref(), Some("w1"));
                assert_eq!(operation.before_window_id, None);
            }
            _ => panic!("expected move_window drop"),
        }

        let click_x = hits[1].rect.x;
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(MouseEventKind::Down(MouseButton::Left), click_x, row),
        );
        crate::input::handle_mouse(
            &host,
            &snap,
            &mut state,
            mouse_event(MouseEventKind::Up(MouseButton::Left), click_x, row),
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::Request { method, payload })
                if method == "session.focus_window"
                    && payload["session_id"] == "s1"
                    && payload["window_id"] == "w2"
        ));
    }

    #[test]
    fn sidebar_title_uses_readable_ink_on_merino_light() {
        let settings = Settings {
            chrome_theme: ChromeTheme::from_id("merino-light"),
            ..Settings::default()
        };
        let settings_path = TempSettings::new();
        let mut state = TuiState::new(
            PrefixKey::default(),
            TuiConfig::default(),
            settings,
            settings_path.0.clone(),
            Vec::new(),
            "test-endpoint".into(),
            "test-host".into(),
        );
        let mut terminal = Terminal::new(TestBackend::new(32, 5)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                render_sidebar(f, &mut state, area);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let cell = buffer
            .content
            .iter()
            .find(|cell| cell.symbol() == "E")
            .expect("Explorer title");
        assert_eq!(cell.fg, state.theme.ink);
        assert_eq!(cell.bg, state.theme.sidebar);
        assert_ne!(cell.fg, state.theme.border_subtle);
    }

    #[test]
    fn pane_banners_render_availability_and_unsupported_states() {
        let theme = TuiTheme::from_chrome(&ChromeTheme::default());

        let mut terminal = Terminal::new(TestBackend::new(48, 5)).unwrap();
        let unavailable = PaneBanner::Unavailable {
            detail: Some("plugin crashed".into()),
        };
        terminal
            .draw(|f| {
                let area = f.area();
                render_pane_message(f, &unavailable, area, &theme);
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("Block unavailable"), "{text:?}");
        assert!(text.contains("plugin crashed"), "{text:?}");

        let mut terminal = Terminal::new(TestBackend::new(48, 5)).unwrap();
        let starting = PaneBanner::Starting {
            detail: Some("opening vault".into()),
        };
        terminal
            .draw(|f| {
                let area = f.area();
                render_pane_message(f, &starting, area, &theme);
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("Starting block…"), "{text:?}");
        assert!(text.contains("opening vault"), "{text:?}");

        let mut terminal = Terminal::new(TestBackend::new(48, 5)).unwrap();
        let unsupported = PaneBanner::Unsupported {
            detail: "Rex Rune can't display this block's interface yet.".into(),
        };
        terminal
            .draw(|f| {
                let area = f.area();
                render_pane_message(f, &unsupported, area, &theme);
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("Unsupported interface"), "{text:?}");

        let mut terminal = Terminal::new(TestBackend::new(64, 2)).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                render_pane_banner(f, &unavailable, area, &theme);
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(
            text.contains("Block unavailable · plugin crashed"),
            "{text:?}"
        );
    }

    #[test]
    fn inverse_cells_without_explicit_background_render_visible_contrast() {
        // terminal::Renderer stores inverse video after swapping fg/bg and leaves
        // explicit_bg false when the program did not set a background.
        let default_fg = 0x00d0d0d0;
        let default_bg = 0x00101010;
        let cell = Cell {
            text: "x".into(),
            spacer_tail: false,
            explicit_bg: false,
            fg: default_bg,
            bg: default_fg,
            underline_color: None,
            style: ghostty_vt::style::Style {
                inverse: true,
                ..Default::default()
            },
            link: None,
        };
        let style = cell_style(&cell, rgb_color(default_fg), rgb_color(default_bg));
        assert_eq!(style.fg, Some(rgb_color(default_bg)));
        assert_eq!(style.bg, Some(rgb_color(default_fg)));
        assert_ne!(
            style.fg, style.bg,
            "selected reverse-video text must stay visible"
        );

        // A reverse cell with an explicit background preserves its swapped colours too.
        let cell = Cell {
            fg: 0x00224466,
            bg: default_fg,
            explicit_bg: true,
            ..cell
        };
        let style = cell_style(&cell, rgb_color(default_fg), rgb_color(default_bg));
        assert_eq!(style.fg, Some(rgb_color(0x00224466)));
        assert_eq!(style.bg, Some(rgb_color(default_fg)));
    }

    fn tunnel_view(
        session: &str,
        block: &str,
        role: rex_rune::connection::tunnels::TunnelRole,
    ) -> rex_rune::connection::tunnels::TunnelView {
        use rex_rune::connection::tunnels::{TunnelState, TunnelView};
        TunnelView {
            session: session.into(),
            block_id: block.into(),
            label: format!("fwd {block}"),
            role,
            state: TunnelState::Active,
            owner: Some("client:test".into()),
            last_owner: None,
            target: Some("127.0.0.1:9000".into()),
            address: Some("127.0.0.1:4567".into()),
            client_address: None,
            client_target: Some("127.0.0.1:3000".into()),
            requested_path: None,
            ssh_agent: false,
            connections: 0,
            managed: true,
            local_address: None,
            error: None,
        }
    }

    fn forward_host() -> (HostConnection, flume::Receiver<HostCommand>) {
        let (commands, receiver) = flume::unbounded();
        let (_wake_tx, wake) = flume::bounded(1);
        let model = HostModel {
            selected: Some("s1".into()),
            connected: true,
            connection_epoch: 7,
            protocol: rex_rune::connection::ProtocolStats {
                api_revision: Some(31),
                ..Default::default()
            },
            ..Default::default()
        };
        (
            HostConnection {
                model: Arc::new(Mutex::new(model)),
                commands,
                wake,
            },
            receiver,
        )
    }

    fn forward_state(settings_path: &TempSettings) -> TuiState {
        TuiState::new(
            PrefixKey::default(),
            TuiConfig::default(),
            Settings::default(),
            settings_path.0.clone(),
            Vec::new(),
            "test-endpoint".into(),
            "test-host".into(),
        )
    }

    #[test]
    fn forward_panel_lists_states_filters_and_keeps_selection_identity() {
        use rex_rune::connection::tunnels::{TunnelRole, TunnelState};
        let (host, receiver) = forward_host();
        {
            let mut model = host.model.lock().unwrap();
            let mut local = tunnel_view("s1", "block:1", TunnelRole::Local);
            local.local_address = Some("127.0.0.1:4000".into());
            let mut orphan = tunnel_view("s1", "block:2", TunnelRole::Remote);
            orphan.state = TunnelState::Orphaned;
            orphan.owner = None;
            orphan.last_owner = Some("client:gone".into());
            orphan.managed = false;
            let other = tunnel_view("s2", "block:3", TunnelRole::Local);
            model.tunnels = vec![local, orphan, other];
            model.tunnels_loaded = true;
        }
        let settings_path = TempSettings::new();
        let mut state = forward_state(&settings_path);
        state.forward_panel = Some(crate::state::ForwardPanelState::new(false));
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        crate::modals::sync_forward_panel(&snap, &mut state);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = state.theme;
        let panel = state.forward_panel.as_mut().unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::modals::render_forward_panel(
                    f,
                    &snap,
                    panel,
                    &snap.session_label,
                    &theme,
                    area,
                );
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("-L"), "{text:?}");
        assert!(text.contains("active"), "{text:?}");
        assert!(text.contains("127.0.0.1:4000"), "{text:?}");
        assert!(text.contains("→"), "{text:?}");
        assert!(text.contains("-R"), "{text:?}");
        assert!(text.contains("orphaned"), "{text:?}");
        assert!(text.contains("no owner"), "{text:?}");
        assert!(!text.contains("block:3"), "current session only: {text:?}");
        assert_eq!(
            state.forward_panel.as_ref().unwrap().list.selected(),
            Some(0)
        );

        // Moving down selects the orphaned forward. Closing it sends CloseTunnel and
        // never a terminal command.
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        assert_eq!(
            state.forward_panel.as_ref().unwrap().list.selected(),
            Some(1)
        );
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE),
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::TakeoverTunnel { session, block, .. })
                if session == "s1" && block == "block:2"
        ));
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        );
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::CloseTunnel { session, block, .. })
                if session == "s1" && block == "block:2"
        ));
        assert!(receiver.try_recv().is_err(), "no PTY input leaked");

        // A refresh that removes an earlier row keeps the selected block selected.
        {
            let mut model = host.model.lock().unwrap();
            model.tunnels.retain(|v| v.block_id != "block:2");
        }
        let snap2 = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        crate::modals::sync_forward_panel(&snap2, &mut state);
        let panel = state.forward_panel.as_ref().unwrap();
        assert_eq!(panel.list.selected(), Some(0));
        assert_eq!(panel.last_keys[0], ("s1".to_owned(), "block:1".to_owned()));

        // 'a' shows every session and asks the main loop to watch again.
        crate::input::handle_key(
            &host,
            &snap2,
            &mut state,
            KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
        );
        let panel = state.forward_panel.as_ref().unwrap();
        assert!(panel.all_sessions);
        assert!(panel.watch.is_none());
        crate::input::handle_key(
            &host,
            &snap2,
            &mut state,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        );
        assert!(state.forward_panel.is_none());
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::WatchTunnels { session: None, .. })
        ));
    }

    #[test]
    fn forward_form_validates_inline_and_creates_local_and_agent_forwards() {
        let (host, receiver) = forward_host();
        let settings_path = TempSettings::new();
        let mut state = forward_state(&settings_path);
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        // Prefix opens the panel without sending anything to the pane.
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL),
        );
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE),
        );
        assert!(state.forward_panel.is_some());
        assert!(receiver.try_recv().is_err(), "no PTY input leaked");

        // n opens a Local form. Submitting without a target port shows an inline error.
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        );
        assert!(state.forward_panel.as_ref().unwrap().form.is_some());
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        let panel = state.forward_panel.as_ref().unwrap();
        let form = panel.form.as_ref().expect("form stays open on error");
        assert!(
            form.error
                .as_deref()
                .is_some_and(|e| e.contains("connect port")),
            "{:?}",
            form.error
        );
        assert!(receiver.try_recv().is_err());

        // Move to the connect port field, edit it with key events, and submit.
        for _ in 0..6 {
            crate::input::handle_key(
                &host,
                &snap,
                &mut state,
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
            );
        }
        assert_eq!(
            state
                .forward_panel
                .as_ref()
                .unwrap()
                .form
                .as_ref()
                .unwrap()
                .current_field(),
            Some(crate::state::ForwardField::TargetPort)
        );
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(
            state
                .forward_panel
                .as_ref()
                .unwrap()
                .form
                .as_ref()
                .unwrap()
                .editing
        );
        for ch in "8080".chars() {
            crate::input::handle_key(
                &host,
                &snap,
                &mut state,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
        }
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        );
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(state.forward_panel.as_ref().unwrap().form.is_none());
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::CreateTunnel { epoch: 7, request: rex_rune::connection::tunnels::TunnelRequest::Local { session, listen, target } })
                if session == "s1"
                    && listen == rex_rune::connection::tunnels::TunnelEndpoint::Tcp { host: "127.0.0.1".into(), port: 0 }
                    && target == rex_rune::connection::tunnels::TunnelEndpoint::Tcp { host: "127.0.0.1".into(), port: 8080 }
        ));
        assert!(receiver.try_recv().is_err(), "no PTY input leaked");

        // SSH agent form: missing agent socket is an inline error; a path submits.
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        let panel = state.forward_panel.as_mut().unwrap();
        let form = panel.form.as_mut().unwrap();
        assert_eq!(
            form.mode,
            rex_rune::connection::tunnels::TunnelMode::SshAgent
        );
        form.agent_socket.clear();
        crate::input::handle_key(
            &host,
            &snap,
            &mut state,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        assert!(
            state
                .forward_panel
                .as_ref()
                .unwrap()
                .form
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .is_some_and(|e| e.contains("SSH_AUTH_SOCK"))
        );
        #[cfg(unix)]
        {
            let form = state.forward_panel.as_mut().unwrap().form.as_mut().unwrap();
            form.agent_socket = "/tmp/agent.sock".into();
            crate::input::handle_key(
                &host,
                &snap,
                &mut state,
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            );
            assert!(state.forward_panel.as_ref().unwrap().form.is_none());
            assert!(matches!(
                receiver.try_recv(),
                Ok(HostCommand::CreateTunnel { request: rex_rune::connection::tunnels::TunnelRequest::SshAgent { session, agent }, .. })
                    if session == "s1" && agent == "/tmp/agent.sock"
            ));
            assert!(receiver.try_recv().is_err(), "no PTY input leaked");
        }
        #[cfg(not(unix))]
        {
            let form = state.forward_panel.as_mut().unwrap().form.as_mut().unwrap();
            form.agent_socket = "/tmp/agent.sock".into();
            crate::input::handle_key(
                &host,
                &snap,
                &mut state,
                KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
            );
            let form = state
                .forward_panel
                .as_ref()
                .unwrap()
                .form
                .as_ref()
                .expect("Unix-only ssh-agent forward stays in the form");
            assert!(
                form.error
                    .as_deref()
                    .is_some_and(|e| e.contains("not supported"))
            );
            assert!(receiver.try_recv().is_err(), "no PTY input leaked");
        }
    }

    #[test]
    fn forward_panel_filter_matches_fields_and_scopes_actions() {
        use rex_rune::connection::tunnels::{TunnelRole, TunnelState};
        let (host, receiver) = forward_host();
        {
            let mut model = host.model.lock().unwrap();
            let mut local = tunnel_view("s1", "block:1", TunnelRole::Local);
            local.label = "web".into();
            local.local_address = Some("127.0.0.1:4000".into());
            local.target = Some("127.0.0.1:9000".into());
            let mut orphan = tunnel_view("s1", "block:2", TunnelRole::Remote);
            orphan.label = "db orphan".into();
            orphan.state = TunnelState::Orphaned;
            orphan.owner = None;
            orphan.last_owner = Some("client:old".into());
            orphan.managed = false;
            orphan.address = Some("127.0.0.1:4567".into());
            orphan.client_target = Some("127.0.0.1:3000".into());
            let mut agent = tunnel_view("s1", "block:3", TunnelRole::SshAgent);
            agent.label = "agent".into();
            agent.ssh_agent = true;
            agent.address = Some("/run/user/1000/rex/agent.sock".into());
            agent.client_target = Some("/tmp/agent.sock".into());
            model.tunnels = vec![local, orphan, agent];
            model.tunnels_loaded = true;
        }
        let settings_path = TempSettings::new();
        let mut state = forward_state(&settings_path);
        state.forward_panel = Some(crate::state::ForwardPanelState::new(false));
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        assert_eq!(crate::modals::forward_panel_rows(&snap, false, "").len(), 3);
        assert_eq!(
            crate::modals::forward_panel_rows(&snap, false, "WEB 4000").len(),
            1,
            "filter tokens are case-insensitive and all required"
        );

        let key = |state: &mut TuiState, code: KeyCode| {
            crate::input::handle_key(&host, &snap, state, KeyEvent::new(code, KeyModifiers::NONE));
        };
        key(&mut state, KeyCode::Char('/'));
        assert!(state.forward_panel.as_ref().unwrap().editing_filter);
        for ch in "orphan".chars() {
            key(&mut state, KeyCode::Char(ch));
        }
        {
            let panel = state.forward_panel.as_ref().unwrap();
            assert_eq!(panel.filter, "orphan");
            assert!(panel.editing_filter);
            assert_eq!(
                panel.last_keys,
                vec![("s1".to_owned(), "block:2".to_owned())]
            );
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = state.theme;
        {
            let panel = state.forward_panel.as_mut().unwrap();
            terminal
                .draw(|f| {
                    let area = f.area();
                    crate::modals::render_forward_panel(
                        f,
                        &snap,
                        panel,
                        &snap.session_label,
                        &theme,
                        area,
                    );
                })
                .unwrap();
        }
        let text = screen_text(&terminal);
        assert!(text.contains("/orphan"), "filter line: {text:?}");
        assert!(text.contains("orphaned"), "{text:?}");
        assert!(text.contains("127.0.0.1:4567"), "{text:?}");
        assert!(!text.contains("127.0.0.1:4000"), "{text:?}");
        assert!(!text.contains("agent.sock"), "{text:?}");

        // Enter applies the filter; list actions apply to the filtered row, not the
        // forward that held that index before filtering.
        key(&mut state, KeyCode::Enter);
        assert!(!state.forward_panel.as_ref().unwrap().editing_filter);
        key(&mut state, KeyCode::Char('c'));
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::CloseTunnel { session, block, .. })
                if session == "s1" && block == "block:2"
        ));
        assert!(receiver.try_recv().is_err(), "no PTY input leaked");

        // Esc clears a filter without closing the panel.
        key(&mut state, KeyCode::Esc);
        {
            let panel = state.forward_panel.as_ref().unwrap();
            assert_eq!(panel.filter, "");
            assert!(!panel.editing_filter);
        }
        assert!(receiver.try_recv().is_err(), "panel stayed open");

        // While editing, '/' is part of the filter, so socket paths can be searched.
        key(&mut state, KeyCode::Char('/'));
        for ch in "/run".chars() {
            key(&mut state, KeyCode::Char(ch));
        }
        {
            let panel = state.forward_panel.as_ref().unwrap();
            assert_eq!(panel.filter, "/run");
            assert_eq!(
                panel.last_keys,
                vec![("s1".to_owned(), "block:3".to_owned())]
            );
        }
        key(&mut state, KeyCode::Enter);
        key(&mut state, KeyCode::Esc);
        assert_eq!(state.forward_panel.as_ref().unwrap().filter, "");

        // A filter with no matches shows an empty state and disables row actions.
        key(&mut state, KeyCode::Char('/'));
        for ch in "zzz".chars() {
            key(&mut state, KeyCode::Char(ch));
        }
        {
            let panel = state.forward_panel.as_ref().unwrap();
            assert!(panel.last_keys.is_empty());
            assert_eq!(panel.list.selected(), None);
        }
        let panel = state.forward_panel.as_mut().unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::modals::render_forward_panel(
                    f,
                    &snap,
                    panel,
                    &snap.session_label,
                    &theme,
                    area,
                );
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("No forwards match"), "{text:?}");
        key(&mut state, KeyCode::Char('c'));
        assert!(receiver.try_recv().is_err());

        // Esc while editing clears; a second Esc closes the panel and unwatches.
        key(&mut state, KeyCode::Esc);
        assert_eq!(state.forward_panel.as_ref().unwrap().filter, "");
        key(&mut state, KeyCode::Esc);
        assert!(state.forward_panel.is_none());
        assert!(matches!(
            receiver.try_recv(),
            Ok(HostCommand::WatchTunnels { session: None, .. })
        ));
    }

    #[test]
    fn forward_panel_handles_unsupported_offline_and_narrow_long_addresses() {
        use rex_rune::connection::tunnels::TunnelRole;
        let (host, _receiver) = forward_host();
        {
            let mut model = host.model.lock().unwrap();
            model.protocol.api_revision = Some(13);
        }
        let settings_path = TempSettings::new();
        let mut state = forward_state(&settings_path);
        state.forward_panel = Some(crate::state::ForwardPanelState::new(false));
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let theme = state.theme;
        let panel = state.forward_panel.as_mut().unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::modals::render_forward_panel(
                    f,
                    &snap,
                    panel,
                    &snap.session_label,
                    &theme,
                    area,
                );
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("does not support tunnel blocks"), "{text:?}");

        {
            let mut model = host.model.lock().unwrap();
            model.protocol.api_revision = Some(31);
            model.connected = false;
            model.tunnels.clear();
            model.tunnels_loaded = false;
        }
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 24), false, false);
        let panel = state.forward_panel.as_mut().unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::modals::render_forward_panel(
                    f,
                    &snap,
                    panel,
                    &snap.session_label,
                    &theme,
                    area,
                );
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("Offline"), "{text:?}");

        {
            let mut model = host.model.lock().unwrap();
            model.connected = true;
            let mut local = tunnel_view("s1", "block:9", TunnelRole::Local);
            local.local_address =
                Some("/very/long/forward/socket/path/that/keeps/going/and/going.sock".into());
            local.target =
                Some("/another/very/long/server/socket/path/that/keeps/going.sock".into());
            local.connections = 3;
            model.tunnels = vec![local];
            model.tunnels_loaded = true;
        }
        let snap = capture_snapshot(&host, Rect::new(0, 0, 80, 20), false, false);
        crate::modals::sync_forward_panel(&snap, &mut state);
        let panel = state.forward_panel.as_mut().unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                crate::modals::render_forward_panel(
                    f,
                    &snap,
                    panel,
                    &snap.session_label,
                    &theme,
                    area,
                );
            })
            .unwrap();
        let text = screen_text(&terminal);
        assert!(text.contains("…"), "long addresses truncate: {text:?}");
        assert!(text.contains("3 conns"), "{text:?}");
    }

    #[test]
    fn tab_program_tag_uses_agent_emojis_and_text_for_other_programs() {
        for (program, emoji) in [
            ("agy", "🛸"),
            ("antigravity", "🛸"),
            ("claude", "✳️"),
            ("claude-code", "✳️"),
            ("codex", "🌀"),
            ("opencode", "💻"),
            ("pi", "🥧"),
            ("pi-coding-agent", "🥧"),
            ("omp", "⚡"),
            ("cursor", "🖱️"),
            ("cursor-agent", "🖱️"),
            ("copilot", "🐙"),
            ("gh-copilot", "🐙"),
            ("kiro", "👻"),
            ("kiro-cli", "👻"),
            ("gemini", "♊"),
            ("aider", "🔧"),
            ("goose", "🪿"),
        ] {
            assert_eq!(
                format_tab_program_tag("~/repo", Some(program), false).as_deref(),
                Some(emoji),
                "{program}"
            );
            assert!(is_agent_program(program), "{program}");
        }
        assert_eq!(format_tab_program_tag("~/repo", Some("pwsh"), false), None);
        assert_eq!(
            format_tab_program_tag("    ~/repo", Some("pwsh"), true).as_deref(),
            Some("[pwsh]")
        );
        assert_eq!(
            format_tab_program_tag("~/repo", Some("nvim"), false).as_deref(),
            Some("[nvim]")
        );
        assert_eq!(format_tab_program_tag("agy", Some("agy"), false), None);
        assert_eq!(format_tab_program_tag("    agy", Some("agy"), true), None);
        assert!(is_agent_program("agy"));
        assert!(!is_agent_program("nvim"));
    }
}
