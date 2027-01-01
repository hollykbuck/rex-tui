//! Window-local composition of whole Rex tabs.
use super::{
    navigation::Visit,
    panel::{Entry, Intent, PanelKind},
    workspace::{HostId, Workspace},
};
use rex_rune::{
    connection::{ActionWindow, HostCommand, HostModel, Visible, VisibleWindow},
    settings::workspaces::SavedSlot,
    slots::{self, Direction, MAX_SLOTS, Rect, SlotId, SlotTree, SplitAxis},
};
use rexrs::api::session::Window;
use rune::Tx;
use serde_json::Value;
use std::collections::HashMap;

#[path = "workspaces.rs"]
pub(super) mod workspaces;
pub use workspaces::WorkspaceAction;

pub const SPLIT_RIGHT: &str = "client.workspace.split.right";
pub const SPLIT_DOWN: &str = "client.workspace.split.down";
pub const CLOSE_SPLIT: &str = "client.workspace.close_split";
pub const SWAP_SLOTS: &str = "client.workspace.swap_slots";
pub const EQUALIZE_SPLITS: &str = "client.workspace.equalize_splits";
pub const DISABLED_NOTICE: &str =
    "Enable Multi-server workspaces in Settings → Experimental to use this.";
pub const FULL_NOTICE: &str = "A workspace holds up to four slots.";
const ALREADY_NOTICE: &str = "That session or tab is already open in this slot.";
pub const SLOT_HEADER: f32 = 28.;
pub const GAP: f32 = 6.;
/// Around the slots, inside the pane area.
pub const SLOT_OUTER: f32 = 6.;
pub const FLOOR: f32 = 96.;

fn direction_of(axis: SplitAxis) -> Direction {
    match axis {
        SplitAxis::Horizontal => Direction::Right,
        SplitAxis::Vertical => Direction::Down,
    }
}

/// What the window shows: one server's view, as without the preview, or a named workspace.
/// Only the transitions in `workspaces.rs` change it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    /// One host's selected session, this client's tab for that session, the legacy
    /// visibility command and no slot chrome. Never turned into slots behind the person's
    /// back.
    #[default]
    Server,
    /// A saved workspace by ID, drawn as one to four slots with their own headers.
    Workspace(String),
}

/// What a slot shows, checked in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    /// Its host is not connected.
    Offline,
    /// Nothing was ever chosen for it.
    Vacant,
    /// The session it was saved with is not on its host now.
    Missing,
    /// Its session's view has not arrived yet.
    Opening,
    /// Its session has no tabs.
    NoTabs,
    /// It shows a tab.
    Bound,
}

#[derive(Clone, Debug, PartialEq)]
struct Reveal {
    host: HostId,
    session: String,
    key: String,
    ordinal: usize,
    viewport: f32,
    numbers: bool,
    icons: u8,
    fill: bool,
}

#[derive(Clone, Debug)]
pub struct ViewportSlot {
    pub id: SlotId,
    pub host: HostId,
    pub session: Option<String>,
    pub window: Option<String>,
    /// Last observed explicit tab-choice sequence (`HostModel::active_tab_choice_seq`) for
    /// this slot's session, so only this client's own tab choices move the focused slot.
    pub seen_choice_seq: Option<u64>,
    pub area: Rect,
    /// The tab this slot was last bound to, as saved: kept while its session is gone, so the
    /// slot says what is missing and binds again if it comes back.
    pub saved: Option<SavedSlot>,
    pub rail: super::workspace::TabStrip,
    last_reveal: Option<Reveal>,
    reveal_again: bool,
}

impl ViewportSlot {
    fn vacant(id: SlotId, host: HostId) -> Self {
        Self {
            id,
            host,
            session: None,
            window: None,
            seen_choice_seq: None,
            area: [0.; 4],
            saved: None,
            rail: Default::default(),
            last_reveal: None,
            reveal_again: false,
        }
    }
}

pub struct Slots {
    pub leaves: Vec<ViewportSlot>,
    pub tree: SlotTree,
    pub hovered_header: Option<SlotId>,
    pub focused: SlotId,
    pub area: Rect,
    view: ViewMode,
    serial: u64,
    published: HashMap<HostId, Visible>,
    clipboard_host: Option<HostId>,
    /// Each host's selection from before the window left one server's view, for going back.
    pre_split: HashMap<HostId, Option<String>>,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            leaves: vec![ViewportSlot::vacant(SlotId(0), HostId(0))],
            tree: SlotTree::Leaf(SlotId(0)),
            hovered_header: None,
            focused: SlotId(0),
            area: [0.; 4],
            view: ViewMode::Server,
            serial: 0,
            published: HashMap::new(),
            clipboard_host: None,
            pre_split: HashMap::new(),
        }
    }
}

impl Slots {
    /// The open workspace's ID.
    pub fn workspace_id(&self) -> Option<&str> {
        match &self.view {
            ViewMode::Workspace(id) => Some(id),
            ViewMode::Server => None,
        }
    }
    /// Slot chrome, `VisibleWindows` and requested ownership, even with one slot.
    pub fn in_workspace(&self) -> bool {
        matches!(self.view, ViewMode::Workspace(_))
    }
    /// More than one slot: Swap, Equalize and dividers.
    pub fn has_siblings(&self) -> bool {
        self.in_workspace() && self.leaves.len() > 1
    }
    /// A workspace with one slot that was never given a tab.
    pub fn is_empty_canvas(&self) -> bool {
        self.in_workspace()
            && self.leaves.len() == 1
            && self.leaves[0].session.is_none()
            && self.leaves[0].saved.is_none()
    }
    pub fn can_split(&self) -> bool {
        self.leaves.len() < MAX_SLOTS
    }
    fn next_id(&mut self) -> SlotId {
        self.serial += 1;
        SlotId(self.serial)
    }
    pub fn get(&self, id: SlotId) -> Option<&ViewportSlot> {
        self.leaves.iter().find(|s| s.id == id)
    }
    pub(super) fn get_mut(&mut self, id: SlotId) -> Option<&mut ViewportSlot> {
        self.leaves.iter_mut().find(|s| s.id == id)
    }
    fn remove(&mut self, id: SlotId) -> bool {
        if !self.tree.remove(id) {
            return false;
        }
        self.leaves.retain(|s| s.id != id);
        if self.focused == id {
            self.focused = self.leaves[0].id;
        }
        true
    }
}

#[derive(Clone, Copy)]
pub struct SlotCtx<'a> {
    pub id: Option<SlotId>,
    pub host: usize,
    pub host_id: HostId,
    pub model: &'a HostModel,
    pub session: Option<&'a str>,
    pub window: Option<&'a Window>,
    pub area: Rect,
    pub focused: bool,
}

impl SlotCtx<'_> {
    pub fn key(self, block: &str) -> (HostId, String) {
        (self.host_id, block.to_owned())
    }
}

#[derive(Clone, Copy)]
pub struct SlotDrag {
    pub id: u64,
    pub start: f32,
    /// Whether the pointer has moved since the press: until it does, a click leaves the
    /// ratio alone for a double-click.
    pub moved: bool,
}

/// Keep the menu tied to the slot and pane that opened it across host wakes.
#[derive(Clone, Debug)]
pub struct SlotMenu {
    pub slot: SlotId,
    host: HostId,
    epoch: u64,
    session: Option<String>,
    window: Option<String>,
    pane: Option<String>,
    pub(super) foreground: SlotId,
}

#[derive(Clone, Copy, Debug)]
pub enum SlotAction {
    SplitPane(super::splits::SplitWay),
    ClosePane,
    NewTab,
    SplitWorkspace(SplitAxis),
    Swap,
}

impl SlotMenu {
    fn live(&self, cx: SlotCtx<'_>) -> bool {
        cx.model.connected
            && cx.model.connection_epoch == self.epoch
            && cx
                .session
                .is_some_and(|session| cx.model.views.contains_key(session))
            && cx.session == self.session.as_deref()
            && cx.window.and_then(|w| w.window_id.as_ref()) == self.window.as_ref()
    }

    fn pane_is_current(&self, cx: SlotCtx<'_>) -> bool {
        self.live(cx)
            && cx.window.is_some_and(|w| {
                w.focused_block_id == self.pane
                    && self.pane.as_ref().is_some_and(|id| {
                        w.layers
                            .iter()
                            .flat_map(|l| &l.blocks)
                            .any(|b| b.block_id.as_ref() == Some(id))
                    })
            })
    }
}

impl Workspace {
    pub fn open_slot_menu(&mut self, id: SlotId, anchor: &str) {
        let Some(cx) = self
            .slot_ctx(Some(id))
            .filter(|_| self.slots.in_workspace())
        else {
            return;
        };
        let menu = SlotMenu {
            slot: id,
            host: cx.host_id,
            epoch: cx.model.connection_epoch,
            session: cx.session.map(str::to_owned),
            window: cx.window.and_then(|w| w.window_id.clone()),
            pane: cx.window.and_then(|w| w.focused_block_id.clone()),
            foreground: self.slots.focused,
        };
        self.open_panel(PanelKind::SlotMenu(menu), "Slot actions", &[]);
        if let Some(panel) = &mut self.panel {
            panel.anchor_to = Some(anchor.to_owned());
        }
        if let Some(first) = self.entries().iter().position(|e| e.enabled) {
            self.select_row(first);
        }
    }

    fn menu_slot(&self, menu: &SlotMenu) -> Option<SlotCtx<'_>> {
        self.slot_ctx(Some(menu.slot)).filter(|cx| {
            self.slots.in_workspace()
                && self.slots.focused == menu.foreground
                && cx.host_id == menu.host
        })
    }

    // Opening a background menu never changes the keyboard slot. Only an
    // operation that needs the clicked slot as its context takes focus.
    pub(super) fn slot_action(&mut self, menu: &SlotMenu, action: SlotAction, tx: &mut Tx) {
        let Some(cx) = self.menu_slot(menu) else {
            return;
        };
        match action {
            SlotAction::Swap => self.swap_workspace_slots(menu.slot, tx),
            SlotAction::SplitWorkspace(axis) => {
                self.focus_slot(menu.slot, tx);
                self.split_workspace(axis, tx);
            }
            SlotAction::SplitPane(way) if menu.pane_is_current(cx) => {
                self.focus_slot(menu.slot, tx);
                self.perform(Intent::Split(way), tx);
            }
            SlotAction::ClosePane if menu.pane_is_current(cx) => {
                if let Some(block) = menu.pane.as_deref() {
                    super::pane_header::run(
                        self,
                        Some(menu.slot),
                        block,
                        super::panel::PaneAction::Close,
                        tx,
                    );
                }
            }
            SlotAction::NewTab if menu.live(cx) => {
                self.focus_slot(menu.slot, tx);
                self.perform(Intent::NewWindow, tx);
            }
            _ => self.inform("That slot has changed."),
        }
    }

    pub(super) fn slot_menu_entries(&self, menu: &SlotMenu) -> Vec<Entry> {
        use super::splits::SplitWay;
        let Some(cx) = self.menu_slot(menu) else {
            return Vec::new();
        };
        let aimed = |action| Intent::SlotAction(Box::new(menu.clone()), action);
        let mut entries = Vec::new();
        let mut push = |label: &str, intent, enabled, section| {
            let mut row = Entry::new(label, "", "", intent).in_section(section);
            row.enabled = enabled;
            row.danger = matches!(row.action, Intent::SlotAction(_, SlotAction::ClosePane));
            entries.push(row);
        };
        if menu.pane.is_some() {
            for (label, way) in [
                ("Split pane right", SplitWay::Right),
                ("Split pane down", SplitWay::Down),
            ] {
                push(
                    label,
                    aimed(SlotAction::SplitPane(way)),
                    menu.pane_is_current(cx),
                    0,
                );
            }
        }
        push("New tab", aimed(SlotAction::NewTab), menu.live(cx), 0);
        for (label, axis) in [
            ("Split workspace right", SplitAxis::Horizontal),
            ("Split workspace down", SplitAxis::Vertical),
        ] {
            push(
                label,
                aimed(SlotAction::SplitWorkspace(axis)),
                self.slots.can_split(),
                1,
            );
        }
        push(
            if cx.focused {
                "Swap slots"
            } else {
                "Swap with focused slot"
            },
            aimed(SlotAction::Swap),
            self.slots.has_siblings(),
            1,
        );
        push(
            "Equalize",
            Intent::ClientAction(EQUALIZE_SPLITS, Value::Null),
            self.slots.has_siblings(),
            1,
        );
        push("Switch session…", Intent::SlotPicker(menu.slot), true, 2);
        push("Close slot", Intent::CloseSlot(menu.slot), true, 2);
        if menu.pane.is_some() {
            push(
                "Close pane…",
                aimed(SlotAction::ClosePane),
                menu.pane_is_current(cx),
                3,
            );
        }
        self.shortcut_details(&mut entries);
        entries
    }

    pub fn multi_server_enabled(&self) -> bool {
        self.settings.experimental.multi_server_workspaces
    }

    /// Whether a multi-server action may run; says how to turn it on when it may not.
    pub(super) fn require_multi_server(&mut self) -> bool {
        if !self.multi_server_enabled() {
            self.inform(DISABLED_NOTICE);
        }
        self.multi_server_enabled()
    }

    /// Reveal only the rail that changed. A focus change alone must not undo
    /// a manual scroll in any other slot.
    pub(super) fn reveal_slot_tabs(&mut self, tx: &mut Tx) -> bool {
        if !self.slots.in_workspace() {
            return false;
        }
        let mut changed = false;
        for slot in &mut self.slots.leaves {
            let place = (|| {
                let host = self.hosts.iter().find(|h| h.id == slot.host)?;
                let session = slot.session.as_deref()?;
                let model = &host.model;
                let id = model
                    .window_in(session, slot.window.as_deref())?
                    .window_id
                    .as_deref()?;
                let index = model
                    .views
                    .get(session)?
                    .windows
                    .iter()
                    .position(|w| w.window_id.as_deref() == Some(id))?;
                let options = &self.settings.interface;
                model.connected.then(|| Reveal {
                    host: slot.host,
                    session: session.to_owned(),
                    key: format!("slot-tab:{}:{id}", slot.id.0),
                    ordinal: index,
                    viewport: slot.rail.viewport[2],
                    numbers: options.tab_numbers,
                    icons: options.tab_icon_count,
                    fill: options.tabs_fill_available_space,
                })
            })();
            if slot.last_reveal != place || slot.reveal_again {
                if let Some(target) = &place {
                    tx.scroll_into_view(target.key.clone());
                    changed = true;
                }
                slot.reveal_again = slot.last_reveal != place;
                slot.last_reveal = place;
            }
        }
        changed
    }

    pub fn compact_slots(&self) -> bool {
        self.settings.pane_density == rex_rune::settings::PaneDensity::Compact
    }

    /// A header reaching the top of the window keeps its controls below the
    /// toolbar reveal edge. This is part of the body bounds as well as the paint.
    pub fn slot_header_height(&self, rect: Rect) -> f32 {
        let height = if self.compact_slots() {
            26.
        } else {
            SLOT_HEADER
        };
        height + super::pane_header::clearance_in(self.slots.area, rect)
    }

    fn slot_gap(&self) -> f32 {
        if self.compact_slots() { 2. } else { GAP }
    }

    /// Where the slots go, in the pane area's own points: inset from its sides and bottom,
    /// and less from a top that already sits under the toolbar's row.
    pub fn slot_bounds(&self) -> Rect {
        let [_, _, w, h] = self.slots.area;
        if self.compact_slots() {
            return [0., 0., w, h];
        }
        let top = if super::toolbar_reveal::top_margin(self) > 0. {
            SLOT_OUTER
        } else {
            2.
        };
        [
            SLOT_OUTER,
            top,
            (w - 2. * SLOT_OUTER).max(0.),
            (h - top - SLOT_OUTER).max(0.),
        ]
    }

    pub fn slot_rects(&self) -> Vec<(SlotId, Rect)> {
        self.slots
            .tree
            .rects(self.slot_bounds(), self.slot_gap(), FLOOR)
    }

    pub fn slot_dividers(&self) -> Vec<slots::Divider> {
        self.slots
            .tree
            .dividers(self.slot_bounds(), self.slot_gap(), FLOOR)
    }

    pub fn slot_ctx(&self, id: Option<SlotId>) -> Option<SlotCtx<'_>> {
        let slot = id.map(|id| self.slots.get(id)).unwrap_or(None);
        if id.is_some() && slot.is_none() {
            return None;
        }
        let host = slot.map_or(Some(self.active), |slot| self.host_index(slot.host))?;
        let h = &self.hosts[host];
        let session = slot.map_or(h.model.selected.as_deref(), |slot| slot.session.as_deref());
        let window = if let Some(slot) = slot {
            session.and_then(|session| h.model.window_in(session, slot.window.as_deref()))
        } else {
            h.model.window()
        };
        Some(SlotCtx {
            id,
            host,
            host_id: h.id,
            model: &h.model,
            session,
            window,
            area: slot.map_or(self.area, |slot| slot.area),
            focused: id.is_none_or(|id| id == self.slots.focused),
        })
    }

    pub fn on_workspace_layout(&mut self, area: Rect) {
        self.slots.area = area;
        if self.slots.in_workspace() {
            self.place_slots();
        } else {
            self.area = area;
        }
    }

    pub fn place_slots(&mut self) {
        let [x, y, ..] = self.slots.area;
        for (id, mut rect) in self.slot_rects() {
            let header = self.slot_header_height(rect);
            rect[0] += x;
            rect[1] += y + header;
            rect[3] = (rect[3] - header).max(0.);
            if let Some(slot) = self.slots.get_mut(id) {
                slot.area = rect;
            }
            if id == self.slots.focused {
                self.area = rect;
            }
        }
    }

    pub(super) fn slot_visit(&self, id: SlotId) -> Option<Visit> {
        let cx = self.slot_ctx(Some(id))?;
        Self::slot_visit_in(self.slots.get(id)?, cx.model)
    }

    fn slot_visit_in(slot: &ViewportSlot, model: &HostModel) -> Option<Visit> {
        let session = slot.session.as_ref()?;
        Some(Visit {
            host: slot.host,
            session: session.clone(),
            window: model
                .window_in(session, slot.window.as_deref())
                .and_then(|w| w.window_id.clone())
                .or_else(|| slot.window.clone()),
        })
    }

    pub(super) fn resolve_visit(&self, visit: &Visit) -> Visit {
        let mut visit = visit.clone();
        if visit.window.is_none()
            && let Some(host) = self.host_index(visit.host)
        {
            visit.window = self.hosts[host]
                .model
                .window_in(&visit.session, None)
                .and_then(|window| window.window_id.clone());
        }
        visit
    }

    pub(super) fn slot_collision(&self, id: SlotId, visit: &Visit) -> Option<SlotId> {
        let visit = self.resolve_visit(visit);
        let model = &self.hosts[self.host_index(visit.host)?].model;
        self.slot_collision_in(id, &visit, model)
    }

    fn slot_collision_in(&self, id: SlotId, visit: &Visit, model: &HostModel) -> Option<SlotId> {
        self.slots.leaves.iter().find_map(|slot| {
            (slot.id != id
                && slot.host == visit.host
                && Self::slot_visit_in(slot, model).as_ref() == Some(visit))
            .then_some(slot.id)
        })
    }

    /// A tab of `session` for slot `id` that no other slot shows: `preferred` while it is
    /// still there (or the session's tabs are not known yet), else this client's tab for the
    /// session, else the first free one. None when every candidate is shown elsewhere.
    pub(super) fn free_window(
        &self,
        id: SlotId,
        host: HostId,
        session: &str,
        preferred: Option<&str>,
        model: &HostModel,
    ) -> Option<Option<String>> {
        let free = |window: Option<String>| {
            let visit = Visit {
                host,
                session: session.to_owned(),
                window: window.clone(),
            };
            self.slot_collision_in(id, &visit, model)
                .is_none()
                .then_some(window)
        };
        let Some(view) = model.views.get(session) else {
            return free(preferred.map(str::to_owned));
        };
        if view.windows.is_empty() {
            return free(None);
        }
        let valid = preferred.filter(|w| model.window_in(session, Some(w)).is_some());
        let active = model
            .window_in(session, None)
            .and_then(|w| w.window_id.clone());
        valid
            .map(str::to_owned)
            .into_iter()
            .chain(active)
            .chain(view.windows.iter().filter_map(|w| w.window_id.clone()))
            .find_map(|w| free(Some(w)))
    }

    pub fn bind_slot(&mut self, id: SlotId, visit: Visit) -> Result<(), SlotId> {
        let visit = self.resolve_visit(&visit);
        if let Some(other) = self.slot_collision(id, &visit) {
            return Err(other);
        }
        let Some(host) = self.host_index(visit.host) else {
            return Ok(());
        };
        let seen = Some(
            self.hosts[host]
                .model
                .active_tab_choice_seq(&visit.session)
                .unwrap_or(0),
        );
        let saved = self.saved_slot_of(&visit);
        if let Some(slot) = self.slots.get_mut(id) {
            slot.host = visit.host;
            slot.session = Some(visit.session);
            slot.window = visit.window;
            slot.seen_choice_seq = seen;
            slot.saved = Some(saved);
        }
        Ok(())
    }

    pub fn visit_slot(&mut self, id: SlotId, visit: Visit, tx: &mut Tx) {
        if !self.require_multi_server() || !self.slots.in_workspace() {
            return;
        }
        if self.slots.get(id).is_none() || self.host_index(visit.host).is_none() {
            return;
        }
        let target = self.bind_slot(id, visit).err().unwrap_or(id);
        self.focus_slot_impl(target, true, tx);
    }

    /// A person's choice for slot `id`, from its picker or a drop, kept with the workspace.
    pub fn choose_slot(&mut self, id: SlotId, visit: Visit, tx: &mut Tx) {
        if !self.require_multi_server() || !self.slots.in_workspace() {
            return;
        }
        let Some(host) = self.host_index(visit.host) else {
            return;
        };
        if !self.hosts[host].model.connected {
            self.inform("That host is offline.");
            return;
        }
        self.visit_slot(id, visit, tx);
        self.commit_canvas();
    }

    pub fn focus_slot(&mut self, id: SlotId, tx: &mut Tx) {
        if self.slots.in_workspace() && self.slots.focused != id {
            self.focus_slot_impl(id, false, tx);
        }
    }

    /// What slot `id` shows, for its card.
    pub fn slot_state(&self, id: SlotId) -> Option<SlotState> {
        let slot = self.slots.get(id)?;
        let cx = self.slot_ctx(Some(id))?;
        Some(if !cx.model.connected {
            SlotState::Offline
        } else {
            match (&slot.session, &slot.saved) {
                (None, None) => SlotState::Vacant,
                (None, Some(_)) => SlotState::Missing,
                (Some(session), _) => match cx.model.views.get(session) {
                    None => SlotState::Opening,
                    Some(view) if view.windows.is_empty() => SlotState::NoTabs,
                    Some(_) if cx.window.is_some() => SlotState::Bound,
                    Some(_) => SlotState::Opening,
                },
            }
        })
    }

    pub(super) fn cancel_slot_input(&mut self) {
        self.pending_pin = None;
        self.exit_copy_mode();
        self.cancel_rearrange();
        self.cancel_layer_drag();
        self.drag = None;
        self.cancel_slot_drag();
        self.clear_focus_history_walk();
        self.bindings.sequence.clear();
        self.forwarded.clear();
        for term in self.terminals.values_mut() {
            if let Some(edit) = &mut term.search {
                edit.focused = false;
            }
        }
    }

    fn focus_slot_impl(&mut self, id: SlotId, retarget: bool, tx: &mut Tx) {
        let Some(slot) = self.slots.get(id).cloned() else {
            return;
        };
        let Some(host) = self.host_index(slot.host) else {
            return;
        };
        if retarget || self.active != host || self.slots.focused != id {
            self.revoke_in_flight_clipboard_replies();
            self.cancel_slot_input();
            self.hosts[host]
                .connection
                .model
                .lock()
                .expect("host model")
                .clipboard = None;
            if self.panel.is_some() {
                self.close_panel(tx);
            }
            tx.blur();
        }
        self.navigation.cancel();
        self.active = host;
        self.slots.focused = id;
        self.area = slot.area;
        let model = &mut self.hosts[host].model;
        model.selected = slot.session;
        model.foreground_window = slot.window;
        self.revalidate_key_modes();
        self.update_visibility();
        self.claim_visible();
        self.track_activity(host);
        self.observe_navigation();
        self.update_title(tx);
    }

    /// The visits on screen: every slot's in a workspace, the server view's otherwise.
    fn shown_visits(&self) -> Vec<Visit> {
        if self.slots.in_workspace() {
            self.slots
                .leaves
                .iter()
                .filter_map(|slot| self.slot_visit(slot.id))
                .collect()
        } else {
            self.server_visit().into_iter().collect()
        }
    }

    /// What a new slot shows when nothing was named: a recent visit, another connected
    /// host's selection, then any tab on the focused host, that is not on screen yet.
    fn split_candidate(&self) -> Option<Visit> {
        let shown = self.shown_visits();
        let free = |v: &Visit| {
            !shown.contains(&self.resolve_visit(v))
                && self.host_index(v.host).is_some_and(|host| {
                    self.hosts[host].model.connected
                        && self.hosts[host]
                            .model
                            .sessions
                            .iter()
                            .any(|s| s.session_id == v.session)
                })
        };
        self.navigation
            .recent()
            .find(|v| free(v))
            .cloned()
            .or_else(|| {
                self.hosts
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| *index != self.active)
                    .filter_map(|(_, host)| {
                        Some(Visit {
                            host: host.id,
                            session: host.model.selected.clone().or_else(|| {
                                host.model.sessions.first().map(|s| s.session_id.clone())
                            })?,
                            window: host.model.window().and_then(|w| w.window_id.clone()),
                        })
                    })
                    .find(free)
            })
            .or_else(|| {
                let host = &self.hosts[self.active];
                host.model
                    .sessions
                    .iter()
                    .flat_map(|session| {
                        let mut visits: Vec<_> = host
                            .model
                            .views
                            .get(&session.session_id)
                            .into_iter()
                            .flat_map(|v| &v.windows)
                            .filter_map(|w| w.window_id.clone())
                            .map(|w| Visit {
                                host: host.id,
                                session: session.session_id.clone(),
                                window: Some(w),
                            })
                            .collect();
                        if visits.is_empty() {
                            visits.push(Visit {
                                host: host.id,
                                session: session.session_id.clone(),
                                window: None,
                            });
                        }
                        visits
                    })
                    .find(free)
            })
    }

    /// A new vacant slot on `beside`'s `direction` side, on the focused slot's host until it
    /// is bound.
    fn add_slot(&mut self, direction: Direction, beside: SlotId) -> Option<SlotId> {
        let id = self.slots.next_id();
        if !self.slots.tree.split_side(beside, direction, id) {
            return None;
        }
        self.slots
            .leaves
            .push(ViewportSlot::vacant(id, self.hosts[self.active].id));
        Some(id)
    }

    /// Split workspace right or down. In one server's view, a new workspace with what is on
    /// screen and a tab not on screen yet; in a workspace, a slot beside the focused one.
    pub fn split_workspace(&mut self, axis: SplitAxis, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        let direction = direction_of(axis);
        let candidate = self.split_candidate();
        if !self.slots.in_workspace() {
            self.new_split_workspace(candidate, direction, tx);
            return;
        }
        if !self.slots.can_split() {
            self.inform(FULL_NOTICE);
            return;
        }
        let Some(id) = self.add_slot(direction, self.slots.focused) else {
            return;
        };
        if let Some(visit) = candidate {
            let _ = self.bind_slot(id, visit);
        }
        self.place_slots();
        self.focus_slot_impl(id, true, tx);
        self.commit_canvas();
    }

    /// Open in split right or down, from a menu or the switcher.
    pub fn open_in_split(&mut self, visit: Visit, axis: SplitAxis, tx: &mut Tx) {
        self.open_beside(visit, direction_of(axis), None, tx);
    }

    /// `visit` in a new slot on `beside`'s (the focused slot's) `direction` side, or the slot
    /// that already shows it. In one server's view, a new workspace with what is on screen and
    /// `visit` on that side. An offline host or a tab already on screen is refused before
    /// anything is created.
    pub fn open_beside(
        &mut self,
        visit: Visit,
        direction: Direction,
        beside: Option<SlotId>,
        tx: &mut Tx,
    ) {
        if !self.require_multi_server() {
            return;
        }
        let Some(host) = self.host_index(visit.host) else {
            return;
        };
        if !self.hosts[host].model.connected {
            self.inform("That host is offline.");
            return;
        }
        let visit = self.resolve_visit(&visit);
        if !self.slots.in_workspace() {
            if self.server_visit().as_ref() == Some(&visit) {
                self.inform(ALREADY_NOTICE);
                return;
            }
            self.new_split_workspace(Some(visit), direction, tx);
            return;
        }
        if self.slots.is_empty_canvas() {
            let id = self.slots.focused;
            self.visit_slot(id, visit, tx);
            self.commit_canvas();
            return;
        }
        if self.slot_visit(self.slots.focused).as_ref() == Some(&visit) {
            self.inform(ALREADY_NOTICE);
            return;
        }
        if let Some(other) = self.slot_collision(self.slots.focused, &visit) {
            self.focus_slot_impl(other, false, tx);
            return;
        }
        if !self.slots.can_split() {
            self.inform(FULL_NOTICE);
            return;
        }
        let beside = beside
            .filter(|id| self.slots.get(*id).is_some())
            .unwrap_or(self.slots.focused);
        let Some(id) = self.add_slot(direction, beside) else {
            return;
        };
        let _ = self.bind_slot(id, visit);
        self.place_slots();
        self.focus_slot_impl(id, true, tx);
        self.commit_canvas();
    }

    /// Trade places with the focused slot, or for the focused slot, with its neighbour.
    pub fn swap_workspace_slots(&mut self, from: SlotId, tx: &mut Tx) {
        if !self.require_multi_server() || !self.slots.has_siblings() {
            return;
        }
        let other = if from == self.slots.focused {
            self.slots.tree.sibling_leaf(from).or_else(|| {
                self.slots
                    .leaves
                    .iter()
                    .map(|slot| slot.id)
                    .find(|id| *id != from)
            })
        } else {
            Some(self.slots.focused)
        };
        let Some(other) = other else {
            return;
        };
        self.cancel_slot_input();
        if self.slots.tree.swap_leaves(from, other) {
            self.place_slots();
            self.commit_canvas();
            tx.instant();
        }
    }

    pub fn equalize_workspace_splits(&mut self, tx: &mut Tx) {
        if !self.require_multi_server() || !self.slots.has_siblings() {
            return;
        }
        self.cancel_slot_drag();
        self.slots.tree.equalize();
        self.place_slots();
        self.commit_canvas();
        tx.instant();
    }

    /// A divider's double-click: its own split back to half and half.
    pub fn equalize_slot_divider(&mut self, split: u64, tx: &mut Tx) {
        if !self.slots.has_siblings() {
            return;
        }
        self.slot_drag = None;
        if self.slots.tree.set_ratio(split, 0.5) {
            self.place_slots();
            self.commit_canvas();
            tx.instant();
        }
    }

    /// Which tab a configured server action targets: [`ActionWindow::Session`] in one
    /// server's view, [`ActionWindow::Tab`] when the focused workspace slot shows a resolved
    /// tab, or [`ActionWindow::Unresolved`] while a workspace slot has no resolved tab yet.
    pub fn focused_action_window(&self) -> ActionWindow {
        if !self.slots.in_workspace() {
            return ActionWindow::Session;
        }
        match self
            .slots
            .get(self.slots.focused)
            .and_then(|slot| slot.window.clone())
            .or_else(|| self.model().window().and_then(|w| w.window_id.clone()))
        {
            Some(window) => ActionWindow::Tab(window),
            None => ActionWindow::Unresolved,
        }
    }

    pub fn toggle_multi_server_workspaces(&mut self, tx: &mut Tx) {
        let enabled = !self.multi_server_enabled();
        self.set_multi_server_workspaces(enabled, tx);
    }

    /// Turning it off leaves the focused slot's host and session on screen as the window's
    /// one view, at this client's tab for that session. It changes no host's shared focus and
    /// closes no pane, tab or session; other hosts go back to what they had selected before
    /// the workspace opened, and saved workspaces and pins wait on disk for it to come back
    /// on, with the open workspace still the one to reopen at launch.
    pub fn set_multi_server_workspaces(&mut self, enabled: bool, tx: &mut Tx) {
        if self.multi_server_enabled() == enabled {
            return;
        }
        if !enabled {
            self.pending_pin = None;
            if self.panel.as_ref().is_some_and(|panel| {
                matches!(
                    panel.kind,
                    PanelKind::SlotTarget(_)
                        | PanelKind::Pinned(_)
                        | PanelKind::SlotMenu(_)
                        | PanelKind::WorkspaceSplitMenu
                        | PanelKind::WorkspaceRow(_)
                        | PanelKind::DeleteWorkspace(_)
                        | PanelKind::AddToWorkspace(_)
                        | PanelKind::Form(super::panel::Form::RenameWorkspace(_))
                )
            }) {
                self.close_panel(tx);
            }
            self.cancel_rearrange();
            self.exit_to_server(true, tx);
            self.reveal_tab_again = true;
        }
        self.settings.experimental.multi_server_workspaces = enabled;
        self.save();
        tx.instant();
    }

    pub fn open_workspace_split_menu(&mut self) {
        self.open_workspace_menu_at("workspace-split");
    }

    /// The toolbar's workspace menu under `anchor`: the workspaces in one server's view, the
    /// layout in a workspace.
    pub fn open_workspace_menu_at(&mut self, anchor: &str) {
        if !self.require_multi_server() {
            return;
        }
        let title = match self.open_workspace() {
            Some(ws) => ws.name.clone(),
            None => "Workspaces".to_owned(),
        };
        self.open_panel(PanelKind::WorkspaceSplitMenu, &title, &[]);
        if let Some(panel) = &mut self.panel {
            panel.anchor_to = Some(anchor.into());
        }
    }

    /// Close slot: another slot takes its place, and the last one empties. The workspace
    /// stays open either way, and nothing on any server closes.
    pub fn close_workspace_split(&mut self, id: SlotId, tx: &mut Tx) {
        if !self.require_multi_server() || !self.slots.in_workspace() {
            return;
        }
        if self.slots.leaves.len() > 1 {
            if !self.slots.remove(id) {
                return;
            }
        } else if let Some(slot) = self.slots.get_mut(id) {
            slot.session = None;
            slot.window = None;
            slot.seen_choice_seq = None;
            slot.saved = None;
        } else {
            return;
        }
        self.settle_workspace(true, tx);
        self.commit_canvas();
    }

    /// A saved host is gone, by hand or from the shared host list: its slots leave the open
    /// workspace (one vacant slot stays if they were all it had) and every saved workspace,
    /// which all stay. Saved references are transformed where they are; the live canvas is
    /// never snapshotted, so a host wake can call this.
    pub(in crate::app) fn host_removed(&mut self, endpoint: &str, removed: HostId, tx: &mut Tx) {
        self.forget_workspace_endpoint(endpoint);
        self.slots.published.remove(&removed);
        self.slots.pre_split.remove(&removed);
        if !self.slots.in_workspace() {
            if self.slots.leaves[0].host == removed {
                self.slots.leaves[0] =
                    ViewportSlot::vacant(self.slots.leaves[0].id, self.hosts[self.active].id);
            }
            return;
        }
        let ids: Vec<_> = self
            .slots
            .leaves
            .iter()
            .filter(|s| s.host == removed)
            .map(|s| s.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let refocus = ids.contains(&self.slots.focused);
        for id in ids {
            if !self.slots.remove(id) {
                // The last slot stays, emptied.
                self.slots.leaves[0] = ViewportSlot::vacant(id, self.hosts[self.active].id);
            }
        }
        self.settle_workspace(refocus, tx);
    }

    /// A saved host's endpoint changed, by hand or from the shared host list, and with it its
    /// connection (`old` to `new`): every saved workspace and the open one's slots follow it,
    /// and say what is missing until its sessions are listed. Like [`Self::host_removed`],
    /// safe on a host wake.
    pub(in crate::app) fn host_moved(
        &mut self,
        old_endpoint: &str,
        new_endpoint: &str,
        old: HostId,
        new: HostId,
        tx: &mut Tx,
    ) {
        self.rename_workspace_endpoint(old_endpoint, new_endpoint);
        self.slots.published.remove(&old);
        self.slots.pre_split.remove(&old);
        let mut refocus = false;
        for slot in self.slots.leaves.iter_mut().filter(|s| s.host == old) {
            slot.host = new;
            if let Some(saved) = &mut slot.saved {
                saved.endpoint = new_endpoint.to_owned();
            }
            refocus |= slot.id == self.slots.focused;
        }
        if self.slots.in_workspace() {
            self.settle_workspace(refocus, tx);
        }
    }

    /// After a workspace's slots change: placed again, and the focused slot's host in front
    /// when `refocus` (the focused slot itself changed) or the focused slot is gone.
    fn settle_workspace(&mut self, refocus: bool, tx: &mut Tx) {
        let gone = !self.slots.leaves.iter().any(|s| s.id == self.slots.focused);
        if gone {
            self.slots.focused = self.slots.leaves[0].id;
        }
        self.place_slots();
        if refocus || gone {
            self.cancel_slot_input();
            self.focus_slot_impl(self.slots.focused, true, tx);
        } else {
            self.send_slot_visibility();
        }
    }

    /// Back to one server's view, the focused slot's host and session on screen by restoring
    /// that session on this client passively, at this client's tab for that session. No
    /// host's shared focus changes.
    fn settle_server(&mut self, tx: &mut Tx) {
        self.cancel_slot_input();
        self.slots.published.clear();
        let visit = self.slot_visit(self.slots.focused);
        if let Some(host) = self.host_index(self.slots.leaves[0].host) {
            self.active = host;
        }
        self.area = self.slots.area;
        let mut pre_split = std::mem::take(&mut self.slots.pre_split);
        let active = self.active;
        for (index, state) in self.hosts.iter_mut().enumerate() {
            let saved = pre_split.remove(&state.id);
            let known = |id: &String| state.model.sessions.iter().any(|s| &s.session_id == id);
            if index == active {
                // The host left on screen keeps the focused slot's session, as its worker
                // does (`store_visibility`): no stream is torn down and nothing flashes.
                if !state.model.selected.as_ref().is_some_and(known) {
                    state.model.selected = match saved {
                        Some(saved) => saved.filter(known),
                        None => state.worker_selected.clone().filter(known),
                    };
                }
            } else {
                // The worker mirrored slots into its selection; it goes back to the earlier
                // one too, none included (`store_visibility`).
                let restored = match saved {
                    Some(None) => None,
                    Some(Some(id)) if known(&id) => Some(id),
                    _ => state.worker_selected.clone(),
                };
                state.model.selected.clone_from(&restored);
                state.worker_selected = restored;
            }
            state.model.foreground_window = None;
        }
        self.slots.clipboard_host = None;
        for index in 0..self.hosts.len() {
            self.send(index, HostCommand::ClipboardFocus(true));
        }
        self.update_visibility();
        if let Some(visit) = visit {
            let host = &mut self.hosts[self.active];
            let session = Some(&visit.session);
            if host.worker_selected.as_ref() != session || host.model.selected.as_ref() != session {
                host.model.selected = Some(visit.session.clone());
                self.send(self.active, HostCommand::RestoreSelected(visit.session));
            }
        }
        self.update_title(tx);
    }

    pub fn cancel_slot_drag(&mut self) {
        if let Some(drag) = self.slot_drag.take() {
            self.slots.tree.set_ratio(drag.id, drag.start);
            self.place_slots();
        }
    }

    pub(super) fn sync_slot_model(
        &mut self,
        index: usize,
        model: &mut HostModel,
    ) -> (bool, Option<SlotId>) {
        let old_worker = std::mem::replace(
            &mut self.hosts[index].worker_selected,
            model.selected.clone(),
        );
        if !self.slots.in_workspace() {
            // A wake can still carry the old split override while Visibility is in flight,
            // and with it a selection mirrored from a slot rather than the one restored.
            if !model.visible_windows.is_empty() {
                model.selected.clone_from(&self.hosts[index].model.selected);
                self.hosts[index]
                    .worker_selected
                    .clone_from(&model.selected);
            }
            model.foreground_window = None;
            return (false, None);
        }
        let id = self.slots.focused;
        let host = self.hosts[index].id;
        let focused_here =
            index == self.active && self.slots.get(id).is_some_and(|slot| slot.host == host);
        let may_focus_sibling = !self
            .remote_navigation
            .as_ref()
            .is_some_and(|nav| nav.host == host)
            && !self
                .navigation
                .pending
                .as_ref()
                .is_some_and(|p| p.remote && p.visit.host == host);
        let mut changed = false;
        let mut focus = None;
        // Reserve returning slots whose saved tab still exists in the session's view before
        // assigning fallback tabs to sibling slots whose saved tab closed.
        if model.connected {
            for slot in self
                .slots
                .leaves
                .clone()
                .into_iter()
                .filter(|s| s.host == host && s.session.is_none())
            {
                let Some(saved) = slot
                    .saved
                    .as_ref()
                    .filter(|saved| model.sessions.iter().any(|s| s.session_id == saved.session))
                else {
                    continue;
                };
                let Some(win) = saved
                    .window
                    .as_deref()
                    .filter(|w| model.window_in(&saved.session, Some(w)).is_some())
                else {
                    continue;
                };
                let visit = Visit {
                    host,
                    session: saved.session.clone(),
                    window: Some(win.to_owned()),
                };
                if self.slot_collision_in(slot.id, &visit, model).is_none()
                    && let Some(live) = self.slots.get_mut(slot.id)
                {
                    live.session = Some(saved.session.clone());
                    live.window = Some(win.to_owned());
                    live.seen_choice_seq =
                        Some(model.active_tab_choice_seq(&saved.session).unwrap_or(0));
                    changed = true;
                }
            }
        }
        for mut slot in self
            .slots
            .leaves
            .clone()
            .into_iter()
            .filter(|s| s.host == host)
        {
            let original = (slot.session.clone(), slot.window.clone());
            // A slot whose saved session went away binds again when it comes back, unless
            // another slot shows that tab by then.
            if model.connected
                && slot.session.is_none()
                && let Some(saved) = slot
                    .saved
                    .as_ref()
                    .filter(|saved| model.sessions.iter().any(|s| s.session_id == saved.session))
            {
                // Its saved tab is kept until the session's tabs are known.
                if let Some(window) = self.free_window(
                    slot.id,
                    host,
                    &saved.session,
                    saved.window.as_deref(),
                    model,
                ) {
                    slot.session = Some(saved.session.clone());
                    slot.window = window;
                    slot.seen_choice_seq =
                        Some(model.active_tab_choice_seq(&saved.session).unwrap_or(0));
                }
            }
            if model.connected
                && slot.id == id
                && focused_here
                && old_worker != model.selected
                && model
                    .visible_windows
                    .first()
                    .is_some_and(|w| Some(&w.session) == slot.session.as_ref())
                && let Some(selected) = model
                    .selected
                    .as_ref()
                    .filter(|s| Some(*s) != slot.session.as_ref())
            {
                let visit = Visit {
                    host,
                    session: selected.clone(),
                    window: model
                        .window_in(selected, None)
                        .and_then(|w| w.window_id.clone()),
                };
                if let Some(other) = self.slot_collision_in(slot.id, &visit, model) {
                    if may_focus_sibling {
                        focus = Some(other);
                    }
                } else {
                    slot.session = Some(visit.session);
                    slot.window = visit.window;
                    slot.seen_choice_seq = Some(model.active_tab_choice_seq(selected).unwrap_or(0));
                }
            }
            if model.connected
                && let Some(session) = slot.session.as_ref()
            {
                if !model.sessions.iter().any(|s| &s.session_id == session) {
                    slot.session = None;
                    slot.window = None;
                    slot.seen_choice_seq = None;
                } else if model.views.contains_key(session) {
                    let active = model
                        .window_in(session, None)
                        .and_then(|w| w.window_id.clone());
                    let choice_seq = model.active_tab_choice_seq(session);
                    // Only an explicit tab choice by this client (`choose_tab`, which bumps
                    // `choice_seq`) moves the focused slot; initial pins and `settle_tabs`
                    // close-recovery keep `choice_seq` unchanged so closing an unrelated tab
                    // never moves a valid focused slot (#237).
                    let follow = slot.id == id
                        && focus.is_none()
                        && matches!(
                            (slot.seen_choice_seq, choice_seq),
                            (Some(seen), Some(current)) if current != seen
                        );
                    if let Some(current) = choice_seq {
                        slot.seen_choice_seq = Some(current);
                    }
                    let valid = slot
                        .window
                        .as_ref()
                        .is_some_and(|w| model.window_in(session, Some(w)).is_some());
                    if follow || !valid {
                        let visit = Visit {
                            host,
                            session: session.clone(),
                            window: active.clone(),
                        };
                        if let Some(other) = self.slot_collision_in(slot.id, &visit, model) {
                            if follow && may_focus_sibling {
                                focus = Some(other);
                            }
                            if !valid {
                                match self.free_window(slot.id, host, session, None, model) {
                                    Some(window) => slot.window = window,
                                    None => {
                                        slot.window = None;
                                        slot.session = None;
                                    }
                                }
                            }
                        } else {
                            slot.window = active;
                        }
                    }
                }
            }
            changed |= original != (slot.session.clone(), slot.window.clone());
            let slot_id = slot.id;
            *self.slots.get_mut(slot_id).expect("existing slot") = slot;
        }
        if focused_here
            && let Some(slot) = self
                .slots
                .get(focus.unwrap_or(id))
                .filter(|slot| slot.host == host)
        {
            model.selected.clone_from(&slot.session);
            model.foreground_window.clone_from(&slot.window);
        }
        (changed, focus)
    }

    pub(super) fn send_slot_visibility(&mut self) {
        let active = self.hosts[self.active].id;
        if self.slots.clipboard_host != Some(active) {
            for index in 0..self.hosts.len() {
                if index != self.active {
                    self.send(index, HostCommand::ClipboardFocus(false));
                }
            }
            self.send(self.active, HostCommand::ClipboardFocus(true));
            self.slots.clipboard_host = Some(active);
        }
        for index in 0..self.hosts.len() {
            let host = &self.hosts[index];
            let list: Vec<_> = self
                .slots
                .get(self.slots.focused)
                .into_iter()
                .chain(
                    self.slots
                        .leaves
                        .iter()
                        .filter(|s| s.id != self.slots.focused),
                )
                .filter(|s| s.host == host.id)
                .filter_map(|s| {
                    Some(VisibleWindow {
                        session: s.session.clone()?,
                        window: s.window.clone(),
                    })
                })
                .collect();
            let visible = if list.is_empty() {
                Visible::Hidden
            } else {
                Visible::Windows(list)
            };
            if self.slots.published.get(&host.id) != Some(&visible) {
                self.slots.published.insert(host.id, visible.clone());
                self.send(index, HostCommand::VisibleWindows(visible));
            }
        }
    }

    pub fn open_slot_picker(&mut self, id: SlotId) {
        if self.require_multi_server() && self.slots.in_workspace() && self.slots.get(id).is_some()
        {
            self.open_panel(
                PanelKind::SlotTarget(id),
                "Choose a session or tab",
                &[("", "Filter hosts, sessions and tabs…", "")],
            );
            let entries = self.entries();
            if let Some(panel) = &mut self.panel {
                panel.anchor_to = Some(format!("slot-picker:{}", id.0));
                panel.reveal = true;
            }
            let index = entries
                .iter()
                .position(|e| e.current)
                .or_else(|| entries.iter().position(|e| e.detail.is_empty()))
                .unwrap_or(0);
            self.select_row(index);
        }
    }

    pub(super) fn slot_entries(&self, id: SlotId, filter: &str) -> Vec<Entry> {
        let mut entries = Vec::new();
        for (index, host) in self
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| h.model.connected)
        {
            let label = &self.settings.hosts[index].label;
            for session in &host.model.sessions {
                let group = format!("{label} · {}", session.label);
                let add = |entries: &mut Vec<Entry>, name: &str, window: Option<String>| {
                    let haystack = format!("{group} {name}").to_lowercase();
                    if !filter
                        .split_whitespace()
                        .all(|word| haystack.contains(word))
                    {
                        return;
                    }
                    let visit = Visit {
                        host: host.id,
                        session: session.session_id.clone(),
                        window,
                    };
                    let current = self.slot_visit(id).as_ref() == Some(&visit);
                    let detail = if current {
                        "Current"
                    } else if self.slot_collision(id, &visit).is_some() {
                        "Shown in split"
                    } else {
                        ""
                    };
                    let key = format!(
                        "slot-target:{}:{}:{:?}",
                        host.id.0, visit.session, visit.window
                    );
                    let mut entry = Entry::new(name, detail, &group, Intent::SlotTarget(id, visit));
                    entry.current = current;
                    entry.id = Some(key.into());
                    entries.push(entry);
                };
                match host.model.views.get(&session.session_id) {
                    Some(view) if !view.windows.is_empty() => {
                        for window in &view.windows {
                            if let Some(window_id) = &window.window_id {
                                add(
                                    &mut entries,
                                    &super::activity::tab_name(
                                        &host.model,
                                        window,
                                        self.generated_titles(),
                                    ),
                                    Some(window_id.clone()),
                                );
                            }
                        }
                    }
                    _ => add(&mut entries, &session.label, None),
                }
            }
        }
        entries
    }

    pub(super) fn focus_direction(&mut self, args: &Value, tx: &mut Tx) {
        let crossing = (|| {
            if !self.slots.has_siblings() || self.remote_dispatch.is_some() {
                return None;
            }
            let dir = Direction::parse(args["direction"].as_str()?)?;
            let from = self.slots.focused;
            let along = slots::exit_along(self.model().window()?, &self.focused_block()?, dir)?;
            let rects = self.slot_rects();
            let to = slots::neighbour(&rects, from, dir)?;
            let a = rects.iter().find(|(id, _)| *id == from)?.1;
            let b = rects.iter().find(|(id, _)| *id == to)?.1;
            let j = 1 - dir.axes().0;
            let along = ((a[j] + a[j + 2] * along - b[j]) / b[j + 2].max(1.)).clamp(0., 1.);
            let cx = self.slot_ctx(Some(to))?;
            let block = cx
                .window
                .filter(|_| cx.model.connected)
                .and_then(|w| slots::entry_block(w, dir, along));
            Some((to, block))
        })();
        if let Some((id, block)) = crossing {
            self.focus_slot(id, tx);
            if let Some(block) = block {
                self.request("session.focus_block", serde_json::json!({"block_id":block}));
            }
        } else if self.slot_overrides_server_tab() {
            if let Some(block) = (|| {
                let dir = Direction::parse(args["direction"].as_str()?)?;
                slots::direction_block(self.model().window()?, &self.focused_block()?, dir)
            })() {
                self.request("session.focus_block", serde_json::json!({"block_id":block}));
            }
        } else {
            self.request("session.focus_direction", args.clone());
        }
    }

    /// Whether the focused slot shows another tab than the one this client shows in its
    /// session (#237), which the server's relative verbs would be aligned to.
    pub(super) fn slot_overrides_server_tab(&self) -> bool {
        let model = self.model();
        self.slots.in_workspace()
            && model.selected.as_deref().is_some_and(|session| {
                model
                    .foreground_window
                    .as_deref()
                    .is_some_and(|id| !model.is_active_window(session, id))
            })
    }

    pub(super) fn step_slot_tab(&mut self, direction: isize, tx: &mut Tx) {
        if !self.slots.in_workspace() || self.remote_dispatch.is_some() {
            self.step_tab(direction, tx);
            return;
        }
        let id = (|| {
            let current = self.model().window()?.window_id.as_ref()?;
            let windows = &self.model().view()?.windows;
            let index = windows
                .iter()
                .position(|w| w.window_id.as_ref() == Some(current))?;
            windows
                .get(index.checked_add_signed(direction)?)?
                .window_id
                .clone()
        })();
        if let Some(window) = id
            && let Some(session) = self.model().selected.clone()
        {
            self.select_window(self.active, session, window, tx);
        }
    }
}
