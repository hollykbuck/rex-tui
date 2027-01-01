//! The 40pt bar on the window ground: sidebar toggle, identity chip, tab track, drag space,
//! Split workspace (with multi-server workspaces on), Commands, New tab and Settings, a divider,
//! and the window's own buttons where the desktop's layout puts them (`window_controls.rs`).
//! Hide toolbar buttons leaves tabs, status, drag space, window buttons and the workspace menu.
//! Tooltips name each control's shortcut from the effective keymap (`keycaps.rs`), never from a
//! literal.
use super::{
    panel::Intent,
    tab_rail,
    theme::*,
    widgets::{chrome_button, chrome_button_in, glyph, offline_word},
    window_controls,
    workspace::Workspace,
};
use rune::{Cursor, El, Tx, el, row, text};

/// The identity chip's width limits.
const IDENTITY_MIN: f32 = 112.;
const IDENTITY_MAX: f32 = 264.;
/// The identity chip with no room left for its words: the host's icon and the chevron.
const IDENTITY_SQUEEZED: f32 = 64.;
/// The least of its words worth drawing: less is a letter cut in half.
const IDENTITY_WORDS: f32 = 28.;

/// The smallest window's width, which the bar's floors fit with Close alone.
pub(super) const SMALLEST_BAR: f32 = 640.;

/// Below this toolbar width (the window's width divided by interface zoom) the bar is narrow:
/// the key-mode chip is only the mode's name, the `mode` word yielding its room to the name it
/// introduces, and the identity chip keeps its floor while a live chip is drawn. The accessible
/// names and tooltips keep everything at every width.
const NARROW_BAR: f32 = 1000.;

/// A live chip never shrinks below this: its name is cut to a word's beginning, with the whole
/// name in the tooltip, rather than the bar's Settings and Close leaving the window.
const MODE_CHIP_FLOOR: f32 = 56.;
// The common prefix "Ctrl B …" takes just over 60 pt including both insets.
const SEQUENCE_CHIP_FLOOR: f32 = 64.;
/// The mode chip's floor once the identity chip has given all it can to window buttons.
const MODE_CHIP_SQUEEZED: f32 = 40.;
/// The most a receiving download's short chip takes (`↓ 100%`), and its full one.
const DOWNLOAD_CHIP_SHORT: f32 = 64.;
const DOWNLOAD_CHIP_FULL: f32 = 190.;
/// Padding, semantic icon and gap, in addition to the Activity count.
const ACTIVITY_CHROME: f32 = 16. + 12. + 4.;
/// The bar's gap, and the window that is always left to drag.
pub(super) const MARGIN: f32 = 8.;
pub(super) const GAP: f32 = 6.;
const DRAG_SPACE: f32 = 48.;

/// The tab track's floor while both arrows are drawn: their whole 26 pt hit areas, the track's
/// padding and the gaps between it and the scrolling strip. The arrows must never paint over
/// the live chips that took the rest of the row.
const TAB_TRACK_ARROWS: f32 = 2. * 2. + 26. + 1. + 26. + 1.;

/// A chip's press: consume it (chips never drag the window) and keep the terminal focused.
pub(super) fn chip_press(e: El) -> El {
    e.cursor(Cursor::Pointer)
        .preserve_focus_on_press(true)
        .tab_index(-1)
}

fn mode_floor(s: &Workspace) -> f32 {
    if s.bar_room() < 720.
        && let Some(label) = s.copy_mode_chip_label(true)
    {
        (rune::text::measure(&label, &[], medium(11.5), None).0 + 12.).max(64.)
    } else {
        MODE_CHIP_FLOOR
    }
}

fn narrow_bar(s: &Workspace) -> bool {
    s.bar_room() < NARROW_BAR
}

fn ordinary_tabs(s: &Workspace) -> bool {
    !s.slots.in_workspace() && !s.sidebar_tabs()
}

fn item_count(s: &Workspace) -> usize {
    let pins = s.shown_pins();
    let model = s.model();
    let Some(view) = model.view().filter(|_| ordinary_tabs(s)) else {
        return pins.len();
    };
    let session = model.selected.as_deref().unwrap_or_default();
    pins.len()
        + view
            .windows
            .iter()
            .filter_map(|w| w.window_id.as_deref())
            .filter(|id| s.shown_pin_index(s.active, session, id).is_none())
            .count()
}

pub(super) fn has_tab_track(s: &Workspace) -> bool {
    !s.shown_pins().is_empty()
        || ordinary_tabs(s)
            && s.model()
                .view()
                .is_some_and(|v| v.windows.iter().any(|w| w.window_id.is_some()))
}

/// The minimum widths of the children actually mounted, in layout points. Both
/// bars reserve the drag area, including when a desktop supplies no controls.
fn over(s: &Workspace, split: bool) -> f32 {
    let buttons = !s.settings.interface.hide_toolbar_buttons;
    let unified = s.unified_title;
    let sequence = has_sequence(s);
    let download = super::downloads_view::chip_label(s).map(|chip| {
        if chip.compact {
            DOWNLOAD_CHIP_SHORT
        } else {
            DOWNLOAD_CHIP_FULL
        }
    });
    let merged = unified && super::title_row::merged(s);
    let divider = merged && (buttons || split);
    let track = match item_count(s) {
        0 if unified && !s.slots.in_workspace() && s.focused_block().is_some() => {
            Some(super::title_row::title_floor(s, merged))
        }
        0 => None,
        1 => Some(68.),
        // Keep a visible, clickable part of the strip between the arrows.
        _ => Some(TAB_TRACK_ARROWS + 16.),
    };
    let parts = [
        buttons.then_some(28.),
        buttons.then_some(IDENTITY_MIN),
        track,
        s.has_mode_chip().then_some(mode_floor(s)),
        sequence.then_some(SEQUENCE_CHIP_FLOOR),
        s.has_waiting_prompt().then_some(super::prompts::CHIP_FLOOR),
        s.activity_chip_shown().map(|summary| {
            ACTIVITY_CHROME
                + rune::text::measure(&summary.label(), &[], medium(11.5), None)
                    .0
                    .ceil()
        }),
        download,
        Some(DRAG_SPACE),
        (split && (unified || !buttons)).then_some(if unified { 28. } else { 34. }),
        buttons.then_some(if unified {
            28. * 3. + GAP * 2.
        } else if split {
            136.
        } else {
            102.
        }),
        divider.then_some(7.),
        merged.then_some(super::pane_header::action_width(4)),
        (merged && super::title_row::has_strip(s)).then_some(64.),
    ];
    let drawn = parts.iter().flatten();
    let gaps = GAP * (drawn.clone().count() - 1) as f32;
    let ends = if unified {
        super::title_row::leading(s) + MARGIN
    } else {
        window_controls::left_width(s) + window_controls::right_width(s, split)
    };
    (ends + drawn.sum::<f32>() + gaps - s.viewport[0] / s.ui_scale()).max(0.)
}

/// Split workspace yields to the other buttons and live status chips.
pub(super) fn split_fits(s: &Workspace) -> bool {
    s.multi_server_enabled()
        && over(s, true)
            <= if s.settings.interface.hide_toolbar_buttons {
                0.
            } else {
                IDENTITY_MIN - IDENTITY_SQUEEZED
            }
}

pub(super) struct Budget {
    identity: f32,
    mode: f32,
    sequence: f32,
    prompt: f32,
    download: f32,
    pub compact_actions: bool,
    pub title_gap: f32,
    pub title_shortfall: f32,
}

pub(super) fn shortfall(s: &Workspace) -> Budget {
    let mut left = over(s, split_fits(s));
    let mut squeeze = |present: bool, full: f32, floor: f32| {
        let give = if present { left.min(full - floor) } else { 0. };
        left -= give;
        full - give
    };
    let identity = squeeze(
        !s.settings.interface.hide_toolbar_buttons,
        IDENTITY_MIN,
        IDENTITY_SQUEEZED,
    );
    let mode = squeeze(
        s.has_mode_chip() && !s.in_copy_mode(),
        mode_floor(s),
        MODE_CHIP_SQUEEZED,
    );
    let download = squeeze(
        super::downloads_view::chip_label(s).is_some_and(|chip| chip.compact),
        DOWNLOAD_CHIP_SHORT,
        48.,
    );
    let prompt = squeeze(s.has_waiting_prompt(), super::prompts::CHIP_FLOOR, 40.);
    // A merged title can give up its split buttons and narrow the gaps
    // before cutting the prefix. The 76 pt traffic lights leave no slack
    // with a prompt, mode, tab arrows and Retry all present.
    let merged = s.unified_title && super::title_row::merged(s);
    let sequence = squeeze(!merged && has_sequence(s), SEQUENCE_CHIP_FLOOR, 48.);
    Budget {
        identity,
        mode,
        sequence,
        download,
        prompt,
        compact_actions: left > 0.,
        title_gap: if merged && left > 0. && has_sequence(s) {
            4.
        } else {
            GAP
        },
        // Compact actions remove two pane buttons and the divider. Retry,
        // when present, also moves out of the title row.
        title_shortfall: (left
            - (super::pane_header::action_width(4) - super::pane_header::action_width(2))
            - 7.
            - GAP
            - if s.unified_title && super::title_row::has_strip(s) {
                64. + GAP
            } else {
                0.
            })
        .max(0.),
    }
}

/// Workspace identity appears once. A server's host follows the session on the same line.
pub(super) fn identity(s: &Workspace, budget: &Budget) -> El {
    let p = palette();
    let model = s.model();
    let host = &s.settings.hosts[s.active].label;
    let workspace = s.open_workspace();
    let name = workspace
        .map(|ws| ws.name.clone())
        .or_else(|| model.view().and_then(|v| v.label.clone()))
        .unwrap_or_else(|| "Choose session".into());
    let label = if workspace.is_some() {
        name.clone()
    } else {
        format!("{name} · {host}")
    };
    let words = budget.identity >= IDENTITY_SQUEEZED + IDENTITY_WORDS;
    let floor = if words {
        budget.identity
    } else {
        IDENTITY_SQUEEZED
    };
    let tight = narrow_bar(s)
        && (s.bar_chips() != 0 && (has_tab_track(s) || !s.has_waiting_prompt())
            || !s.shown_pins().is_empty()
            || s.bar_room() < SMALLEST_BAR
            || floor < IDENTITY_MIN);
    // On a crowded bar keep the session's name. The full identity is still
    // in the tooltip and accessible name, and connection trouble takes priority.
    let detail = if workspace.is_some() || s.first_run() {
        None
    } else if !model.connected {
        Some((offline_word(model, "Reconnecting"), p.warning_on_chip))
    } else if !tight && s.hosts.iter().filter(|h| h.model.connected).count() > 1 {
        Some((host.as_str(), p.muted_on_track))
    } else {
        None
    };
    let icon = if workspace.is_some() {
        &WORKSPACE_GRID
    } else {
        s.host_icon(s.active)
    };
    let mut button = row()
        .key("identity")
        .role("button")
        .label(format!("{label} · Switch session"))
        .min_w(floor)
        .max_w(if tight { floor } else { IDENTITY_MAX })
        .shrink()
        .h(28.)
        .px(8.)
        .gap(6.)
        .center_y()
        .radius(8.)
        .hover(tint(0.08))
        .help(format!("{label} · {}", s.switch_session_help()))
        .on_layout(|s: &mut Workspace, r| s.title_session = r)
        .on_press(|s: &mut Workspace, tx: &mut Tx| {
            s.picker(true);
            tx.blur();
        })
        .on_secondary_press(|s: &mut Workspace, p, _| {
            if s.slots.in_workspace() {
                s.open_workspace_menu_at("identity");
            } else if let Some(session) = s.model().selected.clone() {
                s.session_menu(s.active, session, (p.x, p.y));
            }
        })
        .child(glyph(icon, 14., rgb(p.muted_on_track)));
    if words {
        button = button
            .child(
                text(name.clone())
                    .font(medium(12.5))
                    .color(rgb(ink()))
                    .truncate()
                    .help_when_truncated(name)
                    .grow(1.)
                    .shrink()
                    .min_w(0.),
            )
            .children(detail.map(|(value, tone)| {
                text(format!("· {value}"))
                    .key("identity-host")
                    .font(ui(11.5))
                    .color(rgb(tone))
                    .truncate()
                    .shrink()
                    .min_w(0.)
            }));
    } else {
        button = button.justify_center();
    }
    button = button.child(glyph(&CHEVRON, 14., rgb(p.muted_on_track)));
    chip_press(if s.unified_title {
        button
    } else {
        chip(button)
    })
}

/// The session's tabs on their track, `track` tall with `pill` tall tabs. With no tab to show
/// (no session on screen, or one whose view hasn't arrived) there is no track: an empty one
/// would be a sliver of chip.
pub(super) fn tab_track(s: &Workspace, track: f32, pill: f32) -> El {
    let pins = s.shown_pins();
    let count = item_count(s);
    let p = palette();
    let translucent = s.background_opacity() < 1.;
    let fill = s.settings.interface.tabs_fill_available_space;
    let mut floors = -2.;
    let mut names = row()
        .key("tab-names")
        .h(pill)
        .gap(2.)
        .on_layout(|s: &mut Workspace, r| tab_rail::content_resized(s, None, r[2]));
    for (index, pin) in pins.iter().enumerate() {
        let (label, state, active) = s.pin_presentation(pin);
        let go = pin.clone();
        let menu = pin.clone();
        let title = state.map_or_else(|| label.clone(), |state| format!("{label} · {state}"));
        let mut item = row()
            .key(format!("pinned-tab:{index}"))
            .role("tab")
            .label(title.clone())
            .focus_selected(active)
            .help(title)
            .radius(8.)
            .h_full()
            .px(9.)
            .min_w(92.)
            .max_w(184.)
            .gap(5.)
            .center_y()
            .cursor(Cursor::Pointer)
            .preserve_focus_on_press(true)
            .on_press(move |s: &mut Workspace, tx: &mut Tx| {
                s.perform(Intent::GoPinned(index + 1, go.clone()), tx);
                tx.blur();
            })
            .on_secondary_press(move |s: &mut Workspace, p, _| {
                s.pin_menu(menu.clone(), (p.x, p.y));
            })
            .children(
                (active && translucent)
                    .then(|| super::theme::see_through(p.surface_active_tab, 8., 1.)),
            )
            .child(host_glyph(
                s,
                format!("pinned-host:{index}"),
                &pin.endpoint,
                if active {
                    p.surface_active_tab
                } else {
                    p.surface_track
                },
            ))
            .child(
                text(label.clone())
                    .key(format!("pinned-label:{index}"))
                    .font(medium(11.5))
                    .color(rgb(if active { ink() } else { p.muted_on_track }))
                    .truncate()
                    .help_when_truncated(label)
                    .shrink(),
            );
        if active {
            item = tab_rail::follow_selected(item, None, format!("pinned-tab:{index}"))
                .border(1., border_strong());
            if !translucent {
                item = item.fill(rgb(p.surface_active_tab));
            }
        } else {
            item = item.hover(tint(0.09));
        }
        if let Some(state) = state {
            item = item.child(text(state).font(medium(11.5)).color(rgb(p.warning_on_chip)));
        }
        if fill {
            floors += 94.;
            item = item.grow(1.);
        }
        names = names.child(item);
    }
    if count > pins.len() {
        if !pins.is_empty() {
            names = names.child(
                el().key("pinned-divider")
                    .w(1.)
                    .h(14.)
                    .self_center()
                    .fill(border_strong()),
            );
            floors += 3.;
        }
        let (all, added) = tab_rail::append(s, s.slot_ctx(None).expect("active server"), names);
        names = all;
        floors += added;
    }
    if fill {
        // A width of its own, so the scrolling strip does not size the row from its tabs'
        // names: it takes the strip's width, and never less than the tabs' floors.
        let floors = floors.max(0.);
        names = names.grow(1.).w(floors).min_w(floors);
    }
    let overflow = count > 1 && s.tab_strip.overflows();
    let mut strip = s
        .tab_strip
        .scroller(row().key("tabs").min_w(0.).shrink().h(pill), overflow)
        .on_layout(|s: &mut Workspace, r| s.tab_strip.viewport = r)
        .child(names);
    strip = s.rearrange.measure_rail(strip, super::drag::Rail::Toolbar);
    let mut track = row()
        .key("tab-track")
        .on_layout(|s: &mut Workspace, r| s.tab_strip.room = r[2] - 4.)
        .h(track)
        .radius(8.)
        .px(2.)
        .gap(1.)
        .center_y()
        .min_w(0.)
        .shrink();
    if count > 1 && translucent {
        track = track.child(super::theme::see_through(p.surface_track, 8., 0.));
    } else if count > 1 {
        track = track.fill(rgb(p.surface_track));
    }
    if fill {
        track = track.grow(1.);
        strip = strip.grow(1.);
    }
    if overflow {
        track = track.child(
            chrome_button_in(
                "previous-tabs",
                &LEFT,
                "Scroll previous tabs",
                "Scroll previous tabs",
                26.,
                rgb(ink()),
                |s, tx| {
                    s.clear_focus_history_walk();
                    s.scroll_tabs(-1, tx);
                },
            )
            .live_opacity(&s.tab_strip.fade[0]),
        );
    }
    track = track.child(strip);
    if overflow {
        track = track
            .child(
                chrome_button_in(
                    "next-tabs",
                    &RIGHT,
                    "Scroll next tabs",
                    "Scroll next tabs",
                    26.,
                    rgb(ink()),
                    |s, tx| {
                        s.clear_focus_history_walk();
                        s.scroll_tabs(1, tx);
                    },
                )
                .live_opacity(&s.tab_strip.fade[1]),
            )
            .min_w(TAB_TRACK_ARROWS + 16.);
    }
    chip_press(
        track
            .min_w(if overflow {
                TAB_TRACK_ARROWS + 16.
            } else {
                68.
            })
            .on_press(|_: &mut Workspace| {}),
    )
}

pub(super) enum ButtonTone {
    Plain,
    Active,
    Close,
}

/// A toolbar button at the right end: the fill stays inside the 28 pt button, but the hit
/// area takes the bar's whole height (and the last one its right margin), so the corner above
/// Close closes.
pub(super) fn bar_button(
    key: &str,
    i: &'static rune::Icon,
    label: &str,
    help: &str,
    width: f32,
    tone: ButtonTone,
    f: impl Fn(&mut Workspace, &mut Tx) + 'static,
) -> El {
    let hover = if matches!(tone, ButtonTone::Close) {
        rgb(danger()).alpha(0.22)
    } else {
        tint(0.09)
    };
    row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .w(width)
        .h(TOOLBAR)
        .pr(width - 34.)
        .center_y()
        .justify_start()
        .cursor(Cursor::Pointer)
        .hover_group()
        .preserve_focus_on_press(true)
        .tab_index(-1)
        .help(help.to_owned())
        .on_press(move |s: &mut Workspace, tx: &mut Tx| {
            f(s, tx);
            tx.blur();
        })
        .child(
            el().size(28., 28.)
                .ml(3.)
                .radius(8.)
                .fill(tint(if matches!(tone, ButtonTone::Active) {
                    0.06
                } else {
                    0.
                }))
                .center()
                .child(
                    el().pin(Some(0.), Some(0.), Some(0.), Some(0.))
                        .radius(8.)
                        .fill(hover)
                        .group_opacity(0., 1.),
                )
                .child(glyph(i, 15., rgb(muted()))),
        )
}

/// Keep the same pitch without an active press target when Commands has no
/// session in which to create a tab. A connected session with no tabs is valid.
pub(super) fn new_tab_button(s: &Workspace) -> El {
    let model = s.model();
    if !model.connected || model.view().is_none() {
        let (w, h, icon) = if s.unified_title {
            (28., 28., 16.)
        } else {
            (34., TOOLBAR, 15.)
        };
        return row()
            .key("new-tab")
            .role("button")
            .label("New tab")
            .help("Connect to a session to open a new tab")
            .size(w, h)
            .center()
            .disabled(true)
            .opacity(0.35)
            .child(glyph(&PLUS, icon, rgb(muted())));
    }
    let help = s.shortcut_help("New tab", "client.tab.new");
    let open = |s: &mut Workspace, tx: &mut Tx| s.perform(Intent::NewWindow, tx);
    if s.unified_title {
        chrome_button("new-tab", &PLUS, &help, 28., open)
    } else {
        bar_button(
            "new-tab",
            &PLUS,
            "New tab",
            &help,
            34.,
            ButtonTone::Plain,
            open,
        )
    }
}

/// The workspace button's tooltip: what a press opens now.
pub(super) fn workspace_split_help(s: &Workspace) -> String {
    if s.slots.in_workspace() {
        "Workspace layout".to_owned()
    } else {
        "Workspaces".to_owned()
    }
}

/// A press, like a right-click, opens the workspace menu under the button: the workspaces in
/// one server's view, the layout in a workspace.
pub(super) fn workspace_split_press(s: &mut Workspace, _: &mut Tx) {
    s.open_workspace_split_menu();
}

/// The workspace button, while multi-server workspaces are on and the bar has room
/// ([`split_fits`]). Its glyph is lit while a workspace is open.
fn workspace_split(s: &Workspace) -> Option<El> {
    if !split_fits(s) {
        return None;
    }
    Some(
        bar_button(
            "workspace-split",
            &WORKSPACE_GRID,
            "Split workspace",
            &workspace_split_help(s),
            34.,
            if s.slots.in_workspace() {
                ButtonTone::Active
            } else {
                ButtonTone::Plain
            },
            workspace_split_press,
        )
        .on_secondary_press(|s: &mut Workspace, _, _| s.open_workspace_split_menu()),
    )
}

/// One chip while a tab out of sight waits on the person, or failing that has errored:
/// `3 need you`, `1 error`. A press opens the Activity list. It is drawn only in the
/// toolbar, never floated over the terminal: a tab can wait for hours.
pub(super) fn activity_chip(s: &Workspace) -> Option<El> {
    let summary = s.activity_chip_shown()?;
    let label = summary.label();
    let color = rgb(chip_ink(summary.tone()));
    Some(chip_press(chip(
        row()
            .key("activity-chip")
            .role("button")
            .label(format!("Activity: {label}"))
            .h(28.)
            .px(8.)
            .gap(4.)
            .center_y()
            .hover(tint(0.08))
            .help(format!(
                "{} · {}",
                summary.breakdown(),
                s.shortcut_help("Show activity", super::activity_list::ACTION)
            ))
            // The list's first field takes focus, just as it does from Commands.
            .on_press(|s: &mut Workspace| s.show_activity_elsewhere())
            .child(
                glyph(summary.icon(), 12., color)
                    .key("activity-chip-icon")
                    .inert(),
            )
            .child(text(label).font(medium(11.5)).color(color)),
    )))
}

/// One chip while a transfer receives, `↓ build.log 42%` or `↓ 3 files`, and none otherwise,
/// like the pending-sequence chip. When the bar is short of room it is `↓ 42%` (see
/// `downloads_view::chip_label`). A press opens the Downloads popover under the chip.
fn download_chip(s: &Workspace, short_width: f32) -> Option<El> {
    let text_of = super::downloads_view::chip_label(s)?;
    let super::downloads_view::ChipText {
        label,
        short,
        compact,
        percent,
    } = text_of;
    let spoken = match &percent {
        Some(percent) => format!("{label} {percent}"),
        None => label.clone(),
    };
    let spoken = format!("Downloads: {}", spoken.trim_start_matches("↓ "));
    let shown = if compact { short } else { label };
    let squeezed = compact && short_width < 56.;
    Some(chip_press(chip(
        row()
            .key("download-chip")
            .role("button")
            .label(spoken.clone())
            .h(28.)
            .min_w(if compact { 28. } else { 64. })
            .max_w(if compact {
                short_width
            } else {
                DOWNLOAD_CHIP_FULL
            })
            .px(if squeezed { 5. } else { 8. })
            .gap(if squeezed { 3. } else { 5. })
            .justify_center()
            .center_y()
            .hover(tint(0.08))
            .help(format!("{spoken} · click for the list"))
            .on_layout(|s: &mut Workspace, r| s.downloads.chip = r)
            .on_press(|s: &mut Workspace, tx: &mut Tx| {
                s.open_downloads_from_chip(tx);
                tx.blur();
            })
            // Cut by width in the middle, so a long name keeps its extension and the percent
            // keeps its place.
            .child(
                text(shown)
                    .font(medium(11.5))
                    .color(rgb(ink()))
                    .truncate_middle()
                    .shrink(),
            )
            .children(percent.map(|p| {
                text(p)
                    .font(medium(11.5))
                    .color(rgb(palette().muted_on_track))
            })),
    )))
}

/// The innermost active key mode stays visible for as long as it is active, in the toolbar or
/// floating over the pane, whether or not key sequence hints are on: an exclusive mode swallows
/// the keys it does not bind, so its name is how a person knows why nothing answers. The name
/// truncates, and a narrow bar gives the `mode` word's room to the name. The accessible name
/// and the tooltip keep the whole name at every width.
pub fn mode_chip(s: &Workspace) -> Option<El> {
    mode_chip_at(s, mode_floor(s))
}

/// The mode chip with `floor` as the least it shrinks to.
fn mode_chip_at(s: &Workspace, floor: f32) -> Option<El> {
    if let Some(copy_label) = s.copy_mode_chip_label(false) {
        let label = if s.bar_room() < 720. {
            s.copy_mode_chip_label(true).unwrap()
        } else {
            copy_label.clone()
        };
        let words = row()
            .key("mode-chip")
            .role("status")
            .h(28.)
            .shrink()
            .min_w(floor)
            .max_w(150.)
            .px(6.)
            .gap(5.)
            .center_y()
            .label(format!("Copy mode: {copy_label}"))
            .help(format!("Copy mode ({copy_label}) · Escape or q to leave"));
        return Some(chip(
            words.child(
                text(label)
                    .key("mode-name")
                    .font(medium(11.5))
                    .color(rgb(ink()))
                    .truncate(),
            ),
        ));
    }
    let name = s.key_mode()?;
    let mut words = row()
        .key("mode-chip")
        .role("status")
        .h(28.)
        .shrink()
        .min_w(floor)
        .max_w(150.)
        .px(8.)
        .gap(5.)
        .center_y()
        .label(format!("Key mode: {name}"))
        .help(format!("Key mode {name} · Escape to leave"));
    if !narrow_bar(s) {
        words = words.child(text("mode").font(ui(10.5)).color(rgb(muted())));
    }
    Some(chip(
        words.child(
            text(name.to_owned())
                .key("mode-name")
                .font(medium(11.5))
                .color(rgb(ink()))
                .truncate(),
        ),
    ))
}

/// A pending key sequence remains visible even without the toolbar row.
fn has_sequence(s: &Workspace) -> bool {
    s.settings.terminal.key_sequence_hints
        && s.bindings.pending_label(s.effective_keymap()).is_some()
}

fn sequence_chip(s: &Workspace, floor: f32) -> Option<El> {
    if !s.settings.terminal.key_sequence_hints {
        return None;
    }
    let label = s.bindings.pending_label(s.effective_keymap())?;
    Some(chip(
        el().key("pending-sequence")
            .h(28.)
            .shrink()
            .min_w(floor)
            .max_w(170.)
            .px(8.)
            .center_y()
            .label(format!("Key sequence: {label}"))
            .help(format!(
                "{label} — waiting for the next key; Escape cancels"
            ))
            .child(
                text(format!("{label} …"))
                    .font(medium(11.5))
                    .color(rgb(ink()))
                    .truncate(),
            ),
    ))
}

pub(super) fn live_chips(s: &Workspace, budget: &Budget) -> impl Iterator<Item = El> {
    let height = if s.unified_title { 26. } else { 28. };
    [
        mode_chip_at(s, budget.mode),
        sequence_chip(s, budget.sequence),
        super::prompts::chip(s, narrow_bar(s), budget.prompt),
        activity_chip(s),
        download_chip(s, budget.download),
    ]
    .into_iter()
    .flatten()
    .map(move |e| e.h(height))
}

/// Only live status chips float when the toolbar is absent, never invisible bar controls.
pub fn floating_status(s: &Workspace) -> Option<El> {
    let chips = [
        mode_chip(s),
        sequence_chip(s, SEQUENCE_CHIP_FLOOR),
        super::prompts::chip(s, narrow_bar(s), super::prompts::CHIP_FLOOR),
        download_chip(s, DOWNLOAD_CHIP_SHORT),
    ];
    if chips.iter().all(Option::is_none) {
        return None;
    }
    let mut line = row().gap(GAP).shrink().min_w(0.);
    for chip in chips.into_iter().flatten() {
        line = line.child(
            if s.unified_title && super::toolbar_reveal::shows_title_strip(s) {
                chip.h(26.)
            } else {
                el().radius(8.)
                    .fill(rgb(popover()))
                    // Status-only chips have no handler of their own. Keep
                    // presses off the terminal or slot tab underneath.
                    .preserve_focus_on_press(true)
                    .tab_index(-1)
                    .pointer_buttons([rune::PointerButton::Middle])
                    .on_press(|_: &mut Workspace| {})
                    .on_secondary_press(|_: &mut Workspace, _, _| {})
                    .shrink()
                    .min_w(0.)
                    .box_shadow(shadow(0., 4., 14., drop_shadow(0.45)))
                    .child(chip)
            },
        );
    }
    Some(line)
}

pub fn toolbar(s: &Workspace) -> El {
    let fill = s.settings.interface.tabs_fill_available_space && has_tab_track(s);
    let budget = shortfall(s);
    let split = workspace_split(s);
    let window_buttons = window_controls::right(s, split.is_some());
    let at_right = !window_buttons.is_empty();
    let show_buttons = !s.settings.interface.hide_toolbar_buttons;
    let has_end = show_buttons || at_right;
    let (split, end_split) = if has_end {
        (None, split)
    } else {
        (split, None)
    };
    row()
        .key("toolbar")
        .w_full()
        .h(TOOLBAR)
        // Window buttons at the left end reach the window's edge themselves.
        .pl(if window_controls::at_left(s) {
            0.
        } else {
            MARGIN
        })
        .pr(if has_end { 0. } else { MARGIN })
        .gap(GAP)
        .center_y()
        .window_drag()
        .children(window_controls::left(s))
        .children(show_buttons.then(|| {
            chrome_button(
                "toggle-sidebar",
                &SIDEBAR,
                &s.shortcut_help("Toggle sidebar", "client.sidebar.toggle"),
                28.,
                |s, tx| s.perform(Intent::Sidebar, tx),
            )
        }))
        .children(show_buttons.then(|| identity(s, &budget)))
        // A part that is absent is no child at all: an empty one would still take a gap.
        .children(has_tab_track(s).then(|| tab_track(s, 28., 26.)))
        .children(live_chips(s, &budget))
        // Always at least 48pt of window to drag, outside the tabs.
        .child(
            el().key("title-drag")
                .grow(if fill { 0. } else { 1. })
                .min_w(DRAG_SPACE)
                .h_full(),
        )
        .children(split)
        .children(has_end.then(|| {
            let mut end = row().center_y().children(end_split);
            if show_buttons {
                end = end
                    .child(bar_button(
                        "commands",
                        &COMMAND,
                        "Commands",
                        &s.shortcut_help("Commands, sessions and tabs", "client.palette.toggle"),
                        34.,
                        ButtonTone::Plain,
                        |s, _| s.picker(false),
                    ))
                    .child(new_tab_button(s))
                    .child(bar_button(
                        "settings",
                        &SETTINGS,
                        "Settings",
                        &s.shortcut_help("Settings", "client.settings"),
                        34.,
                        ButtonTone::Plain,
                        |s, tx| s.perform(Intent::Settings, tx),
                    ));
            }
            end.children(window_buttons)
                .pr(if at_right { 0. } else { MARGIN })
        }))
}

impl Workspace {
    pub fn scroll_tabs(&mut self, direction: i32, tx: &mut Tx) {
        self.tab_strip.step("tabs", direction, tx);
    }
}
