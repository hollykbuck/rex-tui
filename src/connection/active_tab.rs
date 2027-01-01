//! The tab this client shows in each session (#237). Rex keeps one active tab per session for
//! every client, so following it would move this window whenever another client opens or
//! switches a tab. Like the macOS client, Rex TUI keeps its own: the server's choice is only
//! where a session starts, and only this client's own requests change it afterwards.
//!
//! [`HostModel::local_tabs`] is written by the host worker alone: [`HostModel::settle_tabs`]
//! runs after every model update, and [`HostModel::choose_tab`] after a request of this
//! client's has been applied. Everything else reads the tab through
//! [`HostModel::active_window_id`] and [`HostModel::window_of`].
use super::HostModel;
use rexrs::api::session;

/// This client's tab in one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalTab {
    pub window_id: String,
    /// Last known position in `view.windows`, used for deterministic close fallback.
    pub index: usize,
    /// Monotonic counter bumped only by [`HostModel::choose_tab`] (this client's own tab
    /// request), never by [`HostModel::settle_tabs`] (initial pin or close recovery).
    pub choice_seq: u64,
}

/// The tabs of `view` that have an id, in the server's order.
fn tab_ids(view: &session::ViewResponse) -> impl Iterator<Item = &str> {
    view.windows.iter().filter_map(|w| w.window_id.as_deref())
}

fn position(view: &session::ViewResponse, window: &str) -> Option<usize> {
    tab_ids(view).position(|id| id == window)
}

impl HostModel {
    /// The tab this client shows in `session`: its own choice while that tab exists, else the
    /// server's active tab, else the first tab.
    pub fn active_window_id(&self, session: &str) -> Option<&str> {
        let view = self.views.get(session)?;
        let listed = |id: &&str| position(view, id).is_some();
        self.local_tabs
            .get(session)
            .map(|tab| tab.window_id.as_str())
            .filter(listed)
            .or_else(|| view.active_window_id.as_deref().filter(listed))
            .or_else(|| tab_ids(view).next())
    }

    /// The tab this client shows in `session`.
    pub fn window_of(&self, session: &str) -> Option<&session::Window> {
        let view = self.views.get(session)?;
        self.active_window_id(session)
            .and_then(|id| {
                view.windows
                    .iter()
                    .find(|w| w.window_id.as_deref() == Some(id))
            })
            .or(view.windows.first())
    }

    /// The tab this client shows in the selected session: the foreground workspace slot's
    /// own tab while one is set, else this client's tab there.
    pub fn window(&self) -> Option<&session::Window> {
        let session = self.selected.as_deref()?;
        self.foreground_window
            .as_deref()
            .and_then(|id| self.window_in(session, Some(id)))
            .or_else(|| self.window_of(session))
    }

    /// Whether `window` is the tab this client shows in `session`.
    pub fn is_active_window(&self, session: &str, window: &str) -> bool {
        self.active_window_id(session) == Some(window)
    }

    /// Monotonic sequence of explicit tab choices made by this client in `session`. Stays
    /// unchanged across initial pinning and close-recovery fallbacks in [`Self::settle_tabs`].
    pub fn active_tab_choice_seq(&self, session: &str) -> Option<u64> {
        self.local_tabs.get(session).map(|tab| tab.choice_seq)
    }

    /// The session's active tab as the server last reported it, which another client may have
    /// moved. Only for keeping the server in step with this client's tab.
    pub(crate) fn server_active_window_id(&self, session: &str) -> Option<&str> {
        self.views.get(session)?.active_window_id.as_deref()
    }

    /// The last foreground view in which this client and Rex agreed on the named tab.
    /// The fallback in `active_window_id` is not a tab pinned by this client.
    pub(super) fn synced_tab_view(
        &self,
        session: &str,
        window: &str,
    ) -> Option<&session::ViewResponse> {
        let view = self.views.get(session)?;
        if self.background_views.contains(session)
            || self.local_tabs.get(session)?.window_id != window
            || view.active_window_id.as_deref() != Some(window)
        {
            return None;
        }
        position(view, window)?;
        Some(view)
    }

    /// This client's tab in `session` when the server names another one active: the tab to
    /// focus on the server before a request that acts on "the active tab".
    pub(crate) fn drifted_tab(&self, session: &str) -> Option<String> {
        let local = self.local_tabs.get(session)?;
        let view = self.views.get(session)?;
        position(view, &local.window_id)?;
        let server = view.active_window_id.as_deref()?;
        (server != local.window_id).then(|| local.window_id.clone())
    }

    /// Keep every session's tab valid after the model changed: forget ended sessions, follow a
    /// tab that moved, step to its neighbour when it closed (where the server would put a
    /// client that closed it), and start the selected session on the server's active tab.
    /// Never follows the server's active tab once this client has its own.
    pub fn settle_tabs(&mut self) {
        let (sessions, views) = (&self.sessions, &self.views);
        self.local_tabs.retain(|session, tab| {
            if !sessions.iter().any(|s| s.session_id == *session) {
                return false;
            }
            let Some(view) = views.get(session) else {
                return true;
            };
            if let Some(index) = position(view, &tab.window_id) {
                tab.index = index;
                return true;
            }
            let count = tab_ids(view).count();
            if count == 0 {
                return false;
            }
            let index = tab.index.min(count - 1);
            if let Some(id) = tab_ids(view).nth(index) {
                tab.window_id = id.to_owned();
                tab.index = index;
            }
            true
        });
        if let Some(selected) = self.selected.as_deref()
            && self.sessions.iter().any(|s| s.session_id == selected)
            && !self.local_tabs.contains_key(selected)
            && let Some(view) = self.views.get(selected)
        {
            let server = view
                .active_window_id
                .as_deref()
                .and_then(|id| Some((position(view, id)?, id)));
            if let Some((index, id)) = server.or_else(|| tab_ids(view).next().map(|id| (0, id))) {
                let tab = LocalTab {
                    window_id: id.to_owned(),
                    index,
                    choice_seq: 0,
                };
                self.local_tabs.insert(selected.to_owned(), tab);
            }
        }
    }

    /// Show `window` in `session` from now on, once a view that has it is applied. False, and
    /// nothing changed, when the view does not list it.
    pub(super) fn choose_tab(&mut self, session: &str, window: &str) -> bool {
        let Some(index) = self.views.get(session).and_then(|v| position(v, window)) else {
            return false;
        };
        let choice_seq = self
            .local_tabs
            .get(session)
            .map_or(1, |tab| tab.choice_seq.saturating_add(1));
        self.local_tabs.insert(
            session.to_owned(),
            LocalTab {
                window_id: window.to_owned(),
                index,
                choice_seq,
            },
        );
        true
    }

    /// The tab of `session` that holds `block`.
    pub(super) fn window_with_block(&self, session: &str, block: &str) -> Option<String> {
        self.views
            .get(session)?
            .windows
            .iter()
            .find(|w| {
                w.layers
                    .iter()
                    .flat_map(|l| &l.blocks)
                    .any(|b| b.block_id.as_deref() == Some(block))
            })?
            .window_id
            .clone()
    }
}

#[cfg(test)]
#[path = "active_tab_tests.rs"]
mod tests;
