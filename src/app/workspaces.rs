//! Named workspaces: every move between one server's view and a saved workspace, and the
//! menus that start them. Only these transitions write `Slots::view`.
//!
//! | From | Event | To |
//! | --- | --- | --- |
//! | Server | open, new, Open in split, split, drop on an edge | Workspace |
//! | Workspace W | open X, new | Workspace X (W stored first) |
//! | Workspace W | sidebar host, session or tab; a target no slot shows | Server (W stored) |
//! | Workspace W | Leave, delete W, preview off | Server (W stored, or removed) |
//! | Workspace W | split, close slot, choose, drop, swap, equalize, resize | Workspace W (stored) |
//!
//! Durable intent (the list in `settings.workspaces`, `last_workspace`) changes only at the
//! end of one of these person gestures, never on a host wake; slot IDs, rectangles, focus and
//! resolved windows are rebuilt from it each time a workspace opens.
use super::{
    super::{
        navigation::Visit,
        panel::{Entry, Form, Intent, PanelKind},
        workspace::Workspace,
    },
    ViewMode, ViewportSlot,
};
use rex_rune::{
    settings::workspaces::{self, MAX_WORKSPACES, SavedLayout, SavedSide, SavedSlot},
    slots::{Direction, MAX_SLOTS, SlotId, SlotTree},
};
use rune::Tx;
use serde_json::{Value, json};

pub const NEW: &str = "client.workspace.new";
pub const RENAME: &str = "client.workspace.rename";
pub const DELETE: &str = "client.workspace.delete";
pub const LEAVE: &str = "client.workspace.leave";
pub const GOTO: &str = "client.workspace.goto";
pub const LIMIT_NOTICE: &str = "You can keep up to nine workspaces. Delete one to make room.";
pub const BLANK_NAME: &str = "Give the workspace a name.";

/// What a workspace row's menu can do to its workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    Open,
    Rename,
    MoveUp,
    MoveDown,
    Leave,
    Delete,
}

impl Workspace {
    /// The saved workspace on screen.
    pub fn open_workspace(&self) -> Option<&workspaces::SavedWorkspace> {
        let id = self.slots.workspace_id()?;
        self.settings.workspaces.iter().find(|ws| ws.id == id)
    }

    fn workspace_named(&self, id: &str) -> Option<&workspaces::SavedWorkspace> {
        self.settings.workspaces.iter().find(|ws| ws.id == id)
    }

    /// The tab one server's view shows: the active host's selected session and tab.
    pub(in crate::app) fn server_visit(&self) -> Option<Visit> {
        let h = &self.hosts[self.active];
        Some(Visit {
            host: h.id,
            session: h.model.selected.clone()?,
            window: h.model.window().and_then(|w| w.window_id.clone()),
        })
    }

    /// `visit` as a saved slot: its host's endpoint, the session and tab, and the session's
    /// name for when it is gone.
    pub(in crate::app) fn saved_slot_of(&self, visit: &Visit) -> SavedSlot {
        let Some(host) = self.host_index(visit.host) else {
            return SavedSlot::default();
        };
        let label = self.hosts[host]
            .model
            .sessions
            .iter()
            .find(|s| s.session_id == visit.session)
            .map_or_else(|| visit.session.clone(), |s| s.label.clone());
        SavedSlot {
            endpoint: self.settings.hosts[host].endpoint.clone(),
            session: visit.session.clone(),
            window: visit.window.clone(),
            label,
        }
    }

    /// Writes the open workspace's tree into its saved copy: each slot's tab, or the one it
    /// was saved with while that is missing. Called at the end of a person's gesture only.
    pub(in crate::app) fn store_canvas(&mut self) {
        let Some(index) = self
            .slots
            .workspace_id()
            .and_then(|id| self.settings.workspaces.iter().position(|ws| ws.id == id))
        else {
            return;
        };
        let bound: Vec<_> = self
            .slots
            .leaves
            .iter()
            .map(|slot| {
                (
                    slot.id,
                    self.slot_visit(slot.id).map(|v| self.saved_slot_of(&v)),
                )
            })
            .collect();
        for (id, saved) in bound {
            if let (Some(saved), Some(slot)) = (saved, self.slots.get_mut(id)) {
                slot.saved = Some(saved);
            }
        }
        let slots = &self.slots;
        let layout = SavedLayout::from_tree(&slots.tree, &|id| {
            slots
                .get(id)
                .and_then(|slot| slot.saved.clone())
                .unwrap_or_default()
        });
        self.settings.workspaces[index].layout = (layout.bound() > 0).then_some(layout);
    }

    /// [`Self::store_canvas`], then saved.
    pub(in crate::app) fn commit_canvas(&mut self) {
        self.store_canvas();
        self.save();
    }

    /// Runtime slots for a saved layout, with fresh IDs. A slot whose host is offline keeps
    /// its session until the host can say whether it is still there.
    fn materialize(&mut self, layout: Option<&SavedLayout>) -> (SlotTree, Vec<ViewportSlot>) {
        let active = self.hosts[self.active].id;
        // Every slot is new, so IDs start again: whatever named the old ones is cancelled.
        let Some(layout) = layout else {
            self.slots.serial = 0;
            return (
                SlotTree::Leaf(SlotId(0)),
                vec![ViewportSlot::vacant(SlotId(0), active)],
            );
        };
        let (tree, saved) = layout.to_tree(0);
        self.slots.serial = saved.len() as u64 - 1;
        let leaves = saved
            .into_iter()
            .map(|(id, saved)| {
                let host = (!saved.is_vacant())
                    .then(|| {
                        self.settings
                            .hosts
                            .iter()
                            .position(|h| h.endpoint == saved.endpoint)
                    })
                    .flatten();
                let Some(host) = host else {
                    return ViewportSlot::vacant(id, active);
                };
                let model = &self.hosts[host].model;
                let known = !model.connected
                    || model.sessions.iter().any(|s| s.session_id == saved.session);
                // A tab that closed is resolved once every slot exists.
                let window = saved.window.clone();
                ViewportSlot {
                    session: known.then(|| saved.session.clone()),
                    window: if known { window } else { None },
                    seen_choice_seq: known
                        .then(|| model.active_tab_choice_seq(&saved.session).unwrap_or(0)),
                    saved: Some(saved),
                    ..ViewportSlot::vacant(id, self.hosts[host].id)
                }
            })
            .collect();
        (tree, leaves)
    }

    /// Saved tabs that closed while the workspace was away: each such slot takes a tab of its
    /// session that no other slot shows, in the tree's order, so two closed tabs of one
    /// session never land on the same one.
    fn resolve_saved_windows(&mut self) {
        for id in self.slots.tree.leaves() {
            let Some(slot) = self.slots.get(id).cloned() else {
                continue;
            };
            let (Some(session), Some(host)) = (slot.session.clone(), self.host_index(slot.host))
            else {
                continue;
            };
            let model = &self.hosts[host].model;
            if !model.connected || !model.views.contains_key(&session) {
                continue;
            }
            let window = self.free_window(id, slot.host, &session, slot.window.as_deref(), model);
            if let Some(slot) = self.slots.get_mut(id) {
                match window {
                    Some(window) => slot.window = window,
                    None => {
                        slot.session = None;
                        slot.window = None;
                    }
                }
            }
        }
    }

    /// Opens workspace `id` from the sidebar, Commands, the toolbar's menu or a shortcut.
    pub fn enter_workspace(&mut self, id: &str, tx: &mut Tx) {
        if self.require_multi_server() {
            self.enter_at(id, 0, true, tx);
        }
    }

    /// Opens workspace `id` with its `focus`th slot focused. From one server's view each
    /// host's selection is kept for going back (unless `capture` is off, at launch); from
    /// another workspace that one is stored first and the earlier selections stay.
    fn enter_at(&mut self, id: &str, focus: usize, capture: bool, tx: &mut Tx) {
        let Some(ws) = self.workspace_named(id).cloned() else {
            return;
        };
        match self.slots.view.clone() {
            ViewMode::Workspace(open) if open == id => return,
            ViewMode::Workspace(_) => self.store_canvas(),
            ViewMode::Server => {
                self.slots.pre_split = if capture {
                    self.hosts
                        .iter()
                        .map(|h| (h.id, h.model.selected.clone()))
                        .collect()
                } else {
                    Default::default()
                };
                self.slots.area = self.area;
            }
        }
        self.revoke_in_flight_clipboard_replies();
        self.cancel_slot_input();
        let (tree, leaves) = self.materialize(ws.layout.as_ref());
        let focused = leaves[focus.min(leaves.len() - 1)].id;
        self.slots.tree = tree;
        self.slots.leaves = leaves;
        self.slots.hovered_header = None;
        self.resolve_saved_windows();
        self.slots.focused = focused;
        self.slots.view = ViewMode::Workspace(ws.id.clone());
        self.settings.last_workspace = Some(ws.id);
        self.place_slots();
        self.focus_slot_impl(focused, true, tx);
        self.reveal_tab_again = true;
        self.save();
    }

    /// Back to one server's view, the focused slot's host and session on screen, after
    /// storing the workspace. Closes nothing and changes no host's shared focus. The
    /// workspace stays the one to reopen at launch only when `keep_last` (the preview going
    /// off).
    pub(in crate::app) fn exit_to_server(&mut self, keep_last: bool, tx: &mut Tx) {
        if !self.slots.in_workspace() {
            return;
        }
        self.revoke_in_flight_clipboard_replies();
        self.store_canvas();
        let focused = self
            .slots
            .get(self.slots.focused)
            .cloned()
            .unwrap_or_else(|| self.slots.leaves[0].clone());
        self.slots.tree = SlotTree::Leaf(focused.id);
        self.slots.focused = focused.id;
        self.slots.leaves = vec![focused];
        self.slots.view = ViewMode::Server;
        if !keep_last {
            self.settings.last_workspace = None;
        }
        self.settle_server(tx);
        self.reveal_tab_again = true;
        self.save();
    }

    /// Before a sidebar host, session or tab (or a new session) goes to one server's view.
    pub(in crate::app) fn leave_for_server(&mut self, tx: &mut Tx) {
        if self.slots.in_workspace() {
            self.exit_to_server(false, tx);
        }
    }

    /// Leave workspace.
    pub fn leave_workspace(&mut self, tx: &mut Tx) {
        if self.require_multi_server() {
            self.exit_to_server(false, tx);
        }
    }

    /// A new workspace with `layout`, opened with its `focus`th slot focused. None at the
    /// limit, which says so.
    fn create_workspace(
        &mut self,
        layout: Option<SavedLayout>,
        focus: usize,
        tx: &mut Tx,
    ) -> Option<String> {
        if self.settings.workspaces.len() >= MAX_WORKSPACES {
            self.inform(LIMIT_NOTICE);
            return None;
        }
        let id = workspaces::new_id(&self.settings.workspaces);
        let name = workspaces::default_name(&self.settings.workspaces);
        self.settings.workspaces.push(workspaces::SavedWorkspace {
            id: id.clone(),
            name: name.clone(),
            layout,
        });
        self.enter_at(&id, focus, true, tx);
        Some(name)
    }

    /// New workspace: empty, for sessions to be dragged or chosen into.
    pub fn new_workspace(&mut self, tx: &mut Tx) {
        if self.require_multi_server() {
            self.create_workspace(None, 0, tx);
        }
    }

    /// Settings' New workspace: the workspace, the sidebar to drag from, and Settings out of
    /// the way.
    pub fn new_workspace_from_settings(&mut self, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        if self.panel.is_some() {
            self.close_panel(tx);
        }
        if !self.sidebar.is_open() {
            self.toggle_sidebar();
        }
        self.create_workspace(None, 0, tx);
    }

    /// New workspace from this view: what one server's view shows, in its first slot.
    pub fn new_workspace_from_view(&mut self, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        let layout = self
            .server_visit()
            .filter(|_| !self.slots.in_workspace())
            .map(|v| SavedLayout::Slot(self.saved_slot_of(&v)));
        self.create_workspace(layout, 0, tx);
    }

    /// From one server's view: a new workspace with what is on screen and `target` on its
    /// `direction` side (a vacant slot when there is none), focused on `target`.
    pub(in crate::app) fn new_split_workspace(
        &mut self,
        target: Option<Visit>,
        direction: Direction,
        tx: &mut Tx,
    ) {
        let target = target.map(|v| self.resolve_visit(&v));
        let current = self
            .server_visit()
            .map(|v| self.resolve_visit(&v))
            .filter(|v| Some(v) != target.as_ref());
        let target = target.map_or_else(SavedSlot::default, |v| self.saved_slot_of(&v));
        let (layout, focus) = match current {
            None if !target.is_vacant() => (SavedLayout::Slot(target), 0),
            current => {
                let current = SavedLayout::Slot(
                    current.map_or_else(SavedSlot::default, |v| self.saved_slot_of(&v)),
                );
                let target = SavedLayout::Slot(target);
                let (side, before) = match direction {
                    Direction::Left => (SavedSide::Right, true),
                    Direction::Right => (SavedSide::Right, false),
                    Direction::Up => (SavedSide::Down, true),
                    Direction::Down => (SavedSide::Down, false),
                };
                let (first, second, focus) = if before {
                    (target, current, 0)
                } else {
                    (current, target, 1)
                };
                (
                    SavedLayout::Split {
                        split: side,
                        ratio: 0.5,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    focus,
                )
            }
        };
        if let Some(name) = self.create_workspace(Some(layout), focus, tx) {
            self.inform(format!("Created \"{name}\"."));
        }
    }

    /// Go to workspace `n`, counting from 1 in the sidebar's order.
    pub fn goto_workspace_index(&mut self, n: usize, tx: &mut Tx) {
        if !self.require_multi_server() {
            return;
        }
        match n
            .checked_sub(1)
            .and_then(|i| self.settings.workspaces.get(i))
        {
            Some(ws) => {
                let id = ws.id.clone();
                self.enter_at(&id, 0, true, tx);
            }
            None => self.inform(format!("There is no workspace {n}.")),
        }
    }

    pub fn workspace_action(&mut self, id: &str, action: WorkspaceAction, tx: &mut Tx) {
        if !self.require_multi_server() || self.workspace_named(id).is_none() {
            return;
        }
        match action {
            WorkspaceAction::Open => self.enter_at(id, 0, true, tx),
            WorkspaceAction::Rename => self.rename_workspace_form(id),
            WorkspaceAction::MoveUp => self.move_workspace(id, -1),
            WorkspaceAction::MoveDown => self.move_workspace(id, 1),
            WorkspaceAction::Leave => {
                if self.slots.workspace_id() == Some(id) {
                    self.exit_to_server(false, tx);
                }
            }
            WorkspaceAction::Delete => self.delete_workspace(id, tx),
        }
    }

    /// Rename workspace…, with the name selected.
    pub fn rename_workspace_form(&mut self, id: &str) {
        let Some(name) = self.workspace_named(id).map(|ws| ws.name.clone()) else {
            return;
        };
        self.open_panel(
            PanelKind::Form(Form::RenameWorkspace(id.to_owned())),
            "Rename workspace",
            &[("Workspace name", "", &name)],
        );
        let panel = self.panel.as_mut().expect("rename form");
        let end = panel.inputs[0].text.len();
        panel.inputs[0].set_selection(0, end);
    }

    /// The form's error, or the new name saved.
    pub(in crate::app) fn rename_workspace(&mut self, id: &str, name: &str) -> Option<String> {
        if name.trim().is_empty() {
            return Some(BLANK_NAME.to_owned());
        }
        if let Some(ws) = self.settings.workspaces.iter_mut().find(|ws| ws.id == id) {
            ws.name = workspaces::clean_name(name);
            self.save();
        }
        None
    }

    fn move_workspace(&mut self, id: &str, delta: isize) {
        let list = &mut self.settings.workspaces;
        let Some(from) = list.iter().position(|ws| ws.id == id) else {
            return;
        };
        let Some(to) = from.checked_add_signed(delta).filter(|to| *to < list.len()) else {
            return;
        };
        list.swap(from, to);
        self.save();
    }

    /// Delete workspace…: at once when it is empty, after a confirmation when it is not. Its
    /// sessions and tabs keep running.
    pub fn delete_workspace(&mut self, id: &str, tx: &mut Tx) {
        let Some(ws) = self.workspace_named(id) else {
            return;
        };
        let open = self.slots.workspace_id() == Some(id);
        let populated = if open {
            !self.slots.is_empty_canvas()
        } else {
            ws.layout.is_some()
        };
        if populated {
            let title = format!("Delete \"{}\"?", ws.name);
            self.open_panel(PanelKind::DeleteWorkspace(id.to_owned()), &title, &[]);
        } else {
            self.remove_workspace(id, tx);
        }
    }

    /// Removes workspace `id`, going back to one server's view first when it is open.
    pub(in crate::app) fn remove_workspace(&mut self, id: &str, tx: &mut Tx) {
        if self.slots.workspace_id() == Some(id) {
            self.exit_to_server(false, tx);
        }
        self.settings.workspaces.retain(|ws| ws.id != id);
        if self.settings.last_workspace.as_deref() == Some(id) {
            self.settings.last_workspace = None;
        }
        self.save();
        self.update_title(tx);
    }

    /// Add to workspace: a new one with just `visit` (`to` None), the open one beside the
    /// focused slot, or another saved one after its last slot without leaving this view.
    pub fn add_to_workspace(&mut self, visit: Visit, to: Option<String>, tx: &mut Tx) {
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
        let Some(to) = to else {
            let slot = self.saved_slot_of(&visit);
            if let Some(name) = self.create_workspace(Some(SavedLayout::Slot(slot)), 0, tx) {
                self.inform(format!("Created \"{name}\"."));
            }
            return;
        };
        if self.slots.workspace_id() == Some(to.as_str()) {
            self.open_beside(visit, Direction::Right, None, tx);
            return;
        }
        let slot = self.saved_slot_of(&visit);
        let Some(ws) = self.settings.workspaces.iter_mut().find(|ws| ws.id == to) else {
            return;
        };
        let name = ws.name.clone();
        let notice = match ws.layout.take() {
            Some(layout)
                if layout.contains(&slot.endpoint, &slot.session, slot.window.as_deref()) =>
            {
                ws.layout = Some(layout);
                format!("That tab is already in \"{name}\".")
            }
            Some(layout) => match layout.append(slot) {
                Ok(layout) => {
                    ws.layout = Some(layout);
                    format!("Added to \"{name}\".")
                }
                Err(layout) => {
                    ws.layout = Some(layout);
                    format!("\"{name}\" holds four slots already.")
                }
            },
            None => {
                ws.layout = Some(SavedLayout::Slot(slot));
                format!("Added to \"{name}\".")
            }
        };
        self.save();
        self.inform(notice);
    }

    /// At launch: the workspace this window last had open, while the preview is on and no
    /// host or session was named on the command line.
    pub(in crate::app) fn restore_last_workspace(&mut self) {
        if !self.multi_server_enabled() {
            return;
        }
        if let Some(id) = self.settings.last_workspace.clone() {
            let title = self.title.clone();
            self.enter_at(&id, 0, false, &mut Tx::default());
            // The window has no title yet; the first wake sets it.
            self.title = title;
        }
    }

    /// A host is gone: its slots leave every saved workspace, which stay, empty if need be.
    pub(in crate::app) fn forget_workspace_endpoint(&mut self, endpoint: &str) {
        for ws in &mut self.settings.workspaces {
            ws.layout = ws
                .layout
                .take()
                .and_then(|l| l.without(&|s| s.endpoint == endpoint))
                .filter(|l| l.bound() > 0);
        }
    }

    /// A host's endpoint was edited: saved slots on it follow.
    pub(in crate::app) fn rename_workspace_endpoint(&mut self, old: &str, new: &str) {
        for ws in &mut self.settings.workspaces {
            if let Some(layout) = &mut ws.layout {
                layout.rename_endpoint(old, new);
            }
        }
    }

    /// The toolbar's workspace menu: in one server's view, new workspaces and the saved ones;
    /// in a workspace, its layout and the workspace itself.
    pub(in crate::app) fn workspace_split_menu_entries(&self) -> Vec<Entry> {
        let row = |label: &str, action: &'static str, enabled: bool, section: u8| {
            let mut entry = Entry::new(label, "", "", Intent::ClientAction(action, Value::Null))
                .in_section(section);
            entry.enabled = enabled;
            entry
        };
        let room = self.settings.workspaces.len() < MAX_WORKSPACES;
        let mut entries = if self.slots.in_workspace() {
            let split = self.slots.has_siblings();
            vec![
                row("Split right", super::SPLIT_RIGHT, self.slots.can_split(), 0),
                row("Split down", super::SPLIT_DOWN, self.slots.can_split(), 0),
                row("Swap slots", super::SWAP_SLOTS, split, 1),
                row("Equalize splits", super::EQUALIZE_SPLITS, split, 1),
                row("Rename workspace…", RENAME, true, 2),
                row("Leave workspace", LEAVE, true, 2),
                row(
                    "Close active slot",
                    super::CLOSE_SPLIT,
                    !self.slots.is_empty_canvas(),
                    2,
                ),
                row("Delete workspace…", DELETE, true, 3).destructive(),
            ]
        } else {
            let mut from_view = Entry::new(
                "New workspace from this view",
                "",
                "",
                Intent::NewWorkspaceFromView,
            );
            from_view.enabled = room && self.server_visit().is_some();
            let mut entries = vec![from_view, row("New empty workspace", NEW, room, 0)];
            entries.extend(self.settings.workspaces.iter().enumerate().map(|(i, ws)| {
                Entry::new(
                    &ws.name,
                    slot_count_words(ws.slot_count()),
                    "",
                    Intent::GotoWorkspace(i + 1, ws.id.clone()),
                )
                .in_section(1)
            }));
            entries
        };
        self.shortcut_details(&mut entries);
        entries
    }

    /// A workspace row's menu.
    pub(in crate::app) fn workspace_row_entries(&self, id: &str) -> Vec<Entry> {
        let open = self.slots.workspace_id() == Some(id);
        let position = self.settings.workspaces.iter().position(|ws| ws.id == id);
        let action = |label: &str, action, section, enabled: bool| {
            let mut entry = Entry::new(label, "", "", Intent::WorkspaceRow(id.to_owned(), action))
                .in_section(section);
            entry.enabled = enabled;
            entry
        };
        let mut entries = Vec::new();
        if !open {
            entries.push(action("Open workspace", WorkspaceAction::Open, 0, true));
        }
        entries.extend([
            action("Rename workspace…", WorkspaceAction::Rename, 1, true),
            action(
                "Move up",
                WorkspaceAction::MoveUp,
                1,
                position.is_some_and(|p| p > 0),
            ),
            action(
                "Move down",
                WorkspaceAction::MoveDown,
                1,
                position.is_some_and(|p| p + 1 < self.settings.workspaces.len()),
            ),
        ]);
        if open {
            entries.push(action("Leave workspace", WorkspaceAction::Leave, 2, true));
        }
        entries.push(action("Delete workspace…", WorkspaceAction::Delete, 3, true).destructive());
        entries
    }

    pub fn open_workspace_row_menu(&mut self, id: &str, at: (f32, f32)) {
        let Some(name) = self.workspace_named(id).map(|ws| ws.name.clone()) else {
            return;
        };
        if !self.require_multi_server() {
            return;
        }
        let scale = self.ui_scale();
        self.open_panel(PanelKind::WorkspaceRow(id.to_owned()), &name, &[]);
        let panel = self.panel.as_mut().expect("workspace menu");
        panel.anchor = Some((at.0 / scale, at.1 / scale));
    }

    /// Add to workspace…, where the menu it came from was.
    pub fn open_add_to_workspace(&mut self, visit: Visit) {
        if !self.require_multi_server() {
            return;
        }
        let (anchor, anchor_to) = self
            .panel
            .as_ref()
            .map_or((None, None), |p| (p.anchor, p.anchor_to.clone()));
        self.open_panel(PanelKind::AddToWorkspace(visit), "Add to workspace", &[]);
        let panel = self.panel.as_mut().expect("add to workspace");
        panel.anchor = anchor;
        panel.anchor_to = anchor_to;
    }

    pub(in crate::app) fn add_to_workspace_entries(&self, visit: &Visit) -> Vec<Entry> {
        let visit = self.resolve_visit(visit);
        let saved = self.saved_slot_of(&visit);
        let what = if visit.window.is_some() && self.visit_names_tab(&visit) {
            "this tab"
        } else {
            "this session"
        };
        let mut new = Entry::new(
            format!("New workspace with {what}"),
            "",
            "",
            Intent::AddToWorkspace(visit.clone(), None),
        );
        new.enabled = self.settings.workspaces.len() < MAX_WORKSPACES;
        let mut entries = vec![new];
        for ws in &self.settings.workspaces {
            let open = self.slots.workspace_id() == Some(ws.id.as_str());
            let (there, full, count) = if open {
                (
                    self.slots
                        .leaves
                        .iter()
                        .any(|slot| self.slot_visit(slot.id).as_ref() == Some(&visit)),
                    !self.slots.can_split() && !self.slots.is_empty_canvas(),
                    self.slots.leaves.len(),
                )
            } else {
                let layout = ws.layout.as_ref();
                (
                    layout.is_some_and(|l| {
                        l.contains(&saved.endpoint, &saved.session, saved.window.as_deref())
                    }),
                    layout.is_some_and(|l| l.slots().len() >= MAX_SLOTS),
                    ws.slot_count(),
                )
            };
            let detail = if there {
                "Already there".to_owned()
            } else if full {
                "Full".to_owned()
            } else if open {
                "Open".to_owned()
            } else {
                slot_count_words(count)
            };
            let mut entry = Entry::new(
                &ws.name,
                &detail,
                "",
                Intent::AddToWorkspace(visit.clone(), Some(ws.id.clone())),
            )
            .in_section(1);
            entry.enabled = !there && !full;
            entries.push(entry);
        }
        entries
    }

    /// Whether `visit` names one of several tabs, rather than a session's only one.
    fn visit_names_tab(&self, visit: &Visit) -> bool {
        self.host_index(visit.host).is_some_and(|host| {
            self.hosts[host]
                .model
                .views
                .get(&visit.session)
                .is_some_and(|v| v.windows.len() > 1)
        })
    }

    /// Commands' Go to workspace rows.
    pub(in crate::app) fn workspace_goto_rows(&self) -> Vec<(usize, String, String)> {
        self.settings
            .workspaces
            .iter()
            .enumerate()
            .map(|(i, ws)| (i + 1, ws.name.clone(), ws.id.clone()))
            .collect()
    }
}

/// `3 slots`, `1 slot`, or `Empty`.
pub fn slot_count_words(n: usize) -> String {
    match n {
        0 => "Empty".to_owned(),
        1 => "1 slot".to_owned(),
        n => format!("{n} slots"),
    }
}

/// `client.workspace.goto`'s argument.
pub fn goto_args(n: usize) -> Value {
    json!({ "index": n })
}
