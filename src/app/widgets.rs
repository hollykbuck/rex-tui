//! Building blocks on the Midnight tokens: chrome icon buttons, pill buttons, list rows with a
//! sliding highlight, scroll thumbs and hint lines.
use super::{keycaps::keycaps, program_icons::ProgramIcon, theme::*, workspace::Workspace};
use rune::{
    Color, Cursor, El, Icon, KeyEvent, Live, LiveText, ScrollPos, Span, Tx, col, el, icon, row,
    text,
};

pub fn glyph(i: &'static Icon, size: f32, color: Color) -> El {
    icon(i, size).color(color)
}

/// A program's glyph in one colour, in a `slot`-point square: the set's glyphs fill their
/// square, where Rex's own icons leave a margin, so it is drawn a little smaller.
pub fn program_glyph(program: &'static ProgramIcon, slot: f32, color: Color) -> El {
    program_glyph_hovering(program, slot, color, None)
}

/// A program glyph that returns to `hover` while a hover group around it is hovered, as the
/// pane header's name does under the pointer. `None` keeps its colour at rest.
pub fn program_glyph_hovering(
    program: &'static ProgramIcon,
    slot: f32,
    color: Color,
    hover: Option<Color>,
) -> El {
    let mut image = icon(&program.glyph, (slot * 0.87).round())
        .color(color)
        .icon_one_color();
    if let Some(hover) = hover {
        image = image.group_color(hover);
    }
    el().size(slot, slot).center().child(image)
}

/// The tile before a session's name in the sidebar and the switcher.
pub const SESSION_TILE: f32 = 18.;

/// A program's tile in its own colours, `size` points wide.
pub fn program_tile(program: &'static ProgramIcon, size: f32) -> El {
    icon(&program.tile, size)
}

/// Official artwork, shared by the identity chip and empty state. Keep the same
/// footprint while the image worker decodes; the parent supplies its semantics.
pub fn app_logo(s: &Workspace, size: f32) -> El {
    let element = el().size(size, size);
    if let Some(image) = &s.logo {
        element.pixels(image.pixels())
    } else {
        element
    }
}

/// A round icon control in the bar or a card: never keeps Rune focus, so the next key still
/// reaches the terminal, and never sits in the Tab order.
pub fn chrome_button(
    key: impl Into<String>,
    i: &'static Icon,
    help: &str,
    size: f32,
    f: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    let label = help.split(" · ").next().unwrap_or(help);
    chrome_button_in(key, i, label, help, size, rgb(muted()), f)
}

/// [`chrome_button`] with its own accessible label and glyph colour, for a button whose
/// help changes with its state while its name does not.
pub fn chrome_button_in(
    key: impl Into<String>,
    i: &'static Icon,
    label: &str,
    help: &str,
    size: f32,
    ink: Color,
    f: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    row()
        .key(key.into())
        .role("button")
        .label(label.to_owned())
        .size(size, size)
        .center()
        .radius(9.)
        .continuous_corners()
        .cursor(Cursor::Pointer)
        .hover(tint(0.08))
        .press(tint(0.12))
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .help(help.to_owned())
        .on_press(move |s: &mut Workspace, tx: &mut Tx| {
            f(s, tx);
            tx.blur();
        })
        .child(glyph(i, 16., ink))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pill {
    Primary,
    Neutral,
    Danger,
    Warning,
}

/// A flat button, solid for primary actions and tinted for other actions. Shows a
/// 2pt accent focus ring outside its shape when focused from the keyboard. Enter presses it
/// while it has the keyboard on Linux and Windows (see
/// [`RETURN_PRESSES_FOCUSED`](super::platform::keys::RETURN_PRESSES_FOCUSED)); Space presses it
/// anywhere, and Return presses the default button while no button has focus.
pub fn pill(
    key: &str,
    label: &str,
    kind: Pill,
    height: f32,
    f: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    let (fg, e) = match kind {
        Pill::Primary => (
            rgb(on_accent()),
            row()
                .fill(rgb(accent()))
                .hover(tint(0.08))
                .press(Color::BLACK.alpha(0.10)),
        ),
        Pill::Neutral => (
            rgb(ink()),
            row()
                .fill(tint(0.06))
                .border(1., border_strong())
                .hover_fill(tint(0.10))
                .press_fill(tint(0.14)),
        ),
        Pill::Danger | Pill::Warning => {
            let (tone, fg) = if kind == Pill::Danger {
                (rgb(danger()), danger_on_tint())
            } else {
                (rgb(warning()), warning_on_tint())
            };
            (
                rgb(fg),
                row()
                    .fill(tone.alpha(0.12))
                    .border(1., tone.alpha(0.35))
                    .hover_fill(tone.alpha(0.16))
                    .press_fill(tone.alpha(0.20)),
            )
        }
    };
    let press = std::rc::Rc::new(f);
    let on_press = press.clone();
    let mut e = e
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .h(height)
        .px(if height < 28. { 10. } else { 14. })
        .center()
        .radius(if height <= 26. { 6. } else { 8. })
        .continuous_corners()
        .cursor(Cursor::Pointer)
        .focusable(true)
        .focus_ring(2., 2., rgb(palette().focus_border))
        .on_press(move |s: &mut Workspace, tx: &mut Tx| on_press(s, tx))
        .child(
            text(label.to_owned())
                .font(medium(if height < 28. { 11.5 } else { 13. }))
                .color(fg),
        );
    // A focused button is what Return presses on Linux and Windows, ahead of the dialog's
    // default button; macOS leaves Return to the default one and Space to this. An `on_key`
    // handler also makes a control a Tab stop where Tab visits only fields and keyed controls
    // (macOS without Full Keyboard Access), so macOS adds none.
    if super::platform::keys::RETURN_PRESSES_FOCUSED {
        e = e.on_key(move |s: &mut Workspace, ev: &KeyEvent, tx: &mut Tx| {
            if !super::platform::keys::return_presses_focused(ev) {
                return false;
            }
            // A held Return presses once, as Rune's own button press does.
            if tx.key_repeat() {
                return true;
            }
            press(s, tx);
            true
        });
    }
    e
}

pub struct Row<'a> {
    pub leading: Option<El>,
    pub activity: Option<&'a super::activity_list::Presentation>,
    /// A session's program, drawn as its tile before the label.
    pub program: Option<&'static ProgramIcon>,
    /// An optional leading stroke icon in a 15 pt slot (used by `rex.ui` pick rows).
    pub icon: Option<&'static Icon>,
    /// An optional second muted line under the label (used by `rex.ui` pick rows).
    pub subtitle: Option<&'a str>,
    pub key: String,
    /// The surface's own highlight id, so it slides within one list only.
    pub surface: &'a str,
    pub label: &'a str,
    /// The bytes of `label` a search matched ([`match_spans`]).
    pub highlights: &'a [std::ops::Range<usize>],
    pub detail: &'a str,
    /// Optional cap on the detail column width; truncates with a tooltip and drops the empty
    /// chevron column when `followup` is false.
    pub detail_max_w: Option<f32>,
    /// The detail is an activity word in this colour: it stays beside the row's actions.
    pub tone: Option<u32>,
    /// The row's shortcut, drawn as keycaps in place of the detail text.
    pub keys: &'a [Vec<String>],
    pub height: f32,
    pub check: Option<bool>,
    /// None omits the column; Some(false) reserves it to align hints with submenus.
    pub chevron: Option<bool>,
    pub enabled: bool,
    /// A destructive row: its label is in `DANGER`, and its selection tints in `DANGER`.
    pub danger: bool,
    pub selected: bool,
    pub search_focused: bool,
    /// Shown at the end in place of the detail, while the row is highlighted.
    pub actions: Option<El>,
    /// The room `actions` take ([`actions_room`]), kept beside an activity word on the rows
    /// that are not highlighted so the words line up.
    pub actions_width: f32,
    /// Columns drawn after the label in place of the detail, with the widest the label may
    /// be. The label then keeps its own width up to that, and the columns give way first.
    pub columns: Option<(El, f32)>,
    /// Optional custom hover selection handler (default updates `s.panel.selected`).
    pub hover_select: Option<fn(&mut Workspace, usize)>,
}

/// Width of the optional follow-up column.
pub const CHEVRON_COLUMN: f32 = 14.;
/// The room `count` [`row_action`] buttons take: 26 pt each, 2 pt gaps, and 4 pt given back
/// at the end.
pub fn actions_room(count: usize) -> f32 {
    match count {
        0 => 0.,
        n => n as f32 * 26. + (n - 1) as f32 * 2. - 4.,
    }
}
/// The height a [`separator`] takes in a list, its margins included.
pub const SEPARATOR: f32 = 9.;

/// A hairline between the groups of a menu.
pub fn separator() -> El {
    el().role("separator")
        .w_full()
        .h(SEPARATOR)
        .px(9.)
        .center_y()
        .child(el().w_full().h(1.).fill(tint(0.09)))
}

/// The sliding selection: a childless background that flies to the next selected row, with no
/// entrance or exit of its own (so two never show). The `SELECTION` tint **and** its outline,
/// never fill alone, so it cannot be mistaken for a hover.
pub fn highlight(id: &str, radius: f32, destructive: bool) -> El {
    let (fill, outline) = selection(destructive);
    el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
        .radius(radius)
        .continuous_corners()
        .fill(fill)
        .border(1., outline)
        .matched(id.to_owned())
        .transition(no_presence())
        .motion(SNAPPY)
}

/// The selection is subordinate to the focused search well. Without a field,
/// the list itself carries the keyboard focus outline.
pub fn list_highlight(id: &str, destructive: bool, search_focused: bool) -> El {
    let tone = selection(destructive).1;
    let background = highlight(id, 8., destructive);
    if search_focused {
        background.border(1., tone.alpha(0.32))
    } else {
        background.border(1.5, tone)
    }
}

/// The characters of `label` a search matched (`highlights`, byte ranges), heavier than the
/// rest and in a tone that keeps 4.5:1 on the row: the accent's, or `DANGER`'s on a
/// destructive row, each moved toward `INK` where the palette needs it. A selected destructive
/// row keeps them in `INK`, as its label is, and a disabled row in `MUTED`. Ranges that are
/// not whole characters of `label` are left out.
pub fn match_spans(
    label: &str,
    highlights: &[std::ops::Range<usize>],
    enabled: bool,
    danger: bool,
    selected: bool,
) -> Vec<Span> {
    let p = palette();
    let (weight, color) = match (enabled, danger, selected) {
        (false, ..) => (600., p.muted_on_popover),
        (true, false, false) => (620., p.match_ink),
        (true, false, true) => (700., p.match_ink_selected),
        (true, true, false) => (620., p.match_danger),
        (true, true, true) => (700., p.match_danger_selected),
    };
    highlights
        .iter()
        .filter(|r| {
            r.start < r.end
                && r.end <= label.len()
                && label.is_char_boundary(r.start)
                && label.is_char_boundary(r.end)
        })
        .map(|r| Span::new(r.start, r.end).weight(weight).color(rgb(color)))
        .collect()
}

/// A list row. The keyboard highlight follows the pointer, so exactly one row is lit.
pub fn list_row(
    r: Row<'_>,
    index: usize,
    on_press: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    // A destructive label is `DANGER` until its row is selected: there the tint and outline
    // carry the colour and the label stays `INK`, which `DANGER` on its own tint cannot match
    // for contrast.
    let fg = rgb(if !r.enabled {
        muted_on_popover()
    } else if r.danger && !r.selected {
        danger_on_popover()
    } else {
        ink()
    });
    let secondary = if r.selected {
        muted_on_selected()
    } else {
        muted_on_popover()
    };
    let detail = rgb(match r.activity.map(|a| a.tone).or(r.tone) {
        Some(tone) => activity_ink(tone, secondary),
        None if r.selected && r.danger => ink(),
        None => secondary,
    });
    let hint = format!("{}:keys", r.key);
    // Terminal themes put a check, swatch, label and palette name on one line.
    let (padding, gap) = if r.surface == "themes" {
        (5., 4.)
    } else {
        (9., 8.)
    };
    let mut e = row()
        .key(r.key)
        .role("menuitem")
        // The highlighted row is what assistive technology announces: an activity word
        // is part of that, where a hint is not.
        .label(
            if (r.activity.is_some() || r.tone.is_some()) && !r.detail.is_empty() {
                format!("{}, {}", r.label, r.detail)
            } else {
                r.label.to_owned()
            },
        )
        .w_full()
        .h(r.height)
        .px(padding)
        .gap(gap)
        .center_y()
        .help_when_truncated(if r.detail.is_empty() {
            r.label.to_owned()
        } else {
            format!("{} · {}", r.label, r.detail)
        });
    // The highlight's slot is always there, so the row's other children keep their places
    // (and don't animate) as it comes and goes.
    e = e.child(if r.selected {
        list_highlight(&format!("sel:{}", r.surface), r.danger, r.search_focused)
    } else {
        el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
    });
    let fonts = r.surface == "fonts";
    if r.enabled && (fonts || r.surface == "activity") {
        use super::panel::PanelKind;
        // Regrouping Activity or resizing the font picker can scroll another row
        // under a parked pointer. Only a free move takes the keyboard selection.
        e = e
            .cursor(Cursor::Pointer)
            .on_pointer_move_local(move |s: &mut Workspace, p, tx| {
                if !p.pressing
                    && !p.touch()
                    && !s.rearrange.holding()
                    && s.drop_hover.is_none()
                    && let Some(panel) = &mut s.panel
                    && matches!(
                        (fonts, &panel.kind),
                        (true, PanelKind::Fonts(_)) | (false, PanelKind::Activity)
                    )
                    && panel.selected != index
                {
                    panel.selected = index;
                    panel.row = None;
                } else {
                    tx.live_only();
                }
            })
            .on_press(on_press);
    } else if r.enabled {
        let hover_select = r.hover_select;
        e = e
            .cursor(Cursor::Pointer)
            .on_hover(move |s: &mut Workspace| {
                // A row the pointer holds keeps the highlight until it is let go.
                if s.rearrange.holding() {
                    return;
                }
                if let Some(select) = hover_select {
                    select(s, index);
                } else if let Some(p) = &mut s.panel {
                    // The pointer owns the selection from here, even when it lands on the row
                    // the keyboard already had: its remembered row must not outlive it and
                    // claim a later row at the same index.
                    p.selected = index;
                    p.row = None;
                }
            })
            .on_press(on_press);
    }
    if let Some(current) = r.check {
        e = e.child(el().w(14.).center().child(if current {
            glyph(&CHECK, 14., rgb(accent()))
        } else {
            el()
        }));
    }
    if let Some(program) = r.program {
        e = e.child(program_tile(program, SESSION_TILE));
    }
    if let Some(activity) = r.activity {
        e = e.child(program_glyph(activity.icon, 15., rgb(secondary)));
    }
    e = e.children(r.leading);
    if let Some(row_icon) = r.icon {
        e = e.child(el().size(15., 15.).center().child(glyph(
            row_icon,
            15.,
            rgb(if r.selected { ink() } else { muted() }),
        )));
    }
    let has_subtitle = r.subtitle.is_some_and(|s| !s.is_empty());
    let label = text(r.label.to_owned())
        .font(if r.selected { medium(13.) } else { ui(13.) })
        .color(fg)
        .spans(match_spans(
            r.label,
            r.highlights,
            r.enabled,
            r.danger,
            r.selected,
        ))
        .truncate();
    let (label, columns) = match r.columns {
        // A box as wide as the label, so the row never shrinks it; the label is cut only
        // once it reaches the box's limit.
        Some((columns, limit)) => (
            row()
                .max_w(limit)
                .child(label.help_when_truncated(r.label.to_owned())),
            Some(columns),
        ),
        None if r.activity.is_some() || has_subtitle => (label.w_full().shrink(), None),
        None => (label.grow(1.).shrink(), None),
    };
    e =
        e.child(if let Some(activity) = r.activity {
            col().grow(1.).shrink().min_w(0.).child(label).children(
                (!activity.place.is_empty()).then(|| {
                    text(activity.place.clone())
                        .font(ui(11.))
                        .color(rgb(secondary))
                        .truncate()
                        .help_when_truncated(activity.place.clone())
                }),
            )
        } else if let Some(subtitle) = r.subtitle.filter(|s| !s.is_empty()) {
            col().grow(1.).shrink().min_w(0.).child(label).child(
                text(subtitle.to_owned())
                    .font(ui(11.))
                    .color(rgb(secondary))
                    .truncate()
                    .help_when_truncated(subtitle.to_owned()),
            )
        } else {
            label
        });
    let has_actions = r.actions.is_some();
    match r.actions.filter(|_| r.selected) {
        Some(actions) => {
            // A hint gives way to the actions; an activity word is news and stays.
            if r.tone.is_some() && !r.detail.is_empty() {
                e = e.child(text(r.detail.to_owned()).font(medium(11.)).color(detail));
            }
            e.child(actions)
                .child(el().pin(Some(0.), Some(0.), Some(0.), Some(0.)))
        }
        None => {
            let trailing = match columns {
                Some(columns) => columns,
                // A word keeps its place when the row's actions come and go: the room
                // they take, less the chevron column and one gap.
                None if r.keys.is_empty() && r.tone.is_some() && has_actions => row()
                    .gap(8.)
                    .center_y()
                    .child(text(r.detail.to_owned()).font(medium(11.)).color(detail))
                    .child(el().w(r.actions_width - CHEVRON_COLUMN - 8.)),
                None if r.keys.is_empty() && r.detail.is_empty() && r.activity.is_none() => {
                    return e.children(r.chevron.map(|show| chevron(show, detail)));
                }
                None if r.keys.is_empty() => {
                    let mut state = text(r.detail.to_owned()).font(ui(11.)).color(detail);
                    if let Some(max_w) = r.detail_max_w {
                        state = if matches!(r.surface, "hosts" | "switch-host") {
                            state.truncate_middle()
                        } else {
                            state.truncate()
                        }
                        .max_w(max_w)
                        .help_when_truncated(r.detail.to_owned());
                    }
                    if let Some(time) = r.activity.and_then(|a| a.elapsed.as_ref()) {
                        col().items_end().child(state).child(
                            text(time.text.clone())
                                .font(ui(11.))
                                // As the place line under the title does on the selection.
                                .color(rgb(secondary))
                                .label(time.label.clone())
                                .help(time.label.clone()),
                        )
                    } else {
                        state
                    }
                }
                // An unavailable row's keys recede with its label.
                None => {
                    keycaps(r.keys, r.selected)
                        .key(hint)
                        .opacity(if r.enabled { 1. } else { 0.5 })
                }
            };
            e.child(trailing)
                .children(r.chevron.map(|show| chevron(show, detail)))
        }
    }
}

fn chevron(show: bool, detail: Color) -> El {
    el().w(CHEVRON_COLUMN)
        .children(show.then(|| glyph(&RIGHT, 13., detail)))
}

/// A small icon button inside a list row: pressing it never presses the row.
pub fn row_action(
    key: String,
    icon: &'static Icon,
    help: &str,
    on_press: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .transition(no_presence())
        .role("button")
        .label(help.to_owned())
        .help(help.to_owned())
        .size(26., 26.)
        .center()
        .radius(6.)
        .fill(tint(0.06))
        .hover(tint(0.12))
        .press(tint(0.14))
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .on_press(on_press)
        .child(glyph(icon, 13., rgb(muted_on_selected())))
}

/// A list's scroll thumb and its direction-aware hint, both driven from the scroll offset
/// without rebuilding the view.
#[derive(Clone)]
pub struct ScrollFx {
    pub thumb: Live<[f32; 4]>,
    pub hint: LiveText,
}
impl Default for ScrollFx {
    fn default() -> Self {
        Self {
            thumb: Live::new([0.; 4]),
            hint: LiveText::new(""),
        }
    }
}

impl ScrollFx {
    /// Track an auto-sized viewport. A positive inset puts the thumb inside
    /// the right edge; a negative one moves it into an outside gutter.
    pub fn auto_thumb(&self, inset: f32, width: f32) -> impl Fn(ScrollPos) + 'static {
        let thumb = self.thumb.clone();
        move |at| {
            let [w, h] = at.viewport;
            let max = at.max[1];
            if max < 1. {
                thumb.set([0.; 4]);
            } else {
                let length = (h * h / (h + max)).max(16.).min(h);
                thumb.set([
                    w - inset - width,
                    (h - length) * at.offset[1] / max,
                    width,
                    length,
                ]);
            }
        }
    }

    pub fn watch(
        &self,
        width: f32,
        viewport: f32,
        hint: impl Fn(f32, f32) -> String + 'static,
    ) -> impl Fn(ScrollPos) + 'static {
        let (thumb, label) = (self.thumb.clone(), self.hint.clone());
        move |p: ScrollPos| {
            let content = viewport + p.max[1];
            let h = (viewport * viewport / content.max(1.))
                .max(16.)
                .min(viewport);
            let y = if p.max[1] > 0. {
                p.offset[1] / p.max[1] * (viewport - h)
            } else {
                0.
            };
            thumb.set([width - 6., y, 4., h]);
            label.set(hint(p.offset[1], p.max[1]));
        }
    }

    pub fn thumb_el(&self) -> El {
        el().absolute(0., 0.)
            .size(4., 16.)
            .radius(2.)
            .fill(tint(0.22))
            .live_rect(&self.thumb)
    }

    pub fn hint_el(&self) -> El {
        self.hint_with_ink(muted_on_popover())
    }

    pub fn hint_with_ink(&self, ink: u32) -> El {
        row().h(24.).px(12.).center_y().child(
            text("More sessions and hosts below")
                .live_text(&self.hint)
                .font(ui(11.))
                .color(rgb(ink))
                .truncate()
                .shrink()
                .min_w(0.)
                .grow(1.),
        )
    }
}

/// The trouble word for a disconnected host: "Paused" while it waits for Retry, else `word`.
pub(super) fn offline_word(
    model: &rex_rune::connection::HostModel,
    word: &'static str,
) -> &'static str {
    if model.awaits_retry() { "Paused" } else { word }
}
