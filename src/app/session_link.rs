//! `rex://session` links in this window (#420): Copy session link and Copy tab link, and
//! opening a link from the command line or from a later launch (`platform::session_link`).
//!
//! A link names a saved host by its endpoint ([`rex_rune::session_link::resolve`]); a host
//! that is not saved is never added or connected to. Opening one is a navigation like the
//! switcher's: a session link selects the session (its tab is the one this client last showed
//! there) and a tab link focuses that tab through `HostCommand::Navigate`, whose
//! `session.focus_window` Rex refuses for a tab that is not in the session. While the host is
//! still connecting the link waits for it, up to [`WAIT`]. Anything that cannot be opened
//! leaves the selection where it was and says why.
use super::{
    panel::{PanelKind, SessionTarget},
    tabs::TabTarget,
    workspace::{HostId, Workspace},
};
use rex_rune::{
    platform::local::default_socket_endpoint,
    session_link::{self, Resolution, SessionLink},
};
use rune::{AppHandle, Tx};
use std::time::{Duration, Instant};

/// The longest a link waits for its host to connect.
pub const WAIT: Duration = Duration::from_secs(30);
/// The longest a later launch waits for this window to take its link.
const TAKE: Duration = Duration::from_secs(3);
const OPEN_DIALOG: &str = "Finish or cancel the open dialog, then open the link again.";

/// A link waiting for its host to connect.
#[derive(Debug)]
pub struct Pending {
    host: HostId,
    session: String,
    window: Option<String>,
    deadline: Instant,
}

#[derive(Default)]
pub struct Links {
    /// The saved host index a launch's link names, and the link, read while hosts connect.
    pub(super) launch: Option<(usize, SessionLink)>,
    pub(super) pending: Option<Pending>,
    /// The navigation a link started, until its host answers: (host, request, a tab).
    pub(super) navigation: Option<(HostId, u64, bool)>,
    /// Where later launches hand this window their links; inert in tests.
    pub registration: super::platform::session_link::Registration,
}

/// A later launch's link, handed over on the listener's thread: true once this window took
/// it. The window is then brought forward with the launch's activation token.
pub(super) fn deliver(handle: &AppHandle<Workspace>, link: SessionLink, token: String) -> bool {
    let (taken, answer) = std::sync::mpsc::channel();
    handle.update(move |s: &mut Workspace, tx| {
        s.open_session_link(link, tx);
        let _ = taken.send(());
    });
    let taken = answer.recv_timeout(TAKE).is_ok();
    if taken {
        handle.activate(token);
    }
    taken
}

/// Which saved host `link` names, as an index into `endpoints`, or why none.
pub(super) fn resolve<'a>(
    link: &SessionLink,
    endpoints: impl IntoIterator<Item = &'a str>,
) -> Result<usize, &'static str> {
    match session_link::resolve(&link.host, endpoints, &default_socket_endpoint()) {
        Resolution::Found(index) => Ok(index),
        Resolution::Unknown => Err(
            "No saved host matches this link. Add the host in Settings → Remote Hosts, then open the link again.",
        ),
        Resolution::Ambiguous => {
            Err("More than one saved host matches this link, so it was not opened.")
        }
    }
}

impl Workspace {
    /// A link from a later launch: open it now, or once its host connects.
    pub fn open_session_link(&mut self, link: SessionLink, tx: &mut Tx) {
        let index = match resolve(
            &link,
            self.settings.hosts.iter().map(|h| h.endpoint.as_str()),
        ) {
            Ok(index) => index,
            Err(why) => {
                self.warn(why);
                return;
            }
        };
        let Some(host) = self.hosts.get(index) else {
            return;
        };
        if self.link_blocked() {
            self.warn(OPEN_DIALOG);
            return;
        }
        // A newer link replaces one still waiting.
        self.links.pending = Some(Pending {
            host: host.id,
            session: link.session,
            window: link.window,
            deadline: Instant::now() + WAIT,
        });
        if !self.settle_session_link(tx) {
            let label = self.settings.hosts[index].label.clone();
            // Opening the link asks for this host, so one that waits for Retry tries once.
            if self.hosts[index].model.awaits_retry() {
                self.send(index, rex_rune::connection::HostCommand::Reconnect);
            }
            self.inform(format!("Opening the link once {label} is connected."));
            tx.wake_after(WAIT);
        }
    }

    /// After the hosts connected for a launch's link (`Workspace::new`): the link waits for
    /// its host from now on.
    pub(super) fn arm_launch_link(&mut self) {
        if let Some((index, link)) = self.links.launch.take()
            && let Some(host) = self.hosts.get(index)
        {
            self.links.pending = Some(Pending {
                host: host.id,
                session: link.session,
                window: link.window,
                deadline: Instant::now() + WAIT,
            });
        }
    }

    /// Opens a waiting link once its host is connected. True when it is no longer waiting.
    pub(super) fn settle_session_link(&mut self, tx: &mut Tx) -> bool {
        let Some(pending) = &self.links.pending else {
            return false;
        };
        let Some(index) = self.host_index(pending.host) else {
            self.links.pending = None;
            self.warn("The link's host was removed, so the link was not opened.");
            return true;
        };
        if !self.hosts[index].model.connected {
            return false;
        }
        let pending = self.links.pending.take().expect("a waiting link");
        self.go_to_link(index, pending.session, pending.window, tx);
        true
    }

    /// The poll hook: open a waiting link, or give up on one whose host did not connect.
    pub(super) fn poll_session_link(&mut self, now: Instant, tx: &mut Tx) -> bool {
        if self.settle_session_link(tx) {
            return true;
        }
        let Some(pending) = &self.links.pending else {
            return false;
        };
        if now < pending.deadline {
            tx.wake_after(pending.deadline - now);
            return false;
        }
        let label = self
            .host_index(pending.host)
            .map(|i| self.settings.hosts[i].label.clone())
            .unwrap_or_default();
        self.links.pending = None;
        self.warn(format!(
            "Could not reach {label} in time to open the link. Open it again once {label} is connected."
        ));
        true
    }

    /// Whether a dialog that must not be dismissed from outside is open: a script's question,
    /// a confirmation, or a form with typing in it.
    fn link_blocked(&self) -> bool {
        self.is_prompt_open()
            || self.panel.as_ref().is_some_and(|panel| {
                matches!(
                    panel.kind,
                    PanelKind::Confirm { .. }
                        | PanelKind::RemoveHost(_)
                        | PanelKind::DeleteWorkspace(_)
                        | PanelKind::ResetShortcuts
                        | PanelKind::AgentChange { .. }
                        | PanelKind::StartSsh { .. }
                        | PanelKind::InstallSsh { .. }
                        | PanelKind::HostKey { .. }
                        | PanelKind::Form(_)
                        | PanelKind::PairDevice(_)
                        | PanelKind::Download(_)
                        | PanelKind::Prompt(_)
                )
            })
    }

    fn go_to_link(&mut self, index: usize, session: String, window: Option<String>, tx: &mut Tx) {
        let label = self.settings.hosts[index].label.clone();
        if self.link_blocked() {
            self.warn(OPEN_DIALOG);
            return;
        }
        let model = &self.hosts[index].model;
        if !model.sessions.iter().any(|s| s.session_id == session) {
            self.warn(format!("That session is not open on {label}."));
            return;
        }
        let here = !self.slots.in_workspace()
            && self.active == index
            && model.selected.as_deref() == Some(session.as_str());
        if self.panel.is_some() {
            self.close_panel(tx);
        }
        match window {
            None if here => return,
            None => {
                self.leave_for_server(tx);
                self.select(index, session, tx);
            }
            Some(window) => self.select_window(index, session, window.clone(), tx),
        }
        let host = self.hosts[index].id;
        self.links.navigation = self
            .navigation
            .pending
            .as_ref()
            .filter(|p| p.visit.host == host)
            .map(|p| (host, p.id, p.visit.window.is_some()));
    }

    /// A host answered navigation `id`: say so when it was a link's and it failed.
    pub(super) fn link_navigation_ended(&mut self, host: HostId, id: u64, ok: bool) {
        let Some((wanted, request, tab)) = self.links.navigation else {
            return;
        };
        if (wanted, request) != (host, id) {
            return;
        }
        self.links.navigation = None;
        if !ok {
            self.warn(if tab {
                "That tab is no longer open, so the link was not opened."
            } else {
                "That session could not be opened from the link."
            });
        }
    }

    /// The session menu's Copy session link: works offline and asks the server nothing.
    pub(super) fn copy_session_link(&mut self, target: &SessionTarget, tx: &mut Tx) {
        let endpoint = &self.settings.hosts[target.host].endpoint;
        match session_link::format(endpoint, &target.session, None) {
            Some(link) => {
                tx.copy(link);
                self.inform("Copied session link to clipboard.");
            }
            None => self.warn("This session cannot be named in a link."),
        }
    }

    /// The tab menu's Copy tab link: works offline and asks the server nothing.
    pub(super) fn copy_tab_link(&mut self, target: &TabTarget, tx: &mut Tx) {
        let endpoint = &self.settings.hosts[target.host].endpoint;
        match session_link::format(endpoint, &target.session, Some(&target.window)) {
            Some(link) => {
                tx.copy(link);
                self.inform("Copied tab link to clipboard.");
            }
            None => self.warn("This tab cannot be named in a link."),
        }
    }
}
