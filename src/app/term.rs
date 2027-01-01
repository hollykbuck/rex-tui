//! One terminal pane: its stream, local view state (selection, preedit, retained-frame offset)
//! and the cell grid, drawn on a fixed column grid.
use super::{
    keys,
    sprites::Sprite,
    theme::{
        MIDNIGHT, Palette, SEARCH_CURRENT, SEARCH_MATCH, SEARCH_OUTLINE, SEARCH_RADIUS, STILL, mix,
        rgb,
    },
};
use ghostty_vt::style::Underline;
use rex_rune::{
    connection::{Command, Connection},
    links::Link,
    settings::{
        terminal::{LocalEcho, SelectionColor, TerminalConfig},
        typography::{SpacingUnit, Typography},
    },
    terminal::{
        Cell, CopyModeOp, CopyYank, CursorShape, Frame, SelectionUnit,
        graphics::{Image as TermImage, ImagePixels},
        local_echo,
    },
    terminal_theme::{TerminalTheme, is_light},
};
use rune::{
    El, LineCap, Mods, Path, Shape, Span, TextEdit, TextStyle, canvas, el, memo, rich, text,
};
use serde_json::json;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(test)]
mod image_cache_tests;
#[cfg(test)]
mod ligature_tests;
pub mod preview;
#[cfg(test)]
mod selection_tests;
#[cfg(test)]
mod typography_tests;

/// The radius of the selection's outer corners, when they are rounded.
const SELECTION_RADIUS: f32 = 3.;

pub struct Term {
    pub connection: Connection,
    pub frame: Option<Arc<Frame>>,
    pub last_size: Option<(u16, u16)>,
    /// The grid's rect in window points (inside the padding).
    pub rect: [f32; 4],
    /// While this client owns a live pane, its frames stay hidden until one arrives at this
    /// grid's size.
    initial_size: InitialSize,
    pub selection: Option<(usize, usize)>,
    selection_anchor: Option<(usize, usize)>,
    selection_unit: SelectionUnit,
    pub selecting: bool,
    pub(super) selection_revision: u64,
    last_selection_input: Option<rex_rune::terminal::selection::Input>,
    copy_wanted: Option<u64>,
    cursor_style: CursorShape,
    /// Local middle click origin; movement cancels primary paste.
    pub primary_press: Option<(f32, f32)>,
    restore_generation: u64,
    pub preedit: String,
    pub notice: Option<String>,
    pub scroll: f32,
    /// A button press forwarded to the program, until its release: the gesture keeps going to
    /// the program even if the program stops tracking or Shift goes down mid-drag.
    pub mouse: Option<MouseGesture>,
    /// The last cell a motion report named, so moves within a cell send nothing.
    pub mouse_cell: Option<(u16, u16)>,
    images: HashMap<(i32, u32), CachedImage>,
    /// Marks the images one `cache_images` pass kept, so the rest are evicted in one sweep.
    image_stamp: u64,
    /// The link under the pointer while Ctrl is held, with the cell the pointer is on.
    pub link: Option<(usize, Link)>,
    /// The link a Ctrl+press went down on; releasing over the same link opens it.
    pub pressed_link: Option<String>,
    /// The search field over the grid, while this terminal is being searched.
    pub search: Option<TextEdit>,
    /// The last text searched here and the corner the find bar is in.
    pub find: super::find::Memory,
    /// Monotonically increasing copy-mode epoch allocated on this pane.
    copy_epoch: u64,
    /// Active copy-mode epoch on this pane, if any (for defense-in-depth guards).
    copy_mode_active: Option<u64>,
    /// Highest copy-mode epoch ended automatically by the pane worker.
    copy_ended_epoch: u64,
    /// Pending yank taken from `Model::copy_yank`, ready for one-shot clipboard delivery.
    pending_copy_yank: Option<CopyYank>,
    /// Last delivered `(epoch, revision)` so each yank is copied at most once.
    last_copy_yank: Option<(u64, u64)>,
    /// Pending live post-snapshot OSC 52 clipboard read query taken from `Model::clipboard_read`.
    pending_clipboard_read: Option<rex_rune::terminal::osc52::Osc52Query>,
    /// Defense-in-depth: a script prompt or session inspector can block direct PTY input.
    pub panel_blocks_input: bool,
    /// Opt-in Mosh-style speculative local echo state (render-only overlay).
    local_echo: local_echo::Predictor,
    local_echo_mode: LocalEcho,
    echo_stream_epoch: u64,
    #[cfg(test)]
    pub(super) echo_test_latency: Option<u32>,
    #[cfg(test)]
    pub(super) echo_test_clock: Option<Instant>,
}

#[derive(Clone, Copy)]
pub struct MouseGesture {
    pub button: &'static str,
}

/// The first frame of a pane is at whatever size the server last had for it; the resize this
/// client sends only lands a moment later. During each uninterrupted live ownership epoch, an
/// owner hides frames until one matches its first grid size. A non-owner never resizes, so its
/// frames may never match and are drawn as they come.
/// A frame at the asked size may never come (the server clamps or drops a resize), so the
/// wait is bounded: after this long the frame is drawn as it is, which is at worst the brief
/// flash of a stale size the gate exists to avoid.
const INITIAL_SIZE_PATIENCE: Duration = Duration::from_millis(500);

#[derive(Default)]
struct InitialSize {
    expected: Option<(u16, u16)>,
    ready: bool,
    live_owner: bool,
    /// When the wait began, for the bound above.
    since: Option<Instant>,
}

impl InitialSize {
    fn transition(&mut self, status: &Status) {
        let live_owner = status.live && status.owner;
        if live_owner != self.live_owner {
            self.expected = None;
            self.ready = false;
            self.since = None;
            self.live_owner = live_owner;
        }
    }

    fn layout(&mut self, size: (u16, u16), frame: Option<(u16, u16)>) {
        if !self.live_owner || self.ready {
            return;
        }
        self.expected = Some(size);
        self.since.get_or_insert_with(Instant::now);
        self.observe(frame);
    }

    fn observe(&mut self, frame: Option<(u16, u16)>) {
        if self.expected.is_some() && self.expected == frame {
            self.expected = None;
            self.since = None;
            self.ready = true;
        }
    }

    fn renders(&self, status: &Status) -> bool {
        self.renders_at(status, Instant::now())
    }

    fn renders_at(&self, status: &Status, now: Instant) -> bool {
        !status.live
            || !status.owner
            || (self.live_owner && self.ready)
            || self.deadline().is_some_and(|deadline| now >= deadline)
    }

    /// When the wait gives up, while one is on.
    fn deadline(&self) -> Option<Instant> {
        self.since
            .filter(|_| self.live_owner && !self.ready)
            .map(|since| since + INITIAL_SIZE_PATIENCE)
    }

    /// Ends a wait past its bound for good; true when that just happened.
    fn give_up(&mut self, now: Instant) -> bool {
        let due = self.deadline().is_some_and(|deadline| now >= deadline);
        if due {
            self.expected = None;
            self.since = None;
            self.ready = true;
        }
        due
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Metrics {
    pub cell: (f32, f32),
    pub style: TextStyle,
    /// Device pixels per point the grid is drawn at, so box drawing lands on whole pixels:
    /// 1 from `metrics`, the window's own in the pane view.
    pub px: f32,
    /// Whether the bold and the italic attributes programs set are drawn (Settings →
    /// Terminal → Advanced font settings → Render bold and italic).
    pub bold: bool,
    /// The weight bold text is drawn in where it is drawn (Bold weight); ordinary text's
    /// weight is the style's.
    pub bold_weight: f32,
    pub italic: bool,
    pub ligatures: bool,
    /// How far right of its cell's edge a glyph starts: half the character spacing, so the
    /// space added to a cell is shared between its two sides.
    pub inset: f32,
    /// How far the text's own line box is in from the top and the bottom of its row: half
    /// of what the line height setting adds, in whole points. Underlines and overlines stay
    /// with the text by it.
    pub leading: f32,
}

const FEATURES: &str = "'liga' 0, 'calt' 0, 'clig' 0, 'kern' 0";
const LIGATURE_FEATURES: [([u8; 4], u16); 3] = [(*b"liga", 1), (*b"calt", 1), (*b"clig", 1)];

/// The cell and text style at `size` points with the typography settings at their
/// defaults, converting points to logical pixels as `Workspace::metrics` does.
#[cfg(test)]
pub fn metrics(size: f32) -> Metrics {
    metrics_for(
        size * super::platform::fonts::PT_TO_PX,
        &Typography::default(),
    )
}

/// [`metrics_in`] for a family whose weights are not known: Automatic bold is the ordinary
/// weight plus 300.
#[cfg(test)]
pub fn metrics_for(size: f32, font: &Typography) -> Metrics {
    metrics_in(size, font, &[])
}

/// The cell and text style at `size` under `font`, in a primary family that has the weights
/// `weights`. The cell is the primary face's advance at the ordinary weight plus the
/// character spacing, by the row height the size gives scaled by the line height setting;
/// sprites and decorations are drawn from the cell, so they follow both.
pub fn metrics_in(size: f32, font: &Typography, weights: &[u16]) -> Metrics {
    let natural = (size * 1.4).ceil();
    let height = (natural * font.line_scale()).ceil().max(1.);
    let mut base = TextStyle::new(size, f32::from(font.weight()))
        .lh(height)
        .features(FEATURES);
    if font.italic() {
        base = base.italic();
    }
    // The mono slot keeps the primary face first and supplies missing glyphs from fallbacks.
    let style = base.mono();
    let advance = rune::text::advance("M", style).max(1.);
    // Absolute spacing is counted in points like the font size, so it converts with it;
    // percent spacing is a share of the advance, already in pixels. Never so tight that
    // a cell vanishes.
    let spacing = match font.spacing_unit {
        SpacingUnit::Px => font.spacing_points(advance) * super::platform::fonts::PT_TO_PX,
        SpacingUnit::Percent => font.spacing_points(advance),
    }
    .max(1. - advance);
    Metrics {
        cell: (advance + spacing, height),
        style: if spacing == 0. {
            style
        } else {
            style.tracking(spacing)
        },
        px: 1.,
        bold: font.bold_italic.bold(),
        bold_weight: f32::from(font.bold_weight_in(weights)),
        italic: font.bold_italic.italic(),
        ligatures: font.ligatures_effective(),
        inset: spacing / 2.,
        leading: ((height - natural) / 2.).floor(),
    }
}

pub struct Status {
    pub live: bool,
    pub owner: bool,
    pub status: String,
}

impl Term {
    pub fn new(connection: Connection) -> Self {
        let (frame, restore_generation, copy_ended_epoch) = {
            let model = connection.model.lock().expect("terminal model");
            (
                model.frame.clone(),
                model.restore_generation,
                model.copy_ended_epoch,
            )
        };
        Self {
            connection,
            frame,
            last_size: None,
            rect: [0.; 4],
            initial_size: InitialSize::default(),
            selection: None,
            selection_anchor: None,
            selection_unit: SelectionUnit::Cell,
            selecting: false,
            selection_revision: 0,
            last_selection_input: None,
            copy_wanted: None,
            cursor_style: CursorShape::Block,
            primary_press: None,
            restore_generation,
            preedit: String::new(),
            notice: None,
            scroll: 0.,
            mouse: None,
            mouse_cell: None,
            images: HashMap::new(),
            image_stamp: 0,
            link: None,
            pressed_link: None,
            search: None,
            find: Default::default(),
            copy_epoch: 0,
            copy_mode_active: None,
            copy_ended_epoch,
            pending_copy_yank: None,
            last_copy_yank: None,
            pending_clipboard_read: None,
            panel_blocks_input: false,
            local_echo: local_echo::Predictor::default(),
            local_echo_mode: LocalEcho::Off,
            echo_stream_epoch: 0,
            #[cfg(test)]
            echo_test_latency: None,
            #[cfg(test)]
            echo_test_clock: None,
        }
    }

    #[cfg(test)]
    pub fn local_echo_mode(&self) -> LocalEcho {
        self.local_echo_mode
    }

    /// Only Rex's own terminals echo locally. A plugin draws what it likes for a key, so its
    /// pane stays at Off whatever the setting says.
    pub fn set_local_echo(&mut self, mode: LocalEcho) {
        let mode = if self
            .connection
            .model
            .lock()
            .expect("terminal model")
            .terminal_creator
        {
            mode
        } else {
            LocalEcho::Off
        };
        if self.local_echo_mode != mode {
            self.local_echo_mode = mode;
            let model = self.connection.model.lock().expect("terminal model");
            if self.echo_stream_epoch != model.stream_epoch {
                self.local_echo.reset();
                self.echo_stream_epoch = model.stream_epoch;
            }
            self.local_echo.interrupt(
                model
                    .frame
                    .as_deref()
                    .filter(|f| f.stream_epoch == model.stream_epoch),
            );
        }
    }

    pub fn clear_local_echo(&mut self) -> bool {
        let visible = self.local_echo.potentially_visible();
        if self.local_echo_mode != LocalEcho::Off {
            let model = self.connection.model.lock().expect("terminal model");
            self.local_echo.interrupt(model.frame.as_deref());
        }
        visible
    }

    fn echo_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.echo_test_clock {
            return now;
        }
        Instant::now()
    }

    fn measured_latency(&self, model: &rex_rune::connection::Model) -> Option<u32> {
        #[cfg(test)]
        if let Some(ms) = self.echo_test_latency {
            return Some(ms.min(5000));
        }
        model.rtt.ms()
    }

    // Do not render or enqueue against a frame whose replacement is waiting on the UI wake.
    fn echo_latency(&self) -> Option<Option<u32>> {
        let m = self.connection.model.lock().expect("terminal model");
        (m.control_connected
            && m.connected
            && self.echo_stream_epoch == m.stream_epoch
            && self
                .frame
                .as_ref()
                .zip(m.frame.as_ref())
                .is_some_and(|(a, b)| a.stream_epoch == m.stream_epoch && Arc::ptr_eq(a, b)))
        .then(|| self.measured_latency(&m))
    }

    pub fn poll_local_echo(&mut self, now: Instant) -> (bool, Option<Instant>) {
        let Some(rtt) = self.echo_latency() else {
            let changed = self.local_echo.has_pending();
            self.clear_local_echo();
            return (changed, None);
        };
        self.local_echo.poll(self.local_echo_mode, rtt, now)
    }

    pub fn refresh(&mut self) {
        let (
            frame,
            generation,
            notice,
            copy_yank,
            copy_ended_epoch,
            clipboard_read,
            stream_epoch,
            live,
        ) = {
            let mut model = self.connection.model.lock().expect("terminal model");
            (
                model.frame.clone(),
                model.restore_generation,
                model.notice.take(),
                model.copy_yank.take(),
                model.copy_ended_epoch,
                model.clipboard_read.take(),
                model.stream_epoch,
                model.connected && model.control_connected && !model.unavailable,
            )
        };
        if notice.is_some() {
            self.notice = notice;
        }
        self.copy_ended_epoch = self.copy_ended_epoch.max(copy_ended_epoch);
        if generation != self.restore_generation {
            self.selection = None;
            self.selection_anchor = None;
            self.selecting = false;
            self.last_selection_input = None;
            self.copy_wanted = None;
            self.copy_mode_active = None;
            self.pending_copy_yank = None;
            self.pending_clipboard_read = None;
            self.restore_generation = generation;
        } else if !live {
            self.pending_clipboard_read = None;
        } else if clipboard_read.is_some() {
            self.pending_clipboard_read = clipboard_read;
        }
        if self
            .copy_mode_active
            .is_some_and(|epoch| self.copy_ended_epoch >= epoch)
        {
            self.copy_mode_active = None;
        }
        if let Some(yank) = copy_yank
            && Some((yank.epoch, yank.revision)) != self.last_copy_yank
        {
            self.pending_copy_yank = Some(yank);
        }
        if let Some(frame) = &frame {
            if frame.selection_error != self.frame.as_ref().and_then(|f| f.selection_error.clone())
            {
                self.notice = frame.selection_error.clone();
            }
            if frame.copy.is_some() {
                // Copy mode owns Ghostty's selection; never fall back to pointer (0, 0)
                // selection or let visual cursor motions trigger copy_on_selection.
                self.selection = None;
                self.selection_anchor = None;
                self.selecting = false;
                self.copy_wanted = None;
            } else if frame.selection_revision == self.selection_revision {
                if frame.selection_text.is_some() && self.selection.is_none() {
                    self.selection = Some((0, 0));
                } else if !self.selecting && frame.selection_text.is_none() {
                    self.selection = None;
                }
            }
        }
        if self.local_echo_mode != LocalEcho::Off {
            if self.echo_stream_epoch != stream_epoch {
                self.local_echo.reset();
                self.echo_stream_epoch = stream_epoch;
            } else if !live || frame.is_none() {
                self.local_echo.interrupt(None);
            } else if let (Some(prev), Some(next)) = (&self.frame, &frame)
                && prev.stream_epoch == next.stream_epoch
                && !Arc::ptr_eq(prev, next)
            {
                let rtt =
                    self.measured_latency(&self.connection.model.lock().expect("terminal model"));
                self.local_echo
                    .reconcile(prev, next, self.local_echo_mode, rtt, self.echo_now());
            }
        }
        self.initial_size
            .observe(frame.as_ref().map(|frame| (frame.cols, frame.rows)));
        self.frame = frame;
        // The same cell may hold a different link, or none, after output.
        if let Some((index, _)) = self.link.take() {
            self.link = self
                .frame
                .as_ref()
                .and_then(|f| f.link_at(index))
                .map(|l| (index, l));
        }
    }

    pub fn cache_images(&mut self, cache: Option<&rune::ImageCache>) {
        let (Some(cache), Some(frame)) = (cache, &self.frame) else {
            self.images.clear();
            return;
        };
        if frame.images.is_empty() {
            self.images.clear();
            return;
        }
        self.image_stamp = self.image_stamp.wrapping_add(1);
        let stamp = self.image_stamp;
        // Keeping the pixel Arc beside the texture prevents pointer reuse from making
        // a fresh snapshot look like the previous image with the same protocol id.
        for image in &frame.images {
            let pixels = &image.pixels;
            if let Some(cached) = self.images.get_mut(&(pixels.screen, pixels.id)) {
                if !Arc::ptr_eq(&cached.pixels, pixels) {
                    let shared = shares_pixels(pixels);
                    if cached.shared && shared {
                        // A new frame of the same shared tile reuses its handle, atlas slot
                        // and node identity; Rune uploads from the shared buffer.
                        cached.texture.set_shared(
                            pixels.width,
                            pixels.height,
                            Arc::clone(&pixels.rgba),
                        );
                    } else {
                        // Large images borrow a content-addressed handle from Rune's
                        // ImageCache: never overwrite it with set_shared or reuse it
                        // across the shared/cached boundary.
                        cached.texture = image_texture(cache, pixels);
                        cached.shared = shared;
                    }
                    cached.pixels = Arc::clone(pixels);
                }
                cached.stamp = stamp;
            }
        }
        // Evicted shared tiles hand their slots to new shared tiles of the same size,
        // so a scrolling tile stream does not fragment the atlas. Cached handles stay
        // out of the pool because Rune's ImageCache owns and hashes them.
        let mut recycled: HashMap<(u32, u32), Vec<rune::Pixels>> = HashMap::new();
        let stale: Vec<(i32, u32)> = self
            .images
            .iter()
            .filter(|(_, cached)| cached.stamp != stamp)
            .map(|(key, _)| *key)
            .collect();
        for key in stale {
            if let Some(cached) = self.images.remove(&key)
                && cached.shared
            {
                recycled
                    .entry((cached.pixels.width, cached.pixels.height))
                    .or_default()
                    .push(cached.texture);
            }
        }
        for image in &frame.images {
            let pixels = &image.pixels;
            if self.images.contains_key(&(pixels.screen, pixels.id)) {
                continue;
            }
            let shared = shares_pixels(pixels);
            let texture = if shared {
                match recycled
                    .get_mut(&(pixels.width, pixels.height))
                    .and_then(Vec::pop)
                {
                    Some(texture) => {
                        texture.set_shared(pixels.width, pixels.height, Arc::clone(&pixels.rgba));
                        texture
                    }
                    None => image_texture(cache, pixels),
                }
            } else {
                image_texture(cache, pixels)
            };
            self.images.insert(
                (pixels.screen, pixels.id),
                CachedImage {
                    pixels: Arc::clone(pixels),
                    texture,
                    shared,
                    stamp,
                },
            );
        }
    }

    fn display_frame(&self) -> Option<&Arc<Frame>> {
        if self.initial_size.renders(&self.status()) {
            self.frame.as_ref()
        } else {
            None
        }
    }

    /// Whether this pane, while it has the keyboard, draws a cursor that may blink: its
    /// program's own cursor, unless the program asked for a steady one and `forced` (Force
    /// style) does not overrule it. Not copy mode's cursor, not a cursor the program hid or
    /// one scrolled out of view, not one beyond this pane's edge (a wider terminal another
    /// client sizes), and not while the find field has the keys.
    pub fn cursor_may_blink(&self, forced: bool, cell: (f32, f32)) -> bool {
        !self.search.as_ref().is_some_and(|edit| edit.focused)
            && self.display_frame().is_some_and(|frame| {
                let rows = self.visible_rows(cell);
                let start = frame.display_row_start(rows);
                let drawn = frame.cursor.is_some_and(|(x, y)| {
                    usize::from(x) < self.visible_cols(cell)
                        && (start..start + rows).contains(&usize::from(y))
                });
                frame.copy.is_none() && drawn && (forced || !frame.cursor_steady)
            })
    }

    /// Where the cursor is and what its row holds. A change to either is activity at the
    /// cursor, which a blinking cursor is drawn for at once.
    pub fn cursor_mark(&self) -> Option<((u16, u16), u64)> {
        let frame = self.frame.as_ref()?;
        let at = frame.cursor?;
        Some((at, *frame.row_hashes.get(usize::from(at.1))?))
    }

    /// When this pane stops waiting for a frame at its size and draws anyway, while it waits.
    pub fn draws_anyway_at(&self) -> Option<Instant> {
        self.initial_size.deadline()
    }

    /// Stops waiting for a frame at this pane's size once the bound has passed; true the one
    /// time that changes what it draws.
    pub fn draw_anyway(&mut self, now: Instant) -> bool {
        self.initial_size.give_up(now)
    }

    pub fn status(&self) -> Status {
        let m = self.connection.model.lock().expect("terminal model");
        Status {
            // A block that is down takes no input, even while its stream is still open.
            live: m.connected && m.control_connected && !m.unavailable,
            owner: m.owner,
            status: m.status.clone(),
        }
    }

    pub fn send(&mut self, command: Command) {
        self.try_send(command);
    }

    /// The same send and notice, with acceptance feedback for local path history.
    /// Defense-in-depth: blocks PTY input while a prompt or session inspector is open, and exits
    /// copy mode before any PTY input command reaches the worker.
    pub fn try_send(&mut self, command: Command) -> bool {
        let is_any_pty_input = matches!(
            &command,
            Command::Key(_)
                | Command::KeyWithPrefix { .. }
                | Command::Paste(_)
                | Command::SendKey(_)
                | Command::Mouse(_)
                | Command::Wheel(_)
                | Command::Reset
                | Command::Clear
        );
        if self.panel_blocks_input && is_any_pty_input {
            return false;
        }
        let is_pty_input = match &command {
            Command::Key(payload) => {
                payload.get("action").and_then(|v| v.as_str()) != Some("release")
            }
            Command::KeyWithPrefix { .. }
            | Command::Paste(_)
            | Command::SendKey(_)
            | Command::Mouse(_)
            | Command::Wheel(_)
            | Command::Reset
            | Command::Clear => true,
            _ => false,
        };
        if is_pty_input && let Some(epoch) = self.copy_mode_active.take() {
            self.selection_revision = self.selection_revision.wrapping_add(1);
            let _ = self
                .connection
                .commands
                .try_send(Command::CopyMode(super::copy_mode::input(
                    self.restore_generation,
                    epoch,
                    self.selection_revision,
                    None,
                    CopyModeOp::End,
                )));
        }
        if self.local_echo_mode == LocalEcho::Off {
            return self.forward(command);
        }
        let echo_action = match &command {
            Command::Key(payload) => local_echo::classify_key(payload),
            Command::KeyWithPrefix { .. }
            | Command::SendKey(_)
            | Command::Paste(_)
            | Command::Reset
            | Command::Clear
            | Command::CopyMode(_)
            | Command::Scroll(_)
            | Command::Resize(..)
            | Command::Search(_)
            | Command::SearchStep(_)
            | Command::Reconnect
            | Command::PromptStep(_) => local_echo::InputAction::Reset,
            Command::Mouse(payload) if payload["action"].as_str() == Some("press") => {
                local_echo::InputAction::Reset
            }
            _ => local_echo::InputAction::Ignore,
        };
        if echo_action == local_echo::InputAction::Reset {
            let (command, seq, baseline, rtt, epoch) = {
                let model = self.connection.model.lock().expect("terminal model");
                let (command, seq) = model.input_acks.track_reset(command);
                (
                    command,
                    seq,
                    model
                        .frame
                        .clone()
                        .filter(|f| f.stream_epoch == model.stream_epoch),
                    self.measured_latency(&model),
                    model.stream_epoch,
                )
            };
            let now = self.echo_now();
            if !self.forward(command) {
                return false;
            }
            if epoch != self.echo_stream_epoch {
                self.local_echo.reset();
                self.echo_stream_epoch = epoch;
            }
            if let Some(seq) = seq {
                self.local_echo
                    .sent_reset(seq, baseline.as_deref(), now, rtt);
            } else {
                self.local_echo.interrupt(baseline.as_deref());
            }
            return true;
        }
        if !self.forward(command) {
            return false;
        }
        if echo_action != local_echo::InputAction::Ignore {
            if self.preedit.is_empty()
                && self.search.is_none()
                && self.copy_mode_active.is_none()
                && let Some(rtt) = self.echo_latency()
            {
                self.local_echo.on_input(
                    echo_action,
                    self.frame.as_deref(),
                    self.local_echo_mode,
                    rtt,
                    self.echo_now(),
                );
            } else {
                self.clear_local_echo();
            }
        }
        true
    }

    fn forward(&mut self, command: Command) -> bool {
        if let Err(error) = self.connection.commands.try_send(command) {
            self.notice = Some(format!("Input not sent: {error}"));
            return false;
        }
        true
    }

    pub fn restore_generation(&self) -> u64 {
        self.restore_generation
    }

    pub fn copy_ended_epoch(&self) -> u64 {
        self.copy_ended_epoch
    }

    pub fn copy_mode_is_active(&self, epoch: u64) -> bool {
        self.copy_mode_active == Some(epoch)
    }

    pub fn clear_copy_mode_active(&mut self) {
        self.copy_mode_active = None;
    }

    pub fn copy_visible_rows(&self, cell: (f32, f32)) -> Option<u16> {
        if self.rect[3] <= 0. {
            return None;
        }
        Some(self.visible_rows(cell).min(usize::from(u16::MAX)) as u16)
    }

    /// Allocate a monotonically increasing non-zero copy-mode epoch strictly greater than
    /// `model.copy_ended_epoch`, clear local pointer selection, and send `CopyModeOp::Begin`.
    pub fn begin_copy_mode(&mut self, cell: (f32, f32)) -> (u64, u64) {
        {
            let model = self.connection.model.lock().expect("terminal model");
            self.restore_generation = model.restore_generation;
            self.copy_ended_epoch = self.copy_ended_epoch.max(model.copy_ended_epoch);
        }
        let epoch = self
            .copy_epoch
            .max(self.copy_ended_epoch)
            .saturating_add(1)
            .max(1);
        self.copy_epoch = epoch;
        self.copy_mode_active = Some(epoch);
        self.selection = None;
        self.selection_anchor = None;
        self.selecting = false;
        self.copy_wanted = None;
        self.last_selection_input = None;
        self.primary_press = None;
        self.mouse = None;
        self.send_copy_mode(self.restore_generation, epoch, cell, CopyModeOp::Begin);
        (self.restore_generation, epoch)
    }

    /// Send one stamped copy-mode operation to the pane worker.
    pub fn send_copy_mode(
        &mut self,
        generation: u64,
        epoch: u64,
        cell: (f32, f32),
        op: CopyModeOp,
    ) {
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.copy_wanted = None;
        let visible_rows = self.copy_visible_rows(cell);
        self.send(Command::CopyMode(super::copy_mode::input(
            generation,
            epoch,
            self.selection_revision,
            visible_rows,
            op,
        )));
    }

    /// Take the latest pending copy-mode yank once, deduplicated by `(epoch, revision)`.
    pub fn take_copy_yank(&mut self) -> Option<CopyYank> {
        let yank = self.pending_copy_yank.take()?;
        if yank.epoch != self.copy_epoch || Some((yank.epoch, yank.revision)) == self.last_copy_yank
        {
            return None;
        }
        self.last_copy_yank = Some((yank.epoch, yank.revision));
        Some(yank)
    }

    pub fn take_clipboard_read(&mut self) -> Option<rex_rune::terminal::osc52::Osc52Query> {
        self.pending_clipboard_read.take()
    }

    pub fn visible_rows(&self, cell: (f32, f32)) -> usize {
        (self.rect[3] / cell.1).floor().max(1.) as usize
    }

    pub fn visible_cols(&self, cell: (f32, f32)) -> usize {
        if self.rect[2] <= 0. {
            return self
                .frame
                .as_ref()
                .map_or(1, |f| usize::from(f.cols).max(1));
        }
        (self.rect[2] / cell.0).floor().max(1.) as usize
    }

    pub fn display_row(&self, cell: (f32, f32)) -> usize {
        self.frame
            .as_ref()
            .map_or(0, |f| f.display_row_start(self.visible_rows(cell)))
    }

    pub fn hidden_rows(&self, cell: (f32, f32)) -> usize {
        if self.rect[3] <= 0. {
            return 0;
        }
        self.frame.as_ref().map_or(0, |f| {
            (f.rows as usize).saturating_sub(self.visible_rows(cell))
        })
    }

    /// A non-owner never resizes; an owner sends its grid size whenever it changes.
    pub fn resize_if_owner(&mut self, cell: (f32, f32)) {
        let status = self.status();
        self.initial_size.transition(&status);
        if self.rect[2] <= 0. || self.rect[3] <= 0. {
            return;
        }
        let cols = (self.rect[2] / cell.0).floor().clamp(1., 65535.) as u16;
        let rows = (self.rect[3] / cell.1).floor().clamp(1., 65535.) as u16;
        self.initial_size.layout(
            (cols, rows),
            self.frame.as_ref().map(|frame| (frame.cols, frame.rows)),
        );
        if !status.owner || !status.live {
            self.last_size = None;
        } else if self.last_size != Some((cols, rows)) {
            self.last_size = Some((cols, rows));
            self.send(Command::Resize(
                cols,
                rows,
                cell.0.ceil() as u16,
                cell.1.ceil() as u16,
            ));
        }
    }

    /// The cell index under a point in the grid's own coordinates.
    pub fn index(&self, x: f32, y: f32, cell: (f32, f32)) -> usize {
        let cols = self.frame.as_ref().map_or(1, |f| f.cols) as usize;
        let rows = self.frame.as_ref().map_or(1, |f| f.rows) as usize;
        let col = (x / cell.0).max(0.) as usize;
        let row = ((y / cell.1).max(0.) as usize).min(self.visible_rows(cell).saturating_sub(1));
        (row + self.display_row(cell)).min(rows - 1) * cols + col.min(cols - 1)
    }

    /// The program has asked for mouse reports.
    pub fn tracking(&self) -> bool {
        self.frame.as_ref().is_some_and(|f| f.mouse_tracking)
    }

    /// The openable link under a point in the grid's own coordinates, with its cell index.
    pub fn link_at(&self, x: f32, y: f32, cell: (f32, f32)) -> Option<(usize, Link)> {
        let index = self.index(x, y, cell);
        self.frame.as_ref()?.link_at(index).map(|l| (index, l))
    }

    /// The server's cell (column, row) under a point in the grid's own coordinates, clamped
    /// to the grid, so a drag past the edge reports the edge cell.
    pub fn cell_at(&self, x: f32, y: f32, cell: (f32, f32)) -> (u16, u16) {
        let cols = self.frame.as_ref().map_or(1, |f| f.cols).max(1);
        let rows = self.frame.as_ref().map_or(1, |f| f.rows).max(1);
        let col = (x / cell.0).floor().max(0.) as usize;
        let row = (y / cell.1).floor().max(0.) as usize + self.display_row(cell);
        (
            col.min(cols as usize - 1) as u16,
            row.min(rows as usize - 1) as u16,
        )
    }

    /// One mouse report. Shift never goes along: it is the local-selection override, and a
    /// Shift press leaves the server's button reporting stuck for the block.
    pub fn send_mouse(&mut self, action: &str, button: Option<&str>, at: (u16, u16), mods: Mods) {
        let mut payload = json!({
            "action": action,
            "x": at.0,
            "y": at.1,
            "mods": keys::mods(Mods { shift: false, ..mods }),
        });
        if let Some(button) = button {
            payload["button"] = json!(button);
        }
        self.mouse_cell = Some(at);
        self.send(Command::Mouse(payload));
    }

    /// Route whole wheel lines to the program or local history. Shift always stays local.
    pub fn scroll_wheel(&mut self, at: (u16, u16), lines: i32, shift: bool) {
        if lines == 0 {
            return;
        }
        if !shift && self.status().live {
            if self.tracking() {
                self.send_wheel(at, lines);
                return;
            }
            if self
                .frame
                .as_ref()
                .is_some_and(|f| f.alt_screen && f.alternate_scroll)
            {
                let key = if lines < 0 { "up" } else { "down" };
                if let Some(payloads) = keys::synthesize(key) {
                    // Use ordinary key input so server bindings and terminal key modes apply.
                    // Match the mouse-report limit for a single large wheel event.
                    for _ in 0..lines.unsigned_abs().min(8) {
                        for payload in &payloads {
                            self.send(Command::Key(payload.clone()));
                        }
                    }
                }
                return;
            }
        }
        self.send(Command::Scroll(lines as isize));
    }

    /// A wheel turn of whole lines at a cell: negative scrolls up, positive down.
    pub fn send_wheel(&mut self, at: (u16, u16), lines: i32) {
        let step = lines.signum();
        for _ in 0..lines.unsigned_abs().min(8) {
            self.send(Command::Wheel(
                json!({"x": at.0, "y": at.1, "delta_x": 0, "delta_y": step}),
            ));
        }
    }

    pub fn begin_selection(&mut self, index: usize, clicks: u32) {
        self.selection_unit = match clicks {
            0 | 1 => SelectionUnit::Cell,
            2 => SelectionUnit::Word,
            _ => SelectionUnit::Line,
        };
        self.selection_anchor = self
            .frame
            .as_ref()
            .and_then(|f| f.selection_range(index, self.selection_unit));
        // A focus click alone must not copy the character under the pointer.
        self.selection = (self.selection_unit != SelectionUnit::Cell)
            .then_some(self.selection_anchor)
            .flatten();
    }

    pub fn extend_selection(&mut self, index: usize) {
        let Some(anchor) = self.selection_anchor else {
            return;
        };
        let Some(target) = self
            .frame
            .as_ref()
            .and_then(|f| f.selection_range(index, self.selection_unit))
        else {
            return;
        };
        self.selection = if self.selection_unit == SelectionUnit::Cell && anchor == target {
            None
        } else {
            Some((anchor.0.min(target.0), anchor.1.max(target.1)))
        };
    }

    pub fn selection_event(
        &mut self,
        phase: rex_rune::terminal::selection::Phase,
        x: f32,
        y: f32,
        cell: (f32, f32),
    ) {
        use rex_rune::terminal::selection::{Geometry, Input, Phase};
        let index = self.index(x, y, cell);
        let cols = usize::from(self.frame.as_ref().map_or(1, |f| f.cols));
        let cell_width = cell.0.ceil().max(1.) as u32;
        // Ghostty uses an integer cell width to choose which half of the cell was
        // hit. Keep the pointer in that same coordinate system, including its
        // fractional progress across the cell.
        let x = f64::from(x) * (f64::from(cell_width) / f64::from(cell.0));
        self.selection_revision = self.selection_revision.wrapping_add(1);
        self.copy_wanted = None;
        let input = Input {
            generation: self.restore_generation,
            revision: self.selection_revision,
            phase,
            at: ((index % cols) as u16, (index / cols) as u16),
            position: (x, f64::from(y)),
            geometry: Geometry {
                columns: cols as u32,
                cell_width,
                padding_left: 0,
                screen_height: self.rect[3].ceil().max(1.) as u32,
            },
        };
        self.selecting = matches!(phase, Phase::Down(_) | Phase::Move);
        self.last_selection_input = Some(input);
        self.send(Command::Selection(input));
    }

    pub fn end_selection(&mut self) {
        self.copy_wanted = None;
        self.primary_press = None;
        if self.selecting
            && let Some(mut input) = self.last_selection_input
        {
            self.selection_revision = self.selection_revision.wrapping_add(1);
            input.revision = self.selection_revision;
            input.phase = rex_rune::terminal::selection::Phase::Up;
            self.send(Command::Selection(input));
        }
        self.selecting = false;
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.selection_anchor = None;
        self.selecting = false;
        self.copy_wanted = None;
        if let Some(mut input) = self.last_selection_input.take() {
            self.selection_revision = self.selection_revision.wrapping_add(1);
            input.revision = self.selection_revision;
            input.phase = rex_rune::terminal::selection::Phase::Clear;
            self.send(Command::Selection(input));
        }
    }

    /// Select everything the terminal holds, scrollback included. The pane's worker makes
    /// the selection on its terminal, so the marked rows and the text to copy arrive with
    /// its next frame; until then nothing is selected.
    pub fn select_all(&mut self) {
        use rex_rune::terminal::selection::{Geometry, Input, Phase};
        self.selection = None;
        self.selection_anchor = None;
        self.selecting = false;
        self.copy_wanted = None;
        self.selection_revision = self.selection_revision.wrapping_add(1);
        let input = Input {
            generation: self.restore_generation,
            revision: self.selection_revision,
            phase: Phase::All,
            at: (0, 0),
            position: (0., 0.),
            geometry: Geometry {
                columns: u32::from(self.frame.as_ref().map_or(1, |f| f.cols)),
                cell_width: 1,
                padding_left: 0,
                screen_height: self.rect[3].ceil().max(1.) as u32,
            },
        };
        // Kept so that the next click, or anything else that clears, reaches the worker.
        self.last_selection_input = Some(input);
        self.send(Command::Selection(input));
    }

    /// Whether `copy_text` has text to give, without building it.
    pub fn has_selection(&self) -> bool {
        match (self.selection, &self.frame) {
            (Some(_), Some(frame)) => {
                frame.selection_revision != self.selection_revision
                    || frame.selection_text.as_ref().is_some_and(|t| !t.is_empty())
            }
            _ => false,
        }
    }

    pub fn copy_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let frame = self.frame.as_ref()?;
        if frame.selection_revision == self.selection_revision {
            return frame.selection_text.as_ref().map(ToString::to_string);
        }
        Some(frame.selected_text(a, b))
    }

    /// The pointer has just finished a selection (its release was the last selection event):
    /// ask for its text once, when the frame that carries it arrives. Anything that changes
    /// or clears the selection before then withdraws the request.
    pub fn want_selected_text(&mut self) {
        self.copy_wanted = Some(self.selection_revision);
    }

    /// The text asked for with [`Term::want_selected_text`], the one time its frame is here.
    /// A click that selected nothing gives none.
    pub fn take_selected_text(&mut self) -> Option<String> {
        let frame = self.frame.as_ref()?;
        if self.copy_wanted != Some(frame.selection_revision) {
            return None;
        }
        self.copy_wanted = None;
        frame
            .selection_text
            .as_ref()
            .filter(|text| !text.is_empty())
            .map(ToString::to_string)
    }

    /// Have this pane draw `shape` until its program asks for a cursor of its own. The
    /// pane's worker is told only when the shape changes, so a pane left at the block it
    /// starts with is sent nothing.
    pub fn set_cursor_style(&mut self, shape: CursorShape) {
        if self.cursor_style != shape {
            self.cursor_style = shape;
            self.send(Command::CursorStyle(shape));
        }
    }
}

/// How the cursor draws: owning the keyboard (the shape the program asked for, a filled block
/// by default), visible but not (hollow), or not at all.
#[derive(Clone, Copy, Hash, PartialEq)]
pub enum CursorLook {
    Block,
    Hollow,
}

#[derive(Clone, Copy, PartialEq)]
struct RunStyle {
    fg: u32,
    bold: bool,
    italic: bool,
    faint: bool,
    underline: Underline,
    /// None draws the underline in `fg`.
    underline_color: Option<u32>,
    overline: bool,
    strike: bool,
}
impl RunStyle {
    /// `default_bg` is the server's default background, which draws as `body` wherever it
    /// shows (inverse video's foreground included).
    fn of(cell: &Cell, default_bg: u32, body: u32) -> Self {
        let s = &cell.style;
        let tint = |c: u32| if c == default_bg { body } else { c };
        Self {
            // Faint text is pre-mixed toward its cell in sRGB.
            fg: if s.faint {
                mix(tint(cell.fg), tint(cell.bg), 0.65)
            } else {
                tint(cell.fg)
            },
            bold: s.bold,
            italic: s.italic,
            faint: s.faint,
            underline: s.underline,
            underline_color: cell.underline_color.map(tint),
            overline: s.overline,
            strike: s.strikethrough,
        }
    }
}

fn glyph_run(content: String, style: RunStyle, x: f32, y: f32, wide: bool, m: &Metrics) -> El {
    let font = face(m, style.bold, style.italic);
    let color = rgb(style.fg);
    if m.inset != 0. && !content.is_ascii() {
        // Rune centres fallback glyphs within the tracked advance, but leaves
        // matching advances alone. Shape at zero spacing and centre that result
        // in the terminal's one or two columns, including under a block cursor.
        let columns = if wide { 2. } else { 1. };
        let inset = columns * m.inset;
        let glyph = text(content).nowrap().font(font.tracking(0.)).color(color);
        if !style.strike {
            return glyph.absolute(x + inset, y);
        }
        // Let Rune strike one tracked ASCII space per column in the primary
        // face, starting at the same inset as an adjacent ASCII segment.
        let spaces = if wide { "  " } else { " " };
        let strike = text(spaces)
            .a11y_hidden()
            .nowrap()
            .font(font)
            .color(color)
            .strike(0, spaces.len(), Some(color));
        return el()
            .absolute(x, y)
            .size(columns * m.cell.0, m.cell.1)
            .child(glyph.absolute(inset, 0.))
            .child(strike.absolute(m.inset, 0.));
    }
    let len = content.len();
    let mut e = text(content);
    if style.strike {
        e = e.strike(0, len, Some(color));
    }
    e.nowrap().font(font).color(color).absolute(x + m.inset, y)
}

/// (ASCII character, the face it is drawn in, cell width, fonts) → advances one cell.
type FitCache = std::collections::HashMap<(char, u64, u32, u64), bool>;

thread_local! {
    /// Even ASCII needs a width check: the grid can be set in a proportional font.
    static FITS: std::cell::RefCell<FitCache> = Default::default();
}

/// The grid's style for text a program marked bold or italic, where those are drawn.
fn face(m: &Metrics, bold: bool, italic: bool) -> TextStyle {
    let mut font = m.style;
    if bold && m.bold {
        font.weight = m.bold_weight;
    }
    if italic && m.italic {
        font = font.italic();
    }
    font
}

fn fits_cell(ch: char, bold: bool, italic: bool, m: &Metrics) -> bool {
    // The face itself is the key: a new bold weight is another face to measure, with
    // the family and the cell as they were.
    let font = face(m, bold, italic);
    let fits = || {
        let mut utf8 = [0; 4];
        let advance = rune::text::advance(ch.encode_utf8(&mut utf8), font);
        (advance - m.cell.0).abs() < 0.01
    };
    // Fallback arrival clears Rune's row memos but doesn't advance font_epoch().
    if !ch.is_ascii() {
        // A spaced segment shares one inset and tracking. Give non-ASCII
        // cells their own origin in glyph_run instead.
        return m.inset == 0. && fits();
    }
    let mut style = DefaultHasher::new();
    font.hash(&mut style);
    let key = (
        ch,
        style.finish(),
        m.cell.0.to_bits(),
        rune::text::font_epoch(),
    );
    FITS.with_borrow_mut(|cache| *cache.entry(key).or_insert_with(fits))
}

/// One text element for a run of single-cell characters starting at column `col`, with a span
/// per style change, so colours and weights never add elements.
struct Segment {
    col: usize,
    ligate: bool,
    /// The weight of a bold span (`Metrics::bold_weight`).
    bold_weight: f32,
    text: String,
    spans: Vec<Span>,
    strikes: Vec<(usize, usize, u32)>,
    style: Option<RunStyle>,
    start: usize,
}

impl Segment {
    fn new(col: usize, ligate: bool, bold_weight: f32) -> Self {
        Self {
            col,
            ligate,
            bold_weight,
            text: String::new(),
            spans: Vec::new(),
            strikes: Vec::new(),
            style: None,
            start: 0,
        }
    }
    fn close_span(&mut self) {
        if let Some(style) = self.style.take() {
            let end = self.text.len();
            if end > self.start {
                let color = rgb(style.fg);
                let mut span = Span::new(self.start, end);
                span.color = Some(color);
                if style.bold {
                    span.weight = Some(self.bold_weight);
                }
                span.italic = style.italic;
                self.spans.push(span);
                if style.strike {
                    self.strikes.push((self.start, end, style.fg));
                }
            }
        }
    }
    fn push(&mut self, text: &str, style: RunStyle) {
        if self.style != Some(style) {
            self.close_span();
            self.style = Some(style);
            self.start = self.text.len();
        }
        self.text.push_str(text);
    }
    fn finish(mut self, m: &Metrics) -> Option<El> {
        let style = self.style;
        self.close_span();
        // Trailing blanks need no glyph: underlines and overlines are drawn on their own.
        while self.text.ends_with(' ')
            && !self.strikes.iter().any(|&(_, e, _)| e == self.text.len())
        {
            self.text.pop();
            if let Some(last) = self.spans.last_mut() {
                last.end = last.end.min(self.text.len() as u32);
                if last.end <= last.start {
                    self.spans.pop();
                }
            }
        }
        if self.text.trim().is_empty() && self.strikes.is_empty() {
            return None;
        }
        let feature_span = if self.ligate
            && self.text.len() > 1
            && style.is_some_and(|s| {
                let font = face(m, s.bold, s.italic);
                rune::text::ascii_metrics(font)
                    .is_some_and(|(_, width, fixed)| fixed && (width - m.cell.0).abs() < 0.01)
            }) {
            ligature_span(&self.text, &self.spans, m)
        } else {
            None
        };
        let mut e = rich(self.text, self.spans)
            // The server owns line breaks. Fractional-DPI rounding must not wrap a run again.
            .nowrap()
            .font(m.style)
            .absolute(self.col as f32 * m.cell.0 + m.inset, 0.);
        if let Some(features) = feature_span {
            e = e.span_style(features);
        }
        for (a, b, fg) in self.strikes {
            e = e.strike(a, b, Some(rgb(fg)));
        }
        Some(e)
    }
}

/// Rune's mono style disables ligatures at element level. An explicit range overrides
/// those three features, keeping kern off. Leave the run plain if the font changes its width.
fn ligature_span(text: &str, spans: &[Span], m: &Metrics) -> Option<rune::SpanStyle> {
    let features = rune::SpanStyle::new(0, text.len()).features(LIGATURE_FEATURES);
    let (_, plain) = rune::text::content_widths(text, spans, m.style);
    let (_, advance) = rune::text::content_widths_styled(
        text,
        spans,
        std::slice::from_ref(&features),
        m.style,
        rune::text::RichLayoutOptions::default(),
    );
    // Both layouts sum actual glyph advances. Multiplying a single cell advance does
    // not accumulate the rounding error of a long run of those advances.
    ((advance - plain).abs() <= plain * (8. * f32::EPSILON)).then_some(features)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq)]
enum RowPass {
    All,
    Background,
    Text,
}

/// What the client marks on a row itself, as inclusive columns: the selection, and search
/// matches with whether each is the selected match.
#[derive(Default, Hash)]
struct Marks<'a> {
    selection: Option<(usize, usize)>,
    /// Which corners of the row's selection are outer corners of the whole selection, so
    /// they can be rounded: top-left, top-right, bottom-right, bottom-left.
    corners: [bool; 4],
    search: &'a [(usize, usize, bool)],
    cursor: Option<usize>,
    echo_from: Option<usize>,
}

impl Marks<'_> {
    fn unligated_at(&self, col: usize) -> bool {
        self.cursor == Some(col)
            || self.echo_from.is_some_and(|start| col >= start)
            || self.selection.is_some_and(|(a, b)| (a..=b).contains(&col))
            || self.search.iter().any(|&(a, b, _)| (a..=b).contains(&col))
    }
}

/// The outer corners of one row's selection `on`, given the rows above and below it: a
/// corner the neighbouring row's selection runs past stays square, so a selection of
/// several rows reads as one shape.
fn selection_corners(
    on: (usize, usize),
    above: Option<(usize, usize)>,
    below: Option<(usize, usize)>,
) -> [bool; 4] {
    let open =
        |row: Option<(usize, usize)>, col: usize| !row.is_some_and(|(a, b)| (a..=b).contains(&col));
    [
        open(above, on.0),
        open(above, on.1),
        open(below, on.1),
        open(below, on.0),
    ]
}

/// How the selection is drawn, from Settings → Terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SelectionLook {
    pub foreground: SelectionColor,
    pub background: SelectionColor,
    pub rounded: bool,
}
impl Default for SelectionLook {
    fn default() -> Self {
        Self::of(&Default::default())
    }
}
impl SelectionLook {
    pub fn of(config: &TerminalConfig) -> Self {
        Self {
            foreground: config.selection_foreground,
            background: config.selection_background,
            rounded: config.selection_rounded,
        }
    }
}

/// A selected cell's fill and text colour. `text` is the cell's text as it draws unselected
/// and `ground` its background (the default background already as the pane's own).
fn selected_colors(colors: &TermColors, text: u32, ground: u32) -> (u32, u32) {
    let look = colors.selection;
    let fill = match look.background {
        SelectionColor::Theme => colors.selection_bg,
        SelectionColor::CellForeground => text,
        SelectionColor::CellBackground => ground,
    };
    let ink = match look.foreground {
        SelectionColor::Theme => colors.selection_fg.unwrap_or(text),
        SelectionColor::CellForeground => text,
        SelectionColor::CellBackground => ground,
    };
    // A cell colour on either side can leave text in the colour of its fill (Cell
    // foreground as the background, under text that keeps its own): the text takes the
    // cell's other colour, which is what makes that choice the classic inverse selection.
    let cells =
        look.background != SelectionColor::Theme || look.foreground != SelectionColor::Theme;
    if cells && ink == fill && text != ground {
        (fill, if fill == ground { text } else { ground })
    } else {
        (fill, ink)
    }
}

/// How a cell's background is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CellPaint {
    /// Not at all: the pane's own background shows, translucent with the window's.
    Ground,
    /// An opaque fill.
    Opaque(u32),
    /// A fill that keeps the window's background opacity (Background opacity for coloured
    /// cells), drawn `SrcAtop` over the pane's background.
    Translucent(u32),
}

/// The server's default background for a row and the colour this client draws it as.
#[derive(Clone, Copy)]
struct RowBg {
    frame: u32,
    body: u32,
}

#[cfg(test)]
fn row_el(cells: &[Cell], y: f32, frame_bg: u32, sel: Option<(usize, usize)>, m: &Metrics) -> El {
    let marks = Marks {
        selection: sel,
        corners: [true; 4],
        ..Marks::default()
    };
    let colors = TermColors::default();
    let bg = RowBg {
        frame: frame_bg,
        body: colors.body(frame_bg, false),
    };
    row_pass(cells, y, bg, &marks, m, RowPass::All, &colors)
}

fn row_pass(
    cells: &[Cell],
    y: f32,
    bg: RowBg,
    marks: &Marks<'_>,
    m: &Metrics,
    pass: RowPass,
    colors: &TermColors,
) -> El {
    let RowBg {
        frame: frame_bg,
        body,
    } = bg;
    let (cw, ch) = m.cell;
    let sel = marks.selection;
    // Memoized rows are flattened on their own, so each says again that it never animates:
    // otherwise a glyph run that leaves a changed row fades out over its replacement.
    let mut row = el()
        .w_full()
        .h(ch)
        .absolute(0., y)
        .instant_changes()
        .motion(STILL);
    // Images below text belong between the background and glyph passes.
    if pass != RowPass::Text {
        let mut translucent_bgs: Vec<El> = Vec::new();
        let mut start = 0;
        while start < cells.len() {
            let paint = colors.paint(&cells[start], frame_bg, body);
            let mut end = start + 1;
            while end < cells.len() && colors.paint(&cells[end], frame_bg, body) == paint {
                end += 1;
            }
            let rect = |fill: u32| {
                el().absolute(start as f32 * cw, 0.)
                    .size((end - start) as f32 * cw, ch)
                    .fill(rgb(fill))
            };
            match paint {
                CellPaint::Ground => {}
                CellPaint::Opaque(fill) => row = row.child(rect(fill)),
                CellPaint::Translucent(fill) => translucent_bgs.push(rect(fill)),
            }
            start = end;
        }
        if !translucent_bgs.is_empty() {
            row = row.child(
                el().w_full()
                    .h(ch)
                    .blend_mode(rune::BlendMode::SrcAtop)
                    .instant_changes()
                    .motion(STILL)
                    .children(translucent_bgs),
            );
        }
        for &(a, b, selected) in marks.search {
            let mark = el()
                .absolute(a as f32 * cw, 0.)
                .size((b + 1 - a) as f32 * cw, ch)
                .radius(SEARCH_RADIUS);
            let tone = rgb(colors.search_match);
            // An unselected match keeps the terminal's own text, so its tint stays light
            // enough for dim text and an outline carries the mark.
            row = row.child(if selected {
                mark.fill(tone.alpha(SEARCH_CURRENT))
            } else {
                mark.fill(tone.alpha(SEARCH_MATCH))
                    .border(1., tone.alpha(SEARCH_OUTLINE))
            });
        }
        if let Some((a, b)) = sel {
            // One shape per run of cells that fill alike: the whole span with the theme's
            // colour, shorter runs when the fill is each cell's own.
            let b = b.min(cells.len().saturating_sub(1));
            let fill_at = |col: usize| {
                let style = RunStyle::of(&cells[col], frame_bg, body);
                selected_colors(colors, style.fg, ground_of(&cells[col], frame_bg, body)).0
            };
            let radius = if colors.selection.rounded {
                SELECTION_RADIUS.min(ch / 2.)
            } else {
                0.
            };
            let round = |on: bool| if on { radius } else { 0. };
            let mut start = a;
            while start <= b && start < cells.len() {
                let fill = fill_at(start);
                let mut end = start + 1;
                while end <= b && fill_at(end) == fill {
                    end += 1;
                }
                let (first, last) = (start == a, end > b);
                let [tl, tr, br, bl] = marks.corners;
                row = row.child(
                    el().absolute(start as f32 * cw, 0.)
                        .size((end - start) as f32 * cw, ch)
                        .corners([
                            round(first && tl),
                            round(last && tr),
                            round(last && br),
                            round(first && bl),
                        ])
                        .fill(rgb(fill)),
                );
                start = end;
            }
        }
    }
    if pass == RowPass::Background {
        return row;
    }
    // Selected text takes the theme's selection foreground, decorations included. The selected
    // search match, where the selection is not over it, takes the text colour of its mark: the
    // mark is too light for the terminal's own.
    let style_at = |col: usize| {
        let mut style = RunStyle::of(&cells[col], frame_bg, body);
        style.bold &= m.bold;
        style.italic &= m.italic;
        if sel.is_some_and(|(a, b)| (a..=b).contains(&col)) {
            let ground = ground_of(&cells[col], frame_bg, body);
            style.fg = selected_colors(colors, style.fg, ground).1;
        } else if marks
            .search
            .iter()
            .any(|&(a, b, selected)| selected && (a..=b).contains(&col))
        {
            style.fg = colors.search_text;
        }
        style
    };
    let mut segment: Option<Segment> = None;
    for (col, cell) in cells.iter().enumerate() {
        if cell.spacer_tail || cell.text.starts_with('\u{10eeee}') {
            if m.ligatures
                && let Some(done) = segment.take().and_then(|s| s.finish(m))
            {
                row = row.child(done);
            }
            continue;
        }
        let style = style_at(col);
        let text = if cell.text.is_empty() {
            " "
        } else {
            cell.text.as_str()
        };
        let mut chars = text.chars();
        let single = chars.next().filter(|_| chars.next().is_none());
        let wide = cells.get(col + 1).is_some_and(|c| c.spacer_tail);
        if let Some(sprite) = single.and_then(Sprite::of) {
            if let Some(done) = segment.take().and_then(|s| s.finish(m)) {
                row = row.child(done);
            }
            let width = if wide { 2. * cw } else { cw };
            row = sprite.draw(row, col as f32 * cw, (width, ch), m.px, rgb(style.fg));
            continue;
        }
        let fits = !wide && single.is_some_and(|c| fits_cell(c, style.bold, style.italic, m));
        if fits {
            let ligate = m.ligatures
                && text
                    .as_bytes()
                    .first()
                    .is_some_and(|b| (b' '..=b'~').contains(b))
                && !marks.unligated_at(col);
            if m.ligatures
                && segment.as_ref().is_some_and(|s| {
                    s.ligate != ligate
                        || s.style != Some(style)
                        || cell.breaks_ligature_after(&cells[col - 1])
                })
                && let Some(done) = segment.take().and_then(|s| s.finish(m))
            {
                row = row.child(done);
            }
            if text == " " && segment.is_none() && !style.strike {
                continue;
            }
            segment
                .get_or_insert_with(|| Segment::new(col, ligate, m.bold_weight))
                .push(text, style);
        } else {
            if let Some(done) = segment.take().and_then(|s| s.finish(m)) {
                row = row.child(done);
            }
            row = row.child(glyph_run(
                text.to_owned(),
                style,
                col as f32 * cw,
                0.,
                wide,
                m,
            ));
        }
    }
    if let Some(done) = segment.and_then(|s| s.finish(m)) {
        row = row.child(done);
    }
    // Underlines and overlines in the style and colour the program asked for, rather than
    // the font's single underline, one shape per run of cells that draw them alike.
    let mut start = 0;
    while start < cells.len() {
        let style = style_at(start);
        let mut end = start + 1;
        while end < cells.len() && same_decoration(&style_at(end), &style) {
            end += 1;
        }
        if !cells[start].text.starts_with('\u{10eeee}') {
            let width = (end - start) as f32 * cw;
            // In the text's own line box, so a taller or shorter row keeps them at the text.
            let line = ch - 2. * m.leading;
            let shape = decoration_shape(&style, width, line, m.px);
            if !shape.is_empty() {
                row = row.child(
                    canvas(shape)
                        .absolute(start as f32 * cw, m.leading)
                        .size(width, line),
                );
            }
        }
        start = end;
    }
    row
}

/// A cell's background as it draws: the server's default background as the pane's own.
fn ground_of(cell: &Cell, default_bg: u32, body: u32) -> u32 {
    if cell.bg == default_bg { body } else { cell.bg }
}

fn same_decoration(a: &RunStyle, b: &RunStyle) -> bool {
    (a.underline, a.underline_color, a.overline, a.fg)
        == (b.underline, b.underline_color, b.overline, b.fg)
}

/// A straight line's thickness in points: one point in whole device pixels, as sprites' are.
fn line_thickness(px: f32) -> f32 {
    px.round().max(1.) / px
}

/// The centre of a line that starts on a whole device pixel `top` points down the cell.
fn line_centre(top: f32, px: f32) -> f32 {
    (top * px).round() / px + line_thickness(px) / 2.
}

/// A run's underline (single, double, curly, dotted or dashed) and overline, `width` wide in a
/// cell `height` tall, drawn at `px` device pixels per point.
fn decoration_shape(style: &RunStyle, width: f32, height: f32, px: f32) -> Shape {
    let mut shape = Shape::new();
    let color = rgb(style.underline_color.unwrap_or(style.fg));
    let thick = line_thickness(px);
    let centre = |top: f32| line_centre(top, px);
    let y = centre(height - 2.);
    match style.underline {
        Underline::Single => {
            shape = shape.line([0., y], [width, y], thick, LineCap::Butt, color);
        }
        Underline::Double => {
            let upper = y - (2. * px).round() / px;
            shape = shape
                .line([0., upper], [width, upper], thick, LineCap::Butt, color)
                .line([0., y], [width, y], thick, LineCap::Butt, color);
        }
        Underline::Curly => {
            // Half waves 4 points long, alternately below and above the line.
            let mut path = Path::new().move_to([0., y]);
            let (mut x, mut below) = (0., true);
            while x < width {
                let end = (x + 4.).min(width);
                let bend = if below { 1.5 } else { -1.5 };
                path = path.quad_to([(x + end) / 2., y + bend], [end, y]);
                (x, below) = (end, !below);
            }
            shape = shape.stroke_path(&path, thick, LineCap::Round, color);
        }
        Underline::Dotted => {
            let mut x = 0.;
            while x < width {
                shape = shape.line([x, y], [x + 0.1, y], 1.5, LineCap::Round, color);
                x += 3.;
            }
        }
        Underline::Dashed => {
            let mut x = 0.;
            while x < width {
                shape = shape.line(
                    [x, y],
                    [(x + 4.).min(width), y],
                    thick,
                    LineCap::Butt,
                    color,
                );
                x += 7.;
            }
        }
        _ => {}
    }
    if style.overline {
        let y = centre(0.5);
        shape = shape.line([0., y], [width, y], thick, LineCap::Butt, rgb(style.fg));
    }
    shape
}

/// One Kitty image's pixels and the GPU handle they made. When `shared` is true
/// (at most `SHARED_IMAGE_MAX` pixels a side), the handle is owned by this pane
/// and updated in place so its atlas slot and Rune node identity survive new
/// frames. Larger images borrow a content-addressed handle from Rune's
/// `ImageCache`, which must never be mutated with `set_shared` or recycled.
struct CachedImage {
    pixels: Arc<ImagePixels>,
    texture: rune::Pixels,
    shared: bool,
    stamp: u64,
}

/// Kitty tiles are small enough for Rune's zero-copy shared path, which uploads
/// straight-alpha pixels without hashing or a mip chain. A larger image takes the
/// cache's off-thread premultiplied mips instead.
const SHARED_IMAGE_MAX: u32 = 2048;

/// Whether this image takes Rune's zero-copy shared path rather than the cache's mips.
fn shares_pixels(pixels: &ImagePixels) -> bool {
    pixels.width.max(pixels.height) <= SHARED_IMAGE_MAX
}

fn image_texture(cache: &rune::ImageCache, pixels: &ImagePixels) -> rune::Pixels {
    if shares_pixels(pixels) {
        rune::Pixels::from_shared(pixels.width, pixels.height, Arc::clone(&pixels.rgba))
    } else {
        cache
            .rgba(pixels.width, pixels.height, Arc::clone(&pixels.rgba))
            .pixels()
            .clone()
    }
}

fn image_el(
    image: &TermImage,
    texture: &rune::Pixels,
    frame: &Frame,
    m: &Metrics,
    start: usize,
) -> El {
    let p = &image.placement;
    let scale = [
        m.cell.0 / frame.cell_pixels[0].max(1) as f32,
        m.cell.1 / frame.cell_pixels[1].max(1) as f32,
    ];
    let width = p.size[0] as f32 * scale[0];
    let height = p.size[1] as f32 * scale[1];
    let sx = width / p.source[2] as f32;
    let sy = height / p.source[3] as f32;
    el().absolute(
        p.cell[0] as f32 * m.cell.0 + p.offset[0] as f32 * scale[0],
        (p.cell[1] as f32 - start as f32) * m.cell.1 + p.offset[1] as f32 * scale[1],
    )
    .size(width, height)
    .clip_rounded(0.)
    .instant_changes()
    .motion(STILL)
    .child(
        el().absolute(-(p.source[0] as f32) * sx, -(p.source[1] as f32) * sy)
            .size(
                image.pixels.width as f32 * sx,
                image.pixels.height as f32 * sy,
            )
            .pixels(texture),
    )
}

pub struct GridLook {
    pub cursor: Option<CursorLook>,
    /// The shape the pane with the keyboard draws whatever its program asked for (Force
    /// style); none draws the frame's own.
    pub cursor_force: Option<CursorShape>,
    /// The off half of a blink: the program's cursor and the character on it are left out of
    /// this frame. Copy mode's cursor and the input method's anchor are not.
    pub blink_off: bool,
    /// The terminal owns the input method when this is set, even without a visible cursor.
    pub ime: Option<rune::OptionAsAlt>,
    pub colors: TermColors,
}

/// The colours the client draws in the terminal area itself. The terminal's own colours reach
/// the frame through the server; these are the default background's stand-in and the
/// selection, cursor-text and search colours, which the protocol has no field for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TermColors {
    /// The declared theme's background, else the card.
    pub background: u32,
    pub selection_bg: u32,
    pub selection_fg: Option<u32>,
    /// Where the selection's two colours come from, and its corners.
    pub selection: SelectionLook,
    pub cursor_text: Option<u32>,
    /// Search matches' highlight: the chrome's accent.
    pub search_match: u32,
    /// The selected match's text, over its highlight.
    pub search_text: u32,
    /// Keep a background colour a program set for its pane (OSC 11) instead of substituting
    /// `background`.
    pub keep_program_background: bool,
    /// Apply the window's background opacity to explicit cell backgrounds too (`SrcAtop`).
    pub transparent_cell_bg: bool,
    /// The window's background is translucent (Background opacity), so a cell that set its
    /// own background or is inverse video is filled even in the default background's colour.
    pub translucent_window: bool,
}
impl Default for TermColors {
    fn default() -> Self {
        Self::of(None, &MIDNIGHT)
    }
}
impl TermColors {
    /// For the theme this client declares, if any, in chrome `palette`.
    pub fn of(theme: Option<&TerminalTheme>, palette: &Palette) -> Self {
        let defaults = TerminalTheme::default();
        let theme = theme.unwrap_or(&defaults);
        Self {
            background: theme.background.unwrap_or(palette.card),
            selection_bg: theme
                .selection_background
                .unwrap_or(palette.terminal_selection),
            selection_fg: theme.selection_foreground,
            selection: SelectionLook::default(),
            cursor_text: theme.cursor_text,
            search_match: palette.accent,
            search_text: palette.on_accent,
            keep_program_background: false,
            transparent_cell_bg: false,
            translucent_window: false,
        }
    }

    /// With the selection drawn as `look` says.
    pub fn with_selection(mut self, look: SelectionLook) -> Self {
        self.selection = look;
        self
    }

    /// Whether a program-set default background (OSC 11) keeps its own colour.
    pub fn with_program_background(mut self, keep: bool) -> Self {
        self.keep_program_background = keep;
        self
    }

    /// Whether explicit cell backgrounds inherit the window's background opacity.
    pub fn with_transparent_cell_bg(mut self, transparent: bool) -> Self {
        self.transparent_cell_bg = transparent;
        self
    }

    /// Whether the window's background is translucent.
    pub fn with_translucent_window(mut self, translucent: bool) -> Self {
        self.translucent_window = translucent;
        self
    }

    /// How `cell`'s background is drawn on a row whose default background is `frame_bg`,
    /// drawn as `body`. Whether it is filled follows what set it (a program's colour, inverse
    /// video or the default), never its colour alone: under a translucent window a cell in the
    /// default's colour that a program chose stays opaque.
    fn paint(&self, cell: &Cell, frame_bg: u32, body: u32) -> CellPaint {
        let fill = if cell.bg == frame_bg { body } else { cell.bg };
        if self.transparent_cell_bg && cell.explicit_bg && !cell.style.inverse {
            CellPaint::Translucent(fill)
        } else if cell.bg != frame_bg
            || self.translucent_window && (cell.explicit_bg || cell.style.inverse)
        {
            CellPaint::Opaque(fill)
        } else {
            CellPaint::Ground
        }
    }

    /// What the server's default background `frame_bg` draws as: `frame_bg` when a program
    /// chose it (`from_program`) and `keep_program_background` is on; otherwise `background`
    /// when both are equally dark or light (Rex's built-in black, or another owner's theme),
    /// so a single pane reads as one surface with the chrome; otherwise the server's own, so
    /// the default text drawn for it stays readable. Only that exact colour is replaced, so
    /// explicit backgrounds and inverse video's block keep theirs.
    pub fn body(&self, frame_bg: u32, from_program: bool) -> u32 {
        if self.keep_program_background && from_program {
            frame_bg
        } else if is_light(frame_bg) == is_light(self.background) {
            self.background
        } else {
            frame_bg
        }
    }
}

impl Term {
    /// The fill behind this pane's grid.
    pub fn body(&self, colors: &TermColors) -> u32 {
        self.frame
            .as_ref()
            .map_or(colors.background, |f| colors.body(f.bg, f.bg_from_program))
    }
}

/// The visible rows of `term`'s frame, each memoized by its content.
pub fn grid(key: &str, term: &Term, m: &Metrics, look: GridLook) -> El {
    let (cw, ch) = m.cell;
    let ime_anchor = |x, y, mode| {
        el().key(format!("{key}/ime"))
            .absolute(x, y)
            .size(cw, ch)
            .ime_cursor()
            .ime_purpose(rune::ImePurpose::Terminal)
            .ime_option_as_alt_mode(mode)
    };
    let Some(frame) = term.display_frame() else {
        return el()
            .w_full()
            .h_full()
            .instant_changes()
            .motion(STILL)
            .children(look.ime.map(|mode| ime_anchor(0., 0., mode)));
    };
    let visible = term.visible_rows(m.cell);
    let start = frame.display_row_start(visible);
    let colors = &look.colors;
    let body = colors.body(frame.bg, frame.bg_from_program);
    let echo_overlay = (term.local_echo_mode != LocalEcho::Off
        && term.local_echo.has_pending()
        && !term.panel_blocks_input
        && term.search.is_none()
        && look.cursor == Some(CursorLook::Block)
        && frame.copy.is_none()
        && term.preedit.is_empty()
        && term.selection.is_none())
    .then(|| {
        term.local_echo.overlay(
            frame,
            term.local_echo_mode,
            term.echo_latency()?,
            term.echo_now(),
        )
    })
    .flatten();
    let visible_cursor = look.cursor.and_then(|_| {
        frame
            .copy
            .map(|view| view.cursor)
            .or_else(|| echo_overlay.as_ref().map(|ov| ov.cursor))
            .or(frame.cursor)
    });
    // The terminal owns the selection, so only its own rows are drawn. Guessing the range
    // from the pointer between two of its frames meant a second engine with its own rule:
    // Ghostty leaves out a cell the pointer has not crossed 60% of, and the guess did not,
    // so each pointer event painted the guess and each answer painted over it, a cell under
    // the pointer flickering back and forth for the whole drag.
    let selected_on = |y: usize| frame.selection_rows.get(y).copied().flatten();
    let rows = |mut grid: El, pass: RowPass| {
        for (y, cells) in frame.cells.iter().enumerate().skip(start).take(visible) {
            let selected = selected_on(y);
            let m = &Metrics {
                ligatures: m.ligatures && pass != RowPass::Background,
                ..*m
            };
            let marks = Marks {
                selection: selected,
                corners: selected.map_or([false; 4], |on| {
                    selection_corners(
                        on,
                        y.checked_sub(1).and_then(selected_on),
                        selected_on(y + 1),
                    )
                }),
                search: frame
                    .search
                    .as_ref()
                    .map(|search| search.on_row(y))
                    .unwrap_or_default(),
                cursor: visible_cursor
                    .filter(|&(_, row)| m.ligatures && usize::from(row) == y)
                    .map(|(col, _)| usize::from(col)),
                // Predicted input replaces cells from here on. A ligature to its
                // left must not extend underneath the independent echo overlay.
                echo_from: echo_overlay
                    .as_ref()
                    .filter(|echo| m.ligatures && usize::from(echo.row) == y)
                    .map(|echo| usize::from(echo.start_col)),
            };
            let mut h = DefaultHasher::new();
            frame.row_hashes[y].hash(&mut h);
            if m.ligatures {
                // Only the boundary affects shaping, not the destination of a whole link.
                for pair in cells.windows(2) {
                    pair[1].breaks_ligature_after(&pair[0]).hash(&mut h);
                }
            }
            (
                &marks,
                frame.bg,
                body,
                cw.to_bits(),
                ch.to_bits(),
                m.px.to_bits(),
                m.style,
                (
                    m.bold,
                    m.bold_weight.to_bits(),
                    m.italic,
                    m.ligatures,
                    m.inset.to_bits(),
                    m.leading.to_bits(),
                ),
                pass,
                colors,
            )
                .hash(&mut h);
            let top = (y - start) as f32 * ch;
            let id = format!("{key}/r{}:{pass:?}", y - start);
            let bg = RowBg {
                frame: frame.bg,
                body,
            };
            grid = grid.child(memo(id, h.finish(), || {
                row_pass(cells, top, bg, &marks, m, pass, colors)
            }));
        }
        grid
    };
    // Stable node keys: the same image keeps its Rune node across scrolls, so a moving
    // tile reuses one node instead of invalidating every tile's identity.
    let mut occurrences: HashMap<u32, usize> = HashMap::new();
    let placements: Vec<(String, &TermImage)> = frame
        .images
        .iter()
        .map(|image| {
            let count = occurrences.entry(image.pixels.id).or_insert(0);
            let node = format!("{key}/img:{}:{}", image.pixels.id, count);
            *count += 1;
            (node, image)
        })
        .collect();
    let images = |mut grid: El, layer: i32| {
        for (node, image) in placements
            .iter()
            .filter(|(_, image)| image.placement.layer == layer)
        {
            let pixels = &image.pixels;
            if let Some(cached) = term.images.get(&(pixels.screen, pixels.id)) {
                grid =
                    grid.child(image_el(image, &cached.texture, frame, m, start).key(node.clone()));
            }
        }
        grid
    };
    let mut grid = el()
        .w_full()
        .h_full()
        .clip_rounded(0.)
        .instant_changes()
        .motion(STILL);
    if frame.images.is_empty() {
        grid = rows(grid, RowPass::All);
    } else {
        // Only a layer-between-images split needs two row passes; otherwise one pass
        // draws every row behind no image.
        let split = frame.images.iter().any(|image| image.placement.layer == 1);
        grid = images(grid, 0);
        if split {
            grid = rows(grid, RowPass::Background);
            grid = images(grid, 1);
            grid = rows(grid, RowPass::Text);
        } else {
            grid = rows(grid, RowPass::All);
        }
        grid = images(grid, 2);
    }
    if let Some((_, link)) = &term.link {
        for mark in link_marks(key, frame, link, start..start + visible, m, body) {
            grid = grid.child(mark);
        }
    }
    let echo_cells = echo_overlay.as_ref().map(|ov| {
        ov.cells
            .iter()
            .enumerate()
            .map(|(i, prediction)| {
                let mut cell =
                    frame.cells[usize::from(ov.row)][usize::from(ov.start_col) + i].clone();
                cell.text.clear();
                if let Some(ch) = prediction.ch {
                    cell.text.push(ch);
                }
                if prediction.underline {
                    cell.style.underline = Underline::Single;
                    cell.underline_color = Some(mix(frame.fg, body, 0.45));
                }
                cell
            })
            .collect::<Vec<_>>()
    });
    if let Some((ov, cells)) = echo_overlay.as_ref().zip(echo_cells.as_ref())
        && (start..start + visible).contains(&usize::from(ov.row))
    {
        let layer = row_pass(
            cells,
            0.,
            RowBg {
                frame: frame.bg,
                body,
            },
            &Marks::default(),
            &Metrics {
                ligatures: false,
                ..*m
            },
            RowPass::All,
            colors,
        )
        .key(format!("{key}/local-echo"))
        .inert()
        .fill(rgb(body))
        .absolute(
            f32::from(ov.start_col) * cw,
            (usize::from(ov.row) - start) as f32 * ch,
        )
        .size(cells.len() as f32 * cw, ch);
        grid = grid.child(layer);
    }
    if let Some(view) = frame.copy {
        let (x, y) = view.cursor;
        if let Some(cursor_look) = look.cursor
            && (y as usize) >= start
            && (y as usize) < start + visible
        {
            let (px, py) = (x as f32 * cw, (y as usize - start) as f32 * ch);
            let width = if view.wide { 2. * cw } else { cw };
            let color = rgb(colors.search_match);
            let shape = match cursor_look {
                CursorLook::Block => CursorShape::Block,
                CursorLook::Hollow => CursorShape::Hollow,
            };
            let cursor =
                cursor_el(shape, (px, py), (width, ch), color).key(format!("{key}/copy-cursor"));
            grid = grid.child(cursor);
            if shape == CursorShape::Block
                && let Some(cell) = frame
                    .cells
                    .get(y as usize)
                    .and_then(|r| r.get(x as usize))
                    .filter(|c| !c.text.is_empty() && !c.text.starts_with('\u{10eeee}'))
            {
                let mut chars = cell.text.chars();
                let single = chars.next().filter(|_| chars.next().is_none());
                if let Some(sprite) = single.and_then(Sprite::of) {
                    let layer = el()
                        .key(format!("{key}/copy-cursor-sprite"))
                        .absolute(px, py)
                        .size(width, ch);
                    grid = grid.child(sprite.draw(
                        layer,
                        0.,
                        (width, ch),
                        m.px,
                        rgb(colors.search_text),
                    ));
                } else {
                    let mut style = RunStyle {
                        fg: colors.search_text,
                        ..RunStyle::of(cell, frame.bg, body)
                    };
                    style.bold &= m.bold;
                    style.italic &= m.italic;
                    grid = grid.child(glyph_run(cell.text.clone(), style, px, py, view.wide, m));
                }
            }
        }
    } else if let Some((x, y)) = echo_overlay.as_ref().map(|ov| ov.cursor).or(frame.cursor)
        && let Some(cursor_look) = look.cursor
        && (y as usize) >= start
        && (y as usize) < start + visible
        && !look.blink_off
    {
        let (px, py) = (x as f32 * cw, (y as usize - start) as f32 * ch);
        let cell = echo_overlay
            .as_ref()
            .zip(echo_cells.as_ref())
            .and_then(|(ov, cells)| {
                (ov.row == y)
                    .then(|| x.checked_sub(ov.start_col))
                    .flatten()
                    .and_then(|col| cells.get(usize::from(col)))
            })
            .or_else(|| frame.cells.get(y as usize).and_then(|r| r.get(x as usize)));
        let color = rgb(frame.cursor_color);
        // A pane without the keyboard always shows a hollow block, whatever the program asked.
        let shape = match cursor_look {
            CursorLook::Block => look.cursor_force.unwrap_or(frame.cursor_shape),
            CursorLook::Hollow => CursorShape::Hollow,
        };
        let cursor = cursor_el(shape, (px, py), m.cell, color).key(format!("{key}/cursor"));
        grid = grid.child(cursor);
        if shape == CursorShape::Block
            && let Some(cell) =
                cell.filter(|c| !c.text.is_empty() && !c.text.starts_with('\u{10eeee}'))
        {
            let style = RunStyle {
                fg: colors
                    .cursor_text
                    .filter(|_| body == colors.background)
                    .unwrap_or(body),
                ..RunStyle::of(cell, frame.bg, body)
            };
            let wide = frame
                .cells
                .get(y as usize)
                .and_then(|row| row.get(x as usize + 1))
                .is_some_and(|next| next.spacer_tail);
            grid = grid.child(glyph_run(cell.text.clone(), style, px, py, wide, m));
        }
    }
    if let Some(option_as_alt) = look.ime {
        let (col, pane_row) = ime_cell(frame, start, visible, term.visible_cols(m.cell));
        let (px, py) = (col as f32 * cw, pane_row as f32 * ch);
        grid = grid.child(ime_anchor(px, py, option_as_alt));
        if !term.preedit.is_empty() {
            let len = term.preedit.len();
            grid = grid.child(
                rich(
                    term.preedit.clone(),
                    vec![Span {
                        underline: Some(rgb(frame.fg)),
                        ..Span::new(0, len)
                    }],
                )
                .key(format!("{key}/preedit"))
                .nowrap()
                .font(m.style)
                .color(rgb(frame.fg))
                .fill(rgb(body))
                .absolute(px, py),
            );
        }
    }
    grid
}

/// The cell `(col, pane_row)` inside the visible grid where the IME anchor and inline preedit
/// sit: the terminal's cursor cell clamped to the visible viewport, or the bottom-left visible
/// cell when scrolled away from the cursor.
fn ime_cell(
    frame: &Frame,
    start: usize,
    visible_rows: usize,
    visible_cols: usize,
) -> (usize, usize) {
    let shown_rows = (frame.rows as usize)
        .saturating_sub(start)
        .min(visible_rows.max(1))
        .max(1);
    let max_row = start + shown_rows - 1;
    let max_col = visible_cols.max(1).min((frame.cols as usize).max(1)) - 1;
    match frame.cursor_at {
        Some((x, y)) => (
            (x as usize).min(max_col),
            (y as usize).clamp(start, max_row) - start,
        ),
        None => (0, shown_rows - 1),
    }
}

/// The cursor, `shape` on the cell at `at`.
fn cursor_el(shape: CursorShape, at: (f32, f32), cell: (f32, f32), color: rune::Color) -> El {
    let ((x, y), (cw, ch)) = (at, cell);
    match shape {
        CursorShape::Block => el().absolute(x, y).size(cw, ch).fill(color),
        CursorShape::Bar => el().absolute(x, y).size(2., ch).fill(color),
        CursorShape::Underline => el().absolute(x, y + ch - 2.).size(cw, 2.).fill(color),
        CursorShape::Hollow => el().absolute(x, y).size(cw, ch).border(1., color),
    }
}

/// The link Ctrl+click would open, underlined in its own colour, row by row, over the
/// `rows` on screen. Its tooltip names the target itself, since OSC 8 text can show a
/// different address.
fn link_marks(
    key: &str,
    frame: &Frame,
    link: &Link,
    rows: std::ops::Range<usize>,
    m: &Metrics,
    body: u32,
) -> Vec<El> {
    let (cw, ch) = m.cell;
    let cols = frame.cols as usize;
    let help = format!(
        "{}+click to open {}",
        super::platform::keys::primary_name(),
        link.uri
    );
    let color = frame
        .cells
        .get(link.start / cols)
        .and_then(|row| row.get(link.start % cols))
        .map_or(frame.fg, |c| RunStyle::of(c, frame.bg, body).fg);
    (link.start / cols..=link.end / cols)
        .filter(|y| rows.contains(y))
        .map(|y| {
            let c0 = if y == link.start / cols {
                link.start % cols
            } else {
                0
            };
            let c1 = if y == link.end / cols {
                link.end % cols
            } else {
                cols - 1
            };
            let width = (c1 + 1 - c0) as f32 * cw;
            el().key(format!("{key}/link{y}"))
                .absolute(c0 as f32 * cw, (y - rows.start) as f32 * ch)
                .size(width, ch)
                .help(help.clone())
                .child(
                    el().absolute(0., ch - 2. - m.leading)
                        .size(width, 1.)
                        .fill(rgb(color)),
                )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

    struct RowState {
        cells: Vec<Cell>,
    }
    fn view(s: &RowState, _: &mut Cx<RowState>) -> El {
        // A 15 px row, not 15 pt: the assertions below pin its pixel height.
        let m = metrics_for(15., &Typography::default());
        el().w_full()
            .h_full()
            .child(row_el(&s.cells, 0., 0, None, &m))
    }

    const SCANNER_FONT: &[u8] = include_bytes!("../../tests/data/scanner-symbols.ttf");
    const SCANNER_FAMILY: &str = "Noto Sans Symbols 2";

    #[test]
    fn opencode_scanner_keeps_the_status_text_in_its_columns() {
        if !crate::app::platform::fonts::USES_FONTCONFIG {
            return;
        }
        const CHILD: &str = "REX_TEST_SCANNER_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // Rune and fontconfig keep process-wide caches. Supply exactly one fallback
            // to a fresh process so neither installed fonts nor other tests can warm it.
            let fixture = crate::app::scratch::Folder::new("scanner");
            std::fs::create_dir(fixture.join("fonts")).unwrap();
            std::fs::write(fixture.join("fonts/scanner.ttf"), SCANNER_FONT).unwrap();
            let config = fixture.join("fonts.conf");
            std::fs::write(
                &config,
                r#"<fontconfig>
                    <dir prefix="relative">fonts</dir>
                    <cachedir prefix="xdg">fontconfig</cachedir>
                </fontconfig>"#,
            )
            .unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::term::tests::opencode_scanner_keeps_the_status_text_in_its_columns",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .env("FONTCONFIG_FILE", config)
                .env("FONTCONFIG_PATH", fixture.path())
                .env_remove("FONTCONFIG_SYSROOT")
                .env("XDG_CACHE_HOME", fixture.join("cache"))
                .env("RUNE_SYSTEM_FONTS", "on")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{}\n{}",
                stdout,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        const SCALE: f32 = 1.5;
        const CELL_PT: f32 = 9.;
        const CELL_PX: f32 = CELL_PT * SCALE;
        const SCANNER: u32 = 0xff0000;
        const LABEL: u32 = 0x00ff00;
        fn scanner_view(term: &Term, _: &mut Cx<Term>) -> El {
            // 15 px, not 15 pt: the scanner origins below are pinned to its 9 px advance.
            let m = Metrics {
                px: SCALE,
                ..metrics_for(15., &Typography::default())
            };
            let look = GridLook {
                cursor: None,
                cursor_force: None,
                blink_off: false,
                ime: None,
                colors: TermColors::default(),
            };
            el().w_full()
                .h_full()
                .child(grid("scanner", term, &m, look))
        }

        let fonts = {
            let _families = rune::text::with_families("IBM Plex Mono", "IBM Plex Mono");
            rune::text::TextSystem::new(
                rune_theme_opencode::FONTS,
                ("IBM Plex Mono", "IBM Plex Mono"),
            )
        };
        let (commands, _) = flume::unbounded();
        let mut term = Term::new(rex_rune::connection::Connection {
            model: Default::default(),
            commands: rex_rune::connection::TerminalSender::new(commands, "s".into(), "b".into()),
            wake: flume::unbounded().1,
        });
        term.rect = [0., 0., 500., 50.];
        let mut rt = Runtime::with_text(
            term,
            scanner_view,
            (500., 50.),
            Env::new(true, SCALE),
            fonts,
        );
        let (wake, ready) = std::sync::mpsc::channel();
        rt.text.set_async_fallback_waker(Some(Arc::new(move || {
            wake.send(()).ok();
        })));
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 34,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
        let mut set_scanner = |rt: &mut Runtime<Term>, scanner: &str| {
            terminal.vt_write(
                format!("\r\x1b[38;2;255;0;0m{scanner}\x1b[38;2;0;255;0m esc interrupt\x1b[0m")
                    .as_bytes(),
            );
            let frame = renderer.frame(&terminal).unwrap();
            rt.update(|term, _| term.frame = Some(Arc::new(frame)));
        };
        let glyph_x = |rt: &Runtime<Term>, color| {
            let fill = rgb(color).premul_srgb(1.);
            let has_ink = |rgba: [f32; 4]| {
                // Rune can interpolate the red tint when a run splits; the glyph is still red.
                let [r, g, b, _] = rgba;
                rgba == fill || (color == SCANNER && r > g && r > b)
            };
            let mut xs: Vec<f32> = rt
                .instances
                .iter()
                .filter(|q| rune::compose::is_glyph(q) && has_ink(q.fill))
                .map(|q| q.rect[0])
                .collect();
            xs.sort_by(f32::total_cmp);
            xs
        };
        let assert_scanner = |rt: &mut Runtime<Term>, scanner: &str| {
            let xs = glyph_x(rt, SCANNER);
            assert_eq!(
                xs.len(),
                8,
                "all eight scanner glyphs paint: {scanner}, x {xs:?}"
            );
            for (col, x) in xs.into_iter().enumerate() {
                // Quad bounds include the rasterizer's bearings, padding and pixel rounding.
                let origin = col as f32 * CELL_PX;
                assert!(
                    (x - origin).abs() < CELL_PX / 2.,
                    "{scanner}: glyph at {x} paints away from column {col} (x={origin})"
                );
            }

            // Rune can fit fallback symbols into a shaped run. Read the clusters in the
            // rendered frame so this checks their cell origins regardless of batching.
            let snapshot = rt.frame_snapshot(0.).snapshot;
            let mut cells = Vec::new();
            for command in &snapshot.commands {
                let rune::PaintCommand::Text(run) = command else {
                    continue;
                };
                for cluster in &run.clusters {
                    let text = &run.display[cluster.bytes.clone()];
                    if matches!(text, "■" | "⬝") {
                        cells.push((
                            text,
                            run.baseline_origin[0] + cluster.x,
                            run.resolved_family.as_ref(),
                        ));
                    }
                }
            }
            assert_eq!(cells.len(), scanner.chars().count(), "{cells:?}");
            for (col, ((text, x, _), glyph)) in cells.iter().zip(scanner.chars()).enumerate() {
                let mut utf8 = [0; 4];
                assert_eq!(*text, glyph.encode_utf8(&mut utf8), "{cells:?}");
                assert!((x - col as f32 * CELL_PT).abs() < 0.01, "{cells:?}");
            }
            assert!(
                cells
                    .iter()
                    .any(|&(text, _, face)| text == "⬝" && face == SCANNER_FAMILY),
                "the scanner dot must resolve to the fixture: {cells:?}"
            );
        };

        set_scanner(&mut rt, "        ");
        rt.frame(1. / 60.);
        let baseline = glyph_x(&rt, LABEL);
        assert_eq!(baseline.len(), "escinterrupt".len());
        // OpenCode's prompt scanner uses eight cells, each either U+25A0 or U+2B1D.
        let first = "■⬝⬝⬝⬝⬝⬝⬝";
        set_scanner(&mut rt, first);
        rt.frame(1. / 60.);
        assert_eq!(glyph_x(&rt, LABEL), baseline, "first frame before fallback");
        let cold_runs: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert!(
            cold_runs.iter().any(|run| run.ends_with("⬝ esc interrupt")),
            "the provisional dots and label start in the same run: {cold_runs:?}"
        );
        ready
            .recv_timeout(Duration::from_secs(5))
            .expect("drawing the cold row starts fallback loading");
        // No new terminal output: only Rune's fallback wake can rebuild the memoized row.
        rt.frame(1. / 60.);
        assert_eq!(
            glyph_x(&rt, LABEL),
            baseline,
            "after fallback, same VT frame"
        );
        assert_scanner(&mut rt, first);
        for scanner in ["■■⬝⬝⬝⬝⬝⬝", "■■■■■■⬝⬝", "⬝⬝■■■■■■", "⬝⬝⬝⬝⬝⬝⬝■"]
        {
            set_scanner(&mut rt, scanner);
            rt.frame(1. / 60.);
            assert_eq!(glyph_x(&rt, LABEL), baseline, "scanner frame {scanner}");
            assert_scanner(&mut rt, scanner);
        }
    }

    #[test]
    fn covered_arabic_cells_stay_in_one_shaped_run() {
        let fonts = &[SCANNER_FONT];
        let families = (SCANNER_FAMILY, SCANNER_FAMILY);
        // This primary face has Arabic joining forms, so separating the cells changes the glyphs.
        assert_batched("بب", fonts, families);
    }

    #[test]
    fn ibm_plex_mono_cyrillic_cells_stay_in_one_shaped_run() {
        assert_batched(
            "Текст",
            rune_theme_opencode::FONTS,
            ("IBM Plex Mono", "IBM Plex Mono"),
        );
    }

    fn assert_batched(text: &str, fonts: &[&'static [u8]], families: (&str, &str)) {
        let fonts = {
            let _families = rune::text::with_families(families.0, families.1);
            rune::text::TextSystem::new(fonts, families)
        };
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(text.as_bytes());
        let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
        let frame = renderer.frame(&terminal).unwrap();
        let mut rt = Runtime::with_text(
            RowState {
                cells: frame.cells[0].to_vec(),
            },
            view,
            (500., 50.),
            Env::default(),
            fonts,
        );
        rt.frame(1. / 60.);
        let elements: Vec<_> = rt.elements().into_iter().filter_map(|e| e.text).collect();
        assert_eq!(elements, [text]);
        assert!(
            rt.instances.iter().any(rune::compose::is_glyph),
            "the shaped run paints"
        );
    }

    #[test]
    fn an_owner_waits_once_per_live_ownership_epoch_and_a_non_owner_never_waits() {
        let status = |live, owner| Status {
            live,
            owner,
            status: String::new(),
        };
        let mut size = InitialSize::default();
        size.transition(&status(true, true));
        assert!(!size.renders(&status(true, true)), "hidden before layout");
        size.layout((80, 24), Some((160, 50)));
        assert!(
            !size.renders(&status(true, true)),
            "stale size stays hidden"
        );
        size.observe(Some((80, 24)));
        assert!(size.renders(&status(true, true)), "this size shows");
        size.layout((100, 30), Some((80, 24)));
        assert!(
            size.renders(&status(true, true)),
            "a later resize keeps drawing the previous frame"
        );

        size.transition(&status(true, false));
        assert!(
            size.renders(&status(true, false)),
            "a non-owner draws the size it gets"
        );
        size.transition(&status(true, true));
        size.layout((100, 30), Some((80, 24)));
        assert!(
            !size.renders(&status(true, true)),
            "taking ownership starts a new wait"
        );
        size.transition(&status(false, true));
        assert!(
            size.renders(&status(false, true)),
            "retained output stays visible offline"
        );
        size.transition(&status(true, true));
        size.layout((100, 30), Some((80, 24)));
        assert!(
            !size.renders(&status(true, true)),
            "reconnecting starts a new wait"
        );

        // A frame at the asked size may never come; the wait is bounded.
        let deadline = size.deadline().expect("a wait is on");
        assert!(
            !size.renders_at(&status(true, true), deadline - Duration::from_millis(1)),
            "hidden until the bound"
        );
        assert!(
            size.renders_at(&status(true, true), deadline),
            "drawn as it is once the bound passes"
        );
        size.layout((100, 30), Some((80, 24)));
        assert_eq!(
            size.deadline(),
            Some(deadline),
            "a relayout keeps the first wait's bound"
        );
        size.observe(Some((100, 30)));
        assert_eq!(size.deadline(), None, "no bound once the size arrived");
    }

    #[test]
    fn a_wait_that_runs_out_ends_once_even_if_the_size_never_comes() {
        let status = Status {
            live: true,
            owner: true,
            status: String::new(),
        };
        let mut size = InitialSize::default();
        size.transition(&status);
        size.layout((100, 30), Some((80, 24)));
        let deadline = size.deadline().expect("a wait is on");
        assert!(!size.give_up(deadline - Duration::from_millis(1)));
        assert!(size.give_up(deadline), "the bound passed");
        assert!(!size.give_up(deadline), "only once");
        assert_eq!(size.deadline(), None, "nothing left to wake for");
        assert!(size.renders(&status));
        size.layout((100, 30), Some((80, 24)));
        assert!(
            size.renders(&status),
            "the same ownership epoch doesn't wait again"
        );
    }

    #[test]
    fn typing_styled_terminal_runs_never_creates_a_second_ui_line() {
        let _families = rune::text::with_families("Inter", "IBM Plex Mono");
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 253,
            rows: 4,
            ..Default::default()
        })
        .unwrap();
        let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
        let mut rt = Runtime::with_text(
            RowState { cells: vec![] },
            view,
            (2300., 100.),
            Env::new(true, 1.5),
            bundled_row_fonts(),
        );
        // Shell prompts mix fallback glyphs, styles and ASCII. Rebuild on every keystroke,
        // including runs preceded by blanks, at the user's fractional display scale.
        for n in 1..80 {
            terminal.vt_write(
                format!(
                    "\x1b[2J\x1b[H\u{f179} \u{e0b1} \x1b[36m\u{f015}~\x1b[0m   {}",
                    "a".repeat(n)
                )
                .as_bytes(),
            );
            let frame = renderer.frame(&terminal).unwrap();
            rt.update(|s, _| s.cells = frame.cells[0].to_vec());
            rt.frame(1. / 60.);
            for e in rt.elements().into_iter().filter(|e| e.text.is_some()) {
                assert!(
                    e.rect[3] <= 22.,
                    "keystroke {n}: {:?} wraps to {:?}",
                    e.text,
                    e.rect
                );
            }
            for q in rt.instances.iter().filter(|q| rune::compose::is_glyph(q)) {
                assert!(
                    q.rect[1] + q.rect[3] <= 33.,
                    "keystroke {n}: glyph drawn on the next line: {:?}",
                    q.rect
                );
            }
        }
    }

    #[test]
    fn scaled_rows_do_not_replace_the_callers_font_metrics() {
        let _families = rune::text::with_families("Inter", "Inter");
        let _text = rune::text::TextSystem::default();
        let before = metrics(15.).cell;
        let epoch = rune::text::font_epoch();
        assert!(!scaled_rects("─█").is_empty());
        assert_eq!(metrics(15.).cell, before);
        assert_eq!(rune::text::font_epoch(), epoch);
    }

    #[test]
    fn typing_rows_do_not_replace_the_callers_font_metrics() {
        let _families = rune::text::with_families("Inter", "Inter");
        let _text = rune::text::TextSystem::default();
        let before = metrics(15.).cell;
        let epoch = rune::text::font_epoch();
        typing_styled_terminal_runs_never_creates_a_second_ui_line();
        assert_eq!(metrics(15.).cell, before);
        assert_eq!(rune::text::font_epoch(), epoch);
    }

    /// A fixed cell, since the measured one follows whichever fonts another test has loaded.
    fn clipped_metrics() -> Metrics {
        Metrics {
            cell: (10., 20.),
            ..metrics(15.)
        }
    }

    struct ClippedState {
        term: Term,
    }
    fn clipped_view(s: &ClippedState, _: &mut Cx<ClippedState>) -> El {
        let look = GridLook {
            cursor: None,
            cursor_force: None,
            blink_off: false,
            ime: None,
            colors: TermColors::default(),
        };
        el().w_full()
            .h_full()
            .child(grid("g", &s.term, &clipped_metrics(), look))
    }

    /// The search highlights `term` draws: (first column, row in the pane, selected).
    fn drawn_matches(term: Term) -> Vec<(u32, u32, bool)> {
        let (cw, ch) = clipped_metrics().cell;
        let mut rt = crate::app::fonts::test_runtime(
            ClippedState { term },
            clipped_view,
            (600., 200.),
            Env::default(),
        );
        rt.frame(1. / 60.);
        let mut drawn: Vec<_> = rt
            .instances
            .iter()
            .filter(|q| q.params[1] == rune::render::KIND_RECT && q.fill[3] > 0.1)
            .map(|q| {
                (
                    (q.rect[0] / cw).round() as u32,
                    (q.rect[1] / ch).round() as u32,
                    q.fill[3] > 0.6,
                )
            })
            .collect();
        drawn.sort_unstable();
        drawn
    }

    #[test]
    fn search_matches_stay_on_their_rows_when_the_pane_clips_a_taller_terminal() {
        use rex_rune::{
            connection::{Connection, TerminalSender},
            terminal::{Renderer, search::Controller},
        };
        // Another client owns five rows; this pane shows two, the newest, so a screen row and
        // a row in the pane differ by three.
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 5,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(b"    needle\r\n\r\n\r\nneedle\r\n");
        let mut search = Controller::default();
        search.set_needle(Some(&terminal), "needle".into()).unwrap();
        while search.update(&terminal).unwrap() {}
        let term_at = |search: &Controller| {
            let mut frame = Renderer::new().unwrap().frame(&terminal).unwrap();
            frame.search = search.results(&terminal).unwrap();
            let (sender, _) = flume::unbounded();
            let mut term = Term::new(Connection {
                model: Default::default(),
                commands: TerminalSender::new(sender, "s".into(), "b".into()),
                wake: flume::unbounded().1,
            });
            term.frame = Some(Arc::new(frame));
            term.rect = [0., 0., 600., 2. * clipped_metrics().cell.1];
            term
        };

        let term = term_at(&search);
        assert_eq!(term.display_row(clipped_metrics().cell), 3);
        assert_eq!(
            drawn_matches(term),
            [(0, 0, true)],
            "the newest match, screen row 3, is the pane's first; the clipped one draws nothing"
        );

        // The older match is above what the pane shows, so the pane follows it there.
        search.step(&terminal, true).unwrap();
        let term = term_at(&search);
        assert_eq!(term.display_row(clipped_metrics().cell), 0);
        assert_eq!(drawn_matches(term), [(4, 0, true)]);
    }

    /// Real, supplied mono and symbol faces, not the installed font a test machine resolves.
    /// Construct only under a family guard: TextSystem also registers measurement fonts.
    fn bundled_row_fonts() -> rune::text::TextSystem {
        let fonts = crate::app::fonts::load("IBM Plex Mono", &[]);
        rune::text::TextSystem::new(fonts.files, fonts.families)
    }

    /// A row at 1.5 device pixels per point, placed off the pixel grid.
    fn scaled_view(s: &RowState, _: &mut Cx<RowState>) -> El {
        let m = Metrics {
            px: 1.5,
            ..metrics(15.)
        };
        el().absolute(0.37, 0.71)
            .w_full()
            .h_full()
            .child(row_el(&s.cells, 0., 0, None, &m))
    }

    /// The rectangles drawn for `text` in one row at 1.5 device pixels per point, in device
    /// pixels, sorted from the left. Every one has whole-pixel edges.
    fn scaled_rects(text: &str) -> Vec<[f32; 4]> {
        let _families = rune::text::with_families("Inter", "IBM Plex Mono");
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 40,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(text.as_bytes());
        let frame = rex_rune::terminal::Renderer::new()
            .unwrap()
            .frame(&terminal)
            .unwrap();
        let mut rt = Runtime::with_text(
            RowState {
                cells: frame.cells[0].to_vec(),
            },
            scaled_view,
            (600., 100.),
            Env::new(true, 1.5),
            bundled_row_fonts(),
        );
        rt.frame(1. / 60.);
        let mut rects: Vec<[f32; 4]> = rt
            .instances
            .iter()
            .filter(|q| q.params[1] == rune::render::KIND_RECT)
            .map(|q| q.rect)
            .collect();
        rects.sort_by(|a, b| a[0].total_cmp(&b[0]));
        for r in &rects {
            assert!(
                r.iter().all(|v| v.fract() == 0.),
                "{r:?} is off the pixel grid"
            );
        }
        rects
    }

    /// Each rectangle starts where an earlier one ends, or before.
    fn assert_unbroken(rects: &[[f32; 4]]) {
        let mut end = rects[0][0];
        for r in rects {
            assert!(r[0] <= end, "a gap before {r:?} in {rects:?}");
            end = end.max(r[0] + r[2]);
        }
    }

    #[test]
    fn box_lines_land_on_whole_pixels_and_meet_their_neighbours() {
        // Horizontal strokes: everything no taller than a heavy line.
        let lines: Vec<_> = scaled_rects("╭─┬──━━")
            .into_iter()
            .filter(|r| r[3] <= 4.)
            .collect();
        let (light, heavy): (Vec<&[f32; 4]>, Vec<_>) = lines.iter().partition(|r| r[3] == 2.);
        assert!(
            light.len() >= 6 && light.iter().all(|r| r[1] == light[0][1]),
            "light lines are one point, in whole pixels, on one row: {lines:?}"
        );
        assert_eq!(heavy.len(), 4, "heavy lines are twice as thick: {lines:?}");
        assert_unbroken(&lines);
    }

    #[test]
    fn decoration_lines_land_on_whole_device_pixels() {
        for px in [1., 1.25, 1.5, 1.75, 2., 2.5, 3.] {
            let thick = line_thickness(px) * px;
            assert_eq!(thick, thick.round(), "whole pixels thick at {px}");
            assert_eq!(thick, f32::max(px, 1.).round(), "one point at {px}");
            for top in [0.5, 17., 19., 20.5] {
                let edge = (line_centre(top, px) - line_thickness(px) / 2.) * px;
                assert!(
                    (edge - edge.round()).abs() < 1e-3,
                    "{top} at {px} starts on a pixel: {edge}"
                );
            }
        }
    }

    #[test]
    fn block_elements_fill_whole_pixels_without_seams() {
        let blocks = scaled_rects("████▌▐▀▄");
        assert_eq!(blocks.len(), 8, "one rectangle per block: {blocks:?}");
        let full = &blocks[..4];
        assert!(
            full.iter()
                .all(|r| r[1] == full[0][1] && r[3] == full[0][3]),
            "full blocks share their top and height: {full:?}"
        );
        assert_unbroken(full);
    }

    #[test]
    fn a_link_tooltip_names_the_hyperlink_target_not_its_text() {
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 40,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        terminal
            .vt_write(b"\x1b]8;;https://evil.example/\x1b\\https://good.example/\x1b]8;;\x1b\\");
        let frame = rex_rune::terminal::Renderer::new()
            .unwrap()
            .frame(&terminal)
            .unwrap();
        let link = frame.link_at(3).expect("hyperlink");
        assert_eq!(link.uri, "https://evil.example/");
        struct LinkState {
            frame: Frame,
            link: Link,
        }
        let view = |s: &LinkState, _: &mut Cx<LinkState>| {
            let m = metrics(15.);
            let marks = link_marks("g", &s.frame, &s.link, 0..2, &m, MIDNIGHT.card);
            el().w_full().h_full().children(marks)
        };
        let mut rt = crate::app::fonts::test_runtime(
            LinkState { frame, link },
            view,
            (600., 100.),
            Env::default(),
        );
        rt.frame(0.);
        let help: Vec<String> = rt.elements().into_iter().filter_map(|e| e.help).collect();
        assert_eq!(help, ["Ctrl+click to open https://evil.example/"]);
    }

    #[test]
    fn search_highlights_follow_their_rows_when_the_pane_clips_a_taller_terminal() {
        use rex_rune::connection::{Connection, TerminalSender};
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 12,
            rows: 5,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(b"needle\r\na\r\nb\r\nc\r\nxx needle");
        let mut search = rex_rune::terminal::search::Controller::default();
        search.set_needle(Some(&terminal), "needle".into()).unwrap();
        while search.update(&terminal).unwrap() {}
        let mut frame = rex_rune::terminal::Renderer::new()
            .unwrap()
            .frame(&terminal)
            .unwrap();
        frame.search = search.results(&terminal).unwrap();
        assert_eq!(frame.search.as_ref().unwrap().matches.len(), 2);

        let m = clipped_metrics();
        let mut term = Term::new(Connection {
            model: Default::default(),
            commands: TerminalSender::new(flume::unbounded().0, "s".into(), "b".into()),
            wake: flume::unbounded().1,
        });
        term.frame = Some(Arc::new(frame));
        term.rect = [0., 0., 200., 2. * m.cell.1];
        assert_eq!(term.display_row(m.cell), 3, "rows 3 and 4 are on screen");
        let colors = TermColors::default();
        let view = |term: &Term, _: &mut Cx<Term>| {
            let look = GridLook {
                cursor: None,
                cursor_force: None,
                blink_off: false,
                ime: None,
                colors: TermColors::default(),
            };
            grid("g", term, &clipped_metrics(), look)
        };
        let mut rt = crate::app::fonts::test_runtime(term, view, (200., 100.), Env::default());
        rt.frame(0.);
        let highlight = |alpha| rgb(colors.search_match).alpha(alpha);
        let marks: Vec<_> = rt
            .elements()
            .into_iter()
            .filter(|e| e.fill == highlight(SEARCH_CURRENT) || e.fill == highlight(SEARCH_MATCH))
            .map(|e| {
                let [x, y, w, _] = e.rect;
                let cells = [x / m.cell.0, y / m.cell.1, w / m.cell.0].map(f32::round);
                (cells, e.fill == highlight(SEARCH_CURRENT))
            })
            .collect();
        assert_eq!(
            marks,
            [([3., 1., 6.], true)],
            "only the selected match on row 4, the second row on screen; the one on row 0 is clipped"
        );
        // The selected match's six letters are drawn in its mark's text colour; the two
        // before it keep the terminal's.
        let glyphs = |colour: rune::Color| {
            let fill = colour.premul_srgb(1.);
            rt.instances
                .iter()
                .filter(|q| q.params[1] == rune::render::KIND_GLYPH && q.fill == fill)
                .count()
        };
        assert_eq!(glyphs(rgb(colors.search_text)), 6);
        assert_eq!(glyphs(rgb(0xffffff)), 3, "`c` on the row above, and `xx`");
    }

    /// A frame of default text, an explicit red background and inverse video, on a server
    /// whose default colours are `bg` and `fg`.
    fn themed_frame(bg: u32, fg: u32) -> Frame {
        let color = |c: u32| {
            Some(ghostty_vt::style::RgbColor {
                r: (c >> 16) as u8,
                g: (c >> 8) as u8,
                b: c as u8,
            })
        };
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 4,
            rows: 1,
            ..Default::default()
        })
        .unwrap();
        terminal.set_default_bg_color(color(bg)).unwrap();
        terminal.set_default_fg_color(color(fg)).unwrap();
        terminal.vt_write(b"x\x1b[48;2;200;0;0mR\x1b[0m\x1b[7mI\x1b[0m");
        rex_rune::terminal::Renderer::new()
            .unwrap()
            .frame(&terminal)
            .unwrap()
    }

    #[test]
    fn the_default_background_takes_the_chromes_only_on_its_own_side() {
        let follow = TermColors::default();
        let card = MIDNIGHT.card;
        assert_eq!(follow.body(0x000000, false), card, "Rex's built-in black");
        assert_eq!(
            follow.body(0x1e1e2e, false),
            card,
            "another owner's dark theme"
        );
        assert_eq!(
            follow.body(0xfdf6e3, false),
            0xfdf6e3,
            "another owner's light theme"
        );
        let light = TermColors::of(
            Some(&TerminalTheme {
                background: Some(0xfdf6e3),
                ..TerminalTheme::default()
            }),
            &MIDNIGHT,
        );
        assert_eq!(light.body(0xfdf6e3, false), 0xfdf6e3);
        assert_eq!(light.body(0xeeeeee, false), 0xfdf6e3);
        assert_eq!(
            light.body(0x000000, false),
            0x000000,
            "a server without set_theme keeps its black under its light default text"
        );
        let midnight = TermColors::of(Some(&TerminalTheme::midnight()), &MIDNIGHT);
        assert_eq!(
            midnight.background, follow.background,
            "Midnight sits on its card"
        );
        assert_eq!(midnight.selection_bg, follow.selection_bg);
        assert_eq!(
            TermColors::of(Some(&TerminalTheme::default()), &MIDNIGHT),
            follow,
            "Rex's own colours draw like Follow server"
        );
        let rose = TermColors::of(
            None,
            &crate::app::theme::palette_of(&rex_rune::settings::ChromeTheme::RosePine),
        );
        assert_eq!(
            rose.body(0x000000, false),
            0x191724,
            "another chrome's card"
        );
        assert_eq!(rose.selection_bg, 0x403d52, "and its selection");
        assert_ne!(rose, follow, "so rows memoized on the colours draw again");

        for (bg, fg, body) in [(0x1e1e2e, 0xcdd6f4, card), (0xfdf6e3, 0x586e75, 0xfdf6e3)] {
            let frame = themed_frame(bg, fg);
            assert_eq!(frame.bg, bg);
            assert!(!frame.bg_from_program);
            let body_drawn = follow.body(frame.bg, frame.bg_from_program);
            assert_eq!(body_drawn, body);
            let [plain, red, inverse] = [0, 1, 2].map(|i| &frame.cells[0][i]);
            assert_eq!(plain.bg, frame.bg, "drawn as the pane's fill, {body:06x}");
            assert_eq!(red.bg, 0xc80000, "an explicit background is drawn as it is");
            assert_eq!(inverse.bg, fg, "inverse video's block keeps its colour");
            assert_eq!(RunStyle::of(plain, frame.bg, body_drawn).fg, fg);
            assert_eq!(RunStyle::of(red, frame.bg, body_drawn).fg, fg);
            assert_eq!(
                RunStyle::of(inverse, frame.bg, body_drawn).fg,
                body,
                "inverse text is cut out of the block in the pane's fill"
            );
        }
    }

    /// A chat card scrolls into a row that held only a side panel: no cell paints the colour its
    /// position held before.
    #[test]
    fn scrolled_rows_never_paint_a_neighbours_colours() {
        use rex_rune::connection::{Connection, TerminalSender};
        const PANEL_BG: u32 = 0xc8a26e;
        const PANEL_FG: u32 = 0x3a2a10;
        const PANEL_BAR: u32 = 0xe05aa0;
        const CHAT_BG: u32 = 0x2a2d35;
        const CHAT_FG: u32 = 0xf0f0f0;
        const CHAT_BAR: u32 = 0x5a8ae0;
        const CHAT_COLS: f32 = 20.;

        struct State {
            term: Term,
            bare: bool,
        }
        let view = |s: &State, _: &mut Cx<State>| {
            let look = GridLook {
                cursor: None,
                cursor_force: None,
                blink_off: false,
                ime: None,
                colors: TermColors::default(),
            };
            let holder = el().w_full().h_full();
            // As `panes::card` holds a grid, and with nothing around it that keeps it still.
            let holder = if s.bare {
                holder
            } else {
                holder.instant_changes().motion(crate::app::theme::STILL)
            };
            holder.child(grid("g", &s.term, &clipped_metrics(), look))
        };
        let premul = |c: u32| rgb(c).premul_srgb(1.);
        for bare in [false, true] {
            for reduced in [false, true] {
                let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
                    cols: 40,
                    rows: 1,
                    ..Default::default()
                })
                .unwrap();
                let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
                // The panel's header on its own background, then its progress bar.
                terminal.vt_write(
                    "\x1b[1;25H\x1b[48;2;200;162;110m\x1b[38;2;58;42;16mMagic   \x1b[0m\
                     \x1b[38;2;224;90;160m████\x1b[0m"
                        .as_bytes(),
                );
                let before = renderer.frame(&terminal).unwrap();
                let mut term = Term::new(Connection {
                    model: Default::default(),
                    commands: TerminalSender::new(flume::unbounded().0, "s".into(), "b".into()),
                    wake: flume::unbounded().1,
                });
                term.frame = Some(Arc::new(before));
                term.rect = [0., 0., 400., clipped_metrics().cell.1];
                let mut rt = crate::app::fonts::test_runtime(
                    State { term, bare },
                    view,
                    (400., 20.),
                    Env::default(),
                );
                rt.set_system_reduced_motion(reduced);
                rt.frame(1. / 60.);
                rt.frame(1.);

                // The chat card scrolls into the row's left half, with its own text and bar.
                terminal.vt_write(
                    "\x1b[1;1H\x1b[48;2;42;45;53m\x1b[38;2;240;240;240mhello     \
                     \x1b[38;2;90;138;224m██\x1b[38;2;240;240;240m        \x1b[0m"
                        .as_bytes(),
                );
                let after = renderer.frame(&terminal).unwrap();
                rt.update(|s, _| s.term.frame = Some(Arc::new(after)));
                let chat = [premul(CHAT_BG), premul(CHAT_BAR)];
                let panel = [premul(PANEL_BG), premul(PANEL_BAR)];
                for dt in [0., 1. / 60.] {
                    rt.frame(dt);
                    let case = format!("bare {bare}, reduced motion {reduced}, dt {dt}");
                    let (chat_side, panel_side): (Vec<_>, Vec<_>) = rt
                        .instances
                        .iter()
                        .partition(|q| q.rect[0] < CHAT_COLS * 10.);
                    let fills = |side: &[&rune::render::Instance], glyphs: bool| -> Vec<[f32; 4]> {
                        side.iter()
                            .filter(|q| rune::compose::is_glyph(q) == glyphs)
                            .map(|q| q.fill)
                            .collect()
                    };
                    let count = |fills: &[[f32; 4]], c: u32| {
                        fills.iter().filter(|&&f| f == premul(c)).count()
                    };
                    let chat_shapes = fills(&chat_side, false);
                    assert!(
                        chat_shapes.iter().all(|f| chat.contains(f))
                            && count(&chat_shapes, CHAT_BG) == 1
                            && count(&chat_shapes, CHAT_BAR) == 2,
                        "{case}: the chat card and its bar, in their own colours {chat_shapes:?}"
                    );
                    let panel_shapes = fills(&panel_side, false);
                    assert!(
                        panel_shapes.iter().all(|f| panel.contains(f))
                            && count(&panel_shapes, PANEL_BG) == 1
                            && count(&panel_shapes, PANEL_BAR) == 4,
                        "{case}: the panel keeps its background and bar {panel_shapes:?}"
                    );
                    let chat_text = fills(&chat_side, true);
                    assert!(
                        chat_text.len() >= 5 && chat_text.iter().all(|&f| f == premul(CHAT_FG)),
                        "{case}: chat text {chat_text:?}"
                    );
                    let panel_text = fills(&panel_side, true);
                    assert!(
                        panel_text.len() >= 5 && panel_text.iter().all(|&f| f == premul(PANEL_FG)),
                        "{case}: panel text {panel_text:?}"
                    );
                }
            }
        }
    }

    /// A blink is the cursor there or not there. On the frame a phase changes, and the one
    /// after, a block cursor and the character on it are whole or absent: never a faded
    /// cursor, and never the character in a colour between its own and the cursor's text
    /// (the #242 class), with or without reduced motion and whatever holds the grid.
    #[test]
    fn a_blink_lands_in_one_frame_without_a_fade_or_a_borrowed_colour() {
        use rex_rune::connection::{Connection, TerminalSender};
        const TEXT: u32 = 0xf0c060;
        const CURSOR: u32 = 0x40d0a0;
        struct State {
            term: Term,
            off: bool,
            bare: bool,
        }
        let view = |s: &State, _: &mut Cx<State>| {
            let look = GridLook {
                cursor: Some(CursorLook::Block),
                cursor_force: None,
                blink_off: s.off,
                ime: None,
                colors: TermColors::default(),
            };
            let holder = el().w_full().h_full();
            let holder = if s.bare {
                holder
            } else {
                holder.instant_changes().motion(crate::app::theme::STILL)
            };
            holder.child(grid("g", &s.term, &clipped_metrics(), look))
        };
        let premul = |c: u32| rgb(c).premul_srgb(1.);
        for bare in [false, true] {
            for reduced in [false, true] {
                let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
                    cols: 20,
                    rows: 1,
                    ..Default::default()
                })
                .unwrap();
                // Coloured text with the cursor on its third letter, in its own colour.
                terminal.vt_write(b"\x1b]12;#40d0a0\x07\x1b[38;2;240;192;96mabcde\x1b[1;3H");
                let frame = rex_rune::terminal::Renderer::new()
                    .unwrap()
                    .frame(&terminal)
                    .unwrap();
                assert_eq!((frame.cursor, frame.cursor_color), (Some((2, 0)), CURSOR));
                let body = TermColors::default().body(frame.bg, frame.bg_from_program);
                let mut term = Term::new(Connection {
                    model: Default::default(),
                    commands: TerminalSender::new(flume::unbounded().0, "s".into(), "b".into()),
                    wake: flume::unbounded().1,
                });
                term.frame = Some(Arc::new(frame));
                term.rect = [0., 0., 200., clipped_metrics().cell.1];
                let mut rt = crate::app::fonts::test_runtime(
                    State {
                        term,
                        off: false,
                        bare,
                    },
                    view,
                    (200., 20.),
                    Env::default(),
                );
                rt.set_system_reduced_motion(reduced);
                rt.frame(1. / 60.);
                rt.frame(1.);
                for off in [true, false, true, false] {
                    rt.update(|s, _| s.off = off);
                    for dt in [0., 1. / 60.] {
                        rt.frame(dt);
                        let case = format!("bare {bare}, reduced {reduced}, off {off}, dt {dt}");
                        let fills = |glyphs: bool| -> Vec<[f32; 4]> {
                            rt.instances
                                .iter()
                                .filter(|q| rune::compose::is_glyph(q) == glyphs)
                                .map(|q| q.fill)
                                .collect()
                        };
                        let shapes = fills(false);
                        assert!(
                            shapes.iter().all(|&f| f == premul(CURSOR)),
                            "{case}: nothing drawn but a whole cursor: {shapes:?}"
                        );
                        assert_eq!(shapes.len(), usize::from(!off), "{case}");
                        let inks = fills(true);
                        assert!(
                            inks.iter()
                                .all(|&f| f == premul(TEXT) || (!off && f == premul(body))),
                            "{case}: text in its colour, or the cursor's text: {inks:?}"
                        );
                        assert_eq!(
                            inks.iter().filter(|&&f| f == premul(body)).count(),
                            usize::from(!off),
                            "{case}: the character on the cursor"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn keep_program_background_preserves_osc11_and_invalidates_memo_and_cursor_text() {
        use rex_rune::connection::{Connection, TerminalSender};
        let hash_of = |colors: TermColors| {
            let mut h = DefaultHasher::new();
            colors.hash(&mut h);
            h.finish()
        };

        let follow = TermColors::default();
        let follow_keep = follow.with_program_background(true);
        assert_ne!(follow, follow_keep);
        assert_ne!(hash_of(follow), hash_of(follow_keep));

        // Issue #143: OSC 11 #1d2a2b over dark Midnight card (#001528) and dark declared theme
        // (#1a2116), plus non-program server backgrounds and light/dark combinations.
        let dark_declared = TermColors::of(
            Some(&TerminalTheme {
                background: Some(0x1a2116),
                cursor_text: Some(0xff00ff),
                ..TerminalTheme::default()
            }),
            &MIDNIGHT,
        );
        let dark_declared_keep = dark_declared.with_program_background(true);
        let light_declared = TermColors::of(
            Some(&TerminalTheme {
                background: Some(0xfdf6e3),
                ..TerminalTheme::default()
            }),
            &MIDNIGHT,
        );
        let light_declared_keep = light_declared.with_program_background(true);

        // Off: same-side is substituted even when from_program is true; opposite-side is kept.
        assert_eq!(follow.body(0x1d2a2b, false), MIDNIGHT.card);
        assert_eq!(follow.body(0x1d2a2b, true), MIDNIGHT.card);
        assert_eq!(follow.body(0xfdf6e3, false), 0xfdf6e3);
        assert_eq!(follow.body(0xfdf6e3, true), 0xfdf6e3);
        assert_eq!(dark_declared.body(0x1d2a2b, false), 0x1a2116);
        assert_eq!(dark_declared.body(0x1d2a2b, true), 0x1a2116);
        assert_eq!(light_declared.body(0xe8f0e8, false), 0xfdf6e3);
        assert_eq!(light_declared.body(0xe8f0e8, true), 0xfdf6e3);
        assert_eq!(light_declared.body(0x1d2a2b, false), 0x1d2a2b);
        assert_eq!(light_declared.body(0x1d2a2b, true), 0x1d2a2b);

        // On: only from_program overrides same-side substitution; non-program stays substituted.
        assert_eq!(follow_keep.body(0x1d2a2b, false), MIDNIGHT.card);
        assert_eq!(follow_keep.body(0x1d2a2b, true), 0x1d2a2b);
        assert_eq!(follow_keep.body(0xfdf6e3, false), 0xfdf6e3);
        assert_eq!(follow_keep.body(0xfdf6e3, true), 0xfdf6e3);
        assert_eq!(dark_declared_keep.body(0x1d2a2b, false), 0x1a2116);
        assert_eq!(dark_declared_keep.body(0x1d2a2b, true), 0x1d2a2b);
        assert_eq!(light_declared_keep.body(0xe8f0e8, false), 0xfdf6e3);
        assert_eq!(light_declared_keep.body(0xe8f0e8, true), 0xe8f0e8);
        assert_eq!(light_declared_keep.body(0x1d2a2b, false), 0x1d2a2b);
        assert_eq!(light_declared_keep.body(0x1d2a2b, true), 0x1d2a2b);

        // Live grid rendering: inverse video and block cursor text respond immediately to both
        // toggling the option and OSC 11 / OSC 111 without stale memoized rows.
        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 8,
            rows: 1,
            ..Default::default()
        })
        .unwrap();
        terminal
            .set_default_bg_color(Some(ghostty_vt::style::RgbColor {
                r: 0x1a,
                g: 0x21,
                b: 0x16,
            }))
            .unwrap();
        terminal
            .set_default_fg_color(Some(ghostty_vt::style::RgbColor {
                r: 0xe0,
                g: 0xe0,
                b: 0xe0,
            }))
            .unwrap();
        // Cell 0: 'C' under the block cursor; cell 1: 'I' in inverse video (fg = default bg).
        terminal.vt_write(b"\x1b]11;#1d2a2b\x1b\\C\x1b[7mI\x1b[0m\x1b[1;1H");
        let mut renderer = rex_rune::terminal::Renderer::new().unwrap();
        let osc11_frame = renderer.frame(&terminal).unwrap();
        assert!(osc11_frame.bg_from_program);
        assert_eq!(osc11_frame.bg, 0x1d2a2b);
        assert_eq!(osc11_frame.cursor, Some((0, 0)));

        let mut term = Term::new(Connection {
            model: Default::default(),
            commands: TerminalSender::new(flume::unbounded().0, "s".into(), "b".into()),
            wake: flume::unbounded().1,
        });
        term.frame = Some(Arc::new(osc11_frame));
        term.rect = [0., 0., 200., clipped_metrics().cell.1];

        struct State {
            term: Term,
            colors: TermColors,
        }
        let view = |s: &State, _: &mut Cx<State>| {
            let look = GridLook {
                cursor: Some(CursorLook::Block),
                cursor_force: None,
                blink_off: false,
                ime: None,
                colors: s.colors,
            };
            el().w_full()
                .h_full()
                .motion(crate::app::theme::STILL)
                .child(grid("g", &s.term, &clipped_metrics(), look))
        };
        let mut rt = crate::app::fonts::test_runtime(
            State {
                term,
                colors: dark_declared,
            },
            view,
            (200., 60.),
            Env::default(),
        );
        let glyph_count = |rt: &Runtime<State>, color: u32| {
            let c = rgb(color);
            let want = c.premul_srgb(1.);
            rt.instances
                .iter()
                .filter(|q| q.params[1] == rune::render::KIND_GLYPH && q.fill == want)
                .count()
        };

        // Switch off: body == 0x1a2116 == colors.background -> inverse uses 0x1a2116,
        // cursor text uses theme cursor_text (0xff00ff).
        rt.frame(1. / 60.);
        assert_eq!(rt.state.term.body(&rt.state.colors), 0x1a2116);
        assert!(glyph_count(&rt, 0x1a2116) >= 1, "inverse text in theme bg");
        assert!(glyph_count(&rt, 0xff00ff) >= 1, "cursor text uses theme's");
        assert_eq!(glyph_count(&rt, 0x1d2a2b), 0, "OSC 11 not used while off");

        // Flip switch on: memoized row redraws immediately; inverse text and block cursor text
        // both use OSC 11 (0x1d2a2b), never theme cursor_text (0xff00ff).
        rt.update(|s, tx| {
            s.colors = dark_declared_keep;
            tx.instant();
        });
        rt.frame(1. / 60.);
        assert_eq!(rt.state.term.body(&rt.state.colors), 0x1d2a2b);
        assert!(
            glyph_count(&rt, 0x1d2a2b) >= 2,
            "both inverse text and block cursor text draw in 0x1d2a2b"
        );
        assert_eq!(
            glyph_count(&rt, 0xff00ff),
            0,
            "declared cursor_text never clashes over a program background"
        );
        assert_eq!(glyph_count(&rt, 0x1a2116), 0, "no stale row from before");

        // Program resets with OSC 111 while switch stays on: row redraws back to 0x1a2116
        // and theme cursor_text (0xff00ff) returns.
        terminal.vt_write(b"\x1b]111\x1b\\");
        let reset_frame = renderer.frame(&terminal).unwrap();
        assert!(!reset_frame.bg_from_program);
        assert_eq!(reset_frame.bg, 0x1a2116);
        rt.update(|s, tx| {
            s.term.frame = Some(Arc::new(reset_frame));
            tx.instant();
        });
        rt.frame(1. / 60.);
        assert_eq!(rt.state.term.body(&rt.state.colors), 0x1a2116);
        assert!(
            glyph_count(&rt, 0x1a2116) >= 1,
            "inverse text back to theme"
        );
        assert!(glyph_count(&rt, 0xff00ff) >= 1, "cursor text back to theme");
        assert_eq!(glyph_count(&rt, 0x1d2a2b), 0, "no stale OSC 11 row");
    }

    fn ime_test_term(terminal: &ghostty_vt::Terminal, rect: [f32; 4]) -> Term {
        use rex_rune::connection::{Connection, TerminalSender};
        let frame = rex_rune::terminal::Renderer::new()
            .unwrap()
            .frame(terminal)
            .unwrap();
        let mut term = Term::new(Connection {
            model: Default::default(),
            commands: TerminalSender::new(flume::unbounded().0, "s".into(), "b".into()),
            wake: flume::unbounded().1,
        });
        term.frame = Some(Arc::new(frame));
        term.rect = rect;
        term
    }

    #[test]
    fn ime_anchor_works_when_cursor_is_hidden_visible_cropped_or_scrolled() {
        use ghostty_vt::terminal::ScrollViewport;
        struct ImeState {
            term: Term,
            ime: bool,
            cursor: Option<CursorLook>,
        }
        let view = |s: &ImeState, _: &mut Cx<ImeState>| {
            let look = GridLook {
                cursor: s.cursor,
                cursor_force: None,
                blink_off: false,
                ime: s.ime.then_some(rune::OptionAsAlt::None),
                colors: TermColors::default(),
            };
            el().w_full()
                .h_full()
                .child(grid("g", &s.term, &clipped_metrics(), look))
        };
        let (cw, ch) = clipped_metrics().cell;
        let full_rect = [0., 0., 20. * cw, 5. * ch];

        let mut terminal = ghostty_vt::Terminal::new(ghostty_vt::TerminalOptions {
            cols: 20,
            rows: 5,
            max_scrollback: 1 << 16,
        })
        .unwrap();
        terminal.vt_write(b"abc\x1b[?25l\x1b[3;5H");

        // Hidden cursor + look.ime == true: ime_area aligned with cursor cell, no /cursor drawn.
        let mut rt = crate::app::fonts::test_runtime(
            ImeState {
                term: ime_test_term(&terminal, full_rect),
                ime: true,
                cursor: Some(CursorLook::Block),
            },
            view,
            (20. * cw, 5. * ch),
            Env::default(),
        );
        rt.frame(0.);
        assert_eq!(rt.ime_area, Some([4. * cw, 2. * ch, cw, ch]));
        assert!(
            !rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("g/cursor")),
            "hidden cursor draws no cursor element"
        );
        assert!(
            rt.elements()
                .iter()
                .any(|e| e.key.as_deref() == Some("g/ime"))
        );

        // Preedit renders at the anchor even while cursor is hidden.
        rt.update(|s, _| s.term.preedit = "你好".into());
        rt.frame(0.);
        let preedit = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("g/preedit"))
            .expect("preedit rendered at hidden cursor anchor");
        assert_eq!(preedit.text.as_deref(), Some("你好"));
        assert_eq!((preedit.rect[0], preedit.rect[1]), (4. * cw, 2. * ch));
        rt.update(|s, _| s.term.preedit.clear());

        // look.ime == false disables ime_area whether hidden or visible.
        rt.update(|s, _| s.ime = false);
        rt.frame(0.);
        assert_eq!(rt.ime_area, None);
        terminal.vt_write(b"\x1b[?25h");
        rt.update(|s, _| s.term = ime_test_term(&terminal, full_rect));
        rt.frame(0.);
        assert_eq!(rt.ime_area, None);

        // Visible bar and underline cursors keep their own shapes while ime_area uses full cell.
        rt.update(|s, _| s.ime = true);
        for (seq, expected_size) in [(&b"\x1b[6 q"[..], (2., ch)), (&b"\x1b[4 q"[..], (cw, 2.))] {
            terminal.vt_write(seq);
            rt.update(|s, _| s.term = ime_test_term(&terminal, full_rect));
            rt.frame(0.);
            let cursor = rt
                .elements()
                .into_iter()
                .find(|e| e.key.as_deref() == Some("g/cursor"))
                .expect("visible cursor drawn");
            assert_eq!((cursor.rect[2], cursor.rect[3]), expected_size);
            assert_eq!(rt.ime_area, Some([4. * cw, 2. * ch, cw, ch]));
        }

        // Rapid hidden -> visible -> hidden transitions never drop ime_area.
        for (seq, expect_cursor) in [
            (&b"\x1b[?25l"[..], false),
            (&b"\x1b[?25h"[..], true),
            (&b"\x1b[?25l"[..], false),
        ] {
            terminal.vt_write(seq);
            rt.update(|s, _| s.term = ime_test_term(&terminal, full_rect));
            rt.frame(0.);
            assert_eq!(rt.ime_area, Some([4. * cw, 2. * ch, cw, ch]));
            assert_eq!(
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some("g/cursor")),
                expect_cursor
            );
        }

        // Cropped pane: cursor hidden on row 1, col 15; pane shows 3 bottom rows and 10 cols.
        terminal.vt_write(b"\x1b[2;16H\x1b[?25l");
        let cropped_rect = [0., 0., 10. * cw, 3. * ch];
        rt.update(|s, _| s.term = ime_test_term(&terminal, cropped_rect));
        rt.frame(0.);
        // display_row_start(3) == 2 (bottom-aligned because cursor is hidden), so row 1 clamps to
        // pane row 0 and col 15 clamps to col 9.
        assert_eq!(rt.ime_area, Some([9. * cw, 0., cw, ch]));

        // Scrolled back (cursor_at == None): anchor falls back to bottom-left visible cell.
        terminal.vt_write(b"\x1b[5;1H");
        for i in 0..10 {
            terminal.vt_write(format!("line {i}\r\n").as_bytes());
        }
        terminal.vt_write(b"\x1b[?25l");
        terminal.scroll_viewport(ScrollViewport::Delta(-6));
        rt.update(|s, _| s.term = ime_test_term(&terminal, full_rect));
        rt.frame(0.);
        assert_eq!(rt.state.term.frame.as_ref().unwrap().cursor_at, None);
        assert_eq!(rt.ime_area, Some([0., 4. * ch, cw, ch]));
    }
}
