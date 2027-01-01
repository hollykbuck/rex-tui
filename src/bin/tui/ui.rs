//! Shared UI geometry, modal styling, list navigation, and text helpers.
use ratatui::{
    layout::Rect,
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, ListState},
};

pub(crate) fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

pub(crate) fn modal_block<'a>(
    title: impl Into<Line<'a>>,
    border_color: Color,
    bg: Color,
) -> Block<'a> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(bg))
}

pub(crate) fn move_list_selection(list: &mut ListState, len: usize, delta: isize) {
    if len == 0 {
        list.select(None);
        return;
    }
    let cur = list.selected().unwrap_or(0) as isize;
    let next = (cur + delta).clamp(0, len as isize - 1) as usize;
    list.select(Some(next));
}

pub(crate) fn format_status_endpoint(endpoint: &str) -> String {
    if endpoint.starts_with("npipe://") {
        return "local (pipe)".into();
    }
    if endpoint.starts_with("unix://") {
        return "local (unix)".into();
    }
    truncate_display_width(endpoint, 36)
}

pub(crate) fn fish_shorten_path(input: &str) -> String {
    let trimmed = input.trim();
    let bytes = trimmed.as_bytes();
    let (prefix, sep, rest) = if trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
        ("~", bytes[1] as char, &trimmed[2..])
    } else if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        (&trimmed[..2], bytes[2] as char, &trimmed[3..])
    } else if let Some(rest) = trimmed.strip_prefix('/') {
        ("", '/', rest)
    } else {
        return input.to_owned();
    };

    let segments: Vec<&str> = rest.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if segments.len() <= 1 {
        return input.to_owned();
    }

    let mut out = String::with_capacity(trimmed.len());
    out.push_str(prefix);
    for seg in &segments[..segments.len() - 1] {
        out.push(sep);
        let mut chars = seg.chars();
        if let Some(first) = chars.next() {
            out.push(first);
            if first == '.'
                && let Some(second) = chars.next()
            {
                out.push(second);
            }
        }
    }
    out.push(sep);
    out.push_str(segments[segments.len() - 1]);
    out
}

pub(crate) fn truncate_display_width(text: &str, max_width: usize) -> String {
    if Span::raw(text).width() <= max_width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    let limit = max_width.saturating_sub(1);
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let s: &str = ch.encode_utf8(&mut buf);
        let w = Span::raw(s).width();
        if used + w > limit {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

pub(crate) fn qr_half_block_lines(symbol: &rex_rune::qr::Symbol) -> Vec<String> {
    let n = symbol.size();
    let mut lines = Vec::new();
    let mut y = 0usize;
    while y < n {
        let mut row = String::with_capacity(n);
        for x in 0..n {
            let top = symbol.dark(x, y);
            let bot = y + 1 < n && symbol.dark(x, y + 1);
            let ch = match (top, bot) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            row.push(ch);
        }
        lines.push(row);
        y += 2;
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centered_rect_clamps_to_area() {
        let area = Rect::new(10, 5, 40, 20);
        assert_eq!(centered_rect(area, 20, 10), Rect::new(20, 10, 20, 10));
        assert_eq!(centered_rect(area, 100, 50), area);
    }

    #[test]
    fn move_list_selection_clamps_bounds() {
        let mut list = ListState::default();
        move_list_selection(&mut list, 0, 1);
        assert_eq!(list.selected(), None);

        list.select(Some(1));
        move_list_selection(&mut list, 4, 2);
        assert_eq!(list.selected(), Some(3));
        move_list_selection(&mut list, 4, 5);
        assert_eq!(list.selected(), Some(3));
        move_list_selection(&mut list, 4, -10);
        assert_eq!(list.selected(), Some(0));
    }

    #[test]
    fn format_status_endpoint_shortens_local_and_long() {
        assert_eq!(
            format_status_endpoint(r"npipe://\\.\pipe\rex"),
            "local (pipe)"
        );
        assert_eq!(
            format_status_endpoint("unix:///tmp/rex.sock"),
            "local (unix)"
        );
        let long = "https://very-long-hostname.example.ts.net:8443/some/path";
        let formatted = format_status_endpoint(long);
        assert!(Span::raw(&formatted).width() <= 36);
        assert!(formatted.ends_with('…'));
    }

    #[test]
    fn truncate_display_width_respects_wide_chars() {
        let s = "你好世界测试";
        let t = truncate_display_width(s, 5);
        assert!(Span::raw(&t).width() <= 5);
        assert_eq!(t, "你好…");
    }

    #[test]
    fn fish_shorten_path_compacts_intermediate_dirs() {
        assert_eq!(
            fish_shorten_path("~/code/github.com/hollykbuck/herdr"),
            "~/c/g/h/herdr"
        );
        assert_eq!(
            fish_shorten_path(r"C:\Users\dingle\code\github.com\hollykbuck\herdr"),
            r"C:\U\d\c\g\h\herdr"
        );
        assert_eq!(fish_shorten_path("/home/user/.config/nvim"), "/h/u/.c/nvim");
        assert_eq!(fish_shorten_path("~/herdr"), "~/herdr");
        assert_eq!(fish_shorten_path("claude"), "claude");
    }
}
