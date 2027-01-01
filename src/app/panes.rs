//! The pane area: server-placed terminals, flush inside workspace slots, each with a header
//! (its program's glyph, label, activity, exception pill and the pane's buttons), drag handles
//! in the gutters, and empty states. A tab with a single pane draws it edge to edge instead.
//! Compact density removes card decorations and gaps from tiled panes. Where a header is,
//! and whether it is a row or floats over the terminal, is `pane_header`'s to say.
//! Cards spring when the layout changes; the terminal grid inside never animates.
use super::{
    activity::{PaneProgram, pane_activity, progress_bar, tab_progress, tab_word},
    dialogs::Toasts,
    drag, find, floating_drag, pane_focus,
    pane_header::{self, Placement, full_bleed},
    panel::{Form, Intent, PanelKind},
    slots::{SlotCtx, SlotDrag, SlotState},
    tab_icons,
    term::{self, CursorLook, GridLook, Metrics, MouseGesture},
    theme::*,
    widgets::{Pill, glyph, offline_word, pill},
    workspace::{DividerDrag, Workspace},
};
use rex_rune::{
    connection::{
        Command,
        block_ui::{BlockUi, BlockUiExt, availability_detail, is_unavailable},
    },
    layers, layout,
    settings::{PaneDensity, PaneHeader},
    terminal::selection::Phase as SelectionPhase,
};
use rexrs::api::session::{LayerBlock, Window};
use rune::{Cursor, El, Phase, PointerButton, PointerEvent, Tx, WheelEvent, col, el, row, text};
use std::borrow::Cow;

/// The area cards are laid out in, in the pane area's own points.
pub(super) fn inner(s: &Workspace) -> [f32; 4] {
    inner_in(s, s.area)
}

fn inner_in(s: &Workspace, area: [f32; 4]) -> [f32; 4] {
    let [_, _, aw, ah] = area;
    if s.settings.pane_density == PaneDensity::Compact {
        return [0., 0., aw, ah];
    }
    [
        PANE_MARGIN,
        PANE_MARGIN,
        (aw - 2. * PANE_MARGIN).max(0.),
        (ah - 2. * PANE_MARGIN).max(0.),
    ]
}

/// A placement's card rect: its share of the inner area, inset by half a gutter wherever it
/// meets another card.
pub fn card_rect(s: &Workspace, rect: [f64; 4]) -> [f32; 4] {
    card_rect_in(s, s.area, rect)
}

fn card_rect_in(s: &Workspace, area: [f32; 4], rect: [f64; 4]) -> [f32; 4] {
    let [ix, iy, iw, ih] = inner_in(s, area);
    let [x, y, w, h] = rect;
    let half = if s.settings.pane_density == PaneDensity::Compact {
        0.
    } else {
        GUTTER / 2.
    };
    let (l, t) = (x > 1e-6, y > 1e-6);
    let (r, b) = (x + w < 1. - 1e-6, y + h < 1. - 1e-6);
    let mut c = [
        ix + x as f32 * iw,
        iy + y as f32 * ih,
        w as f32 * iw,
        h as f32 * ih,
    ];
    if l {
        c[0] += half;
        c[2] -= half;
    }
    if t {
        c[1] += half;
        c[3] -= half;
    }
    if r {
        c[2] -= half;
    }
    if b {
        c[3] -= half;
    }
    c[2] = c[2].max(0.);
    c[3] = c[3].max(0.);
    c
}

/// A workspace slot already supplies the outer frame. Only its tiled layer
/// docks against that frame. Floating cards still use their sizing and grips.
pub(super) fn flush(s: &Workspace, window: &Window, layer: usize) -> bool {
    s.slots.in_workspace() && !layers::floating(&window.layers[layer])
}

pub(super) fn placement_rect(
    s: &Workspace,
    area: [f32; 4],
    window: &Window,
    placement: &layout::Placement,
) -> [f32; 4] {
    if flush(s, window, placement.layer_index) {
        let [x, y, w, h] = placement.rect;
        [
            x as f32 * area[2],
            y as f32 * area[3],
            w as f32 * area[2],
            h as f32 * area[3],
        ]
    } else {
        card_rect_in(s, area, placement.rect)
    }
}

enum CardState {
    Focused,
    Target,
    Plain,
}

fn window_block<'a>(window: &'a Window, block: &str) -> Option<&'a LayerBlock> {
    window
        .layers
        .iter()
        .flat_map(|layer| &layer.blocks)
        .find(|b| b.block_id.as_deref() == Some(block))
}

/// A centered message in a pane that has no terminal grid to draw yet.
fn pane_message(block: &str, kind: &str, title: &str, detail: Option<String>) -> El {
    col()
        .key(format!("{kind}:{block}"))
        .grow(1.)
        .center()
        .gap(4.)
        .child(text(title).font(ui(13.)).color(rgb(muted())))
        .children(detail.map(|detail| {
            text(detail.clone())
                .font(ui(11.))
                .color(rgb(muted()))
                .max_w(360.)
                .center()
                .help(detail)
        }))
}

/// Return the header, any Retry below it and the horizontal span of its visible controls.
#[allow(clippy::too_many_arguments)]
fn header(
    s: &Workspace,
    cx: SlotCtx<'_>,
    window: &Window,
    block: &str,
    [width, height]: [f32; 2],
    (focused, faded): (bool, bool),
    m: &Metrics,
    lead: f32,
) -> (El, Option<El>, Option<[f32; 2]>) {
    let label = pane_name_in(s, cx, window, block);
    let activity = pane_activity(cx.model, block);
    let word = pane_word_of(s, cx.model, block);
    let chip = pane_header::zoomed_chip(cx, window, block);
    let id = block.to_owned();
    let menu_id = block.to_owned();
    let fade = pane_header::header_fades(s, focused, faded);
    let name_color = if focused { ink() } else { muted() };
    let count = pane_header::buttons(width);
    let actions = pane_header::action_width(count);
    let mut strip = strip_in(s, cx, block, width, m);
    let measure = |retry| {
        pane_header::extras(
            word.as_ref().map(|(word, _)| word.as_ref()),
            chip.is_some(),
            retry,
            width,
        )
    };
    let mut extras = measure(strip.is_some());
    let below = if strip.is_some() && pane_header::retry_below(width, lead, extras) {
        extras = measure(false);
        strip.take()
    } else {
        None
    };
    // The toolbar already shows Copy. Never let the second cue crowd out
    // a button or the last few letters of the name.
    let copying = cx.focused
        && s.copy_mode_on(&cx.key(block))
        && width >= lead + actions + pane_header::HEADER_TAIL + extras + 40. + 48.;
    let extras = extras + if copying { 48. } else { 0. };
    let tight = width < lead + actions + pane_header::HEADER_TAIL + extras + 40.;
    // At the split limit even the pads and two tight gaps can push Close out.
    let (lead, gap, tail) = if pane_header::retry_below(width, lead, 0.) {
        (
            0.,
            0.,
            ((width - actions) / 2.).clamp(0., pane_header::HEADER_TAIL),
        )
    } else {
        (
            lead,
            if tight { 2. } else { pane_header::HEADER_GAP },
            pane_header::HEADER_TAIL,
        )
    };
    let slot = cx.id;
    let key = cx.key(block);
    let h = row()
        .key(format!("pane-header:{block}"))
        .hover_group()
        .w_full()
        .h(height)
        // On a card the glyph clears the corner; edge to edge it lines up with the
        // terminal's text under it, and the name follows it.
        .pl(lead)
        // The trailing buttons stay clear of the card's 12 pt corner, where a hover fill
        // 4 pt from the edge all but touched the curve of the border.
        .pr(tail)
        .gap(gap)
        .center_y()
        .preserve_focus_on_press(true);
    let h = pane_header::watch(h, cx, block);
    let touch_hide = s.settings.pane_header == PaneHeader::OnHover && s.header_reveal.pinned;
    let h = if cx.focused
        && let Some((host_id, layer_id)) = floating_drag::draggable_header(s, window, block)
    {
        // Clicks under the drag slop still focus the pane on release; drags send only
        // `ResizeLayer` and never fire an accidental focus press on a horizontal move.
        let h = floating_drag::attach_drag(h, host_id, layer_id, id, layers::Grip::Move);
        if touch_hide {
            h.on_press(|s: &mut Workspace, tx: &mut Tx| {
                if tx.touch_tap() {
                    s.header_reveal.pinned = false;
                }
            })
        } else {
            h
        }
    } else {
        let h = if cx.focused
            && drag::tiled_split(window)
            && layers::layer_of(window, block).is_some_and(|layer| layer.kind == "tiled")
            && let Some(window) = &window.window_id
        {
            let item = drag::Item::Pane(cx.host_id, window.clone(), id.clone());
            let h = if s.rearrange.dimmed(&item) {
                h.opacity(drag::DIM)
            } else {
                h
            };
            drag::attach(h, item)
        } else {
            h
        };
        h.on_press(move |s: &mut Workspace, tx: &mut Tx| {
            if let Some(slot) = slot {
                s.focus_slot(slot, tx);
            }
            if touch_hide && tx.touch_tap() {
                s.header_reveal.pinned = false;
            }
            s.clear_focus_history_walk();
            if s.focused_key().as_ref() != Some(&key) {
                s.exit_copy_mode();
                s.focus_terminal(&key);
            }
            tx.blur();
        })
    }
    .on_secondary_press(move |s: &mut Workspace, p, tx| {
        if let Some(slot) = slot {
            s.focus_slot(slot, tx);
        }
        s.pane_menu(menu_id.clone(), Some((p.x, p.y)))
    });
    // The pane's own program before its name, as the title row draws the lone pane's: the
    // tab glyph rule, lit with its pane, and faded with the name where headers fade. The
    // glyph is decided from the room the row will have: its pads and gaps, the buttons it
    // draws, and the word, chip and reconnecting strip beside the name. A header too narrow
    // for all of them keeps its name and buttons instead, where the glyph would push Close out
    // of the pane or Retry over the buttons.
    let h = if pane_header::glyph_fits(width, lead, count, extras) {
        let icons = tab_icons::icons_of(
            &[PaneProgram::of(cx.model, block)],
            s.settings.interface.tab_icon_count.min(1),
        );
        tab_icons::append_restoring(
            h,
            &format!("pane-icon:{block}"),
            &icons,
            focused,
            s.settings.interface.tab_icon_color,
            fade,
        )
    } else {
        h
    }
    .child(
        text(label.clone())
            .key(format!("pane-name:{block}"))
            .font(medium(11.5))
            .color(rgb(if fade {
                palette().header_muted_faded
            } else {
                name_color
            }))
            .group_color(rgb(name_color))
            .truncate()
            .help_when_truncated(label)
            .shrink(),
    );
    let h = match chip {
        Some(chip) => h.child(chip),
        None => h,
    };
    let h = h.children(copying.then(|| copy_tag(block)));
    // At the split minimum even a zero-width name may not leave a whole
    // status word. Keep its full accessible text and the buttons in bounds.
    let h = match &word {
        Some(word) if pane_header::retry_below(width, lead, extras) => h.child(
            pane_word_el(cx.model, block, word, 11.5)
                .min_w(0.)
                .shrink()
                .truncate()
                .help_when_truncated(word.0.to_string()),
        ),
        Some(word) => h.child(pane_word_el(cx.model, block, word, 11.5)),
        None => h,
    }
    .child(el().grow(1.));
    let end = width - tail;
    let start = end - actions;
    let visible = focused || pane_header::revealed(s, cx, block, false);
    let controls = if strip.is_some() {
        Some([
            start - gap - pane_header::retry_width(),
            if visible { end } else { start - gap },
        ])
    } else {
        visible.then_some([start, end])
    };
    let h = match strip {
        Some(strip) => h.child(strip),
        None => h,
    };
    let h = match tab_progress(&activity).filter(|_| s.settings.notifications.show_in_tabs) {
        Some(progress) => h.child(
            progress_bar(format!("pane-progress:{block}"), progress, lead)
                .pin(Some(lead), None, Some(actions + tail + gap), Some(0.))
                .inert(),
        ),
        None => h,
    };
    let h = h.child(pane_header::actions_in(
        s,
        cx,
        window,
        block,
        width,
        (focused, faded),
    ));
    (h, below, controls)
}

fn copy_tag(block: &str) -> El {
    el().key(format!("pane-copy:{block}"))
        .h(18.)
        .px(6.)
        .center()
        .radius(6.)
        .fill(tint(KEYCAP_FILL))
        .child(text("Copy").font(medium(10.5)).color(rgb(keycap_ink())))
}

fn pane_name_in(s: &Workspace, cx: SlotCtx<'_>, window: &Window, block: &str) -> String {
    if cx.id.is_none() {
        return s.pane_name(block);
    }
    window_block(window, block).map_or_else(
        || "Terminal".into(),
        |b| super::activity::pane_name(cx.model, b, s.generated_titles()),
    )
}

/// The tab's words for this pane alone, at `size`; Done and Bell stay with the tab, which
/// they latch.
pub(super) fn pane_word(s: &Workspace, block: &str, size: f32) -> Option<El> {
    let word = pane_word_of(s, s.model(), block)?;
    Some(pane_word_el(s.model(), block, &word, size))
}

/// The word this pane's header draws beside its name, with its colour, when **Show activity in
/// tabs** shows words at all.
pub(super) fn pane_word_of(
    s: &Workspace,
    model: &rex_rune::connection::HostModel,
    block: &str,
) -> Option<(Cow<'static, str>, u32)> {
    tab_word(&pane_activity(model, block), false, false)
        .filter(|_| s.settings.notifications.show_in_tabs)
}

/// That word as an element, with the program's message as its tooltip.
fn pane_word_el(
    model: &rex_rune::connection::HostModel,
    block: &str,
    (word, colour): &(Cow<'static, str>, u32),
    size: f32,
) -> El {
    let w = text(word.clone())
        .key(format!("pane-word:{block}"))
        .font(medium(size))
        .color(rgb(chip_ink(*colour)));
    match pane_activity(model, block).msg.clone() {
        Some(msg) => w.help(msg),
        None => w,
    }
}

/// The exception strip for a pane that is reconnecting, with its Retry action.
pub(super) fn strip(s: &Workspace, block: &str, width: f32, m: &Metrics) -> Option<El> {
    strip_in(s, s.slot_ctx(None)?, block, width, m)
}

fn strip_in(s: &Workspace, cx: SlotCtx<'_>, block: &str, width: f32, m: &Metrics) -> Option<El> {
    let key = cx.key(block);
    let slot = cx.id;
    let t = s.terminals.get(&key)?;
    let status = t.status();
    if status.live {
        return None;
    }
    let availability = cx
        .window
        .and_then(|window| window_block(window, block))
        .and_then(|b| b.availability.as_ref());
    let tone = rgb(palette().warning_on_chip);
    // The server brings the block back by itself. There is no Retry: a new stream would be
    // refused, and it would drop one that may still be good.
    if cx.model.connected
        && let Some(a) = availability
    {
        let (short, reason) = if is_unavailable(a) {
            ("Unavailable", "Block unavailable · input paused")
        } else {
            ("Starting", "Starting block · input paused")
        };
        let help = match availability_detail(a) {
            Some(detail) => format!("{reason} · {detail}"),
            None => reason.to_owned(),
        };
        let words = if width < 360. { short } else { reason };
        return Some(
            row().key("strip").center_y().shrink().min_w(0.).child(
                text(words)
                    .font(medium(11.5))
                    .color(tone)
                    .help(help)
                    .truncate()
                    .shrink(),
            ),
        );
    }
    let hidden = t.hidden_rows(m.cell);
    let mut reason = if cx.model.awaits_retry() {
        "Automatic retries paused · input paused"
    } else {
        "Reconnecting · input paused"
    }
    .to_owned();
    if hidden > 0 {
        reason.push_str(&format!(
            " · {hidden} row{} hidden",
            if hidden == 1 { "" } else { "s" }
        ));
    }
    let help = if cx.model.awaits_retry() {
        format!("{reason} · {}", cx.model.status_line())
    } else if status.status.is_empty() {
        reason.clone()
    } else {
        format!("{reason} · {}", status.status)
    };
    let retry = row()
        .key(format!("strip-action:{block}"))
        .role("button")
        .label(format!("Retry · {help}"))
        .help(help.clone())
        .h(22.)
        .px(10.)
        .center()
        .radius(6.)
        .fill(rgb(warning()).alpha(0.12))
        .border(1., rgb(warning()).alpha(0.38))
        .hover(rgb(warning()).alpha(0.18))
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .on_press(move |s: &mut Workspace, tx: &mut Tx| {
            if let Some(slot) = slot {
                s.focus_slot(slot, tx);
            }
            s.terminal_command(&key, Command::Reconnect);
            tx.blur();
        })
        .child(text("Retry").font(medium(11.5)).color(tone));
    if width < 260. {
        return Some(retry);
    }
    let strip = row().key("strip").gap(8.).center_y();
    let detail = |label| text(label).font(medium(11.5)).color(tone).help(help);
    // The compact status fits in the reserved space. Only the longer
    // explanation competes with the pane name for the remaining width.
    let strip = if width < 360. {
        strip.child(detail("Offline".to_owned()))
    } else {
        strip
            .shrink()
            .min_w(0.)
            .child(detail(reason).truncate().shrink())
    };
    Some(strip.child(retry))
}

pub(super) fn outlines(s: &Workspace, window: &Window, flat: bool) -> bool {
    s.settings.highlights_active_pane() && (!flat || layout::placements(window, None).0.len() > 1)
}

/// `card_bleed` fills the pane area. Compact density also draws flat, at its own bounds.
/// `faded` is whether Fade inactive panes dims this pane, decided once for its slot.
#[allow(clippy::too_many_arguments)]
fn pane_card(
    s: &Workspace,
    cx: SlotCtx<'_>,
    window: &Window,
    block: &str,
    rect: [f32; 4],
    m: &Metrics,
    state: CardState,
    input: bool,
    card_bleed: bool,
    faded: bool,
    toasts: &mut Option<Toasts>,
) -> (El, Option<[f32; 2]>) {
    let floating = layers::layer_of(window, block).is_some_and(layers::floating);
    let translucent = s.background_opacity() < 1.0 && !floating;
    let flat = card_bleed || cx.id.is_some() && !floating;
    let compact = s.settings.pane_density == PaneDensity::Compact;
    let bleed = !floating && (flat || compact);
    let radius = if bleed { 0. } else { floating_drag::radius(s) };
    let height = if cx.id.is_some() && !floating {
        TILE_HEADER
    } else {
        CARD_HEADER
    };
    let lead = pane_header::lead(s, flat);
    let key = cx.key(block);
    let slot = cx.id;
    // The search field has the terminal's top-right corner, so nothing floats over it.
    let searching = cx.focused && s.terminals.get(&key).is_some_and(|t| t.search.is_some());
    let placement = match pane_header::placement_in(s, cx, window, block) {
        Placement::Floating if searching && (!cx.focused || s.grabbed_header() != Some(block)) => {
            Placement::None
        }
        placement => placement,
    };
    let headed = placement == Placement::Row;
    if let Some(stack) = toasts
        && matches!(placement, Placement::Row | Placement::Floating)
    {
        let edge = if placement == Placement::Floating && !bleed {
            1.
        } else {
            0.
        };
        stack.avoid([
            cx.area[0] + rect[0],
            cx.area[1] + rect[1] + pane_header::clearance_in(cx.area, rect) + edge,
            rect[2],
            height,
        ]);
    }
    let id = block.to_owned();
    let (drop_id, hover_id) = (block.to_owned(), key.clone());
    let focused = matches!(state, CardState::Focused);
    let mut c = col()
        .key(format!("pane:{block}"))
        .absolute(rect[0], rect[1])
        .size(rect[2], rect[3])
        .motion(SNAPPY)
        // Cards appear and leave at once (a tab or session switch never crossfades terminals);
        // only a card that stays springs to its new place.
        .transition(no_presence())
        .on_secondary_press(move |s: &mut Workspace, p, tx| {
            if let Some(slot) = slot {
                s.focus_slot(slot, tx);
            }
            s.pane_menu(id.clone(), Some((p.x, p.y)))
        })
        .on_drop_hover(move |s: &mut Workspace, inside, _| {
            if inside && !s.in_copy_mode() {
                s.drop_hover = Some(hover_id.clone());
            } else if s.drop_hover.as_ref() == Some(&hover_id) {
                s.drop_hover = None;
            }
        })
        .on_drop_files(move |s: &mut Workspace, paths, tx| {
            if let Some(slot) = slot {
                s.focus_slot(slot, tx);
            }
            s.drop_hover = None;
            s.drop_files(&drop_id, paths);
        });
    if !translucent {
        c = c.fill(rgb(card()));
    } else if card() != ground() {
        c = c.child(
            el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
                .fill(rgb(card()))
                .blend_mode(rune::BlendMode::SrcAtop)
                .instant_changes()
                .motion(STILL)
                .inert(),
        );
    }
    let top = pane_header::clearance_in(cx.area, rect);
    let reveal = s.settings.pane_header == PaneHeader::OnHover && !searching;
    if reveal {
        // A tap in the padding outside the grid also reaches the band.
        c = c.on_press(move |s: &mut Workspace, tx: &mut Tx| {
            if let Some(slot) = slot {
                s.focus_slot(slot, tx);
            }
            pane_header::touch_reveal(s, tx, top, 0.);
        });
    }
    // Only the slot with the keyboard follows the pointer; another slot's panes wait for a
    // click, which focuses their slot first.
    if cx.focused {
        c = pane_focus::follow(s, c, key.clone());
    }
    // Flush tiled outlines come after the slot frame and the split dividers.
    let outlined = focused
        && s.window_focused
        && if floating {
            s.settings.interface.highlight_active_pane != Some(false)
        } else {
            slot.is_none() && outlines(s, window, bleed)
        };
    let ring = bleed && (outlined || s.drop_hover.as_ref() == Some(&key));
    let mut frame = None;
    if !bleed {
        let (weight, mut rim) = match state {
            CardState::Focused if outlined => (1., rgb(palette().focus_border)),
            CardState::Target => (1.5, rgb(accent())),
            _ if floating => (1., rgb(palette().floating_rim)),
            _ => (1., border_subtle()),
        };
        c = c.radius(radius).continuous_corners();
        if floating {
            if cx.focused
                && s.layer_drag.as_ref().is_some_and(|drag| {
                    drag.active
                        && layers::layer_of(window, block).and_then(|l| l.layer_id.as_ref())
                            == Some(&drag.target.layer)
                })
            {
                rim = rim.alpha(0.35);
            }
            // Rune clips the element's own shadow too. Only clip the contents.
            frame = Some(
                c.border(weight, rim)
                    .box_shadow(shadow(0., 12., 32., drop_shadow(0.45))),
            );
            c = col().w_full().h_full().clip_rounded(radius);
        } else {
            c = c.clip_rounded(radius).border(weight, rim);
        }
    }
    let clear = if headed { top } else { 0. };
    let mut controls = None;
    let (floating, retry) = match placement {
        Placement::Row | Placement::Floating => {
            let (row, retry, span) = header(
                s,
                cx,
                window,
                block,
                [rect[2], height],
                (input, faded),
                m,
                lead,
            );
            controls = span;
            if headed {
                if clear > 0. {
                    c = c.child(el().key("pane-header-clear").w_full().h(clear));
                }
                c = c.child(row);
                (None, retry)
            } else {
                (Some(pane_header::floating(row, radius, top)), retry)
            }
        }
        Placement::None => (None, strip_in(s, cx, block, rect[2], m)),
        Placement::Title if super::title_row::retry_floats(s) => {
            (None, strip_in(s, cx, block, rect[2], m))
        }
        Placement::Title | Placement::Slot => (None, None),
    };
    let c = match s.terminals.get(&key) {
        Some(t) => {
            let keyboard =
                input && s.window_focused && !t.search.as_ref().is_some_and(|edit| edit.focused);
            let cursor = if keyboard {
                CursorLook::Block
            } else {
                CursorLook::Hollow
            };
            let colors = s.term_colors();
            let look = GridLook {
                cursor: Some(cursor),
                cursor_force: s
                    .settings
                    .terminal
                    .cursor_force
                    .then(|| s.settings.terminal.cursor_style.shape()),
                blink_off: keyboard && s.cursor_blink.hides(&key),
                ime: (keyboard && !s.copy_mode_on(&key)).then(|| s.terminal_option_as_alt()),
                colors,
            };
            let (k1, k2, k3) = (key.clone(), key.clone(), key.clone());
            let (k4, k5, k6) = (key.clone(), key.clone(), key.clone());
            let menu_block = block.to_owned();
            let mut grid = el()
                .key(format!("grid:{block}"))
                .label({
                    // An untitled pane is already called "Terminal".
                    let name = pane_name_in(s, cx, window, block);
                    if name == "Terminal" {
                        name
                    } else {
                        format!("Terminal {name}")
                    }
                })
                .pin(Some(0.), Some(0.), Some(0.), Some(0.))
                // A program that tracks the mouse owns the pointer, as in Ghostty; a link under
                // Ctrl is the exception.
                .cursor(if t.link.is_some() {
                    Cursor::Pointer
                } else if t.tracking() {
                    Cursor::Default
                } else {
                    Cursor::Text
                });
            // Middle presses go to mouse-reporting programs, or opt-in PRIMARY paste.
            if t.tracking() || s.primary_selection() {
                grid = grid.pointer_buttons([PointerButton::Middle]);
            }
            if reveal && !s.in_copy_mode() {
                // Rune delivers the existing grid drag through Up first, then
                // reports a tap on the same target only if it was not a drag.
                let pad_y = s.settings.padding().1;
                grid = grid.on_press(move |s: &mut Workspace, tx: &mut Tx| {
                    pane_header::touch_reveal(s, tx, top, pad_y);
                });
            }
            let grid = grid
                // The terminal never animates: not its cells, colours or place, even while the
                // card around it springs. The card clips it.
                .instant_changes()
                .motion(STILL)
                .on_layout_tx(move |s: &mut Workspace, r, tx| {
                    let cell = s.metrics().cell;
                    let Some(t) = s.terminals.get_mut(&k1) else {
                        return;
                    };
                    // Moving the origin or changing unused cell slack needs no second
                    // view pass. Repeated padding steps otherwise consume Rune's layout
                    // feedback budget before the next whole row/column changes.
                    let old_grid = ((t.rect[2] / cell.0).floor(), t.visible_rows(cell));
                    let old_corner = t.find.corner;
                    t.rect = r;
                    t.resize_if_owner(cell);
                    let same_grid = old_grid == ((r[2] / cell.0).floor(), t.visible_rows(cell));
                    s.place_find(&k1);
                    if same_grid && s.terminals[&k1].find.corner == old_corner {
                        tx.live_only();
                    }
                })
                .on_drag(move |s: &mut Workspace, d, tx| {
                    if d.phase == Phase::Down
                        && let Some(slot) = slot
                    {
                        s.focus_slot(slot, tx);
                    }
                    let cell = s.metrics().cell;
                    let focused = s.focused_key().as_ref() == Some(&k2);
                    let copies = s.settings.terminal.copy_on_selection || s.primary_selection();
                    let button = match tx.button() {
                        PointerButton::Primary => "left",
                        PointerButton::Middle => "middle",
                        _ => return,
                    };
                    if d.phase == Phase::Down {
                        s.clear_focus_history_walk();
                    }
                    if s.in_copy_mode() {
                        if button == "middle" {
                            if let Some(t) = s.terminals.get_mut(&k2) {
                                t.primary_press = None;
                                t.mouse = None;
                            }
                            return;
                        }
                        if d.phase == Phase::Down {
                            let same_pane = s.copy_mode_on(&k2);
                            s.exit_copy_mode();
                            if !same_pane && !focused {
                                s.focus_terminal(&k2);
                            }
                            if let Some(t) = s.terminals.get_mut(&k2) {
                                t.mouse = None;
                                t.mouse_cell = Some(t.cell_at(d.x, d.y, cell));
                                t.pressed_link = None;
                                t.primary_press = None;
                                t.selecting = false;
                            }
                        }
                        return;
                    }
                    if d.phase == Phase::Down && !focused {
                        s.focus_terminal(&k2);
                    }
                    let Some(t) = s.terminals.get_mut(&k2) else {
                        return;
                    };
                    let mods = tx.mods();
                    let at = t.cell_at(d.x, d.y, cell);
                    if d.phase == Phase::Down {
                        t.primary_press =
                            (button == "middle" && !t.tracking()).then_some((d.x, d.y));
                        // Ctrl+click opens a link, even over a program that tracks the mouse.
                        t.pressed_link = None;
                        if button == "left"
                            && super::platform::keys::primary(mods)
                            && let Some((_, link)) = t.link_at(d.x, d.y, cell)
                        {
                            t.clear_selection();
                            t.mouse = None;
                            t.pressed_link = Some(link.uri);
                            return;
                        }
                        // Shift keeps local selection, as Ghostty and xterm do.
                        if t.tracking() && !mods.shift && t.status().live {
                            t.clear_selection();
                            t.mouse = Some(MouseGesture { button });
                            t.send_mouse("press", Some(button), at, mods);
                            return;
                        }
                        t.mouse = None;
                    }
                    // A Ctrl+press on a link opens it if released over the same link.
                    if let Some(uri) = &t.pressed_link {
                        if d.phase != Phase::Up {
                            tx.live_only();
                            return;
                        }
                        let same = t
                            .link_at(d.x, d.y, cell)
                            .is_some_and(|(_, l)| &l.uri == uri);
                        let uri = t.pressed_link.take().filter(|_| same);
                        if let Some(uri) = uri {
                            s.open_link(uri);
                        }
                        return;
                    }
                    if let Some(gesture) = t.mouse {
                        match d.phase {
                            Phase::Move => {
                                // The view reads nothing a forwarded drag changes.
                                tx.live_only();
                                if t.mouse_cell != Some(at) {
                                    t.send_mouse("motion", Some(gesture.button), at, mods)
                                }
                            }
                            Phase::Up => {
                                t.mouse = None;
                                t.send_mouse("release", Some(gesture.button), at, mods);
                            }
                            _ => {}
                        }
                        return;
                    }
                    if button != "left" {
                        if let Some((x, y)) = t.primary_press
                            && (d.x - x).hypot(d.y - y) > 3.
                        {
                            t.primary_press = None;
                        }
                        if d.phase == Phase::Up {
                            let paste = t.primary_press.take().is_some() && !t.tracking();
                            if paste {
                                s.paste_primary(&k2.1);
                            }
                        }
                        return;
                    }
                    // Focus loss cancels the gesture, including later motion and release.
                    if d.phase != Phase::Down && !t.selecting {
                        return;
                    }
                    let i = t.index(d.x, d.y, cell);
                    let phase = match d.phase {
                        Phase::Down => {
                            t.begin_selection(i, d.clicks);
                            SelectionPhase::Down(d.clicks)
                        }
                        Phase::Move => {
                            t.extend_selection(i);
                            SelectionPhase::Move
                        }
                        Phase::Up => SelectionPhase::Up,
                    };
                    t.selection_event(phase, d.x, d.y, cell);
                    if copies && d.phase == Phase::Up {
                        t.want_selected_text();
                    }
                })
                // Pointer motion with no button held: Ctrl shows the link under it, and programs
                // that track every move (1003) hear it (the server drops it for the others).
                // Only the focused pane reports it.
                .on_pointer_move_local(move |s: &mut Workspace, p: PointerEvent, tx: &mut Tx| {
                    let cell = s.metrics().cell;
                    let focused = s.focused_key().as_ref() == Some(&k4);
                    let in_copy = s.copy_mode_on(&k4);
                    let Some(t) = s.terminals.get_mut(&k4) else {
                        tx.live_only();
                        return;
                    };
                    if t.selecting {
                        tx.live_only();
                        return;
                    }
                    // Holding Ctrl shows the link a click would open.
                    let link = if super::platform::keys::primary(tx.mods()) {
                        t.link_at(p.x, p.y, cell)
                    } else {
                        None
                    };
                    let same = link.as_ref().map(|(_, l)| l) == t.link.as_ref().map(|(_, l)| l);
                    t.link = link;
                    if same {
                        tx.live_only();
                    }
                    let at = t.cell_at(p.x, p.y, cell);
                    if in_copy
                        || tx.mods().shift
                        || !focused
                        || t.mouse.is_some()
                        || !t.tracking()
                        || !t.status().live
                    {
                        if in_copy {
                            t.mouse_cell = Some(at);
                        }
                        return;
                    }
                    if t.mouse_cell != Some(at) {
                        t.send_mouse("motion", None, at, tx.mods());
                    }
                })
                .on_hover_change(move |s: &mut Workspace, inside: bool, _: &mut Tx| {
                    if !inside && let Some(t) = s.terminals.get_mut(&k6) {
                        t.link = None;
                    }
                })
                // Right-click opens the pane menu, even over a program that tracks the mouse;
                // Shift+right-click goes to such a program (sent on release, when Rune reports
                // it).
                .on_secondary_press_local(move |s: &mut Workspace, p: PointerEvent, tx: &mut Tx| {
                    if let Some(slot) = slot {
                        s.focus_slot(slot, tx);
                    }
                    s.clear_focus_history_walk();
                    let cell = s.metrics().cell;
                    let mods = tx.mods();
                    let focused = s.focused_key().as_ref() == Some(&k5);
                    if s.copy_mode_on(&k5) && mods.shift {
                        return;
                    }
                    if let Some(t) = s.terminals.get_mut(&k5)
                        && t.tracking()
                        && mods.shift
                        && t.status().live
                    {
                        if !focused {
                            s.exit_copy_mode();
                            s.focus_terminal(&k5);
                        }
                        if let Some(t) = s.terminals.get_mut(&k5) {
                            let at = t.cell_at(p.x, p.y, cell);
                            t.clear_selection();
                            t.send_mouse("press", Some("right"), at, mods);
                            t.send_mouse("release", Some("right"), at, mods);
                        }
                        return;
                    }
                    let w = p.window();
                    s.pane_menu(menu_block.clone(), Some((w.x, w.y)));
                })
                .on_wheel(move |s: &mut Workspace, e: WheelEvent, tx| {
                    let scale = if e.precise { s.ui_scale() } else { 1. };
                    let cell = s.metrics().cell;
                    let in_copy = s.copy_mode_on(&k3);
                    let lines = {
                        let Some(t) = s.terminals.get_mut(&k3) else {
                            return false;
                        };
                        t.scroll -= e.dy / (cell.1 * scale);
                        let lines = t.scroll.trunc();
                        if lines != 0. {
                            t.scroll -= lines;
                        }
                        lines
                    };
                    // Whether this turn changed what the view draws. A turn that only
                    // accumulates a sub-line delta, or forwards to the program, draws
                    // nothing new: its frame arrives with the program's output.
                    let mut visible = in_copy && lines != 0.;
                    if lines != 0. {
                        s.clear_focus_history_walk();
                        if in_copy {
                            s.copy_mode_scroll(lines as i32);
                        } else if let Some(t) = s.terminals.get_mut(&k3) {
                            let at = t.cell_at(e.x, e.y, cell);
                            let notice = t.notice.clone();
                            t.scroll_wheel(at, lines as i32, e.mods.shift);
                            visible = t.notice != notice;
                        }
                    }
                    if !visible {
                        tx.live_only();
                    }
                    true
                })
                .child(term::grid(&format!("g{block}"), t, m, look));
            let (pad_x, pad_y) = s.settings.padding();
            // The card draws a background of its own colour, edge included; any other sits
            // inside the card's border, never over it.
            let fill = t.body(&colors);
            // Keep each inset distinct: the find bar and its apron share the grid's
            // origin and available size, including a differently coloured body's border.
            let (edge, radius) = if bleed { (0., 0.) } else { (1., radius - 1.) };
            // Under a header row the fill starts square, at the row; with none it has the
            // card's top corners too and stays inside the top border.
            let (above, crown) = if headed { (0., 0.) } else { (edge, radius) };
            // An inactive pane's veil covers the terminal's fill and nothing of the card's
            // border: the fill's own box, or the card's inside where the card is the fill.
            let veil = faded.then(|| {
                let inset = if fill == card() {
                    [edge, above, edge, edge]
                } else {
                    [0.; 4]
                };
                let veil = pane_focus::veil(block, fill, inset, [crown, crown, radius, radius]);
                // Over a translucent background the veil fades what is drawn and leaves the
                // background's opacity as it is.
                if translucent {
                    veil.blend_mode(rune::BlendMode::SrcAtop)
                } else {
                    veil
                }
            });
            let (body, top, side, lead, foot) = if fill == card() {
                (col().w_full().px(pad_x).pb(pad_y), pad_y, pad_x, 0., pad_y)
            } else {
                let mut body = col()
                    .self_stretch()
                    .mx(edge)
                    .mb(edge)
                    .mt(above)
                    .px((pad_x - edge).max(0.))
                    .pb((pad_y - edge).max(0.))
                    .corners([crown, crown, radius, radius])
                    .continuous_corners();
                if translucent {
                    body = body.child(
                        el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
                            .corners([crown, crown, radius, radius])
                            .continuous_corners()
                            .fill(rgb(fill))
                            .blend_mode(rune::BlendMode::SrcAtop)
                            .instant_changes()
                            .motion(STILL)
                            .inert(),
                    );
                } else {
                    body = body.fill(rgb(fill));
                }
                (
                    body,
                    (pad_y - above).max(0.),
                    edge + (pad_x - edge).max(0.),
                    above,
                    edge + (pad_y - edge).max(0.),
                )
            };
            // The grid and Find share one layout box, but the bar is not a child
            // of the grid's pointer target and cannot send mouse input to a program.
            let content = el().grow(1.).w_full().min_h(0.).child(grid);
            let content = match t.search.as_ref().filter(|_| cx.focused) {
                Some(edit) => {
                    let above = if headed { height + clear } else { 0. } + lead + top;
                    let pane = find::Pane {
                        size: (
                            (rect[2] - 2. * side).max(0.),
                            (rect[3] - above - foot).max(0.),
                        ),
                        cell: m.cell,
                        lowered: retry.is_some(),
                    };
                    if let Some(stack) = toasts {
                        let [x, y, w, h] = pane.bar(t.find.corner);
                        stack.avoid([
                            cx.area[0] + rect[0] + side + x,
                            cx.area[1] + rect[1] + above + y,
                            w,
                            h,
                        ]);
                    }
                    content
                        .child(find::apron(
                            block,
                            t,
                            pane,
                            fill,
                            if translucent {
                                s.background_opacity()
                            } else {
                                1.
                            },
                        ))
                        .child(find::bar(s, block, &key, edit, t, pane))
                }
                None => content,
            };
            c.child(
                body.grow(1.)
                    .min_h(0.)
                    .pt(top)
                    .instant_changes()
                    .motion(STILL)
                    .child(content)
                    .children(veil),
            )
        }
        None => {
            let block_info = window_block(window, block);
            let availability = block_info.and_then(|b| b.availability.as_ref());
            let message = if !cx.model.connected {
                pane_message(block, "pane-waiting", "Waiting for host…", None)
            } else if block_info
                .is_some_and(|b| b.block_ui() == BlockUi::Unsupported && !b.may_be_terminal_ui())
            {
                let detail = availability
                    .and_then(availability_detail)
                    .unwrap_or_else(|| "Rex Rune can't display this block's interface yet.".into());
                pane_message(
                    block,
                    "pane-unsupported",
                    "Unsupported interface",
                    Some(detail),
                )
            } else if let Some(a) = availability {
                let title = if is_unavailable(a) {
                    "Block unavailable"
                } else {
                    "Starting block…"
                };
                pane_message(block, "pane-availability", title, availability_detail(a))
            } else {
                pane_message(block, "pane-opening", "Opening terminal…", None)
            };
            c.child(message)
        }
    };
    // Flat terminal backgrounds cover the card's own paint. Draw the cue over
    // them without adding an inset or changing the grid when focus moves.
    let c = if ring {
        c.child(
            el().key(format!("pane-outline:{block}"))
                .absolute(0., 0.)
                .size(rect[2], rect[3])
                .border(1., rgb(palette().focus_border))
                .inert()
                .motion(STILL),
        )
    } else {
        c
    };
    let c = if let Some(strip) = retry {
        let y = if matches!(placement, Placement::None | Placement::Title) {
            8.
        } else {
            top + height + 4.
        };
        if let Some(stack) = toasts {
            stack.avoid([
                cx.area[0] + rect[0],
                cx.area[1] + rect[1] + y,
                rect[2] - 12.,
                22.,
            ]);
        }
        c.child(strip.pin(None, Some(y), Some(12.), None))
    } else {
        c
    };
    let c = if reveal {
        // A hover band only sees its own target or descendants. The floating
        // header stays inside it so showing it does not report a hover leave.
        c.child(pane_header::reveal_band(key, top).children(floating))
    } else {
        c.children(floating)
    };
    let card = match frame {
        Some(frame) => frame.child(c),
        None => c,
    };
    (card, controls)
}

fn empty_in(s: &Workspace, cx: SlotCtx<'_>) -> El {
    if let Some(slot) = cx.id {
        let host = cx.host;
        let close = (Intent::CloseSlot(slot), "Close slot");
        let choose = (Intent::SlotPicker(slot), "Choose a session");
        let (title, detail, (action, label), second) =
            match s.slot_state(slot).unwrap_or(SlotState::Vacant) {
                SlotState::Offline => (
                    "Host unavailable",
                    cx.model.status_line(),
                    (Intent::RetryHost(host), "Retry connection"),
                    None,
                ),
                SlotState::Vacant => (
                    "Empty slot",
                    "Or drag one here from the sidebar.".to_owned(),
                    choose,
                    None,
                ),
                SlotState::Missing => {
                    let label = s
                        .slots
                        .get(slot)
                        .and_then(|slot| slot.saved.as_ref())
                        .map(|saved| {
                            if saved.label.is_empty() {
                                saved.session.clone()
                            } else {
                                saved.label.clone()
                            }
                        })
                        .unwrap_or_default();
                    (
                        "Session not found",
                        format!(
                            "\"{label}\" is no longer on {}.",
                            s.settings.hosts[host].label
                        ),
                        choose,
                        Some(close),
                    )
                }
                SlotState::Opening => ("Opening session…", String::new(), choose, None),
                SlotState::NoTabs | SlotState::Bound => (
                    "This session has no tabs",
                    String::new(),
                    (Intent::NewWindow, "New tab"),
                    None,
                ),
            };
        let setup = if s.can_start_ssh(host) {
            Some(("Start personal server…", Intent::StartSsh(host)))
        } else if s.can_install_ssh(host) {
            Some(("Install Rex on this host…", Intent::InstallSsh(host)))
        } else if s.can_check_key(host).is_some() {
            Some(("Check host key…", Intent::HostKey(host)))
        } else {
            None
        };
        return col()
            .key(format!("slot-empty:{}", slot.0))
            .w_full()
            .h_full()
            .center()
            .gap(6.)
            .child(
                text(title)
                    .font(medium(13.))
                    .color(rgb(ink()))
                    .truncate()
                    .max_w((cx.area[2] - 12.).max(0.)),
            )
            .children((!detail.is_empty() && cx.area[3] >= 100.).then(|| {
                text(detail.clone())
                    .font(ui(11.))
                    .color(rgb(muted()))
                    .truncate()
                    .max_w((cx.area[2] - 16.).max(0.))
                    .help(detail)
            }))
            .child(slot_button(
                "slot-empty-action".into(),
                label,
                move |s, tx| {
                    if matches!(action, Intent::NewWindow) {
                        s.focus_slot(slot, tx);
                    }
                    s.perform(action.clone(), tx);
                },
            ))
            .children(second.map(|(action, label)| {
                slot_button("slot-empty-close".into(), label, move |s, tx| {
                    s.perform(action.clone(), tx)
                })
            }))
            .children(setup.map(|(label, action)| {
                slot_button("slot-empty-ssh".into(), label, move |s, tx| {
                    s.perform(action.clone(), tx)
                })
            }));
    }
    if s.first_run() {
        return s.first_run_view();
    }
    let model = s.model();
    let unavailable = format!("{} unavailable", s.settings.hosts[s.active].label);
    let (title, detail, label, intent) = if !model.connected {
        (
            unavailable.as_str(),
            model.status_line(),
            "Retry connection",
            Intent::Retry,
        )
    } else if model.selected.is_some() {
        (
            "This session has no tabs",
            "Create a tab to start a terminal.".into(),
            "New tab",
            Intent::NewWindow,
        )
    } else if model.sessions.is_empty() {
        (
            "Your workspace starts here",
            "Create a session on this host to begin.".into(),
            "New session",
            Intent::NewSession,
        )
    } else {
        let (title, what) = if s.by_state() {
            ("Choose a terminal", "a terminal")
        } else {
            ("Choose a session", "a session")
        };
        (
            title,
            match s.shortcut_detail("session.switch", &serde_json::Value::Null) {
                keys if keys.is_empty() => format!("Select {what} in the sidebar."),
                keys => format!("Select {what} in the sidebar or press {keys}."),
            },
            "New session",
            Intent::NewSession,
        )
    };
    let setup = if s.can_start_ssh(s.active) {
        let host = s.active;
        pill(
            "offer-ssh-start",
            "Start personal server…",
            Pill::Neutral,
            32.,
            move |s, tx| s.perform(Intent::StartSsh(host), tx),
        )
    } else if s.can_install_ssh(s.active) {
        let host = s.active;
        pill(
            "offer-ssh-install",
            "Install Rex on this host…",
            Pill::Neutral,
            32.,
            move |s, tx| s.perform(Intent::InstallSsh(host), tx),
        )
    } else if s.can_check_key(s.active).is_some() {
        let host = s.active;
        pill(
            "offer-ssh-key",
            "Check host key…",
            Pill::Neutral,
            32.,
            move |s, tx| s.perform(Intent::HostKey(host), tx),
        )
    } else {
        el()
    };
    col().key("empty").w_full().h_full().center().child(
        col()
            .w_frac(0.94)
            .max_w(420.)
            .px(12.)
            .gap(12.)
            .items_center()
            .children(s.logo.is_some().then(|| super::widgets::app_logo(s, 44.)))
            .child(
                text(title)
                    .key("empty-title")
                    .font(strong(17.))
                    .color(rgb(ink()))
                    .max_w(360.)
                    .truncate()
                    .help_when_truncated(title.to_owned()),
            )
            .child(
                text(detail)
                    .font(ui(13.))
                    .color(rgb(muted()))
                    .wrap()
                    .max_w(360.)
                    .align(rune::Align::Center),
            )
            .child(el().h(4.))
            .child(
                row()
                    .gap(8.)
                    .child(
                        pill(
                            "empty-action",
                            label,
                            Pill::Primary,
                            32.,
                            move |s: &mut Workspace, tx: &mut Tx| {
                                s.perform(intent.clone(), tx);
                                tx.blur();
                            },
                        )
                        .preserve_focus_on_press(true),
                    )
                    .children((model.connected && model.selected.is_some()).then(|| {
                        pill(
                            "empty-close-session",
                            "Close session",
                            Pill::Neutral,
                            32.,
                            Workspace::close_session_on_screen,
                        )
                        .preserve_focus_on_press(true)
                    })),
            )
            .children((!model.connected).then(|| {
                let host = s.active;
                let mut edit = pill(
                    "empty-edit-host",
                    "Edit host…",
                    Pill::Neutral,
                    28.,
                    move |s, tx| s.perform(Intent::EditHost(host), tx),
                );
                if let Some(reason) = s.shared_write_blocked(host) {
                    edit = edit.disabled(true).opacity(0.35).help(reason);
                }
                row().gap(8.).center().child(edit).child(pill(
                    "empty-switch-host",
                    "Switch host…",
                    Pill::Neutral,
                    28.,
                    |s, tx| {
                        super::actions::run(s, "client.host.switch", &serde_json::Value::Null, tx);
                    },
                ))
            }))
            .child(setup),
    )
}

/// An open workspace with nothing in it yet: its name, how to fill it, and the ways to.
fn workspace_empty(s: &Workspace) -> El {
    let name = s
        .open_workspace()
        .map_or_else(|| "Workspace".to_owned(), |ws| ws.name.clone());
    let [_, _, w, h] = s.slots.area;
    let sidebar = s.sidebar.is_open();
    let id = s.slots.focused;
    let hint = if sidebar {
        "Drag a session or tab here from the sidebar, or choose one."
    } else {
        "Open the sidebar and drag a session here, or choose one."
    };
    let mut actions = row().gap(8.).child(pill(
        "workspace-empty-choose",
        "Choose a session…",
        Pill::Primary,
        30.,
        move |s, tx| s.perform(Intent::SlotPicker(id), tx),
    ));
    actions = if sidebar {
        actions.child(pill(
            "workspace-empty-rename",
            "Rename",
            Pill::Neutral,
            30.,
            |s, tx| {
                s.perform(
                    Intent::ClientAction(super::slots::workspaces::RENAME, serde_json::Value::Null),
                    tx,
                )
            },
        ))
    } else {
        actions.child(pill(
            "workspace-empty-sidebar",
            "Show sidebar",
            Pill::Neutral,
            30.,
            |s, tx| s.perform(Intent::Sidebar, tx),
        ))
    };
    col()
        .key("workspace-empty")
        .w_full()
        .h_full()
        .center()
        .gap(12.)
        .px(16.)
        .child(
            text(format!("{name} is empty"))
                .key("workspace-empty-title")
                .font(strong(17.))
                .color(rgb(ink()))
                .truncate()
                .max_w((w - 32.).max(0.)),
        )
        .child(
            text(hint)
                .key("workspace-empty-hint")
                .font(ui(13.))
                .color(rgb(muted()))
                .wrap()
                .align(rune::Align::Center)
                .max_w((w - 32.).clamp(0., 360.)),
        )
        .child(actions)
        .children((h >= 220. && w >= 260.).then(|| {
            text("Tip: right-click any session and choose Open in split.")
                .key("workspace-empty-tip")
                .font(ui(11.5))
                .color(rgb(muted()))
                .wrap()
                .align(rune::Align::Center)
                .max_w((w - 32.).clamp(0., 360.))
        }))
}

/// The block a pane-specific panel targets, if one is open.
fn target_block(s: &Workspace) -> Option<String> {
    let panel = s.panel.as_ref()?;
    matches!(
        panel.kind,
        PanelKind::Pane
            | PanelKind::Layer
            | PanelKind::Form(Form::RenamePane(_))
            | PanelKind::Confirm { .. }
    )
    .then(|| panel.target.as_ref().map(|t| t.block.clone()))
    .flatten()
}

/// `px` is device pixels per point, for drawing terminal box drawing on whole pixels.
pub fn area(s: &Workspace, px: f32, toasts: &mut Option<Toasts>) -> El {
    let m = Metrics { px, ..s.metrics() };
    let area = el()
        .key("panes")
        .grow(1.)
        .h_full()
        .min_w(0.)
        .on_layout(|s: &mut Workspace, r| s.on_workspace_layout(r));
    let area = s.rearrange.measure_canvas(area);
    if !s.multi_server_enabled() || !s.slots.in_workspace() {
        return slot_area(s, s.slot_ctx(None).expect("active slot"), area, &m, toasts).0;
    }
    if s.slots.is_empty_canvas() {
        return area.child(workspace_empty(s));
    }
    let mut area = area;
    for (id, rect) in s.slot_rects() {
        let Some(cx) = s.slot_ctx(Some(id)) else {
            continue;
        };
        let height = s.slot_header_height(rect);
        if let Some(stack) = toasts {
            stack.avoid([
                s.slots.area[0] + rect[0],
                s.slots.area[1] + rect[1],
                rect[2],
                height,
            ]);
        }
        let radius = if s.compact_slots() { 0. } else { CARD_RADIUS };
        let body = el()
            .key(format!("slot-body:{}:{}", id.0, cx.host_id.0))
            .absolute(0., height)
            .size(cx.area[2], cx.area[3])
            .clip_rounded(0.);
        // Over the terminal, so a body that fills its slot never paints over the edge.
        let outline = el()
            .key(format!("slot-outline:{}", id.0))
            .pin(Some(0.), Some(0.), Some(0.), Some(0.))
            .radius(radius)
            .continuous_corners()
            .inert()
            .motion(STILL);
        let captured = matches!(s.panel.as_ref().map(|p| &p.kind), Some(PanelKind::SlotMenu(menu)) if menu.slot == id);
        let focused = cx.focused
            && s.panel.is_none()
            && s.window_focused
            && cx.model.connected
            && s.settings.highlights_active_pane()
            && cx.window.is_some_and(|window| {
                // A lone floating card already draws its own focus rim.
                !pane_header::can_zoom(window)
                    && window
                        .focused_block_id
                        .as_deref()
                        .and_then(|block| layers::layer_of(window, block))
                        .is_some_and(|layer| !layers::floating(layer))
            });
        let outline = if captured {
            outline.border(1.5, rgb(accent()))
        } else if focused {
            outline.border(1., rgb(palette().focus_border))
        } else if cx.focused {
            outline.border(1., border_strong())
        } else {
            outline.border(1., border_subtle())
        };
        let (body, front) = slot_area(s, cx, body, &m, toasts);
        let translucent = s.background_opacity() < 1.0;
        let card_color = card();
        let mut slot = el()
            .key(format!("slot:{}", id.0))
            .absolute(rect[0], rect[1])
            .size(rect[2], rect[3])
            .instant_changes()
            .motion(STILL)
            .radius(radius)
            .continuous_corners()
            .clip_rounded(radius)
            .on_press(move |s: &mut Workspace, tx: &mut Tx| s.focus_slot(id, tx));
        if !translucent {
            slot = slot.fill(rgb(card_color));
        } else if card_color != ground() {
            slot = slot.child(
                el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
                    .fill(rgb(card_color))
                    .blend_mode(rune::BlendMode::SrcAtop)
                    .instant_changes()
                    .motion(STILL)
                    .inert(),
            );
        }
        let card = slot
            .child(body)
            .child(slot_header(
                s,
                cx,
                height,
                pane_header::clearance_in(s.slots.area, rect),
                &m,
            ))
            .child(outline)
            .children((!front.is_empty()).then(|| {
                el().key(format!("slot-front:{}:{}", id.0, cx.host_id.0))
                    .absolute(0., height)
                    .size(cx.area[2], cx.area[3])
                    .clip_rounded(0.)
                    .children(front)
            }));
        let card = if cx.focused {
            pane_focus::watch(s, card)
        } else {
            card
        };
        area = area.child(s.rearrange.measure_slot(card, id));
    }
    for d in s.slot_dividers() {
        let [x, y, w, h] = d.rect;
        let across = d.axis.dimension() == 0;
        let dragging = s.slot_drag.is_some_and(|drag| drag.id == d.id);
        let (x, y, w, h, lw, lh) = if across {
            (x + w / 2. - 5., y, 10., h, 2., h)
        } else {
            (x, y + h / 2. - 5., w, 10., w, 2.)
        };
        let mut line = el()
            .key(format!("slot-divider-line:{}", d.id))
            .size(lw, lh)
            .fill(if dragging {
                rgb(accent())
            } else {
                border_strong()
            })
            .motion(STILL)
            .inert();
        if !dragging && !s.compact_slots() {
            line = line.group_opacity(0., 1.);
        }
        area = area.child(
            el().key(format!("slot-divider:{}", d.id))
                .absolute(x, y)
                .size(w, h)
                .center()
                .cursor(if across {
                    Cursor::ResizeColumn
                } else {
                    Cursor::ResizeRow
                })
                .help("Drag to resize · Double-click to equalize")
                .hover_group()
                .preserve_focus_on_press(true)
                .motion(STILL)
                .child(line)
                .on_drag(move |s: &mut Workspace, g, tx| {
                    if g.phase == Phase::Down {
                        s.cancel_slot_drag();
                        s.cancel_rearrange();
                        s.cancel_layer_drag();
                        s.drag = None;
                        s.clear_focus_history_walk();
                        s.slot_drag = Some(SlotDrag {
                            id: d.id,
                            start: d.ratio,
                            moved: false,
                        });
                    }
                    let Some(drag) = s.slot_drag.filter(|drag| drag.id == d.id) else {
                        return;
                    };
                    if g.cancelled() {
                        s.cancel_slot_drag();
                    } else {
                        let delta = if across { g.dx } else { g.dy };
                        // A click that does not move leaves the ratio for a double-click;
                        // once moved, coming back to where it started restores the start.
                        if g.phase != Phase::Down && (drag.moved || delta != 0.) {
                            if let Some(held) = &mut s.slot_drag {
                                held.moved = true;
                            }
                            s.slots.tree.set_ratio(
                                d.id,
                                drag.start + delta / (d.span.max(1.) * s.ui_scale()),
                            );
                            s.place_slots();
                        }
                        if g.phase == Phase::Up {
                            s.slot_drag = None;
                            if drag.moved || delta != 0. {
                                s.commit_canvas();
                            }
                        }
                    }
                    tx.instant();
                })
                .on_double_press(move |s: &mut Workspace, tx: &mut Tx| {
                    s.equalize_slot_divider(d.id, tx)
                }),
        );
    }
    area
}

fn slot_button(key: String, label: &str, action: impl Fn(&mut Workspace, &mut Tx) + 'static) -> El {
    let primary = key == "slot-empty-action";
    row()
        .fill(tint(if primary { 0.08 } else { 0.04 }))
        .border(
            1.,
            if primary {
                border_strong()
            } else {
                border_subtle()
            },
        )
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .h(26.)
        .px(8.)
        .shrink()
        .min_w(0.)
        .center_y()
        .radius(6.)
        .hover(tint(0.09))
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .on_press(action)
        .child(
            text(label.to_owned())
                .font(medium(11.))
                .color(rgb(ink()))
                .truncate()
                .shrink(),
        )
}

fn slot_icon(
    key: String,
    width: f32,
    icon: &'static rune::Icon,
    label: &str,
    help: &str,
    action: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .help(help.to_owned())
        .size(width, 24.)
        .center()
        .hover_group()
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .on_press(action)
        .child(
            el().pin(Some(1.), Some(1.), Some(1.), Some(1.))
                .radius(6.)
                .fill(tint(0.10))
                .group_opacity(0., 1.)
                .inert(),
        )
        .child(glyph(icon, 14., rgb(palette().muted_on_slot_tab)))
}

fn slot_header(s: &Workspace, cx: SlotCtx<'_>, height: f32, clear: f32, m: &Metrics) -> El {
    let id = cx.id.expect("workspace slot");
    let host = &s.settings.hosts[cx.host];
    let session = cx
        .session
        .and_then(|id| cx.model.sessions.iter().find(|sess| sess.session_id == id));
    let identity = session.map_or_else(
        || host.label.clone(),
        |sess| format!("{} · {}", host.label, sess.label),
    );
    let p = palette();
    let surface = p.surface_header[usize::from(cx.focused)];
    let width = cx.area[2];
    let merged = pane_header::merged_block(s, cx);
    let word = merged.and_then(|block| pane_word_of(s, cx.model, block));
    let copying = cx.focused && merged.is_some_and(|block| s.copy_mode_on(&cx.key(block)));
    let strip = merged.and_then(|block| strip_in(s, cx, block, 260., m));
    let (tabs, tab_minimum) = super::tab_rail::slot_tabs(s, cx, id);
    let reconnecting = !cx.model.connected && width >= 202.;
    let extra = if reconnecting {
        rune::text::measure(
            offline_word(cx.model, "Reconnecting"),
            &[],
            medium(11.5),
            None,
        )
        .0 + 3.
    } else if merged.is_some() {
        // Three pane actions and the divider precede the slot controls.
        pane_header::action_width(3)
            + 13.
            + pane_header::extras(
                word.as_ref().map(|(word, _)| word.as_ref()),
                false,
                strip.is_some(),
                260.,
            )
            + if copying { 48. } else { 0. }
    } else {
        0.
    };
    let tight = super::tab_rail::tight_picker(width, tab_minimum + extra);
    let narrow = width < 136.;
    // A wide sidebar beside four columns can push slots below their 96 pt
    // requested floor. Keep a quarter each for picker, tab, menu and close.
    let squeezed = width < super::slots::FLOOR;
    let button = if squeezed { (width / 4.).floor() } else { 24. };
    let action_gap = if squeezed { 0. } else { 2. };
    let picker_key = format!("slot-picker:{}", id.0);
    let mut picker = row()
        .key(picker_key.clone())
        .role("button")
        .label(format!("{identity} · Switch host or session"))
        .help(format!("{identity} · Switch host or session"))
        .h(24.)
        .px(if tight { 3. } else { 6. })
        .gap(4.)
        .shrink()
        .min_w(if narrow {
            20.
        } else if tight {
            38.
        } else {
            46.
        })
        .max_w(if narrow {
            20.
        } else if merged.is_some() {
            // Keep a clickable rail even beside a long word and Offline + Retry.
            (width - 400.).clamp(90., width * 0.45)
        } else {
            (width * 0.45).max(46.)
        })
        .center_y()
        .radius(6.)
        .hover(tint(0.08))
        .cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .on_press(move |s: &mut Workspace| s.open_slot_picker(id))
        .on_secondary_press(move |s: &mut Workspace, _, _| s.open_slot_menu(id, &picker_key))
        .child(host_glyph(
            s,
            format!("slot-host:{}", id.0),
            &host.endpoint,
            surface,
        ));
    if matches!(s.panel.as_ref().map(|p| &p.kind), Some(PanelKind::SlotTarget(slot)) if *slot == id)
    {
        picker = picker.border(1.5, rgb(accent()));
    }
    if squeezed {
        picker = picker.px(0.).min_w(button).max_w(button).justify_center();
    } else if !narrow {
        let tone = rgb(if cx.focused {
            ink()
        } else {
            p.muted_on_slot_tab
        });
        let label = |value: &str| {
            text(value.to_owned())
                .font(medium(11.5))
                .color(tone)
                .truncate()
                .shrink()
                .min_w(0.)
        };
        // The session survives longer than the host prefix as the picker narrows.
        if !tight && let Some(session) = session {
            picker = picker
                .child(label(&format!("{} ·", host.label)))
                .child(label(&session.label).min_w(40.));
        } else {
            picker = picker.child(label(session.map_or(&host.label, |v| &v.label)));
        }
        picker = picker.children((!tight).then(|| glyph(&CHEVRON, 13., rgb(p.muted_on_slot_tab))));
    }
    let more = format!("slot-more:{}", id.0);
    let show_actions = cx.focused
        || s.slots.hovered_header == Some(id)
        || s.panel.as_ref().and_then(|panel| panel.anchor_to.as_ref()) == Some(&more)
        || s.slot_state(id) != Some(SlotState::Bound);
    let actions = if show_actions {
        row()
            .gap(action_gap)
            .child(slot_icon(
                more.clone(),
                button,
                &MORE,
                "Slot actions",
                "Slot actions",
                move |s, _| s.open_slot_menu(id, &more),
            ))
            .child(slot_icon(
                format!("slot-close:{}", id.0),
                button,
                &CLOSE,
                "Close slot",
                "Close slot (server panes stay running)",
                move |s, tx| s.perform(Intent::CloseSlot(id), tx),
            ))
    } else {
        el().size(button * 2. + action_gap, 24.).inert()
    };
    let header = row()
        .key(format!("slot-header:{}", id.0))
        .absolute(0., 0.)
        .w_full()
        .h(height)
        .pt(clear)
        .px(if squeezed {
            0.
        } else if narrow {
            2.
        } else if tight {
            3.
        } else {
            6.
        })
        .gap(if squeezed {
            0.
        } else if narrow {
            1.
        } else if tight {
            2.
        } else {
            3.
        })
        .center_y();
    // Under a translucent window the header keeps the window's opacity, as its slot does.
    let header = if s.background_opacity() < 1. {
        header.child(see_through(surface, 0., 0.))
    } else {
        header.fill(rgb(surface))
    };
    let header = header
        .on_hover_change(move |s: &mut Workspace, inside, _| {
            if inside {
                s.slots.hovered_header = Some(id);
            } else if s.slots.hovered_header == Some(id) {
                s.slots.hovered_header = None;
            }
        })
        .child(picker)
        .child(tabs)
        .child(
            el().pin(Some(0.), None, Some(0.), Some(0.))
                .h(1.)
                .fill(border_subtle())
                .inert(),
        );
    let header = if let (Some(block), Some(window)) = (merged, cx.window) {
        let progress = tab_progress(&pane_activity(cx.model, block))
            .filter(|_| s.settings.notifications.show_in_tabs);
        header
            .children(copying.then(|| copy_tag(block)))
            .children(
                word.as_ref()
                    .map(|w| pane_word_el(cx.model, block, w, 11.5)),
            )
            .children(strip)
            .children(progress.map(|p| {
                progress_bar(format!("pane-progress:{block}"), p, 6.)
                    .pin(Some(6.), None, Some(152.), Some(0.))
                    .inert()
            }))
            .child(pane_header::actions_in(
                s,
                cx,
                window,
                block,
                width,
                (cx.focused, false),
            ))
            .child({
                let divider = el().w(1.).h(14.).mx(3.).inert().motion(STILL);
                if show_actions {
                    divider.fill(border_strong())
                } else {
                    divider
                }
            })
    } else {
        header
    };
    let header = header
        .children(reconnecting.then(|| {
            text(offline_word(cx.model, "Reconnecting"))
                .font(medium(11.5))
                .color(rgb(p.warning_on_chip))
        }))
        .child(actions);
    s.rearrange.measure_header(header, id)
}

/// Only the bottom corners shared with the slot's outer frame are rounded.
/// Rune takes per-corner radii clockwise, starting at the top left.
pub(super) fn focus_corners([x, y, w, h]: [f32; 4], size: [f32; 2], radius: f32) -> [f32; 4] {
    let bottom = y + h >= size[1] - 0.5;
    let left = if bottom && x <= 0.5 { radius } else { 0. };
    let right = if bottom && x + w >= size[0] - 0.5 {
        radius
    } else {
        0.
    };
    [0., 0., right, left]
}

/// In a workspace only, the slot frame sits between the tiled body and
/// the foreground (the keyboard outline, then floating layers and grips).
fn slot_area(
    s: &Workspace,
    cx: SlotCtx<'_>,
    mut area: El,
    m: &Metrics,
    toasts: &mut Option<Toasts>,
) -> (El, Vec<El>) {
    let mut front = Vec::new();
    let Some(current) = cx.window.filter(|_| cx.id.is_none() || cx.model.connected) else {
        return (area.child(empty_in(s, cx)), front);
    };
    let focused = cx.focused.then(|| cx.model.focused()).flatten();
    let target = cx.focused.then(|| target_block(s)).flatten();
    let preview = s
        .drag
        .as_ref()
        .filter(|_| cx.focused)
        .map(|d| (d.divider.key(), d.ratio));
    let (panes, dividers) =
        layout::placements(current, preview.as_ref().map(|(k, r)| (k.as_str(), *r)));
    let bleed = full_bleed(s, current);
    // Whether inactive panes fade here, from the placements just made: once for the slot.
    let fading = pane_focus::fading(s, panes.len());
    if cx.focused && cx.id.is_none() {
        area = pane_focus::watch(s, area);
    }

    let mut tile_focus = None;
    let mut emit_card = |placement: &layout::Placement, controls: &mut Vec<(String, [f32; 3])>| {
        let card_bleed = pane_header::placement_full_bleed(s, current, placement);
        let rect = if card_bleed {
            [0., 0., cx.area[2], cx.area[3]]
        } else {
            placement_rect(s, cx.area, current, placement)
        };
        let is_focus = focused == Some(placement.block.as_str());
        let state = if target.as_deref() == Some(placement.block.as_str())
            || s.drop_hover.as_ref() == Some(&cx.key(&placement.block))
        {
            CardState::Target
        } else if is_focus && s.window_focused && s.panel.is_none() {
            CardState::Focused
        } else {
            CardState::Plain
        };
        if cx.id.is_some()
            && matches!(state, CardState::Focused)
            && s.window_focused
            && s.settings.highlights_active_pane()
            && flush(s, current, placement.layer_index)
            && pane_header::can_zoom(current)
        {
            let radius = if s.compact_slots() { 0. } else { CARD_RADIUS };
            let corners = focus_corners(rect, [cx.area[2], cx.area[3]], radius);
            tile_focus = Some(
                el().key(format!("pane-outline:{}", placement.block))
                    .absolute(rect[0], rect[1])
                    .size(rect[2], rect[3])
                    .corners(corners)
                    .continuous_corners()
                    .border(1., rgb(palette().focus_border))
                    .inert()
                    .motion(STILL),
            );
        }
        let (card, span) = pane_card(
            s,
            cx,
            current,
            &placement.block,
            rect,
            m,
            state,
            is_focus && s.panel.is_none(),
            card_bleed,
            pane_focus::fades(fading, cx, current, &placement.block),
            toasts,
        );
        if let Some([start, end]) = span {
            controls.push((
                placement.block.clone(),
                [rect[1], rect[0] + start.max(0.), rect[0] + end.max(0.)],
            ));
        }
        let card = if cx.focused
            && drag::tiled_split(current)
            && let Some(window) = &current.window_id
        {
            s.rearrange.measure_item(
                card,
                drag::Item::Pane(cx.host_id, window.clone(), placement.block.clone()),
            )
        } else {
            card
        };
        if cx.focused
            && matches!(&s.rearrange.cue, Some(drag::Cue::Swap(block)) if block == &placement.block)
        {
            let radius = if card_bleed
                || flush(s, current, placement.layer_index)
                || s.settings.pane_density == PaneDensity::Compact
            {
                0.
            } else {
                CARD_RADIUS
            };
            card.child(
                el().key(format!("pane-drop-target:{}", placement.block))
                    .pin(Some(0.), Some(0.), Some(0.), Some(0.))
                    .radius(radius)
                    .continuous_corners()
                    .border(2., rgb(accent()))
                    .fill(rgb(accent()).alpha(0.10))
                    .inert()
                    .motion(STILL),
            )
        } else {
            card
        }
    };

    let emit_divider = |divider: &layout::Divider, controls: &[(String, [f32; 3])]| {
        let docked = flush(s, current, divider.layer_index);
        let [ix, iy, iw, ih] = if docked {
            [0., 0., cx.area[2], cx.area[3]]
        } else {
            inner_in(s, cx.area)
        };
        let [x, y, w, h] = divider.rect;
        let horizontal = divider.horizontal;
        let dragging = s
            .drag
            .as_ref()
            .is_some_and(|d| d.divider.key() == divider.key());
        let flat = docked || s.settings.pane_density == PaneDensity::Compact;
        let seam = iy + (y + h * divider.ratio) as f32 * ih;
        let left = ix + x as f32 * iw;
        let width = w as f32 * iw;
        let handle = if horizontal {
            el().absolute(
                ix + (x + w * divider.ratio) as f32 * iw - 5.,
                iy + y as f32 * ih,
            )
            .w(10.)
            .h(h as f32 * ih)
        } else {
            el().absolute(left, seam - 5.).size(width, 10.)
        };
        let d = divider.clone();
        let handle = divider_handle(
            // Follow the pane cards so the resize band stays on the seam during reflow.
            handle
                .key(format!("divider:{}", divider.key()))
                .motion(SNAPPY),
            horizontal,
            dragging,
            flat,
        );
        if !cx.focused {
            return handle.inert();
        }
        let split = divider.clone();
        // A flush lower header starts its buttons just 1 pt below the seam.
        // Keep one painted line, but shift the hit band only over the controls.
        let mut spans = controls
            .iter()
            .filter(|(_, [top, start, _])| *top == seam && *start >= left && *start < left + width)
            .peekable();
        let (rail, hit) = if !horizontal && flat && spans.peek().is_some() {
            (
                Some(handle),
                el().cursor(Cursor::ResizeRow).preserve_focus_on_press(true),
            )
        } else {
            (None, handle)
        };
        let hit = hit
            .help("Drag to resize · Double-click to equalize")
            .on_double_press(move |s: &mut Workspace| {
                if let Some(session) = s.model().selected.clone() {
                    s.resize_divider(s.active, &session, &split, 0.5);
                }
            })
            .on_drag(move |s: &mut Workspace, g, tx| {
                let Some(session) = s.model().selected.clone() else {
                    return;
                };
                if g.phase == Phase::Down {
                    s.cancel_slot_drag();
                    s.clear_focus_history_walk();
                    s.cancel_rearrange();
                    s.layer_drag = None;
                    s.drag = Some(DividerDrag {
                        host: s.active,
                        session,
                        divider: d.clone(),
                        start: d.ratio,
                        ratio: d.ratio,
                    });
                } else if s.drag.is_none() {
                    // Cancelled (Escape, a host or session change): later motion never re-arms it.
                    return;
                }
                let [_, _, iw, ih] = if docked { s.area } else { inner(s) };
                let scale = s.ui_scale() as f64;
                if let Some(drag) = &mut s.drag {
                    let [_, _, w, h] = drag.divider.rect;
                    let (delta, span) = if drag.divider.horizontal {
                        (g.dx, iw as f64 * w * scale)
                    } else {
                        (g.dy, ih as f64 * h * scale)
                    };
                    // Rune's within_drag_slop_of uses window points. A
                    // release inside this tolerance can still be a double press.
                    let click = if g.touch() {
                        g.dx.hypot(g.dy) <= 8.
                    } else {
                        g.dx.abs().max(g.dy.abs()) <= 4.
                    };
                    if click {
                        drag.ratio = drag.start;
                    } else if let Some(ratio) = dragged_ratio(drag.start, delta as f64, span) {
                        drag.ratio = ratio;
                    }
                }
                tx.instant();
                if g.phase == Phase::Up {
                    if g.cancelled() {
                        s.drag = None;
                    } else {
                        s.finish_drag();
                    }
                }
            });
        let Some(mut rail) = rail else { return hit };
        // Placements touching the seam from below arrive left to right, even in nested splits.
        // Key each band by role and pane: the hover line unmounts on press, shifting siblings.
        let mut at = 0.;
        for (block, [_, start, end]) in spans {
            rail = rail
                .child(
                    hit.clone()
                        .key(format!("before:{block}"))
                        .absolute(at, 0.)
                        .size(start - left - at, 10.),
                )
                .child(
                    hit.clone()
                        .key(format!("controls:{block}"))
                        .absolute(start - left, -4.)
                        .size(end - start, 10.),
                );
            at = end - left;
        }
        rail.child(
            hit.key("trailing")
                .absolute(at, 0.)
                .size((width - at).max(0.), 10.),
        )
    };

    let mut add = |area: El, child: El, floating: bool| {
        if cx.id.is_some() && floating {
            front.push(child);
            area
        } else {
            area.child(child)
        }
    };
    let mut controls = Vec::new();
    if layout::full_window_zoom(current).is_some() {
        for placement in &panes {
            area = add(
                area,
                emit_card(placement, &mut controls),
                layers::floating(&current.layers[placement.layer_index]),
            );
        }
    } else {
        // Emit layer by layer back to front: that layer's cards, then its own split dividers,
        // then (for floating layers on API >= 13 drawn at their bounds) its outer resize grips.
        // A tiled divider behind a floating card never steals pointer input through the card.
        for (layer_index, layer) in current.layers.iter().enumerate() {
            if layers::minimized(layer) {
                continue;
            }
            controls.clear();
            for placement in panes.iter().filter(|p| p.layer_index == layer_index) {
                area = add(
                    area,
                    emit_card(placement, &mut controls),
                    layers::floating(&current.layers[placement.layer_index]),
                );
            }
            for divider in dividers.iter().filter(|d| d.layer_index == layer_index) {
                area = add(
                    area,
                    emit_divider(divider, &controls),
                    layers::floating(layer),
                );
            }
            if cx.focused && !bleed && layers::floating(layer) {
                for grip in floating_drag::grips(s, layer) {
                    area = add(area, grip, true);
                }
            }
        }
    }
    if cx.focused
        && let Some(ghost) = floating_drag::ghost(s)
    {
        area = add(area, ghost, true);
    }
    if let Some(outline) = tile_focus {
        front.insert(0, outline);
    }
    (area, front)
}

/// A divider's ratio after a drag of `delta` points across a split `span` points long, kept
/// between 0.1 and 0.9; `None` while the span is empty or not finite, so no `NaN` reaches it.
fn dragged_ratio(start: f64, delta: f64, span: f64) -> Option<f64> {
    if !(start.is_finite() && span.is_finite() && span > 0.) {
        return None;
    }
    let moved = delta / span;
    moved.is_finite().then(|| (start + moved).clamp(0.1, 0.9))
}

/// A drag target with a permanent straight separator in Compact density, otherwise a hover line.
pub fn divider_handle(e: El, vertical_line: bool, dragging: bool, compact: bool) -> El {
    let line = |size: f32| {
        let offset = (5. - size / 2.).round();
        let inset = if compact { 0. } else { 8. };
        let bar = if vertical_line {
            el().pin(Some(offset), Some(inset), None, Some(inset))
                .w(size)
        } else {
            el().pin(Some(inset), Some(offset), Some(inset), None)
                .h(size)
        };
        bar.inert().motion(STILL)
    };
    let handle = e
        .cursor(if vertical_line {
            Cursor::ResizeColumn
        } else {
            Cursor::ResizeRow
        })
        .hover_group()
        .preserve_focus_on_press(true);
    if dragging {
        handle.child(line(2.).key("divider-line").fill(rgb(accent())))
    } else {
        handle
            .children(compact.then(|| line(1.).key("divider-line").fill(border_subtle())))
            .child(
                line(2.)
                    .key(if compact {
                        "divider-hover"
                    } else {
                        "divider-line"
                    })
                    .fill(border_strong())
                    .group_opacity(0., 1.),
            )
    }
}

#[cfg(test)]
#[test]
fn a_divider_drag_never_takes_a_ratio_from_an_empty_or_broken_span() {
    assert_eq!(dragged_ratio(0.5, 100., 1000.), Some(0.6));
    assert_eq!(dragged_ratio(0.5, -1000., 1000.), Some(0.1));
    assert_eq!(dragged_ratio(0.5, 1000., 1000.), Some(0.9));
    // The span is the area's width or height times the divider's share times the UI scale:
    // an empty area or split, or a zero, negative or broken scale, leaves the ratio alone.
    for (iw, w, scale) in [
        (0., 0.5, 1.),
        (800., 0., 1.),
        (800., 0.5, 0.),
        (800., 0.5, -2.),
        (800., 0.5, f64::NAN),
        (800., 0.5, f64::INFINITY),
        (f64::INFINITY, 0.5, 1.),
    ] {
        for delta in [0., 40., -40.] {
            assert_eq!(
                dragged_ratio(0.5, delta, iw * w * scale),
                None,
                "{iw} * {w} * {scale}, moved {delta}"
            );
        }
    }
    assert_eq!(dragged_ratio(0.5, f64::NAN, 1000.), None);
    assert_eq!(dragged_ratio(f64::NAN, 100., 1000.), None);
    assert_eq!(
        dragged_ratio(0.5, 40., f64::MIN_POSITIVE),
        None,
        "moved overflows"
    );
}
