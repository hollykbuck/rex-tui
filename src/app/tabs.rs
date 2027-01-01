//! Tab management: a tab's menu on its toolbar pill or its sidebar row, its place in its
//! session's order, muting it on this client, closing the others, and its default title.
//! Order and labels are the server's (`session.move_window`, `session.set_window_label`);
//! mute is this client's alone.
use super::{
    activity::{default_title, tab_name},
    panel::{Entry, Form, Intent, PanelKind},
    theme::*,
    widgets::glyph,
    workspace::{Hold, Workspace},
};
use rex_rune::{
    connection::{
        HostCommand, HumanClose, LayoutDrop, TRANSFER_WINDOW_MIN_API_REVISION, quiet_close::Closing,
    },
    settings::MutedTab,
};
use rexrs::api::session;
use rune::{El, Tx, el, row, text};
use serde_json::{Value, json};

/// Muted tabs are remembered until they close; a server that is never visited again can't
/// grow the list without end.
const MUTED_LIMIT: usize = 256;

/// The tab a tab menu, its rename form or its close confirmations act on: any host's and any
/// session's, not only the one on screen, so every request names it explicitly.
#[derive(Clone, Debug, PartialEq)]
pub struct TabTarget {
    pub host: usize,
    pub session: String,
    pub window: String,
    /// What the tab is called on screen (`activity::tab_name`).
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabAction {
    Rename,
    /// Mute, or unmute a muted tab.
    Mute,
    /// Copy its `rex://session` link; nothing is sent to the server.
    CopyLink,
    Pin,
    /// A new workspace slot beside the focused one, showing this tab.
    OpenInSplitRight,
    OpenInSplitDown,
    /// One place toward the start of the session's tab order.
    MoveLeft,
    /// One place toward its end.
    MoveRight,
    /// A new tab in the target's session.
    New,
    CloseOthers,
    Close,
}

/// The mark a muted tab carries where its activity word would be.
pub fn muted_mark(window: &str) -> El {
    el().key(format!("tab-muted:{window}"))
        .help("Muted: no activity word or notifications from this tab")
        .child(glyph(&BELL_OFF, 14., rgb(muted())))
}

/// The room `digits` digits take at a tab number's size; no digit is wider than 7.5 pt.
pub fn number_width(digits: usize) -> f32 {
    (digits as f32 * 7.5).ceil()
}

/// How many digits the highest tab number of a session with `tabs` tabs has.
pub fn number_digits(tabs: usize) -> usize {
    tabs.max(1).to_string().len()
}

/// A tab's position in its session, counting from 1: the number Go to tab takes. It is drawn
/// before the tab's icons. In a list, `digits` (those of the session's highest number) gives
/// every row the same column with the number at its right edge, so icons and names line up
/// from the first tab past the tenth.
pub fn tab_number(key: String, position: usize, digits: Option<usize>) -> El {
    let number = text(position.to_string())
        .key(key)
        .font(medium(11.5))
        .color(rgb(muted()));
    match digits {
        Some(digits) => row().w(number_width(digits)).justify_end().child(number),
        None => number,
    }
}

/// The outline of the tab a menu, rename form or close confirmation acts on. An overlay, so
/// it never shifts the tab.
pub fn target_ring(window: &str, radius: f32) -> El {
    el().key(format!("tab-target:{window}"))
        .pin(Some(0.), Some(0.), Some(0.), Some(0.))
        .radius(radius)
        .continuous_corners()
        .border(1.5, rgb(accent()))
}

impl Workspace {
    pub(super) fn tab_window(&self, target: &TabTarget) -> Option<&session::Window> {
        let view = self
            .hosts
            .get(target.host)?
            .model
            .views
            .get(&target.session)?;
        view.windows
            .iter()
            .find(|w| w.window_id.as_deref() == Some(&target.window))
    }

    /// The target for `window` of `session` on host `host`, while that tab is known.
    pub fn tab_target(&self, host: usize, session: &str, window: &str) -> Option<TabTarget> {
        let mut target = TabTarget {
            host,
            session: session.to_owned(),
            window: window.to_owned(),
            name: String::new(),
        };
        target.name = tab_name(
            &self.hosts[host].model,
            self.tab_window(&target)?,
            self.generated_titles(),
        );
        Some(target)
    }

    /// Resolve `window` on `host`, optionally constrained to `session`, across both opened
    /// and background session views without selecting or attaching any session.
    pub fn find_tab(&self, host: usize, window: &str, session: Option<&str>) -> Option<TabTarget> {
        let model = &self.hosts.get(host)?.model;
        if let Some(session) = session {
            if !model.sessions.iter().any(|s| s.session_id == session) {
                return None;
            }
            return self.tab_target(host, session, window);
        }
        for s in &model.sessions {
            if let Some(target) = self.tab_target(host, &s.session_id, window) {
                return Some(target);
            }
        }
        None
    }

    /// Whether `block` is a block inside `target`'s window.
    pub(super) fn tab_has_block(&self, target: &TabTarget, block: &str) -> bool {
        self.tab_window(target).is_some_and(|w| {
            w.layers
                .iter()
                .flat_map(|l| &l.blocks)
                .any(|b| b.block_id.as_deref() == Some(block))
        })
    }

    /// The target for `window` of the session on screen.
    pub fn current_tab(&self, window: &str) -> Option<TabTarget> {
        self.tab_target(self.active, self.model().selected.as_deref()?, window)
    }

    /// The target for the tab on screen.
    pub fn active_tab(&self) -> Option<TabTarget> {
        self.current_tab(self.model().window()?.window_id.as_deref()?)
    }

    /// Step in this host's session order, never across hosts or around the ends.
    /// Resolve the foreground tab again when a shortcut or Commands runs the move.
    pub(super) fn tab_transfer(
        &self,
        direction: isize,
    ) -> Result<session::TransferWindow, &'static str> {
        let model = self.model();
        if !model.connected {
            return Err("Host disconnected");
        }
        if !model
            .protocol
            .api_revision_at_least(TRANSFER_WINDOW_MIN_API_REVISION)
        {
            return Err("Requires Rex Server API 22 or later");
        }
        let tab = self.active_tab().ok_or("No tab to move")?;
        let index = model
            .sessions
            .iter()
            .position(|s| s.session_id == tab.session)
            .ok_or("Session no longer available")?;
        let to = index
            .checked_add_signed(direction)
            .and_then(|i| model.sessions.get(i))
            .ok_or(if direction < 0 {
                "No previous session"
            } else {
                "No next session"
            })?;
        Ok(session::TransferWindow::new(
            tab.session,
            tab.window,
            &to.session_id,
        ))
    }

    pub(super) fn transfer_tab(&mut self, direction: isize) {
        // Like a drop on a session row: append, leave focus alone and let the
        // refreshed views choose the tab left on screen.
        match self.tab_transfer(direction) {
            Ok(request) => self.send(
                self.active,
                HostCommand::LayoutDrop {
                    epoch: self.model().connection_epoch,
                    operation: LayoutDrop::TransferWindow(request),
                },
            ),
            Err(reason) => self.warn(reason),
        }
    }

    /// Reveal the tab on screen after navigation. In By state the full identity
    /// matters: two machines can have tabs with the same window ID.
    pub fn active_tab_place(&self) -> Option<(String, usize)> {
        let model = self.model();
        let view = model.view()?;
        let session = model.selected.as_deref()?;
        let id = if self.slots.in_workspace() {
            model.window()?.window_id.clone()?
        } else {
            model.active_window_id(session)?.to_owned()
        };
        if self.by_state() {
            let key = super::terminals::terminal_key(self.hosts[self.active].id, session, &id);
            return Some((key, 0));
        }
        if let Some(position) = self.shown_pin_index(self.active, session, &id) {
            return Some((format!("pinned-tab:{position}"), position));
        }
        let place = view
            .windows
            .iter()
            .position(|w| w.window_id.as_ref() == Some(&id))
            .unwrap_or(0);
        if self.sidebar_tabs() {
            return Some((format!("sidebar-tab:{}:{session}:{id}", self.active), place));
        }
        (!self.slots.in_workspace()).then(|| (format!("tab:{id}"), place))
    }

    /// Next tab (`direction` 1) or previous tab (-1) in the session on screen, stopping at the
    /// ends as Rex does. Steps from this client's own tab, or from the tab a navigation still
    /// on its way is going to, never from the server's active tab, which another client may
    /// have moved (#237).
    pub fn step_tab(&mut self, direction: isize, tx: &mut Tx) {
        self.revoke_in_flight_clipboard_replies();
        self.observe_navigation();
        self.bindings.sequence.clear();
        let host = self.hosts[self.active].id;
        // A navigation on its way decides the session too: stepping the one it is leaving
        // would undo it. One to another host, or to a session whose tabs are not known yet,
        // has nothing to step from.
        let pending = self.navigation.pending.as_ref().map(|p| p.visit.clone());
        let model = self.model();
        let (session, window) = match pending {
            Some(visit) if visit.host != host => return,
            Some(visit) => (visit.session, visit.window),
            None => match model.selected.clone() {
                Some(session) => (session, None),
                None => return,
            },
        };
        let Some(view) = model.views.get(&session) else {
            return;
        };
        let Some(current) = window.or_else(|| model.active_window_id(&session).map(str::to_owned))
        else {
            return;
        };
        let tabs: Vec<&str> = view
            .windows
            .iter()
            .filter_map(|w| w.window_id.as_deref())
            .collect();
        let Some(next) = tabs
            .iter()
            .position(|id| *id == current)
            .and_then(|index| index.checked_add_signed(direction))
            .and_then(|index| tabs.get(index))
            .map(|id| (*id).to_owned())
        else {
            return;
        };
        self.select_window(self.active, session, next, tx);
    }

    /// The target's place in its session's tab order and that order, or none once it closed.
    fn tab_order(&self, target: &TabTarget) -> Option<(usize, Vec<String>)> {
        let view = self
            .hosts
            .get(target.host)?
            .model
            .views
            .get(&target.session)?;
        let order: Vec<String> = view
            .windows
            .iter()
            .filter_map(|w| w.window_id.clone())
            .collect();
        let place = order.iter().position(|id| *id == target.window)?;
        Some((place, order))
    }

    /// Whether the target is a tab of the session on screen.
    pub(super) fn tab_on_screen(&self, target: &TabTarget) -> bool {
        target.host == self.active && self.model().selected.as_ref() == Some(&target.session)
    }

    /// Whether a panel (menu, rename form or confirmation) acts on this tab.
    pub fn tab_targeted(&self, host: usize, window: &str) -> bool {
        self.panel
            .as_ref()
            .and_then(|p| p.tab.as_ref())
            .is_some_and(|t| t.host == host && t.window == window)
    }

    /// Whether the user chose a name for the target, so it has a default title to go back to.
    pub fn tab_named(&self, target: &TabTarget) -> bool {
        self.tab_window(target).is_some_and(|w| !default_title(w))
    }

    fn session_label(&self, host: usize, session: &str) -> String {
        let model = &self.hosts[host].model;
        model
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .map(|s| s.label.clone())
            .or_else(|| model.views.get(session).and_then(|v| v.label.clone()))
            .unwrap_or_else(|| "Session".into())
    }

    /// Whether this client keeps `window` on host `host` quiet.
    pub fn tab_muted(&self, host: usize, window: &str) -> bool {
        let endpoint = &self.settings.hosts[host].endpoint;
        self.settings
            .muted_tabs
            .iter()
            .any(|m| m.window == window && m.endpoint == *endpoint)
    }

    /// Whether `window` shows its activity word and progress bar: Show activity in tabs is
    /// on and the tab isn't muted.
    pub fn tab_activity_shown(&self, host: usize, window: &str) -> bool {
        self.settings.notifications.show_in_tabs && !self.tab_muted(host, window)
    }

    /// Mute or unmute a tab on this client and remember it. Returns whether the muted state
    /// changed. Either way its unseen Done and Bell are dropped: what happened while it was
    /// muted is not news afterwards.
    pub fn set_tab_muted(&mut self, target: &TabTarget, muted: bool) -> bool {
        if self.tab_muted(target.host, &target.window) == muted {
            return false;
        }
        let endpoint = self.settings.hosts[target.host].endpoint.clone();
        self.settings
            .muted_tabs
            .retain(|m| !(m.endpoint == endpoint && m.window == target.window));
        if muted {
            self.settings.muted_tabs.push(MutedTab {
                endpoint: endpoint.clone(),
                session: target.session.clone(),
                window: target.window.clone(),
            });
            let mut extra = self
                .settings
                .muted_tabs
                .iter()
                .filter(|m| m.endpoint == endpoint)
                .count()
                .saturating_sub(MUTED_LIMIT);
            if extra > 0 {
                self.settings.muted_tabs.retain(|m| {
                    if extra > 0 && m.endpoint == endpoint {
                        extra -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
        }
        let host_id = self.hosts[target.host].id;
        let key = (host_id, target.window.clone());
        self.unseen_done.remove(&key);
        self.unseen_bells.remove(&key);
        self.sync_presence();
        if muted {
            self.dismiss_shared_tab(target.host, &target.session, &target.window);
            self.close_tab_notification(super::notify::NoteTarget {
                host: host_id,
                session: target.session.clone(),
                window: Some(target.window.clone()),
            });
        }
        self.save();
        true
    }

    /// After host `index` changed: forget muted tabs that closed (their session's view is
    /// loaded and no longer lists them), whose session ended (the host is connected and no
    /// longer lists it) or whose host was removed, and leave a panel whose tab closed.
    pub(super) fn sync_tabs(&mut self, index: usize, tx: &mut Tx) {
        if !self.settings.muted_tabs.is_empty() {
            let hosts = &self.settings.hosts;
            let endpoint = &hosts[index].endpoint;
            let model = &self.hosts[index].model;
            // A host is connected only once it has listed its sessions; offline, its list
            // says nothing about what ended.
            let listed = model.connected;
            let before = self.settings.muted_tabs.len();
            self.settings.muted_tabs.retain(|m| {
                let here = m.endpoint == *endpoint;
                let closed = here
                    && model.views.get(&m.session).is_some_and(|v| {
                        !v.windows
                            .iter()
                            .any(|w| w.window_id.as_ref() == Some(&m.window))
                    });
                let ended =
                    here && listed && !model.sessions.iter().any(|s| s.session_id == m.session);
                !closed && !ended && hosts.iter().any(|h| h.endpoint == m.endpoint)
            });
            if self.settings.muted_tabs.len() != before {
                self.save();
            }
        }
        if self
            .panel
            .as_ref()
            .and_then(|p| p.tab.as_ref())
            .is_some_and(|t| t.host == index && self.tab_order(t).is_none())
        {
            self.close_panel(tx);
            self.warn("That tab is no longer available.");
        }
    }

    /// A tab's menu: Rename, Mute and Copy tab link; with multi-server workspaces on, Pin and Open in split
    /// right or down; Move left and right within its session, disabled at the ends; New tab;
    /// then Close other tabs and Close, last. Mute is local, so it stays available on an
    /// offline host.
    pub fn tab_entries(&self, target: &TabTarget) -> Vec<Entry> {
        let connected = self.hosts[target.host].model.connected;
        let (place, count) = self
            .tab_order(target)
            .map_or((0, 0), |(place, order)| (place, order.len()));
        // The menu is the tab's own, so its rows needn't say "tab" to fit their shortcuts.
        let (left, right) = if self.sidebar_tabs() && !self.by_state() {
            ("Move up", "Move down")
        } else {
            ("Move left", "Move right")
        };
        let mut entries = Vec::new();
        // Groups, safest first: the tab itself, where else it can show, its place, a new
        // one, then what ends tabs.
        let mut rows = vec![
            ("Rename tab…", TabAction::Rename, connected, 0),
            (self.mute_label(target), TabAction::Mute, count > 0, 0),
            // Local like Mute: offline too.
            ("Copy tab link", TabAction::CopyLink, count > 0, 0),
        ];
        let multi = self.multi_server_enabled();
        if multi {
            let open = connected && self.slots.can_split();
            rows.extend([
                (self.pin_label(target), TabAction::Pin, count > 0, 0),
                ("Open in split right", TabAction::OpenInSplitRight, open, 1),
                ("Open in split down", TabAction::OpenInSplitDown, open, 1),
            ]);
        }
        let after = u8::from(multi);
        rows.extend([
            (left, TabAction::MoveLeft, connected && place > 0, 1 + after),
            (
                right,
                TabAction::MoveRight,
                connected && place + 1 < count,
                1 + after,
            ),
            ("New tab", TabAction::New, connected, 2 + after),
            (
                "Close other tabs…",
                TabAction::CloseOthers,
                connected && count > 1,
                3 + after,
            ),
            ("Close tab…", TabAction::Close, connected, 3 + after),
        ]);
        for (label, action, enabled, section) in rows {
            // On screen, New tab is the toolbar's: it starts in the focused pane's directory.
            let intent = if action == TabAction::New && self.tab_on_screen(target) {
                Intent::NewWindow
            } else {
                Intent::Window(target.clone(), action)
            };
            let mut entry = Entry::new(label, "", "", intent).in_section(section);
            entry.enabled = enabled && count > 0;
            entry.danger = matches!(action, TabAction::CloseOthers | TabAction::Close);
            entries.push(entry);
            if multi && action == TabAction::OpenInSplitDown {
                let visit = super::navigation::Visit {
                    host: self.hosts[target.host].id,
                    session: target.session.clone(),
                    window: Some(target.window.clone()),
                };
                let mut add = Entry::new(
                    "Add to workspace…",
                    "",
                    "",
                    Intent::AddToWorkspaceMenu(visit),
                )
                .in_section(1);
                add.enabled = connected && count > 0;
                entries.push(add);
            }
        }
        entries
    }

    /// The tab actions Commands lists for the tab on screen, beside Rename tab and Close tab:
    /// mute, the two moves and Close other tabs.
    pub fn tab_commands(&self) -> Option<[Entry; 4]> {
        let target = self.active_tab()?;
        let connected = self.model().connected;
        let (place, count) = self
            .tab_order(&target)
            .map_or((0, 0), |(place, order)| (place, order.len()));
        let (left, right) = self.move_labels();
        Some(
            [
                (self.mute_label(&target), TabAction::Mute, true),
                (left, TabAction::MoveLeft, connected && place > 0),
                (right, TabAction::MoveRight, connected && place + 1 < count),
                (
                    "Close other tabs…",
                    TabAction::CloseOthers,
                    connected && count > 1,
                ),
            ]
            .map(|(label, action, enabled)| {
                let mut entry = Entry::new(label, "", "", Intent::Window(target.clone(), action));
                entry.enabled = enabled;
                entry.danger = action == TabAction::CloseOthers;
                entry
            }),
        )
    }

    fn mute_label(&self, target: &TabTarget) -> &'static str {
        if self.tab_muted(target.host, &target.window) {
            "Unmute tab"
        } else {
            "Mute tab"
        }
    }

    /// Commands' names for the moves: tabs run left to right in the toolbar and top to
    /// bottom in the sidebar.
    fn move_labels(&self) -> (&'static str, &'static str) {
        if self.sidebar_tabs() && !self.by_state() {
            ("Move tab up", "Move tab down")
        } else {
            ("Move tab left", "Move tab right")
        }
    }

    /// A tab's right-click menu, at the pointer (window points): on its toolbar pill or on
    /// its sidebar row.
    pub fn tab_menu(&mut self, host: usize, session: &str, window: &str, anchor: (f32, f32)) {
        let Some(target) = self.tab_target(host, session, window) else {
            return;
        };
        // A tab of another session says whose it is.
        let mut title = if self.tab_on_screen(&target) {
            target.name.clone()
        } else {
            format!("{} · {}", self.session_label(host, session), target.name)
        };
        if !self.hosts[host].model.connected {
            title.push_str(" · Offline");
        }
        let scale = self.ui_scale();
        self.open_panel(PanelKind::Window, &title, &[]);
        let panel = self.panel.as_mut().unwrap();
        panel.target = None;
        panel.tab = Some(target);
        panel.anchor = Some((anchor.0 / scale, anchor.1 / scale));
        if let Some(first) = self.entries().iter().position(|e| e.enabled) {
            self.panel.as_mut().unwrap().selected = first;
        }
    }

    /// Every tab request names its own host and session, never the ones on screen.
    fn tab_request(&mut self, target: &TabTarget, method: &str, mut payload: Value) {
        payload["session_id"] = json!(target.session);
        self.send(
            target.host,
            HostCommand::Request {
                method: method.into(),
                payload,
            },
        );
    }

    /// Give a tab a name, or with an empty one its default title back.
    pub(super) fn set_tab_label(&mut self, target: &TabTarget, label: &str) {
        self.tab_request(
            target,
            "session.set_window_label",
            json!({"window_id": target.window, "label": label}),
        );
    }

    /// The rename form's Use default title: the server's default label, which shows the
    /// title the tab's program sets.
    pub fn use_default_tab_title(&mut self, tx: &mut Tx) {
        let Some(target) = self.panel.as_ref().and_then(|p| p.tab.clone()) else {
            return;
        };
        self.close_panel(tx);
        self.set_tab_label(&target, "");
    }

    pub fn tab_action(&mut self, target: TabTarget, action: TabAction, tx: &mut Tx) {
        let Some((place, order)) = self.tab_order(&target) else {
            if self.panel.is_some() {
                self.close_panel(tx);
            }
            self.warn("That tab is no longer available.");
            return;
        };
        let host = self.settings.hosts[target.host].label.clone();
        match action {
            TabAction::Rename => {
                // The display title may be generated or program-owned. Saving an untouched
                // form must not turn it into a permanent user label, so the field starts
                // from the name a person chose, and empty for a tab nobody named: its
                // default label ("Window 9dcd0a4c", or an older client's "Shell") is not one.
                let name = self
                    .tab_window(&target)
                    .filter(|w| !default_title(w))
                    .and_then(|w| w.label.clone())
                    .unwrap_or_default();
                self.open_panel(
                    PanelKind::Form(Form::RenameWindow(target.window.clone())),
                    "Rename tab",
                    &[("Tab name", "", &name)],
                );
                // The name the tab has now is what a person renames, so it starts selected:
                // typing replaces it, and clicking into the field still places a caret.
                let panel = self.panel.as_mut().unwrap();
                let end = panel.inputs[0].text.len();
                panel.inputs[0].set_selection(0, end);
                panel.tab = Some(target);
            }
            TabAction::Mute => {
                let muted = !self.tab_muted(target.host, &target.window);
                self.set_tab_muted(&target, muted);
            }
            TabAction::CopyLink => self.copy_tab_link(&target, tx),
            TabAction::Pin => self.toggle_pin(&target),
            TabAction::OpenInSplitRight | TabAction::OpenInSplitDown => {
                let axis = if action == TabAction::OpenInSplitRight {
                    rex_rune::slots::SplitAxis::Horizontal
                } else {
                    rex_rune::slots::SplitAxis::Vertical
                };
                let visit = super::navigation::Visit {
                    host: self.hosts[target.host].id,
                    session: target.session.clone(),
                    window: Some(target.window.clone()),
                };
                self.open_in_split(visit, axis, tx);
            }
            TabAction::MoveLeft | TabAction::MoveRight => {
                let before = match action {
                    TabAction::MoveLeft => place.checked_sub(1),
                    _ => Some(place + 2),
                };
                let mut payload = json!({"window_id": target.window});
                match before.map(|i| order.get(i)) {
                    Some(Some(next)) => payload["before_window_id"] = json!(next),
                    // Right from the next-to-last place: to the end.
                    Some(None) if place + 1 < order.len() => {}
                    _ => return,
                }
                self.tab_request(&target, "session.move_window", payload);
            }
            TabAction::New => {
                let from = self
                    .tab_window(&target)
                    .and_then(|w| w.focused_block_id.clone());
                let layout = self.new_terminal(target.host);
                // No `window_label`: a label sent here reads as a chosen name to other Rex
                // clients, which would then show it instead of the tab's directory or program
                // (#523).
                let payload = json!({"layout": layout, "focus": true});
                self.open_terminal(
                    target.host,
                    "session.new_window",
                    payload,
                    &target.session,
                    from.as_deref(),
                );
            }
            TabAction::CloseOthers => {
                let others: Vec<&String> =
                    order.iter().filter(|id| **id != target.window).collect();
                if others.is_empty() {
                    return;
                }
                // The tabs named now are the ones that close, not ones opened meanwhile.
                let payload = json!({"window_ids": others});
                let windows: Vec<String> = others.iter().map(|id| (*id).clone()).collect();
                let closing = Closing::Tabs {
                    session: &target.session,
                    windows: &windows,
                };
                if let Some(hold) = self.unasked_close(target.host, closing) {
                    self.close_panel(tx);
                    self.confirmed_tab_close(&target, payload, hold);
                    return;
                }
                let session = self.session_label(target.host, &target.session);
                let (title, which) = match others.len() {
                    1 => (
                        "Close the other tab?".to_owned(),
                        "the other tab".to_owned(),
                    ),
                    n => (
                        format!("Close {n} other tabs?"),
                        format!("the {n} other tabs"),
                    ),
                };
                let description = format!(
                    "Ends every program in {which} of {session} on {host}; {} stays open. Closing the app itself leaves programs running.",
                    target.name
                );
                self.confirm(&title, "session.close_window", payload, &description);
                self.panel.as_mut().unwrap().tab = Some(target);
            }
            TabAction::Close => {
                let payload = json!({"window_id": target.window});
                let closing = Closing::Tabs {
                    session: &target.session,
                    windows: std::slice::from_ref(&target.window),
                };
                if let Some(hold) = self.unasked_close(target.host, closing) {
                    self.close_panel(tx);
                    self.confirmed_tab_close(&target, payload, hold);
                    return;
                }
                let title = format!("Close {}?", target.name);
                let description = format!(
                    "Ends every program in this tab on {host}. Closing the app itself leaves programs running."
                );
                self.confirm(&title, "session.close_window", payload, &description);
                self.panel.as_mut().unwrap().tab = Some(target);
            }
        }
    }

    /// A confirmed Close tab or Close other tabs. The other tabs close one request each;
    /// one that closed since the question was asked is skipped, and nothing closes when the
    /// tab that was to stay is gone.
    pub(super) fn confirmed_tab_close(&mut self, target: &TabTarget, payload: Value, hold: Hold) {
        let close = |s: &mut Self, mut payload: Value| {
            payload["session_id"] = json!(target.session);
            s.send_close(target.host, HumanClose::Tab, payload, hold);
        };
        let Some(named) = payload.get("window_ids").and_then(Value::as_array) else {
            close(self, payload);
            return;
        };
        let open = self.tab_order(target).map(|(_, order)| order);
        for id in named.iter().filter_map(Value::as_str) {
            if open.as_ref().is_some_and(|o| o.iter().any(|w| w == id)) {
                close(self, json!({"window_id": id}));
            }
        }
    }
}
