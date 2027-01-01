//! Two local, default-off pane focus preferences (#304): **Fade inactive panes** lays a veil
//! over the terminals of the panes without the keyboard, and **Focus follows mouse** focuses
//! the pane the pointer moves into.
//!
//! The veil is chrome over a terminal, never the terminal: no cell, colour, cursor or selection
//! is redrawn for it, it takes no input, it lands and leaves at once, and it changes no
//! geometry, so nothing is resized on the server. A hover focus is the request a click on the
//! pane sends, `session.focus_block`, once for each pane the pointer crosses into and stays in.
use super::{
    slots::SlotCtx,
    theme::*,
    workspace::{HostId, Workspace},
};
use rex_rune::color::is_light;
use rexrs::api::session::Window;
use rune::{El, PointerEvent, Tx, el};
use std::time::Duration;

/// The veil's share of an inactive pane on a dark terminal background: the pane's own
/// background colour over its terminal, composited in linear light as everything Rune draws.
/// Default text at 7:1 or better keeps at least 4.5:1 under it.
pub const VEIL_ON_DARK: f32 = 0.4;
/// The same on a light background, where a little of the background lightens dark text far
/// more than this much of a dark one dims light text. It keeps the same 7:1 to 4.5:1 floor.
pub const VEIL_ON_LIGHT: f32 = 0.08;

/// How long the pointer stays in a pane before Focus follows mouse focuses it, so a pass over
/// a pane on the way to another focuses nothing.
pub const FOCUS_AFTER: Duration = Duration::from_millis(120);

/// The veil's alpha over a terminal whose background is `body`.
pub fn veil_alpha(body: u32) -> f32 {
    if is_light(body) {
        VEIL_ON_LIGHT
    } else {
        VEIL_ON_DARK
    }
}

/// Whether Fade inactive panes dims anything in a slot that shows `panes` panes: it is on, and
/// there is more than one pane on screen. A tab's lone pane, and a pane zoomed over the whole
/// tab, have no neighbour to recede behind; a slot's lone pane beside other slots does. Decided
/// once for a slot, from the placements it already drew.
pub fn fading(s: &Workspace, panes: usize) -> bool {
    s.settings.interface.fade_inactive_panes && (s.slots.has_siblings() || panes > 1)
}

/// Whether `block`'s pane fades in a slot that is [`fading`]: every pane but the focused pane
/// of the tab drawn in the slot with the keyboard. Window focus, an open popup and copy mode
/// change none of it.
pub fn fades(fading: bool, cx: SlotCtx<'_>, window: &Window, block: &str) -> bool {
    fading && !(cx.focused && window.focused_block_id.as_deref() == Some(block))
}

/// The veil over an inactive pane's terminal, in its body's box: `inset` keeps it inside a
/// card's border and `corners` follow the body's. Inert, so the terminal under it works as
/// everywhere else, and never on a spring.
pub fn veil(block: &str, body: u32, inset: [f32; 4], corners: [f32; 4]) -> El {
    let [left, top, right, bottom] = inset;
    el().key(format!("pane-veil:{block}"))
        .pin(Some(left), Some(top), Some(right), Some(bottom))
        .corners(corners)
        .continuous_corners()
        .fill(rgb(body).alpha(veil_alpha(body)))
        .inert()
        .motion(STILL)
        .transition(no_presence())
}

/// What Focus follows mouse remembers between pointer events. Never saved.
#[derive(Default)]
pub struct Follow {
    /// Pointer moves heard anywhere over the pane area, counted so a pane can tell a move that
    /// followed its own from one that came back after a gutter, a divider or another pane.
    moves: u64,
    /// The pane the pointer is in, as its moves say.
    stay: Option<Stay>,
}

/// The pointer's stay in one pane, from the move that brought it in to the one that takes it
/// out. A pane that only came under a resting pointer (a tab switch, a split, a close) has no
/// stay, and keeps the focus Rex gave it.
struct Stay {
    key: (HostId, String),
    /// The host's connection when the pointer crossed in: only that connection is asked.
    epoch: u64,
    /// Whether it crossed in free: no button held, no finger, no gesture under way. Decided at
    /// the crossing and kept until the pointer leaves, so a drag that overshoots into a pane
    /// never makes it one the pointer moved into, however it moves there after the release.
    free: bool,
    /// [`Follow::moves`] at its last move here.
    seen: u64,
}

impl Follow {
    /// Forget where the pointer is: the window lost focus, or the pointer left the panes.
    pub fn forget(&mut self) {
        self.stay = None;
    }
}

/// The pane area's part in Focus follows mouse: it counts the pointer's moves over the panes
/// and what lies between them, and hears it leave. Like the toolbar's reveal edge, it watches
/// from an ancestor, so nothing is put over a pane.
pub fn watch(s: &Workspace, area: El) -> El {
    if !s.settings.interface.focus_follows_mouse {
        return area;
    }
    area.on_pointer_move_local(|s: &mut Workspace, _: PointerEvent, tx: &mut Tx| {
        s.pane_follow.moves = s.pane_follow.moves.wrapping_add(1);
        tx.live_only();
    })
    .on_hover_change(|s: &mut Workspace, inside: bool, tx: &mut Tx| {
        if !inside {
            s.pane_follow.forget();
        }
        tx.live_only();
    })
}

/// Focus follows mouse on a pane's card, header included: the pane takes focus once the
/// pointer has crossed into it free and stayed [`FOCUS_AFTER`]. Rune starts no wait while a
/// button is held, cancels one on a press or when the window loses focus, reports nothing for
/// a finger, and hears nothing through a card, popup or dialog above this one.
pub fn follow(s: &Workspace, card: El, key: (HostId, String)) -> El {
    if !s.settings.interface.focus_follows_mouse {
        return card;
    }
    let entered = key.clone();
    card.on_pointer_move_local(move |s: &mut Workspace, p: PointerEvent, tx: &mut Tx| {
        s.pane_moved(&key, p.pressing || p.touch(), tx);
        // The view reads none of it.
        tx.live_only();
    })
    .on_hover_change(move |s: &mut Workspace, inside: bool, tx: &mut Tx| {
        if inside {
            s.pane_hovered(&entered, tx);
        } else {
            tx.live_only();
        }
    })
    .hover_delays(FOCUS_AFTER, Duration::ZERO)
}

impl Workspace {
    /// Whether a pane the pointer came to rest in may take focus now: only from the bare main
    /// view of a focused window, with no button held and no gesture, popup, dialog, prompt,
    /// copy mode, find bar or focused text field in the way.
    fn hover_may_focus(&self, tx: &Tx) -> bool {
        self.settings.interface.focus_follows_mouse
            && self.window_focused
            && self.panel.is_none()
            && !self.pointer_busy(tx)
            && !self.in_copy_mode()
            && !tx.text_focused()
            && !self
                .active_terminal()
                .is_some_and(|term| term.search.is_some())
    }

    /// A button is held or a pointer gesture is under way: a press, a terminal selection or
    /// forwarded mouse gesture, a divider, floating layer, slot or tab and pane drag, or a
    /// file dragged in from another app.
    fn pointer_busy(&self, tx: &Tx) -> bool {
        tx.pressing()
            || self.drag.is_some()
            || self.layer_drag.is_some()
            || self.slot_drag.is_some()
            || self.rearrange.gesture.is_some()
            || self.drop_hover.is_some()
            || self
                .terminals
                .values()
                .any(|term| term.selecting || term.mouse.is_some())
    }

    /// The pointer moved over `key`'s pane, with a button or a finger down when `held`. A move
    /// that follows the pane's own continues its stay; any other is a crossing into it, free or
    /// not as it is made.
    fn pane_moved(&mut self, key: &(HostId, String), held: bool, tx: &Tx) {
        let moves = self.pane_follow.moves;
        if let Some(stay) = &mut self.pane_follow.stay
            && stay.key == *key
            // The area counts this move before or after the pane hears it.
            && moves.wrapping_sub(stay.seen) <= 1
        {
            stay.seen = moves;
            return;
        }
        let free = !held && !self.pointer_busy(tx);
        let epoch = self
            .host_index(key.0)
            .map_or(0, |host| self.hosts[host].model.connection_epoch);
        self.pane_follow.stay = Some(Stay {
            key: key.clone(),
            epoch,
            free,
            seen: moves,
        });
    }

    /// A pane's delayed hover enter. It focuses the pane as a click on it would, with the one
    /// `session.focus_block` request, when the pointer crossed into it free and the host is
    /// still on the connection it crossed in on; nothing is sent for the focused pane, and no
    /// state is applied ahead of the server. It sends no terminal input and clears no
    /// selection. Like a click, a focus it asked for ends a focus history walk; a hover that
    /// asked for nothing, or whose request could not be queued, leaves the walk alone.
    fn pane_hovered(&mut self, key: &(HostId, String), tx: &mut Tx) {
        let asked = (|| {
            let stay = self.pane_follow.stay.as_ref()?;
            if stay.key != *key || !stay.free {
                return None;
            }
            let model = &self.hosts[self.host_index(key.0)?].model;
            if !model.connected || model.connection_epoch != stay.epoch {
                return None;
            }
            if !self.hover_may_focus(tx) || self.focused_key().as_ref() == Some(key) {
                return None;
            }
            self.focus_terminal(key).then_some(())
        })();
        match asked {
            Some(()) => self.clear_focus_history_walk(),
            None => tx.live_only(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rex_rune::{
        chrome_theme::BUILTINS,
        color::{contrast, luminance},
    };

    /// `text` on `body` under the veil, composited in linear light.
    fn veiled(text: u32, body: u32) -> f32 {
        let a = veil_alpha(body);
        let (text, body) = (luminance(text), luminance(body));
        let text = (1. - a) * text + a * body;
        (text.max(body) + 0.05) / (text.min(body) + 0.05)
    }

    #[test]
    fn default_text_at_seven_to_one_keeps_four_and_a_half_under_the_veil() {
        // The floor itself, on the two polarities' extremes.
        for (text, body) in [(0x000000, 0xffffff), (0xffffff, 0x000000)] {
            assert!(veiled(text, body) >= 4.5);
        }
        // The weakest veiled default text on each polarity, with what it was before.
        let mut weakest: [Option<(&str, f32, f32)>; 2] = [None; 2];
        let mut checked = 0;
        for builtin in BUILTINS.iter() {
            let theme = builtin.theme();
            let (Some(text), Some(body)) = (theme.foreground, theme.background) else {
                continue;
            };
            let (plain, dim) = (contrast(text, body), veiled(text, body));
            assert!(
                plain >= 7.,
                "{}: default text starts at {plain:.2}",
                builtin.name
            );
            assert!(dim < plain, "{}: the veil dims", builtin.name);
            assert!(dim >= 4.5, "{}: {plain:.2} fell to {dim:.2}", builtin.name);
            let slot = &mut weakest[usize::from(is_light(body))];
            if slot.is_none_or(|(_, _, least)| dim < least) {
                *slot = Some((builtin.name, plain, dim));
            }
            checked += 1;
        }
        // Every built-in but Midnight, which leaves its text to Rex.
        assert_eq!(checked, BUILTINS.len() - 1);
        assert_eq!(checked, 49);
        for (polarity, weakest) in ["dark", "light"].into_iter().zip(weakest) {
            let (name, plain, dim) = weakest.expect("both polarities are built in");
            eprintln!("weakest veiled {polarity} default text: {name} {plain:.2}:1 -> {dim:.2}:1");
        }
    }
}
