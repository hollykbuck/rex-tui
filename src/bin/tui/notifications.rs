//! Notification dispatch (background tab transitions, program OSC messages, BEL sound, and floating toasts).
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Clear, Paragraph},
};
use std::{
    collections::HashMap,
    io::{self, Write},
    time::Duration,
};

use crate::{
    snapshot::{Snapshot, TabIndicator},
    state::{SoundMode, ToastItem, ToastLevel, ToastPosition, TuiState},
    theme::TuiTheme,
    ui::{modal_block, truncate_display_width},
};

fn sanitize_osc(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\x00'..='\x1f' | '\x7f' | ';' => ' ',
            _ => c,
        })
        .collect()
}

pub(crate) fn emit_terminal_bell() {
    let mut stdout = io::stdout();
    let _ = stdout.write_all(b"\x07");
    let _ = stdout.flush();
}

pub(crate) fn emit_terminal_notification(title: &str, body: &str) {
    let title = sanitize_osc(title);
    let body = sanitize_osc(body);
    let mut stdout = io::stdout();
    #[cfg(windows)]
    let seq = if body.is_empty() {
        format!("\x1b]9;{title}\x07")
    } else {
        format!("\x1b]9;{title}: {body}\x07")
    };
    #[cfg(not(windows))]
    let seq = format!("\x1b]777;notify;{title};{body}\x07");
    let _ = stdout.write_all(seq.as_bytes());
    let _ = stdout.flush();
}

fn trigger_sound(state: &TuiState) {
    if state.settings.notifications.play_sounds
        && state.tui_config.sound_mode == SoundMode::Bel
        && state
            .notify_coord
            .claim_sound_playback(Duration::from_millis(800))
    {
        emit_terminal_bell();
    }
}

fn dispatch_alert(
    state: &mut TuiState,
    title: impl Into<String>,
    body: impl Into<String>,
    level: ToastLevel,
    play_sound: bool,
) {
    let title = title.into();
    let body = body.into();
    state.push_toast(title.clone(), body.clone(), level);
    if state.settings.notifications.system_notifications
        && state.tui_config.toast_delivery.send_terminal()
    {
        emit_terminal_notification(&title, &body);
    }
    if play_sound {
        trigger_sound(state);
    }
}

pub(crate) fn process_notifications(snap: &Snapshot, state: &mut TuiState) {
    state.prune_toasts();

    let mut next_indicators = HashMap::with_capacity(snap.tabs.len());
    let mut tab_alerts: Vec<(String, String, ToastLevel)> = Vec::new();
    let cfg = state.settings.notifications.clone();

    for tab in &snap.tabs {
        next_indicators.insert(tab.id.clone(), tab.indicator);
        let prev = state.prev_tab_indicators.get(&tab.id).copied();
        if tab.active || prev.is_none() || prev == Some(tab.indicator) {
            continue;
        }
        let alert = match tab.indicator {
            TabIndicator::Done if cfg.done => Some((
                format!("{} · Done", tab.label),
                format!("Tab \"{}\" finished", tab.label),
                ToastLevel::Success,
            )),
            TabIndicator::Blocked if cfg.blocked => Some((
                format!("{} · Needs input", tab.label),
                format!("Tab \"{}\" is waiting for input", tab.label),
                ToastLevel::Warning,
            )),
            TabIndicator::Error if cfg.error => Some((
                format!("{} · Error", tab.label),
                format!("Tab \"{}\" reported an error", tab.label),
                ToastLevel::Error,
            )),
            TabIndicator::Working if cfg.working => Some((
                format!("{} · Working", tab.label),
                format!("Tab \"{}\" started working", tab.label),
                ToastLevel::Info,
            )),
            _ => None,
        };
        if let Some(item) = alert {
            tab_alerts.push(item);
        }
    }
    state.prev_tab_indicators = next_indicators;

    for (title, body, level) in tab_alerts {
        dispatch_alert(state, title, body, level, true);
    }

    if cfg.program_messages {
        for notice in &snap.notices {
            let title = if notice.title.is_empty() {
                "Rex Notification".to_string()
            } else {
                notice.title.clone()
            };
            dispatch_alert(state, title, notice.body.clone(), ToastLevel::Info, false);
        }
    }

    if !snap.bells.is_empty() {
        trigger_sound(state);
    }
}

pub(crate) fn render_toasts(
    f: &mut ratatui::Frame<'_>,
    toasts: &[ToastItem],
    position: ToastPosition,
    theme: &TuiTheme,
    area: Rect,
) {
    if toasts.is_empty() || area.width < 24 || area.height < 5 {
        return;
    }

    let toast_w = area.width.saturating_sub(2).min(44).max(22);
    let toast_h = 4u16;
    let x = area.right().saturating_sub(toast_w + 1);
    let bottom_margin = if area.height > 6 { 2 } else { 1 };

    for (idx, toast) in toasts.iter().rev().take(3).enumerate() {
        let offset = (idx as u16) * (toast_h + 1);
        let y = match position {
            ToastPosition::TopRight => {
                let candidate = area.y + 1 + offset;
                if candidate + toast_h > area.bottom() {
                    break;
                }
                candidate
            }
            ToastPosition::BottomRight => {
                let base = area.bottom().saturating_sub(bottom_margin + toast_h);
                if base < area.y + offset {
                    break;
                }
                base - offset
            }
        };

        let rect = Rect::new(x, y, toast_w, toast_h);
        let border_color = match toast.level {
            ToastLevel::Info => theme.accent,
            ToastLevel::Success => theme.live,
            ToastLevel::Warning => theme.warning,
            ToastLevel::Error => theme.danger,
        };
        let inner_w = toast_w.saturating_sub(4) as usize;
        let title_text = truncate_display_width(&toast.title, inner_w);
        let body_text = truncate_display_width(&toast.body, inner_w);

        f.render_widget(Clear, rect);
        let widget = Paragraph::new(vec![
            Line::from(Span::styled(
                format!(" {title_text}"),
                Style::default()
                    .fg(border_color)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                format!(" {body_text}"),
                Style::default().fg(theme.ink),
            )),
        ])
        .block(
            modal_block("", border_color, theme.popover)
                .style(Style::default().bg(theme.popover).fg(theme.ink)),
        );
        f.render_widget(widget, rect);
    }
}
