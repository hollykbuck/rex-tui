use crate::wire::SnapshotBuffer;
use anyhow::{Result, ensure};
use ghostty_vt::{
    RenderState, Terminal,
    render::{CellIterator, CursorVisualStyle, Dirty, RowIterator},
    style::{RgbColor, StyleColor},
    terminal::{ClipboardWritePolicy, Mode, Point, PointCoordinate},
};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub mod copy_mode;
pub mod graphics;
pub mod local_echo;
pub mod osc52;
pub mod search;
pub mod selection;

pub use copy_mode::{CopyModeInput, CopyModeOp, CopyMotion, CopyUnit, CopyView, CopyYank};

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    Output(Vec<u8>),
    Metadata(Value),
}

/// One piece of a fed stream, borrowed from the input where it was contiguous.
pub enum Chunk<'a> {
    /// Terminal output.
    Output(&'a [u8]),
    /// One Rex APC's metadata.
    Metadata(Value),
}

/// Retains partial escape prefixes across frames and reconnects. Only a Rex
/// APC with this channel's nonce is interpreted as transport metadata.
pub struct ApcParser {
    prefix: Vec<u8>,
    pending: Vec<u8>,
}
impl ApcParser {
    /// A Rex APC, terminator included, never exceeds this, as in Ghostty's own parser.
    const LIMIT: usize = 1024 * 1024;

    pub fn new(nonce: u64) -> Self {
        Self {
            prefix: format!("\x1b_rex1;{nonce};").into_bytes(),
            pending: Vec::new(),
        }
    }
    /// The protocol parts of `bytes`, in order; see [`ApcParser::feed_with`].
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Part>> {
        let mut parts = Vec::new();
        self.feed_with(bytes, |chunk| {
            match chunk {
                Chunk::Output(output) => {
                    if !output.is_empty() {
                        parts.push(Part::Output(output.to_vec()));
                    }
                }
                Chunk::Metadata(metadata) => parts.push(Part::Metadata(metadata)),
            }
            Ok(())
        })?;
        Ok(parts)
    }
    /// Feeds `bytes`, handing each piece to `on_chunk` in order: plain terminal
    /// output as a contiguous slice of the input, and each Rex APC's metadata. A
    /// chunk with no escape prefix and no partial APC is one output slice, so the
    /// ordinary path copies and allocates nothing.
    ///
    /// One callback rather than two: output and metadata both act on the same
    /// terminal, which two closures would each have to borrow mutably.
    pub fn feed_with(
        &mut self,
        bytes: &[u8],
        mut on_chunk: impl FnMut(Chunk<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut bytes = bytes;
        // An APC that started in an earlier chunk continues here.
        if self.pending.starts_with(&self.prefix) {
            let body = self.pending.len();
            match terminator(bytes, 0, self.pending.ends_with(b"\x1b")) {
                Some(end) => {
                    ensure!(body + end <= Self::LIMIT, "Rex APC exceeds 1 MiB");
                    self.pending.extend_from_slice(&bytes[..end]);
                    let json = &self.pending[self.prefix.len()..self.pending.len() - 2];
                    let value = serde_json::from_slice(json)?;
                    self.pending.clear();
                    on_chunk(Chunk::Metadata(value))?;
                    bytes = &bytes[end..];
                }
                None => {
                    ensure!(body + bytes.len() <= Self::LIMIT, "Rex APC exceeds 1 MiB");
                    self.pending.extend_from_slice(bytes);
                    return Ok(());
                }
            }
        } else if !self.pending.is_empty() {
            // A partial prefix from an earlier chunk. Its tail is at most one
            // prefix short, so one join settles it.
            let mut joined = std::mem::take(&mut self.pending);
            joined.extend_from_slice(bytes);
            return self.scan(&joined, &mut on_chunk);
        }
        self.scan(bytes, &mut on_chunk)
    }
    /// [`ApcParser::feed_with`] with no escape in flight.
    fn scan(
        &mut self,
        bytes: &[u8],
        on_chunk: &mut impl FnMut(Chunk<'_>) -> Result<()>,
    ) -> Result<()> {
        let mut out_from = 0;
        let mut i = 0;
        while i < bytes.len() {
            let Some(offset) = bytes[i..].iter().position(|&byte| byte == 0x1b) else {
                break;
            };
            let at = i + offset;
            let tail = &bytes[at..];
            if tail.len() < self.prefix.len() {
                // A short tail may still become this channel's prefix.
                if self.prefix.starts_with(tail) {
                    if out_from < at {
                        on_chunk(Chunk::Output(&bytes[out_from..at]))?;
                    }
                    self.pending.extend_from_slice(tail);
                    return Ok(());
                }
                i = at + 1;
                continue;
            }
            if tail[..self.prefix.len()] != self.prefix[..] {
                // Someone else's escape (`\x1b_G…`, CSI, OSC): it stays output.
                i = at + 1;
                continue;
            }
            if out_from < at {
                on_chunk(Chunk::Output(&bytes[out_from..at]))?;
            }
            let body = at + self.prefix.len();
            match terminator(bytes, body, false) {
                Some(end) => {
                    if end - at > Self::LIMIT {
                        anyhow::bail!("Rex APC exceeds 1 MiB");
                    }
                    let json = &bytes[body..end - 2];
                    let value = serde_json::from_slice(json)?;
                    on_chunk(Chunk::Metadata(value))?;
                    i = end;
                    out_from = end;
                }
                None => {
                    ensure!(
                        self.pending.len() + tail.len() <= Self::LIMIT,
                        "Rex APC exceeds 1 MiB"
                    );
                    self.pending.extend_from_slice(tail);
                    return Ok(());
                }
            }
        }
        if out_from < bytes.len() {
            on_chunk(Chunk::Output(&bytes[out_from..]))?;
        }
        Ok(())
    }
}

/// The index just past the first `\x1b\\` at or after `from`. `split` says the
/// previous chunk ended on `\x1b`, so a leading `\\` completes the terminator.
fn terminator(bytes: &[u8], from: usize, split: bool) -> Option<usize> {
    if split && bytes.first() == Some(&b'\\') {
        return Some(1);
    }
    let rest = bytes.get(from..)?;
    rest.windows(2)
        .position(|pair| pair == b"\x1b\\")
        .map(|index| from + index + 2)
}

/// How long a program may hold rendering with synchronized output (mode 2026) before the
/// terminal is drawn anyway, as in Ghostty.
pub const RENDER_HOLD_LIMIT: Duration = Duration::from_secs(1);

pub struct TerminalStream {
    pub terminal: Option<Terminal>,
    snapshot: SnapshotBuffer,
    parser: ApcParser,
    pub received: u64,
    pub snapshot_count: usize,
    pub exit_code: Option<i64>,
    graphics_ready: bool,
    /// When the running program began its current synchronized update.
    held_since: Option<Instant>,
    /// Live post-snapshot OSC 52 clipboard read query scanner.
    osc52: osc52::Osc52QueryScanner,
    /// The cursor this client draws until the program asks for a shape of its own.
    cursor_style: CursorShape,
}
impl TerminalStream {
    pub fn new(nonce: u64) -> Self {
        Self {
            terminal: None,
            snapshot: SnapshotBuffer::default(),
            parser: ApcParser::new(nonce),
            received: 0,
            snapshot_count: 0,
            exit_code: None,
            graphics_ready: false,
            held_since: None,
            osc52: osc52::Osc52QueryScanner::default(),
            cursor_style: CursorShape::Block,
        }
    }

    /// Takes the most recent live post-snapshot OSC 52 clipboard read query, if any.
    pub fn take_osc52_query(&mut self) -> Option<osc52::Osc52Query> {
        self.osc52.take()
    }

    /// The cursor to draw while the program has not asked for a shape (see
    /// [`set_default_cursor`]), on this terminal and on the one a later snapshot restores.
    pub fn set_cursor_style(&mut self, shape: CursorShape) -> Result<()> {
        self.cursor_style = shape;
        if let Some(terminal) = self.terminal.as_mut() {
            set_default_cursor(terminal, shape)?;
        }
        Ok(())
    }

    /// The program is in the middle of a synchronized update (mode 2026), so drawing now
    /// would show it half done: a full-screen program redrawing after a resize would flash
    /// blank. A hold past [`RENDER_HOLD_LIMIT`] is ended here, as a program may never end it.
    pub fn render_held(&mut self, now: Instant) -> Result<bool> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(false);
        };
        if !terminal.mode(Mode::SYNC_OUTPUT)? {
            self.held_since = None;
            return Ok(false);
        }
        let since = *self.held_since.get_or_insert(now);
        if now.duration_since(since) < RENDER_HOLD_LIMIT {
            return Ok(true);
        }
        terminal.set_mode(Mode::SYNC_OUTPUT, false)?;
        self.held_since = None;
        Ok(false)
    }
    pub fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.graphics_ready {
            graphics::install_decoder()?;
            self.graphics_ready = true;
        }
        self.received += bytes.len() as u64;
        let tail;
        let bytes = if self.terminal.is_none() {
            let Some((mut terminal, rest)) = self.snapshot.push(bytes)? else {
                return Ok(());
            };
            // Rex owns the PTY and clipboard events. This decoder only mirrors its output.
            terminal.set_clipboard_write_policy(ClipboardWritePolicy::Deny);
            terminal.set_size_reports(false);
            drop(terminal.events());
            graphics::configure(&mut terminal)?;
            // A restored terminal has the server's default cursor, a block.
            if self.cursor_style != CursorShape::Block {
                set_default_cursor(&mut terminal, self.cursor_style)?;
            }
            read_steady_requests(&mut terminal)?;
            self.osc52.reset();
            self.terminal = Some(terminal);
            self.snapshot_count += 1;
            tail = rest;
            &tail
        } else {
            bytes
        };
        let terminal = self.terminal.as_mut().expect("snapshot installed terminal");
        let osc52 = &mut self.osc52;
        let parser = &mut self.parser;
        let exit_code = &mut self.exit_code;
        parser.feed_with(bytes, |chunk| {
            let value = match chunk {
                Chunk::Output(output) => {
                    osc52.feed(output);
                    // The VT parser retains partial sequences across writes. Limit the
                    // bytes per drain so even one large feed cannot build a large queue.
                    for bytes in output.chunks(4096) {
                        terminal.vt_write(bytes);
                        drop(terminal.events());
                    }
                    return Ok(());
                }
                Chunk::Metadata(value) => value,
            };
            {
                match value["type"].as_str() {
                    Some("resize") => {
                        let cols = value["cols"]
                            .as_u64()
                            .filter(|v| (1..=65535).contains(v))
                            .ok_or_else(|| anyhow::anyhow!("invalid resize columns"))?
                            as u16;
                        let rows = value["rows"]
                            .as_u64()
                            .filter(|v| (1..=65535).contains(v))
                            .ok_or_else(|| anyhow::anyhow!("invalid resize rows"))?
                            as u16;
                        let resized = terminal.resize(
                            cols,
                            rows,
                            value["cell_width_px"].as_u64().unwrap_or(0) as u32,
                            value["cell_height_px"].as_u64().unwrap_or(0) as u32,
                        );
                        drop(terminal.events());
                        resized?;
                    }
                    Some("theme") => {
                        terminal.set_default_fg_color(parse_color(value["foreground"].as_str()))?;
                        terminal.set_default_bg_color(parse_color(value["background"].as_str()))?;
                        terminal.set_default_cursor_color(parse_color(value["cursor"].as_str()))?;
                        // Each theme replaces the previous palette, including omissions.
                        terminal.set_default_color_palette(None)?;
                        if let Some(entries) = value["palette"].as_array() {
                            let mut palette = terminal.color_palette()?;
                            for entry in entries.iter().filter_map(Value::as_str) {
                                if let Some((index, color)) = entry.split_once('=')
                                    && let (Ok(index), Some(color)) =
                                        (index.parse::<u8>(), parse_color(Some(color)))
                                {
                                    palette.0[index as usize] = color;
                                }
                            }
                            terminal.set_default_color_palette(Some(palette))?;
                        }
                    }
                    Some("child_exited") => *exit_code = value["exit_code"].as_i64(),
                    _ => {}
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// Whether the program is inside a synchronized update (mode 2026) now.
    pub fn sync_output(&self) -> Result<bool> {
        match self.terminal.as_ref() {
            Some(terminal) => Ok(terminal.mode(Mode::SYNC_OUTPUT)?),
            None => Ok(false),
        }
    }
    pub fn text(&self) -> Result<String> {
        let terminal = self
            .terminal
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("snapshot not ready"))?;
        let mut formatter = ghostty_vt::fmt::Formatter::new(
            terminal,
            ghostty_vt::fmt::FormatterOptions::default(),
        )?;
        Ok(String::from_utf8_lossy(&formatter.format_alloc()?).into_owned())
    }
}

fn parse_color(value: Option<&str>) -> Option<RgbColor> {
    let value = value?.trim_start_matches('#');
    if value.len() != 6 {
        return None;
    }
    let color = u32::from_str_radix(value, 16).ok()?;
    Some(RgbColor {
        r: (color >> 16) as u8,
        g: (color >> 8) as u8,
        b: color as u8,
    })
}
pub fn rgb(color: RgbColor) -> u32 {
    (color.r as u32) << 16 | (color.g as u32) << 8 | color.b as u32
}

/// Make `shape` the cursor of this client's copy of a terminal for as long as its program
/// has not chosen one: Ghostty shows it at once unless a DECSCUSR shape is in effect, and
/// goes back to it when the program resets its own (`CSI 0 SP q`) or the terminal. A local
/// drawing choice: the server's terminal, and what it answers a program that asks for the
/// cursor style, are unchanged.
pub fn set_default_cursor(terminal: &mut Terminal, shape: CursorShape) -> Result<()> {
    use ghostty_vt::terminal::CursorStyle;
    terminal.set_default_cursor_style(Some(match shape {
        CursorShape::Block => CursorStyle::Block,
        CursorShape::Bar => CursorStyle::Bar,
        CursorShape::Underline => CursorStyle::Underline,
        CursorShape::Hollow => CursorStyle::BlockHollow,
    }))?;
    Ok(())
}

/// Make this client's copy of a terminal tell a program's request for a steady cursor from
/// no request at all. Ghostty's cursor does not blink by default, so mode 12 alone reads the
/// same either way; with blinking as the copy's default, mode 12 is off only after a steady
/// DECSCUSR shape (2, 4 or 6), which a snapshot restores too, or a mode 12 reset on the live
/// stream. [`Frame::cursor_steady`] is that reading. A local choice, like
/// [`set_default_cursor`]: nothing on the server changes.
pub fn read_steady_requests(terminal: &mut Terminal) -> Result<()> {
    terminal.set_default_cursor_blink(Some(true))?;
    Ok(())
}

/// The cursor shape a program asked for with DECSCUSR (or Ghostty's hollow block).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub spacer_tail: bool,
    pub explicit_bg: bool,
    pub fg: u32,
    pub bg: u32,
    /// The SGR 58 underline colour; none draws underlines in the text colour.
    pub underline_color: Option<u32>,
    pub style: ghostty_vt::style::Style,
    /// The cell's OSC 8 hyperlink target.
    pub link: Option<Arc<str>>,
}

impl Cell {
    /// Whether a style or link boundary separates this cell from the one before it.
    pub fn breaks_ligature_after(&self, previous: &Self) -> bool {
        self.fg != previous.fg
            || self.bg != previous.bg
            || self.style != previous.style
            || self.link != previous.link
    }
}

#[derive(Clone, Debug)]
pub struct Frame {
    pub cols: u16,
    pub rows: u16,
    /// Each row's cells, shared with the renderer's row cache so a clean row is never rebuilt.
    pub cells: Vec<Arc<[Cell]>>,
    /// One hash per row of the cells that draw it, so a view memoizes a row in O(1).
    pub row_hashes: Vec<u64>,
    pub fg: u32,
    pub bg: u32,
    /// The program set this pane's default background itself (OSC 11), overriding the server's
    /// default background.
    pub bg_from_program: bool,
    /// The cursor's viewport cell when visible (DECTCEM on), for drawing and row cropping.
    pub cursor: Option<(u16, u16)>,
    /// The cursor's viewport cell even when hidden (DECTCEM off); `None` when scrolled off-screen.
    pub cursor_at: Option<(u16, u16)>,
    /// An explicit prompt jump anchors a cropped pane at the viewport top. Ordinary
    /// scrolling keeps its usual bottom/cursor crop. Set by the data worker, not decoding.
    pub prompt_anchor: bool,
    pub cursor_color: u32,
    pub cursor_shape: CursorShape,
    /// The program asked for a cursor that does not blink (see [`read_steady_requests`]).
    /// Whether an unasked cursor blinks is this client's Blink speed setting.
    pub cursor_steady: bool,
    /// The program asked for mouse reports (DEC 9, 1000, 1002 or 1003).
    pub mouse_tracking: bool,
    /// The terminal is using its alternate screen.
    pub alt_screen: bool,
    /// Alternate-screen wheel turns may be translated to arrow keys (DEC 1007).
    pub alternate_scroll: bool,
    pub viewport_active: bool,
    /// Server stream position, independent of local redraws.
    pub output_position: u64,
    /// Latest reset acknowledged when these server bytes reached the data worker.
    pub acked_input: u64,
    /// The connection epoch in which this frame was published.
    pub stream_epoch: u64,
    pub images: Vec<graphics::Image>,
    pub cell_pixels: [u32; 2],
    pub selection_rows: Vec<Option<(usize, usize)>>,
    pub selection_text: Option<std::sync::Arc<str>>,
    pub selection_error: Option<String>,
    pub selection_revision: u64,
    /// Per row: the row soft-wraps into the next one.
    pub wrapped: Vec<bool>,
    /// The user's search of this terminal, while there is one.
    pub search: Option<search::Results>,
    /// Local VT copy-mode cursor and selection state, while copy mode is active.
    pub copy: Option<copy_mode::CopyView>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub enum SelectionUnit {
    #[default]
    Cell,
    Word,
    Line,
}

impl Frame {
    /// Inclusive cell bounds, preserving wide glyphs and whole words/paths.
    pub fn selection_range(&self, index: usize, unit: SelectionUnit) -> Option<(usize, usize)> {
        let cols = self.cols as usize;
        let row = index / cols;
        let cells = self.cells.get(row)?;
        let mut start = index % cols;
        cells.get(start)?;
        while start > 0 && cells[start].spacer_tail {
            start -= 1;
        }
        let mut end = start;
        if cells.get(end + 1).is_some_and(|c| c.spacer_tail) {
            end += 1;
        }
        match unit {
            SelectionUnit::Cell => {}
            SelectionUnit::Line => {
                start = 0;
                end = cells.len() - 1;
            }
            SelectionUnit::Word => {
                let kind = |mut col: usize| {
                    while col > 0 && cells[col].spacer_tail {
                        col -= 1;
                    }
                    match cells[col].text.chars().next() {
                        None => 0,
                        Some(c) if c.is_whitespace() => 0,
                        Some(c) if c.is_alphanumeric() || "_-.~/\\:@%+=".contains(c) => 1,
                        Some(_) => 2,
                    }
                };
                let selected = kind(start);
                while start > 0 && kind(start - 1) == selected {
                    start -= 1;
                }
                while end + 1 < cells.len() && kind(end + 1) == selected {
                    end += 1;
                }
            }
        }
        Some((row * cols + start, row * cols + end))
    }
    /// An explicit prompt jump keeps the viewport top visible in a smaller pane. Otherwise
    /// cropping retains the newest rows, the program cursor, the copy-mode crop origin, or a
    /// selected search match. Search navigation clears the prompt anchor; an old match must
    /// not hide a new prompt. This never changes the server size.
    pub fn display_row_start(&self, visible_rows: usize) -> usize {
        let visible = visible_rows.max(1);
        let bottom = (self.rows as usize).saturating_sub(visible);
        if let Some(copy) = self.copy {
            return usize::from(copy.display_start).min(bottom);
        }
        if self.prompt_anchor {
            return 0;
        }
        let start = self.cursor.map_or(bottom, |(_, y)| bottom.min(y as usize));
        let Some(found) = self.search.as_ref().and_then(|s| s.selected) else {
            return start;
        };
        let row = usize::from(found.start.1);
        if row < start {
            row
        } else {
            start.max((row + 1).saturating_sub(visible)).min(bottom)
        }
    }

    pub fn selected_text(&self, a: usize, b: usize) -> String {
        let (start, end) = (a.min(b), a.max(b));
        let cols = self.cols as usize;
        let mut lines = Vec::new();
        for row in start / cols..=end / cols {
            let Some(cells) = self.cells.get(row) else {
                break;
            };
            let mut line = String::new();
            for (col, cell) in cells.iter().enumerate() {
                let index = row * cols + col;
                if index >= start
                    && index <= end
                    && !cell.spacer_tail
                    && !cell.text.starts_with('\u{10eeee}')
                {
                    line.push_str(if cell.text.is_empty() {
                        " "
                    } else {
                        &cell.text
                    });
                }
            }
            lines.push(line.trim_end().to_owned());
        }
        lines.join("\n")
    }
}
/// One cell's contribution to the plain row hash in [`Frame::row_hashes`].
pub fn cell_hash(cell: &Cell, h: &mut impl std::hash::Hasher) {
    use std::hash::Hash;
    cell.text.hash(h);
    (
        cell.fg,
        cell.bg,
        cell.explicit_bg,
        cell.underline_color,
        cell.spacer_tail,
    )
        .hash(h);
    let s = &cell.style;
    (
        s.bold,
        s.italic,
        s.faint,
        s.inverse,
        s.strikethrough,
        s.underline,
        s.overline,
    )
        .hash(h);
}

fn row_hash(cells: &[Cell]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for cell in cells {
        cell_hash(cell, &mut h);
    }
    std::hash::Hasher::finish(&h)
}

/// What a cached row's resolver saw besides the row itself: any change rebuilds.
#[derive(Clone, Copy, PartialEq)]
struct Globals {
    cols: u16,
    rows: u16,
    fg: u32,
    bg: u32,
    reverse: bool,
    palette: [RgbColor; 256],
}

/// A row built on an earlier frame, reused while the row is clean and the globals hold.
struct CachedRow {
    cells: Arc<[Cell]>,
    hash: u64,
    wrapped: bool,
}

pub struct Renderer {
    state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    images: graphics::Images,
    copy_buffer: Vec<u8>,
    /// Rows by Ghostty's identity, kept while clean so resolution is skipped.
    cached: std::collections::HashMap<ghostty_vt::render::RowId, CachedRow>,
    globals: Option<Globals>,
}
impl Renderer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            images: graphics::Images::new()?,
            copy_buffer: Vec::new(),
            cached: std::collections::HashMap::new(),
            globals: None,
        })
    }
    pub fn frame(&mut self, terminal: &Terminal) -> Result<Frame> {
        let (selection_text, selection_error) =
            match selection::text(terminal, &mut self.copy_buffer) {
                Ok(text) => (text, None),
                Err(error) => (None, Some(format!("Copy failed: {error}"))),
            };
        let snapshot = self.state.update(terminal)?;
        let colors = snapshot.colors()?;
        let default_bg = terminal.default_bg_color()?;
        let term_bg = terminal.bg_color()?;
        let term_fg = terminal.fg_color()?;
        let reverse_colors = terminal.mode(Mode::REVERSE_COLORS)?;
        // Ghostty's RenderState skips updating colors.background/foreground whenever either
        // is unset (e.g. OSC 11 under Follow server with no declared theme), and keeps stale
        // values after OSC 111 resets back to unset. Resolve both directly from the terminal
        // while preserving DECSCNM reverse-video swap.
        let mut fg = term_fg.map(rgb).unwrap_or(0xffffff);
        let mut bg = term_bg.map(rgb).unwrap_or(0x000000);
        if reverse_colors {
            std::mem::swap(&mut fg, &mut bg);
        }
        let bg_from_program = !reverse_colors && term_bg.is_some_and(|c| Some(c) != default_bg);
        let cursor_at = snapshot.cursor_viewport()?.map(|p| (p.x, p.y));
        let cols = snapshot.cols()?;
        let row_count = snapshot.rows()?;
        // A full redraw or a change under every row's resolution drops the cache.
        let dirty = snapshot.dirty()?;
        let globals = Globals {
            cols,
            rows: row_count,
            fg,
            bg,
            reverse: reverse_colors,
            palette: colors.palette,
        };
        let reuse = dirty != Dirty::Full && self.globals == Some(globals);
        if !reuse {
            self.cached.clear();
        }
        self.globals = Some(globals);
        let mut frame = Frame {
            cols,
            rows: row_count,
            cells: Vec::new(),
            row_hashes: Vec::new(),
            selection_rows: Vec::new(),
            selection_text,
            selection_error,
            selection_revision: 0,
            fg,
            bg,
            bg_from_program,
            cursor: if snapshot.cursor_visible()? {
                cursor_at
            } else {
                None
            },
            cursor_at,
            prompt_anchor: false,
            cursor_color: snapshot.cursor_color()?.map(rgb).unwrap_or(fg),
            cursor_shape: match snapshot.cursor_visual_style()? {
                CursorVisualStyle::Bar => CursorShape::Bar,
                CursorVisualStyle::Underline => CursorShape::Underline,
                CursorVisualStyle::BlockHollow => CursorShape::Hollow,
                _ => CursorShape::Block,
            },
            cursor_steady: !snapshot.cursor_blinking()?,
            mouse_tracking: terminal.is_mouse_tracking()?,
            alt_screen: terminal.active_screen()? == ghostty_vt::screen::Screen::Alternate,
            alternate_scroll: terminal.mode(Mode::ALT_SCROLL)?,
            viewport_active: false,
            output_position: 0,
            acked_input: 0,
            stream_epoch: 0,
            images: self.images.frame(terminal, &snapshot)?,
            cell_pixels: [
                terminal.width_px()? / u32::from(cols).max(1),
                terminal.height_px()? / u32::from(row_count).max(1),
            ],
            wrapped: Vec::new(),
            search: None,
            copy: None,
        };
        let mut uri = Vec::new();
        let mut rows = self.rows.update(&snapshot)?;
        let mut y = 0;
        let mut live = std::collections::HashSet::new();
        while let Some(row) = rows.next() {
            frame.selection_rows.push(
                row.selection()?
                    .map(|s| (usize::from(s.start_x), usize::from(s.end_x))),
            );
            let id = row.id()?;
            let cacheable = !id.is_none();
            if cacheable {
                live.insert(id);
            }
            if reuse
                && cacheable
                && !row.dirty()?
                && let Some(cached) = self.cached.get(&id)
            {
                frame.cells.push(Arc::clone(&cached.cells));
                frame.row_hashes.push(cached.hash);
                frame.wrapped.push(cached.wrapped);
                y += 1;
                continue;
            }
            let raw_row = row.raw_row()?;
            let wrapped = raw_row.is_wrapped()?;
            frame.wrapped.push(wrapped);
            let row_links = raw_row.has_hyperlink()?;
            let mut cells = self.cells.update(row)?;
            let mut line: Vec<Cell> = Vec::new();
            while let Some(cell) = cells.next() {
                let mut text = String::new();
                cell.graphemes_utf8(&mut text)?;
                let style = cell.style()?;
                let mut fg = cell.fg_color()?.map(rgb).unwrap_or(fg);
                let explicit_bg = cell.bg_color()?;
                let mut bg = explicit_bg.map(rgb).unwrap_or(bg);
                if style.inverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if style.invisible {
                    text.clear();
                }
                let raw = cell.raw_cell()?;
                let link = if row_links && raw.has_hyperlink()? {
                    let at = (line.len() as u16, y);
                    hyperlink(terminal, at, &mut uri)?.then(|| {
                        // Neighbouring cells of one link share its string.
                        match line.last().and_then(|c| c.link.clone()) {
                            Some(prev) if prev.as_bytes() == uri => prev,
                            _ => Arc::from(String::from_utf8_lossy(&uri)),
                        }
                    })
                } else {
                    None
                };
                let underline_color = match style.underline_color {
                    StyleColor::None => None,
                    StyleColor::Palette(index) => Some(rgb(colors.palette[index.0 as usize])),
                    StyleColor::Rgb(color) => Some(rgb(color)),
                };
                line.push(Cell {
                    explicit_bg: explicit_bg.is_some(),
                    text,
                    spacer_tail: raw.wide()? == ghostty_vt::screen::CellWide::SpacerTail,
                    fg,
                    bg,
                    underline_color,
                    style,
                    link,
                });
            }
            let cells: Arc<[Cell]> = line.into();
            let hash = row_hash(&cells);
            if cacheable {
                self.cached.insert(
                    id,
                    CachedRow {
                        cells: Arc::clone(&cells),
                        hash,
                        wrapped,
                    },
                );
            }
            frame.cells.push(cells);
            frame.row_hashes.push(hash);
            y += 1;
        }
        // Rows that scrolled away are gone from Ghostty's identity set.
        self.cached.retain(|id, _| live.contains(id));
        snapshot.clean()?;
        Ok(frame)
    }
}

/// Reads the OSC 8 target of the viewport cell `at` into `uri`; false if it has none.
fn hyperlink(terminal: &Terminal, at: (u16, u16), uri: &mut Vec<u8>) -> Result<bool> {
    let point = Point::Viewport(PointCoordinate {
        x: at.0,
        y: at.1.into(),
    });
    let cell = terminal.grid_ref(point)?;
    uri.resize(uri.capacity().max(256), 0);
    let len = match cell.hyperlink_uri(uri) {
        Err(ghostty_vt::Error::OutOfSpace { required }) => {
            uri.resize(required, 0);
            cell.hyperlink_uri(uri)?
        }
        result => result?,
    };
    uri.truncate(len);
    Ok(len > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wheel_modes_follow_screen_and_dec_mode_changes_without_local_echo() {
        let mut terminal = Terminal::new(Default::default()).unwrap();
        let mut renderer = Renderer::new().unwrap();
        for (output, alternate, alternate_scroll, mouse) in [
            ("", false, true, false),
            ("\x1b[?1049h", true, true, false),
            ("\x1b[?1007l", true, false, false),
            ("\x1b[?1000h", true, false, true),
            ("\x1b[?1007h", true, true, true),
            ("\x1b[?1000l", true, true, false),
            ("\x1b[?1049l", false, true, false),
        ] {
            terminal.vt_write(output.as_bytes());
            let frame = renderer.frame(&terminal).unwrap();
            assert_eq!(frame.alt_screen, alternate, "{output:?}");
            assert_eq!(frame.alternate_scroll, alternate_scroll, "{output:?}");
            assert_eq!(frame.mouse_tracking, mouse, "{output:?}");
        }
    }

    #[test]
    fn word_and_line_selection_preserve_paths_unicode_and_wide_cells() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 40,
            rows: 3,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write("alpha /tmp/beta-gamma.txt 世界\r\ne\u{301} 🦀 tail".as_bytes());
        let frame = Renderer::new().unwrap().frame(&terminal).unwrap();
        let word = frame.selection_range(12, SelectionUnit::Word).unwrap();
        assert_eq!(frame.selected_text(word.0, word.1), "/tmp/beta-gamma.txt");
        let wide = frame.selection_range(27, SelectionUnit::Cell).unwrap();
        assert_eq!(wide, (26, 27));
        assert_eq!(frame.selected_text(wide.0, wide.1), "世");
        let word = frame.selection_range(27, SelectionUnit::Word).unwrap();
        assert_eq!(frame.selected_text(word.0, word.1), "世界");
        let combining = frame.selection_range(40, SelectionUnit::Word).unwrap();
        assert_eq!(frame.selected_text(combining.0, combining.1), "e\u{301}");
        let emoji = frame.selection_range(43, SelectionUnit::Cell).unwrap();
        assert_eq!(frame.selected_text(emoji.0, emoji.1), "🦀");
        let line = frame.selection_range(43, SelectionUnit::Line).unwrap();
        assert_eq!(frame.selected_text(line.0, line.1), "e\u{301} 🦀 tail");
        assert!(frame.selection_range(120, SelectionUnit::Word).is_none());
    }

    #[test]
    fn cropped_snapshot_keeps_cursor_and_copy_coordinates() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 5,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(b"old\r\nolder\r\nrecent\r\nnewest\r\nprompt");
        let mut renderer = Renderer::new().unwrap();
        let frame = renderer.frame(&terminal).unwrap();
        let start = frame.display_row_start(3);
        assert_eq!(start, 2);
        assert_eq!(frame.selected_text(start * 12, start * 12 + 5), "recent");
        assert_eq!(frame.cursor.unwrap().1 as usize - start, 2);
        assert_eq!(frame.display_row_start(8), 0);

        // A TUI cursor on an older row takes precedence over bottom alignment.
        terminal.vt_write(b"\x1b[2;1H");
        assert_eq!(renderer.frame(&terminal).unwrap().display_row_start(3), 1);
        terminal.vt_write(b"\x1b[?25l");
        let hidden_cursor = renderer.frame(&terminal).unwrap();
        assert!(hidden_cursor.cursor.is_none());
        assert_eq!(hidden_cursor.cursor_at, Some((0, 1)));
        assert_eq!(hidden_cursor.display_row_start(3), 2);

        // Copy-mode display_start is the single source of truth on cropped panes, clamped
        // cleanly to rows - visible without separate UI crop tracking.
        let mut with_copy = hidden_cursor;
        with_copy.copy = Some(CopyView {
            epoch: 1,
            cursor: (0, 0),
            wide: false,
            unit: None,
            display_start: 0,
        });
        assert_eq!(with_copy.display_row_start(3), 0);
        with_copy.copy.as_mut().unwrap().display_start = 1;
        assert_eq!(with_copy.display_row_start(3), 1);
        with_copy.copy.as_mut().unwrap().display_start = 99;
        assert_eq!(
            with_copy.display_row_start(3),
            2,
            "clamped to rows - visible"
        );
    }

    #[test]
    fn cursor_at_tracks_hidden_alternate_screen_and_scrollback_cursor() {
        use ghostty_vt::terminal::ScrollViewport;
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 5,
            max_scrollback: 1 << 16,
        })
        .unwrap();
        let mut renderer = Renderer::new().unwrap();

        // Hide the hardware cursor (DECTCEM off): cursor is None, cursor_at still tracks it.
        terminal.vt_write(b"abc\x1b[?25l");
        let hidden = renderer.frame(&terminal).unwrap();
        assert_eq!(hidden.cursor, None);
        assert_eq!(hidden.cursor_at, Some((3, 0)));

        // Moving the cursor while hidden updates cursor_at without showing cursor.
        terminal.vt_write(b"\x1b[3;5H");
        let moved = renderer.frame(&terminal).unwrap();
        assert_eq!(moved.cursor, None);
        assert_eq!(moved.cursor_at, Some((4, 2)));

        // Showing the cursor again makes cursor == cursor_at.
        terminal.vt_write(b"\x1b[?25h");
        let shown = renderer.frame(&terminal).unwrap();
        assert_eq!(shown.cursor, Some((4, 2)));
        assert_eq!(shown.cursor_at, shown.cursor);

        // Alternate screen with hidden cursor tracks the alt cursor, and leaving restores primary.
        terminal.vt_write(b"\x1b[?1049h\x1b[?25l\x1b[4;7H");
        let alt = renderer.frame(&terminal).unwrap();
        assert_eq!(alt.cursor, None);
        assert_eq!(alt.cursor_at, Some((6, 3)));
        terminal.vt_write(b"\x1b[?1049l");
        let primary = renderer.frame(&terminal).unwrap();
        assert_eq!(primary.cursor_at, Some((4, 2)));
        assert_eq!(primary.cursor, None);

        // Scrolling back off the active viewport clears cursor_at; scrolling to bottom restores it.
        terminal.vt_write(b"\x1b[?25h\x1b[5;1H");
        for i in 0..10 {
            terminal.vt_write(format!("line {i}\r\n").as_bytes());
        }
        terminal.vt_write(b"\x1b[?25l");
        let at_bottom = renderer.frame(&terminal).unwrap();
        assert!(at_bottom.cursor.is_none());
        assert!(at_bottom.cursor_at.is_some());

        terminal.scroll_viewport(ScrollViewport::Delta(-6));
        let scrolled = renderer.frame(&terminal).unwrap();
        assert_eq!(scrolled.cursor, None);
        assert_eq!(scrolled.cursor_at, None);

        terminal.scroll_viewport(ScrollViewport::Bottom);
        let restored = renderer.frame(&terminal).unwrap();
        assert_eq!(restored.cursor, None);
        assert_eq!(restored.cursor_at, at_bottom.cursor_at);
    }

    #[test]
    fn programs_choose_the_cursor_shape() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        let mut renderer = Renderer::new().unwrap();
        assert_eq!(
            renderer.frame(&terminal).unwrap().cursor_shape,
            CursorShape::Block
        );
        for (sequence, shape) in [
            (&b"\x1b[5 q"[..], CursorShape::Bar),
            (b"\x1b[6 q", CursorShape::Bar),
            (b"\x1b[3 q", CursorShape::Underline),
            (b"\x1b[4 q", CursorShape::Underline),
            (b"\x1b[2 q", CursorShape::Block),
        ] {
            terminal.vt_write(sequence);
            assert_eq!(renderer.frame(&terminal).unwrap().cursor_shape, shape);
        }
    }
    #[test]
    fn the_default_cursor_shows_until_a_program_chooses_and_again_when_it_resets() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        let mut renderer = Renderer::new().unwrap();
        let mut shape = |terminal: &Terminal| renderer.frame(terminal).unwrap().cursor_shape;
        set_default_cursor(&mut terminal, CursorShape::Bar).unwrap();
        assert_eq!(shape(&terminal), CursorShape::Bar, "nothing was asked for");
        terminal.vt_write(b"\x1b[2 q");
        assert_eq!(shape(&terminal), CursorShape::Block, "the program's choice");
        // A new default waits for the program to let go of its own.
        set_default_cursor(&mut terminal, CursorShape::Underline).unwrap();
        assert_eq!(shape(&terminal), CursorShape::Block);
        terminal.vt_write(b"\x1b[0 q");
        assert_eq!(shape(&terminal), CursorShape::Underline);
        set_default_cursor(&mut terminal, CursorShape::Block).unwrap();
        assert_eq!(shape(&terminal), CursorShape::Block);
    }
    #[test]
    fn a_restored_terminal_takes_the_clients_cursor_unless_its_program_chose_one() {
        let options = || ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        };
        let mut renderer = Renderer::new().unwrap();
        let mut shape = |stream: &TerminalStream| {
            renderer
                .frame(stream.terminal.as_ref().unwrap())
                .unwrap()
                .cursor_shape
        };

        // A server terminal whose program asked for nothing: the snapshot says so.
        let untouched = Terminal::new(options()).unwrap();
        let mut stream = TerminalStream::new(42);
        stream.set_cursor_style(CursorShape::Bar).unwrap();
        stream
            .feed(&ghostty_vt::snapshot::encode(&untouched).unwrap())
            .unwrap();
        assert_eq!(shape(&stream), CursorShape::Bar);
        // Live output: the program takes a block, then gives it up.
        stream.feed(b"\x1b[2 q").unwrap();
        assert_eq!(shape(&stream), CursorShape::Block);
        stream.feed(b"\x1b[0 q").unwrap();
        assert_eq!(shape(&stream), CursorShape::Bar);
        // A new choice shows at once, with no output.
        stream.set_cursor_style(CursorShape::Underline).unwrap();
        assert_eq!(shape(&stream), CursorShape::Underline);

        // A server terminal whose program chose a block before this client attached.
        let mut chosen = Terminal::new(options()).unwrap();
        chosen.vt_write(b"\x1b[2 q");
        let mut stream = TerminalStream::new(42);
        stream.set_cursor_style(CursorShape::Bar).unwrap();
        stream
            .feed(&ghostty_vt::snapshot::encode(&chosen).unwrap())
            .unwrap();
        assert_eq!(shape(&stream), CursorShape::Block, "the program's own");
        stream.feed(b"\x1b[0 q").unwrap();
        assert_eq!(shape(&stream), CursorShape::Bar);
    }
    #[test]
    fn copy_preserves_graphemes_without_wide_cell_padding() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 3,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write("界 e\u{301}\r\nsecond".as_bytes());
        let frame = Renderer::new().unwrap().frame(&terminal).unwrap();
        assert_eq!(frame.selected_text(0, 25), "界 e\u{301}\nsecond");
        assert_eq!(frame.selected_text(25, 0), "界 e\u{301}\nsecond");
    }

    #[test]
    fn underline_styles_colours_and_overlines_reach_the_frame() {
        use ghostty_vt::style::Underline;
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(b"\x1b[4:3;58:2::1:2:3mA\x1b[0;4:2;58:5:1mB\x1b[0;4:4mC\x1b[0;53mD");
        let frame = Renderer::new().unwrap().frame(&terminal).unwrap();
        let cell = |text: &str| frame.cells[0].iter().find(|c| c.text == text).unwrap();
        assert_eq!(cell("A").style.underline, Underline::Curly);
        assert_eq!(cell("A").underline_color, Some(0x010203));
        assert_eq!(cell("B").style.underline, Underline::Double);
        assert!(cell("B").underline_color.is_some());
        assert_eq!(cell("C").style.underline, Underline::Dotted);
        assert_eq!(cell("C").underline_color, None);
        assert!(cell("D").style.overline);
        assert_eq!(cell("D").style.underline, Underline::None);
    }

    #[test]
    fn snapshot_with_kitty_image_in_history_installs_a_terminal() {
        // A Kitty image payload record follows READY in the snapshot; decoding every record
        // kind (not only page progress) is what makes such a snapshot usable.
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 10,
            rows: 3,
            max_scrollback: 1 << 20,
        })
        .unwrap();
        terminal.set_kitty_image_storage_limit(1 << 20).unwrap();
        terminal.vt_write(b"\x1b_Ga=T,f=24,s=1,v=1;CQkJ\x1b\\\r\n");
        for line in 0..2000 {
            terminal.vt_write(format!("line {line}\r\n").as_bytes());
        }
        let snapshot = ghostty_vt::snapshot::encode(&terminal).unwrap();
        let mut stream = TerminalStream::new(42);
        stream.feed(&snapshot).unwrap();
        assert!(stream.terminal.is_some());
        assert!(stream.text().unwrap().contains("line 0\n"));
    }

    #[test]
    fn corrupted_snapshot_never_installs_a_terminal() {
        let terminal = Terminal::new(ghostty_vt::TerminalOptions::default()).unwrap();
        let mut bytes = ghostty_vt::snapshot::encode(&terminal).unwrap().to_vec();
        bytes[16] ^= 1; // First record's CRC, not a transport boundary.
        let mut stream = TerminalStream::new(42);
        assert!(stream.feed(&bytes).is_err());
        assert!(stream.terminal.is_none());
    }
    #[test]
    fn synchronized_output_holds_rendering_for_at_most_the_limit() {
        let terminal = Terminal::new(ghostty_vt::TerminalOptions::default()).unwrap();
        let mut stream = TerminalStream::new(42);
        stream
            .feed(&ghostty_vt::snapshot::encode(&terminal).unwrap())
            .unwrap();
        let start = Instant::now();
        assert!(!stream.render_held(start).unwrap());
        // A redraw: begin the update and clear, then (later) draw and end it.
        stream.feed(b"\x1b[?2026h\x1b[2J").unwrap();
        assert!(stream.sync_output().unwrap(), "the program holds rendering");
        assert!(
            stream.render_held(start).unwrap(),
            "the cleared screen stays hidden"
        );
        stream.feed(b"redrawn\x1b[?2026l").unwrap();
        assert!(!stream.sync_output().unwrap(), "the hold has ended");
        assert!(
            !stream.render_held(start).unwrap(),
            "the finished update draws"
        );

        stream.feed(b"\x1b[?2026h").unwrap();
        assert!(stream.render_held(start).unwrap());
        let late = start + RENDER_HOLD_LIMIT;
        assert!(
            !stream.render_held(late).unwrap(),
            "a hold never outlasts the limit"
        );
        assert!(
            !stream.render_held(late).unwrap(),
            "and is ended, not restarted"
        );
    }
    #[test]
    fn every_apc_split_and_false_nonce() {
        let message = b"a\x1b_rex1;123;{\"type\":\"resize\",\"cols\":80,\"rows\":24}\x1b\\z";
        for split in 0..=message.len() {
            let mut parser = ApcParser::new(123);
            let mut parts = parser.feed(&message[..split]).unwrap();
            parts.extend(parser.feed(&message[split..]).unwrap());
            let text: Vec<u8> = parts
                .iter()
                .filter_map(|p| {
                    if let Part::Output(b) = p {
                        Some(b.as_slice())
                    } else {
                        None
                    }
                })
                .flatten()
                .copied()
                .collect();
            assert_eq!(text, b"az");
            assert_eq!(
                parts
                    .iter()
                    .filter(|p| matches!(p, Part::Metadata(_)))
                    .count(),
                1
            );
        }
        let mut parser = ApcParser::new(456);
        assert_eq!(
            parser.feed(message).unwrap(),
            vec![Part::Output(message.to_vec())]
        );
    }
    #[test]
    fn snapshot_tail_and_parser_continuation_survive_fragmentation() {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 3,
            ..Default::default()
        })
        .unwrap();
        terminal.set_continuation_max_bytes(1024).unwrap();
        terminal.vt_write(b"before\x1b[31");
        let snapshot = ghostty_vt::snapshot::encode(&terminal).unwrap();
        let mut bytes = snapshot.to_vec();
        bytes.extend_from_slice(
            b"mAFTER\x1b_rex1;42;{\"type\":\"resize\",\"cols\":30,\"rows\":4}\x1b\\",
        );
        for size in [1, 7, 10, 64, 1024, bytes.len()] {
            let mut stream = TerminalStream::new(42);
            for chunk in bytes.chunks(size) {
                stream.feed(chunk).unwrap();
            }
            assert_eq!(stream.received, bytes.len() as u64);
            assert_eq!(stream.snapshot_count, 1);
            assert!(stream.text().unwrap().contains("beforeAFTER"));
            assert_eq!(stream.terminal.as_ref().unwrap().cols().unwrap(), 30);
        }
    }

    #[test]
    fn mirror_discards_vt_events_without_changing_the_frame() {
        let source = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 3,
            ..Default::default()
        })
        .unwrap();
        let snapshot = ghostty_vt::snapshot::encode(&source).unwrap();
        let mut stream = TerminalStream::new(42);
        stream.feed(&snapshot).unwrap();
        assert!(!stream.terminal.as_ref().unwrap().has_events());

        let mut output = vec![b'\x07'; 4095];
        // Put both a UTF-8 scalar and an escape sequence across a write boundary.
        output.extend_from_slice("界".as_bytes());
        output.resize(8191, b'\x07');
        output.extend_from_slice(b"\x1b[31mred\x1b[0m");
        let reports = b"\x07\x1b]2;title\x07\x1b]7;file:///tmp\x07\x1b]52;c;Y29weQ==\x07\x1b]9;4;1;50\x07\x1b]777;notify;title;body\x07\x1b[6n\x1b[18t";
        output.extend_from_slice(&reports.repeat(1024));
        output.extend_from_slice(b"\x1b[?2048h\x1b[?2026h");

        let mut unchunked = SnapshotBuffer::default()
            .push(&snapshot)
            .unwrap()
            .unwrap()
            .0;
        unchunked.vt_write(&output);
        assert!(
            unchunked.events().count() > 8192,
            "fixture produces many events"
        );
        stream.feed(&output).unwrap();
        assert!(!stream.terminal.as_ref().unwrap().has_events());
        assert!(stream.sync_output().unwrap());

        unchunked.resize(30, 4, 8, 16).unwrap();
        assert!(unchunked.has_events(), "resize produces a size report");
        stream
            .feed(
                b"\x1b_rex1;42;{\"type\":\"resize\",\"cols\":30,\"rows\":4,\"cell_width_px\":8,\"cell_height_px\":16}\x1b\\",
            )
            .unwrap();
        assert!(!stream.sync_output().unwrap());
        let mirror = stream.terminal.as_ref().unwrap();
        assert!(!mirror.has_events());

        let expected = Renderer::new().unwrap().frame(&unchunked).unwrap();
        let actual = Renderer::new().unwrap().frame(mirror).unwrap();
        assert_eq!(actual.cells, expected.cells);
        assert_eq!(actual.cursor, expected.cursor);
        assert_eq!(actual.cell_pixels, expected.cell_pixels);
    }

    #[test]
    fn bg_from_program_tracks_osc11_across_defaults_themes_and_snapshots() {
        let opts = || ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 3,
            ..Default::default()
        };
        // Fresh terminal and default-only background are never marked program-set.
        let terminal = Terminal::new(opts()).unwrap();
        let frame = Renderer::new().unwrap().frame(&terminal).unwrap();
        assert!(!frame.bg_from_program);

        let mut terminal = Terminal::new(opts()).unwrap();
        terminal
            .set_default_bg_color(Some(RgbColor {
                r: 0x1a,
                g: 0x21,
                b: 0x16,
            }))
            .unwrap();
        terminal.vt_write(b"hi");
        let mut renderer = Renderer::new().unwrap();
        let frame = renderer.frame(&terminal).unwrap();
        assert!(!frame.bg_from_program);
        assert_eq!(frame.bg, 0x1a2116);

        // OSC 11 overrides the default background; OSC 111 restores it.
        terminal.vt_write(b"\x1b]11;#1d2a2b\x1b\\");
        let frame = renderer.frame(&terminal).unwrap();
        assert!(frame.bg_from_program);
        assert_eq!(frame.bg, 0x1d2a2b);

        terminal.vt_write(b"\x1b]111\x1b\\");
        let frame = renderer.frame(&terminal).unwrap();
        assert!(!frame.bg_from_program);
        assert_eq!(frame.bg, 0x1a2116);

        // Snapshot round-trip preserves OSC 11 both without and with a server default, and a
        // later theme metadata APC leaves the active OSC 11 override intact until OSC 111.
        for with_default in [false, true] {
            let mut source = Terminal::new(opts()).unwrap();
            if with_default {
                source
                    .set_default_bg_color(Some(RgbColor {
                        r: 0x1a,
                        g: 0x21,
                        b: 0x16,
                    }))
                    .unwrap();
            }
            source.vt_write(b"\x1b]11;#1d2a2b\x1b\\");
            let snapshot = ghostty_vt::snapshot::encode(&source).unwrap();
            let mut stream = TerminalStream::new(42);
            stream.feed(&snapshot).unwrap();

            let mut renderer = Renderer::new().unwrap();
            let restored = renderer.frame(stream.terminal.as_ref().unwrap()).unwrap();
            assert!(restored.bg_from_program, "with_default={with_default}");
            assert_eq!(restored.bg, 0x1d2a2b);

            stream
                .feed(b"\x1b_rex1;42;{\"type\":\"theme\",\"background\":\"#001528\"}\x1b\\")
                .unwrap();
            let under_theme = renderer.frame(stream.terminal.as_ref().unwrap()).unwrap();
            assert!(under_theme.bg_from_program, "theme keeps OSC 11 override");
            assert_eq!(under_theme.bg, 0x1d2a2b);

            stream.feed(b"\x1b]111\x1b\\").unwrap();
            let after_reset = renderer.frame(stream.terminal.as_ref().unwrap()).unwrap();
            assert!(!after_reset.bg_from_program);
            assert_eq!(after_reset.bg, 0x001528);
        }
    }

    #[test]
    fn osc11_reset_black_override_and_decscnm_without_defaults() {
        let opts = || ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 3,
            ..Default::default()
        };

        // Live OSC 11 -> OSC 111 with default_bg_color() == None on a single Renderer:
        // verifies no stale RenderState color remains after resetting back to unset.
        let mut terminal = Terminal::new(opts()).unwrap();
        let mut renderer = Renderer::new().unwrap();
        let initial = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (initial.fg, initial.bg, initial.bg_from_program),
            (0xffffff, 0x000000, false)
        );

        terminal.vt_write(b"\x1b]11;#1d2a2b\x1b\\");
        let set = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (set.fg, set.bg, set.bg_from_program),
            (0xffffff, 0x1d2a2b, true)
        );

        terminal.vt_write(b"\x1b]111\x1b\\");
        let reset = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (reset.fg, reset.bg, reset.bg_from_program),
            (0xffffff, 0x000000, false)
        );

        // Explicit OSC 11;#000000 when default_bg_color() == None still marks bg_from_program.
        terminal.vt_write(b"\x1b]11;#000000\x1b\\");
        let black = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (black.fg, black.bg, black.bg_from_program),
            (0xffffff, 0x000000, true)
        );

        // DECSCNM (Mode::REVERSE_COLORS) without defaults swaps fg/bg (bg becomes 0xffffff).
        let mut terminal = Terminal::new(opts()).unwrap();
        let mut renderer = Renderer::new().unwrap();
        terminal.vt_write(b"\x1b[?5h");
        let reversed = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (reversed.fg, reversed.bg, reversed.bg_from_program),
            (0x000000, 0xffffff, false)
        );
        terminal.vt_write(b"\x1b[?5l");
        let normal = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (normal.fg, normal.bg, normal.bg_from_program),
            (0xffffff, 0x000000, false)
        );

        // DECSCNM with active OSC 11 swaps fg/bg and clears bg_from_program while reversed,
        // then restores OSC 11 and bg_from_program == true when DECSCNM turns off.
        terminal.vt_write(b"\x1b]11;#1d2a2b\x1b\\");
        let osc11 = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (osc11.fg, osc11.bg, osc11.bg_from_program),
            (0xffffff, 0x1d2a2b, true)
        );

        terminal.vt_write(b"\x1b[?5h");
        let osc11_rev = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (osc11_rev.fg, osc11_rev.bg, osc11_rev.bg_from_program),
            (0x1d2a2b, 0xffffff, false)
        );

        terminal.vt_write(b"\x1b[?5l");
        let osc11_restored = renderer.frame(&terminal).unwrap();
        assert_eq!(
            (
                osc11_restored.fg,
                osc11_restored.bg,
                osc11_restored.bg_from_program
            ),
            (0xffffff, 0x1d2a2b, true)
        );
    }

    /// Feed `chunks` and collect the output bytes and metadata.
    fn feed_in_chunks(parser: &mut ApcParser, chunks: &[&[u8]]) -> (Vec<u8>, Vec<Value>) {
        let mut output = Vec::new();
        let mut metadata = Vec::new();
        for chunk in chunks {
            parser
                .feed_with(chunk, |piece| {
                    match piece {
                        Chunk::Output(bytes) => output.extend_from_slice(bytes),
                        Chunk::Metadata(value) => metadata.push(value),
                    }
                    Ok(())
                })
                .unwrap();
        }
        (output, metadata)
    }

    #[test]
    fn feed_with_is_exact_at_every_split_of_every_kind() {
        let nonce = 4242u64;
        let rex = format!("\x1b_rex1;{nonce};{{\"type\":\"resize\",\"cols\":30,\"rows\":4}}\x1b\\");
        let message = format!(
            "before\x1b]0;title\x07\x1b_Ga=T,f=32,s=2,v=2,i=1;AAAA\x1b\\\
             \x1b_rex1;1;{{\"type\":\"stale\"}}\x1b\\{rex}after"
        )
        .into_bytes();
        // The output is the whole message with the matching Rex APC taken out.
        let expected_output = {
            let mut bytes = message.clone();
            let at = bytes
                .windows(rex.len())
                .position(|window| window == rex.as_bytes())
                .unwrap();
            bytes.drain(at..at + rex.len());
            bytes
        };
        for split in 0..=message.len() {
            let mut parser = ApcParser::new(nonce);
            let (output, metadata) =
                feed_in_chunks(&mut parser, &[&message[..split], &message[split..]]);
            assert_eq!(output, expected_output, "split {split}");
            assert_eq!(metadata.len(), 1, "split {split}");
            assert_eq!(metadata[0]["type"], "resize", "split {split}");
            assert_eq!(metadata[0]["cols"], 30, "split {split}");
        }
        let mut parser = ApcParser::new(nonce);
        assert_eq!(parser.feed(&message[..0]).unwrap(), Vec::<Part>::new());
        // A byte at a time drives every continuation path.
        let mut parser = ApcParser::new(nonce);
        let chunks: Vec<&[u8]> = message.chunks(1).collect();
        let (output, metadata) = feed_in_chunks(&mut parser, &chunks);
        assert_eq!(output, expected_output);
        assert_eq!(metadata.len(), 1);
    }

    #[test]
    fn a_rex_apc_split_between_escape_and_backslash_still_ends() {
        let mut parser = ApcParser::new(9);
        let (output, metadata) = feed_in_chunks(
            &mut parser,
            &[
                b"abc\x1b_rex1;9;{\"type\":\"child_exited\",\"exit_code\":3}\x1b",
                b"\\",
                b"def",
            ],
        );
        assert_eq!(output, b"abcdef");
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0]["exit_code"], 3);
    }

    #[test]
    fn the_rex_apc_limit_never_rejects_a_kitty_payload() {
        // A Kitty APC is another program's output, however large: it stays output.
        let mut kitty = b"\x1b_Ga=T,f=32,s=2,v=2,i=1;".to_vec();
        kitty.extend(std::iter::repeat_n(b'A', 2 * 1024 * 1024));
        kitty.extend_from_slice(b"\x1b\\");
        let mut parser = ApcParser::new(5);
        let (output, metadata) = feed_in_chunks(&mut parser, &[&kitty]);
        assert_eq!(output, kitty);
        assert!(metadata.is_empty());

        // A Rex APC may be exactly the limit, and one byte more is refused both
        // completed and uncompleted.
        let prefix = b"\x1b_rex1;5;";
        let exact_body = ApcParser::LIMIT - prefix.len() - 2;
        let json = {
            let pad = exact_body - b"{\"type\":\"x\",\"pad\":\"\"}".len();
            let mut json = b"{\"type\":\"x\",\"pad\":\"".to_vec();
            json.extend(std::iter::repeat_n(b'a', pad));
            json.extend_from_slice(b"\"}");
            assert_eq!(json.len(), exact_body);
            json
        };
        let mut apc = prefix.to_vec();
        apc.extend_from_slice(&json);
        apc.extend_from_slice(b"\x1b\\");
        assert_eq!(apc.len(), ApcParser::LIMIT);
        let mut parser = ApcParser::new(5);
        let (output, metadata) = feed_in_chunks(&mut parser, &[&apc]);
        assert!(output.is_empty());
        assert_eq!(metadata.len(), 1);
        assert_eq!(metadata[0]["type"], "x");

        let mut over = apc.clone();
        over.insert(apc.len() - 2, b'a');
        assert_eq!(over.len(), ApcParser::LIMIT + 1);
        let mut parser = ApcParser::new(5);
        let error = parser.feed(&over).unwrap_err();
        assert!(error.to_string().contains("1 MiB"), "{error}");

        // Buffering is bounded before the bytes are kept, not after.
        let mut unterminated = prefix.to_vec();
        unterminated.extend(std::iter::repeat_n(b'a', ApcParser::LIMIT));
        let mut parser = ApcParser::new(5);
        let error = parser.feed(&unterminated).unwrap_err();
        assert!(error.to_string().contains("1 MiB"), "{error}");
        // A chunk that fits is kept for the next one.
        let mut parser = ApcParser::new(5);
        assert!(parser.feed(&unterminated[..ApcParser::LIMIT]).is_ok());
    }

    fn readable_terminal(cols: u16, rows: u16) -> Terminal {
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols,
            rows,
            ..Default::default()
        })
        .unwrap();
        terminal.resize(cols, rows, 8, 16).unwrap();
        terminal
    }

    #[test]
    fn clean_rows_keep_their_cells_and_hashes() {
        let mut terminal = readable_terminal(8, 3);
        terminal.vt_write(b"one\r\ntwo\r\nthree");
        // Park the cursor on the first row: Ghostty marks the row it is on dirty.
        terminal.vt_write(b"\x1b[1;1H");
        let mut renderer = Renderer::new().unwrap();
        let first = renderer.frame(&terminal).unwrap();
        assert_eq!(first.cells.len(), 3);
        assert_eq!(first.row_hashes.len(), 3);
        for (cells, hash) in first.cells.iter().zip(&first.row_hashes) {
            assert_eq!(*hash, row_hash(cells), "a row's hash covers its cells");
        }
        terminal.vt_write(b"\x1b[2;1HX");
        let second = renderer.frame(&terminal).unwrap();
        assert!(!Arc::ptr_eq(&first.cells[1], &second.cells[1]));
        assert!(
            Arc::ptr_eq(&first.cells[2], &second.cells[2]),
            "a row with no change and no cursor is the same allocation"
        );
        assert_ne!(first.row_hashes[1], second.row_hashes[1]);
        assert_eq!(first.row_hashes[2], second.row_hashes[2]);
        assert_eq!(second.cells[1][0].text, "X");
        assert_eq!(second.row_hashes[1], row_hash(&second.cells[1]));
        // A frame with nothing new keeps every row.
        let third = renderer.frame(&terminal).unwrap();
        for (before, after) in second.cells.iter().zip(&third.cells) {
            assert!(Arc::ptr_eq(before, after));
        }
        assert_eq!(second.row_hashes, third.row_hashes);
    }

    #[test]
    fn global_colour_and_mode_changes_rebuild_every_row() {
        let mut terminal = readable_terminal(8, 3);
        terminal.vt_write(b"abc\r\ndef");
        let mut renderer = Renderer::new().unwrap();
        let base = renderer.frame(&terminal).unwrap();
        // OSC 11 moves the body colour every row is drawn against.
        terminal.vt_write(b"\x1b]11;#112233\x1b\\");
        let after_bg = renderer.frame(&terminal).unwrap();
        assert_eq!((after_bg.bg, after_bg.bg_from_program), (0x112233, true));
        assert!(!Arc::ptr_eq(&base.cells[0], &after_bg.cells[0]));
        // DECSCNM swaps the default foreground and background.
        terminal.vt_write(b"\x1b[?5h");
        let reversed = renderer.frame(&terminal).unwrap();
        assert_eq!(reversed.bg, 0xffffff);
        assert!(!Arc::ptr_eq(&after_bg.cells[0], &reversed.cells[0]));
        terminal.vt_write(b"\x1b[?5l");
        let normal = renderer.frame(&terminal).unwrap();
        assert!(!Arc::ptr_eq(&reversed.cells[0], &normal.cells[0]));
        // A palette entry changes what a cell using it draws in.
        terminal.vt_write(b"\x1b[0m\x1b[31mred");
        let before_palette = renderer.frame(&terminal).unwrap();
        assert_eq!(before_palette.cells[1][3].text, "r");
        let red = before_palette.cells[1][3].fg;
        terminal.vt_write(b"\x1b]4;1;#00ff00\x1b\\");
        let after_palette = renderer.frame(&terminal).unwrap();
        assert_ne!(after_palette.cells[1][3].fg, red, "the palette is applied");
        assert!(
            !Arc::ptr_eq(&before_palette.cells[0], &after_palette.cells[0]),
            "every row carries the old resolved colours"
        );
        assert_eq!(after_palette.cells[1][3].fg, 0x00ff00);
        // A new width re-resolves every row.
        terminal.resize(10, 3, 8, 16).unwrap();
        let resized = renderer.frame(&terminal).unwrap();
        assert_eq!(resized.cols, 10);
        assert!(!Arc::ptr_eq(&after_palette.cells[0], &resized.cells[0]));
    }

    #[test]
    fn a_selection_updates_on_rows_the_cache_kept() {
        let mut terminal = readable_terminal(6, 4);
        terminal.vt_write(b"abc\r\ndef\r\nghi\r\njkl");
        // Park the cursor clear of the row that will be selected.
        terminal.vt_write(b"\x1b[4;1H");
        let mut renderer = Renderer::new().unwrap();
        let before = renderer.frame(&terminal).unwrap();
        let input = |phase, x, y| selection::Input {
            generation: 0,
            revision: 1,
            phase,
            at: (x, y),
            position: (f64::from(x) * 8., f64::from(y) * 16.),
            geometry: selection::Geometry {
                columns: 6,
                cell_width: 8,
                padding_left: 0,
                screen_height: 64,
            },
        };
        let mut selection = selection::Controller::new().unwrap();
        selection
            .apply(&terminal, input(selection::Phase::Down(1), 0, 0))
            .unwrap();
        selection
            .apply(&terminal, input(selection::Phase::Move, 1, 0))
            .unwrap();
        selection
            .apply(&terminal, input(selection::Phase::Up, 1, 0))
            .unwrap();
        // Ghostty declares a selection change a full redraw, so every row is resolved
        // again; what it resolved is a selected row and unchanged cells.
        let after = renderer.frame(&terminal).unwrap();
        assert!(after.selection_rows[0].is_some());
        assert_eq!(after.selection_rows[3], None);
        assert_eq!(after.cells[0][0].text, "a");
        assert_eq!(before.cells[0][0], after.cells[0][0]);
        assert!(before.selection_rows.iter().all(Option::is_none));
        assert_eq!(after.row_hashes[0], row_hash(&after.cells[0]));
        // Rows resolved during a selection are cached like any other.
        let settled = renderer.frame(&terminal).unwrap();
        for (before, after) in after.cells.iter().zip(&settled.cells) {
            assert!(Arc::ptr_eq(before, after));
        }
        assert_eq!(after.selection_rows, settled.selection_rows);
        assert_eq!(after.row_hashes, settled.row_hashes);
    }
}
