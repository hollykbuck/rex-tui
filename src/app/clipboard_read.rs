//! Opt-in OSC 52 clipboard read access: strict eligibility, safe-default Ask prompt,
//! rate limits, cooldowns, TOCTOU re-verification, and PRIMARY selection isolation.
use super::{
    activity, dialogs,
    panel::PanelKind,
    theme::*,
    widgets::{Pill, pill},
    workspace::{HostId, Workspace},
};
use rex_rune::{
    connection::{ClipboardPayload, ClipboardReplyAuth, Command, Model, perform::sanitize_text},
    settings::terminal::ClipboardReadAccess,
    terminal::osc52::{self, Osc52Query, Osc52Selector},
};
use rune::{El, Tx, col, row, text};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Maximum raw UTF-8 clipboard text size allowed in an OSC 52 reply (1 MiB).
/// Larger clipboards are refused with a notice rather than truncated.
pub const MAX_CLIPBOARD_READ_BYTES: usize = 1024 * 1024;
/// Auto-dismiss timeout for an unanswered clipboard-read prompt.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(30);
/// Post-deny and post-dismiss cooldown per `(HostId, block)`.
pub const DENY_COOLDOWN: Duration = Duration::from_secs(10);
/// Minimum time the Ask prompt must remain open before Allow is accepted.
pub const SUBMIT_GUARD: Duration = super::prompts::SUBMIT_GUARD;

const ALLOW_BURST: u32 = 4;
const ALLOW_REFILL: Duration = Duration::from_millis(250);

/// Captured pane identity and epochs for TOCTOU verification across modal approval
/// and asynchronous clipboard/PRIMARY reads. Never holds clipboard contents.
#[derive(Clone, Debug)]
pub struct ClipboardReadCapture {
    pub host_id: HostId,
    pub session: String,
    pub block: String,
    pub terminal: Weak<Mutex<Model>>,
    pub control_epoch: u64,
    pub stream_epoch: u64,
    pub restore_generation: u64,
    pub focus_generation: u64,
}

/// State held inside `PanelKind::ClipboardRead` while asking the user under `Ask`.
/// Never holds clipboard contents; clipboard is never pre-read before approval.
#[derive(Clone, Debug)]
pub struct PendingClipboardRead {
    pub capture: ClipboardReadCapture,
    pub query: Osc52Query,
    pub opened_at: Instant,
    /// Client-owned attribution: saved host label.
    pub host_label: String,
    /// Client-owned attribution: sanitized session/tab/pane label.
    pub source_label: String,
    /// Whether the 300 ms submit guard has settled for redraws.
    pub guard_settled: bool,
}

impl PendingClipboardRead {
    pub fn allow_ready(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.opened_at) >= SUBMIT_GUARD
    }

    pub fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.opened_at) >= PROMPT_TIMEOUT
    }
}

#[derive(Clone, Copy, Debug)]
struct TokenBucket {
    tokens: u32,
    last_refill: Instant,
}

impl TokenBucket {
    fn new(now: Instant) -> Self {
        Self {
            tokens: ALLOW_BURST,
            last_refill: now,
        }
    }

    fn take(&mut self, now: Instant) -> bool {
        if self.tokens >= ALLOW_BURST {
            self.tokens = ALLOW_BURST;
            self.last_refill = now;
        } else {
            let elapsed = now.saturating_duration_since(self.last_refill);
            let added = (elapsed.as_millis() / ALLOW_REFILL.as_millis()) as u32;
            if added > 0 {
                self.tokens = self.tokens.saturating_add(added).min(ALLOW_BURST);
                if self.tokens >= ALLOW_BURST {
                    self.last_refill = now;
                } else {
                    self.last_refill += ALLOW_REFILL * added;
                }
            }
        }
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }
}

#[cfg(test)]
type DeferredRead = Box<dyn FnOnce(&mut Workspace)>;

struct InFlightReply {
    host_id: HostId,
    session: String,
    block: String,
    authorized: Arc<AtomicBool>,
}

enum ClipboardReadOutcome {
    Text(String),
    TooLarge,
    #[cfg_attr(test, allow(dead_code))]
    Error(String),
}

/// Per-workspace clipboard-read cooldowns, `Allow`-mode token buckets, and revocable
/// authorization tokens for replies queued on host workers.
#[derive(Default)]
pub struct State {
    cooldowns: HashMap<(HostId, String), Instant>,
    buckets: HashMap<(HostId, String), TokenBucket>,
    in_flight: Vec<InFlightReply>,
    /// Set briefly by `allow_clipboard_read` so `take_panel` does not record a deny cooldown
    /// for an explicitly approved read.
    suppress_cooldown: bool,
    #[cfg(test)]
    pub test_now: Option<Instant>,
    #[cfg(test)]
    pub defer_clipboard: bool,
    #[cfg(test)]
    deferred_clipboard: Vec<DeferredRead>,
    #[cfg(test)]
    pub defer_primary: bool,
    #[cfg(test)]
    deferred_primary: Vec<DeferredRead>,
}

impl State {
    pub(super) fn record_cooldown(&mut self, key: (HostId, String), now: Instant) {
        self.cooldowns.insert(key, now + DENY_COOLDOWN);
    }

    pub(super) fn take_suppress_cooldown(&mut self) -> bool {
        std::mem::take(&mut self.suppress_cooldown)
    }

    fn in_cooldown(&self, key: &(HostId, String), now: Instant) -> bool {
        self.cooldowns.get(key).is_some_and(|&until| now < until)
    }

    fn take_allow_token(&mut self, key: &(HostId, String), now: Instant) -> bool {
        let bucket = self
            .buckets
            .entry(key.clone())
            .or_insert_with(|| TokenBucket::new(now));
        bucket.take(now)
    }

    fn issue_reply_token(
        &mut self,
        host_id: HostId,
        session: String,
        block: String,
    ) -> Arc<AtomicBool> {
        self.in_flight
            .retain(|entry| Arc::strong_count(&entry.authorized) > 1);
        let authorized = Arc::new(AtomicBool::new(true));
        self.in_flight.push(InFlightReply {
            host_id,
            session,
            block,
            authorized: Arc::clone(&authorized),
        });
        authorized
    }

    fn revoke_all_replies(&mut self) {
        for entry in self.in_flight.drain(..) {
            entry.authorized.store(false, Ordering::Release);
        }
    }

    fn revoke_host_replies(&mut self, host_id: HostId) {
        self.in_flight.retain(|entry| {
            if entry.host_id == host_id {
                entry.authorized.store(false, Ordering::Release);
                false
            } else {
                Arc::strong_count(&entry.authorized) > 1
            }
        });
    }

    fn forget_host(&mut self, host_id: HostId) {
        self.revoke_host_replies(host_id);
        self.cooldowns.retain(|(id, _), _| *id != host_id);
        self.buckets.retain(|(id, _), _| *id != host_id);
    }

    fn prune_cooldowns(&mut self, now: Instant) {
        self.cooldowns.retain(|_, &mut until| now < until);
    }

    #[cfg(test)]
    pub fn has_deferred_clipboard(&self) -> bool {
        !self.deferred_clipboard.is_empty()
    }

    #[cfg(test)]
    pub fn has_deferred_primary(&self) -> bool {
        !self.deferred_primary.is_empty()
    }
}

impl Workspace {
    pub(super) fn clipboard_read_now(&self, fallback: Instant) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.clipboard_read.test_now {
            return now;
        }
        fallback
    }

    pub fn is_clipboard_read_open(&self) -> bool {
        matches!(
            self.panel.as_ref().map(|p| &p.kind),
            Some(PanelKind::ClipboardRead(_))
        )
    }

    pub(super) fn forget_host_clipboard_read(&mut self, host_id: HostId) {
        if matches!(
            self.panel.as_ref().map(|p| &p.kind),
            Some(PanelKind::ClipboardRead(pending)) if pending.capture.host_id == host_id
        ) {
            self.dismiss_clipboard_read(None);
        }
        self.clipboard_read.forget_host(host_id);
    }

    pub(super) fn revoke_in_flight_clipboard_replies(&mut self) {
        self.clipboard_read.revoke_all_replies();
    }

    pub(super) fn reconcile_in_flight_clipboard_replies(&mut self) {
        if self.clipboard_read.in_flight.is_empty() {
            return;
        }
        if !self.window_focused
            || self.settings.terminal.clipboard_read == ClipboardReadAccess::Deny
        {
            self.clipboard_read.revoke_all_replies();
            return;
        }
        let active_host = self.hosts.get(self.active).map(|h| h.id);
        let active_session = self
            .hosts
            .get(self.active)
            .and_then(|h| h.model.selected.as_deref());
        let active_block = self.hosts.get(self.active).and_then(|h| h.model.focused());
        let active_connected = self
            .hosts
            .get(self.active)
            .is_some_and(|h| h.model.connected && h.model.visible && !h.model.clipboard_background);
        self.clipboard_read.in_flight.retain(|entry| {
            if Arc::strong_count(&entry.authorized) <= 1 {
                return false;
            }
            let key = (entry.host_id, entry.block.clone());
            let still_live_pane = active_connected
                && active_host == Some(entry.host_id)
                && active_session == Some(entry.session.as_str())
                && active_block == Some(entry.block.as_str())
                && self
                    .terminals
                    .get(&key)
                    .is_some_and(|term| term.status().live);
            if !still_live_pane {
                entry.authorized.store(false, Ordering::Release);
                return false;
            }
            true
        });
    }

    #[cfg(test)]
    pub fn flush_deferred_clipboard_reads(&mut self) {
        let pending = std::mem::take(&mut self.clipboard_read.deferred_clipboard);
        for task in pending {
            task(self);
        }
    }

    #[cfg(test)]
    pub fn flush_deferred_primary_reads(&mut self) {
        let pending = std::mem::take(&mut self.clipboard_read.deferred_primary);
        for task in pending {
            task(self);
        }
    }

    /// Strict eligibility check for a live pane at `key`.
    /// When `allow_own_panel` is false, requires `self.panel.is_none()`.
    /// When `allow_own_panel` is true, requires `PanelKind::ClipboardRead` to be the open panel.
    fn eligible_clipboard_read_capture(
        &self,
        key: &(HostId, String),
        allow_own_panel: bool,
    ) -> Option<ClipboardReadCapture> {
        if !self.window_focused {
            return None;
        }
        let panel_ok = if allow_own_panel {
            self.is_clipboard_read_open()
        } else {
            self.panel.is_none()
        };
        if !panel_ok
            || self.in_copy_mode()
            || self.recording().is_some()
            || self.drag.is_some()
            || self.layer_drag.is_some()
            || self.slot_drag.is_some()
            || self.rearrange.gesture.is_some()
            || self.has_focused_find_bar()
        {
            return None;
        }
        let index = self.host_index(key.0)?;
        if index != self.active {
            return None;
        }
        let host = &self.hosts[index];
        if !host.model.connected || !host.model.visible || host.model.clipboard_background {
            return None;
        }
        let session = host.model.selected.as_deref()?;
        // Only Rex's own terminals may ask for the clipboard: a plugin is refused even when
        // the setting is Allow. The view and the pane must agree.
        if !host.model.is_terminal_creator(session, &key.1) {
            return None;
        }
        if host.model.focused() != Some(key.1.as_str())
            || !host.model.block_on_screen(session, &key.1)
        {
            return None;
        }
        let term = self.terminals.get(key)?;
        if !term.status().live {
            return None;
        }
        let (control_epoch, stream_epoch, restore_generation) = {
            let model = term.connection.model.lock().expect("terminal model");
            if !model.terminal_creator
                || !model.connected
                || !model.control_connected
                || model.closed_on_server
                || !model.owner
                || model.session != session
                || model.control_epoch != host.model.connection_epoch
            {
                return None;
            }
            (
                host.model.connection_epoch,
                model.stream_epoch,
                model.restore_generation,
            )
        };
        Some(ClipboardReadCapture {
            host_id: key.0,
            session: session.to_owned(),
            block: key.1.clone(),
            terminal: Arc::downgrade(&term.connection.model),
            control_epoch,
            stream_epoch,
            restore_generation,
            focus_generation: self.focus_generation,
        })
    }

    fn capture_still_eligible(
        &self,
        captured: &ClipboardReadCapture,
        allow_own_panel: bool,
    ) -> bool {
        let key = (captured.host_id, captured.block.clone());
        let Some(current) = self.eligible_clipboard_read_capture(&key, allow_own_panel) else {
            return false;
        };
        current.session == captured.session
            && current.control_epoch == captured.control_epoch
            && current.stream_epoch == captured.stream_epoch
            && current.restore_generation == captured.restore_generation
            && current.focus_generation == captured.focus_generation
            && captured.terminal.ptr_eq(&current.terminal)
    }

    fn build_reply_auth(&mut self, capture: &ClipboardReadCapture) -> ClipboardReplyAuth {
        let authorized = self.clipboard_read.issue_reply_token(
            capture.host_id,
            capture.session.clone(),
            capture.block.clone(),
        );
        ClipboardReplyAuth {
            control_epoch: capture.control_epoch,
            stream_epoch: capture.stream_epoch,
            restore_generation: capture.restore_generation,
            terminal: capture.terminal.clone(),
            focus_generation: capture.focus_generation,
            authorized,
        }
    }

    fn clipboard_read_attribution(
        &self,
        index: usize,
        session: &str,
        block: &str,
    ) -> (String, String) {
        let host_label = sanitize_text(&self.settings.hosts[index].label, 80);
        let host_label = if host_label.is_empty() {
            "Saved host".to_owned()
        } else {
            host_label
        };
        let model = &self.hosts[index].model;
        let session_label = model
            .view()
            .and_then(|v| v.label.as_deref())
            .or_else(|| {
                model
                    .sessions
                    .iter()
                    .find(|s| s.session_id == session)
                    .map(|s| s.label.as_str())
            })
            .map(|s| sanitize_text(s, 64))
            .filter(|s| !s.is_empty());
        let tab_label = model
            .window()
            .map(|w| sanitize_text(&activity::tab_name(model, w, self.generated_titles()), 64))
            .filter(|s| !s.is_empty());
        let pane_label = sanitize_text(&self.pane_name(block), 64);
        let pane_label = (!pane_label.is_empty()).then_some(pane_label);

        let mut parts: Vec<String> = Vec::new();
        for part in [session_label, tab_label, pane_label].into_iter().flatten() {
            if parts.last().is_none_or(|prev| prev != &part) {
                parts.push(part);
            }
        }
        let source_label = if parts.is_empty() {
            "Focused pane".to_owned()
        } else {
            parts.join(" · ")
        };
        (host_label, source_label)
    }

    /// Consumes a live OSC 52 clipboard read query from `key`, applying policy,
    /// selector `p` isolation, strict eligibility, cooldowns, and rate limits.
    pub fn handle_clipboard_read(&mut self, key: &(HostId, String), tx: &mut Tx) {
        let Some(query) = self
            .terminals
            .get_mut(key)
            .and_then(|term| term.take_clipboard_read())
        else {
            return;
        };
        let policy = self.settings.terminal.clipboard_read;
        if policy == ClipboardReadAccess::Deny {
            return;
        }
        if query.selector == Osc52Selector::Primary && !self.primary_selection() {
            return;
        }
        let Some(capture) = self.eligible_clipboard_read_capture(key, false) else {
            return;
        };
        let now = self.clipboard_read_now(Instant::now());
        match policy {
            ClipboardReadAccess::Deny => {}
            ClipboardReadAccess::Allow => {
                if !self.clipboard_read.take_allow_token(key, now) {
                    return;
                }
                self.start_clipboard_read(capture, query, tx);
            }
            ClipboardReadAccess::Ask => {
                if self.clipboard_read.in_cooldown(key, now) {
                    return;
                }
                let Some(index) = self.host_index(key.0) else {
                    return;
                };
                let (host_label, source_label) =
                    self.clipboard_read_attribution(index, &capture.session, &capture.block);
                let title = if query.selector == Osc52Selector::Primary {
                    "Allow primary selection read?"
                } else {
                    "Allow clipboard read?"
                };
                let pending = PendingClipboardRead {
                    capture,
                    query,
                    opened_at: now,
                    host_label,
                    source_label,
                    guard_settled: false,
                };
                self.forwarded.clear();
                self.open_panel(PanelKind::ClipboardRead(pending), title, &[]);
                self.sync_panel_terminal_guard();
                tx.wake_after(SUBMIT_GUARD);
                tx.wake_after(PROMPT_TIMEOUT);
            }
        }
    }

    /// Interactive Deny (Deny button, Return on safe default, Escape, or scrim click).
    /// Records the 10 s cooldown, closes the modal, and sends an empty OSC 52 reply
    /// if the captured pane is still live, owned, focused, and on the same epochs.
    pub fn deny_clipboard_read(&mut self, tx: Option<&mut Tx>) {
        let Some(pending) = self.panel.as_ref().and_then(|p| match &p.kind {
            PanelKind::ClipboardRead(pending) => Some(pending.clone()),
            _ => None,
        }) else {
            return;
        };
        let key = (pending.capture.host_id, pending.capture.block.clone());

        let send_empty = self.settings.terminal.clipboard_read != ClipboardReadAccess::Deny
            && (pending.query.selector != Osc52Selector::Primary || self.primary_selection())
            && self.capture_still_eligible(&pending.capture, true);

        // `take_panel` centrally records the 10 s cooldown.
        self.close_clipboard_read_panel(tx);

        if send_empty && self.terminals.contains_key(&key) {
            let auth = self.build_reply_auth(&pending.capture);
            let empty = osc52::format_reply(pending.query.selector, "", pending.query.terminator);
            if let Some(term) = self.terminals.get(&key) {
                let _ = term.connection.commands.try_send(Command::ClipboardReply {
                    auth,
                    payload: ClipboardPayload::new(empty),
                });
            }
        }
    }

    /// Auto-dismiss on blur, pane close, tab/session/host switch, policy change to Deny,
    /// or 30 s timeout. Records the 10 s cooldown (via `take_panel`) and performs zero PTY writes.
    pub fn dismiss_clipboard_read(&mut self, tx: Option<&mut Tx>) {
        if !self.is_clipboard_read_open() {
            return;
        }
        self.close_clipboard_read_panel(tx);
    }

    /// Interactive Allow (Allow button after the 300 ms submit guard, before the 30 s timeout).
    pub fn allow_clipboard_read(&mut self, tx: &mut Tx) {
        let Some(pending) = self.panel.as_ref().and_then(|p| match &p.kind {
            PanelKind::ClipboardRead(pending) => Some(pending.clone()),
            _ => None,
        }) else {
            return;
        };
        let now = self.clipboard_read_now(Instant::now());
        if pending.expired(now) {
            self.dismiss_clipboard_read(Some(tx));
            return;
        }
        if !pending.allow_ready(now) {
            return;
        }
        let still_ok = self.settings.terminal.clipboard_read != ClipboardReadAccess::Deny
            && (pending.query.selector != Osc52Selector::Primary || self.primary_selection())
            && self.capture_still_eligible(&pending.capture, true);
        if still_ok {
            self.clipboard_read.suppress_cooldown = true;
        }
        self.close_clipboard_read_panel(Some(tx));
        if !still_ok {
            return;
        }
        self.start_clipboard_read(pending.capture, pending.query, tx);
    }

    fn close_clipboard_read_panel(&mut self, tx: Option<&mut Tx>) {
        if !self.is_clipboard_read_open() {
            return;
        }
        if let Some(tx) = tx {
            self.close_panel(tx);
        } else {
            drop(self.take_panel());
            self.refresh_session_inspector_watches();
            self.reconcile_prompts();
        }
    }

    /// Re-verifies an open clipboard-read prompt after host/workspace state changes.
    /// Auto-dismisses with zero PTY writes if context changed or policy became Deny.
    pub fn reconcile_clipboard_read(&mut self, tx: &mut Tx) {
        let now = self.clipboard_read_now(Instant::now());
        let _ = self.poll_clipboard_read(now, tx);
    }

    /// Polls submit-guard settle, 30 s timeout, and ongoing eligibility for any open prompt
    /// and revokes any in-flight replies whose pane/focus/policy context changed.
    pub fn poll_clipboard_read(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let now = self.clipboard_read_now(now);
        self.clipboard_read.prune_cooldowns(now);
        self.reconcile_in_flight_clipboard_replies();
        let Some(pending) = self.panel.as_ref().and_then(|p| match &p.kind {
            PanelKind::ClipboardRead(pending) => Some(pending.clone()),
            _ => None,
        }) else {
            return false;
        };
        let must_dismiss = pending.expired(now)
            || self.settings.terminal.clipboard_read == ClipboardReadAccess::Deny
            || (pending.query.selector == Osc52Selector::Primary && !self.primary_selection())
            || !self.capture_still_eligible(&pending.capture, true);
        if must_dismiss {
            self.dismiss_clipboard_read(Some(tx));
            return true;
        }
        let mut changed = false;
        if let Some(PanelKind::ClipboardRead(active)) = self.panel.as_mut().map(|p| &mut p.kind) {
            let ready_at = active.opened_at + SUBMIT_GUARD;
            if now < ready_at {
                tx.wake_after(ready_at.saturating_duration_since(now));
            } else if !active.guard_settled {
                active.guard_settled = true;
                changed = true;
            }
            let expire_at = active.opened_at + PROMPT_TIMEOUT;
            if now < expire_at {
                tx.wake_after(expire_at.saturating_duration_since(now));
            }
        }
        changed
    }

    fn start_clipboard_read(
        &mut self,
        capture: ClipboardReadCapture,
        query: Osc52Query,
        tx: &mut Tx,
    ) {
        if query.selector == Osc52Selector::Primary {
            if !self.primary_selection() {
                return;
            }
            #[cfg(test)]
            {
                if self.clipboard_read.defer_primary {
                    self.clipboard_read
                        .deferred_primary
                        .push(Box::new(move |s| {
                            let text = super::select_copy::memory::get();
                            let outcome = if text.len() > MAX_CLIPBOARD_READ_BYTES {
                                ClipboardReadOutcome::TooLarge
                            } else {
                                ClipboardReadOutcome::Text(text)
                            };
                            s.deliver_clipboard_read(&capture, query, outcome);
                        }));
                } else {
                    let text = super::select_copy::memory::get();
                    let outcome = if text.len() > MAX_CLIPBOARD_READ_BYTES {
                        ClipboardReadOutcome::TooLarge
                    } else {
                        ClipboardReadOutcome::Text(text)
                    };
                    self.deliver_clipboard_read(&capture, query, outcome);
                }
            }
            #[cfg(not(test))]
            {
                let handle = self.handle.clone();
                super::platform::selection::read(move |result| {
                    let outcome = match result {
                        Ok(text) if text.len() > MAX_CLIPBOARD_READ_BYTES => {
                            ClipboardReadOutcome::TooLarge
                        }
                        Ok(text) => ClipboardReadOutcome::Text(text),
                        Err(error) => ClipboardReadOutcome::Error(error),
                    };
                    handle.update(move |s, _| s.deliver_clipboard_read(&capture, query, outcome));
                });
            }
            return;
        }
        tx.read_clipboard(move |s: &mut Workspace, content, _| {
            // Check 1 MiB limit on the borrowed slice BEFORE cloning or base64-encoding.
            let borrowed = content.text();
            let outcome = if borrowed.len() > MAX_CLIPBOARD_READ_BYTES {
                ClipboardReadOutcome::TooLarge
            } else {
                ClipboardReadOutcome::Text(borrowed.to_owned())
            };
            #[cfg(test)]
            if s.clipboard_read.defer_clipboard {
                s.clipboard_read.deferred_clipboard.push(Box::new(move |s| {
                    s.deliver_clipboard_read(&capture, query, outcome);
                }));
                return;
            }
            s.deliver_clipboard_read(&capture, query, outcome);
        });
    }

    fn deliver_clipboard_read(
        &mut self,
        capture: &ClipboardReadCapture,
        query: Osc52Query,
        outcome: ClipboardReadOutcome,
    ) {
        if self.settings.terminal.clipboard_read == ClipboardReadAccess::Deny {
            return;
        }
        if query.selector == Osc52Selector::Primary && !self.primary_selection() {
            return;
        }
        if !self.capture_still_eligible(capture, false) {
            return;
        }
        let text = match outcome {
            ClipboardReadOutcome::Text(text) => text,
            ClipboardReadOutcome::TooLarge => {
                self.notify("Clipboard read refused: clipboard text exceeds the 1 MiB limit.");
                return;
            }
            ClipboardReadOutcome::Error(error) => {
                self.notify(format!(
                    "The primary selection isn't available on this desktop: {error}"
                ));
                return;
            }
        };
        if text.len() > MAX_CLIPBOARD_READ_BYTES {
            self.notify("Clipboard read refused: clipboard text exceeds the 1 MiB limit.");
            return;
        }
        let key = (capture.host_id, capture.block.clone());
        if !self.terminals.contains_key(&key) {
            return;
        }
        let auth = self.build_reply_auth(capture);
        let reply = osc52::format_reply(query.selector, &text, query.terminator);
        if let Some(term) = self.terminals.get(&key) {
            let _ = term.connection.commands.try_send(Command::ClipboardReply {
                auth,
                payload: ClipboardPayload::new(reply),
            });
        }
    }
}

/// Modal body for `PanelKind::ClipboardRead`, hosted inside `dialogs::modal`.
pub(super) fn dialog_body(s: &Workspace, pending: &PendingClipboardRead) -> El {
    let panel = s.panel.as_ref().expect("clipboard read panel");
    let now = s.clipboard_read_now(Instant::now());
    let ready = pending.allow_ready(now);
    let primary = pending.query.selector == Osc52Selector::Primary;
    let target_words = if primary {
        "primary selection"
    } else {
        "clipboard"
    };
    let warning = if primary {
        "A terminal program in this pane asked to read your primary selection. Your primary selection may contain passwords or other private text. Selection contents are not shown here."
    } else {
        "A terminal program in this pane asked to read your clipboard. Your clipboard may contain passwords or other private text. Clipboard contents are not shown here."
    };

    let attribution = col()
        .key("clipboard-read-source")
        .w_full()
        .padding(10.)
        .gap(3.)
        .radius(8.)
        .continuous_corners()
        .fill(tint(0.045))
        .border(1., border_subtle())
        .child(
            text(format!("Host: {}", pending.host_label))
                .key("clipboard-read-host")
                .font(medium(12.5))
                .color(rgb(ink()))
                .wrap(),
        )
        .child(
            text(format!("Pane: {}", pending.source_label))
                .key("clipboard-read-pane")
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        )
        .child(
            text(format!("Requested: {target_words} (OSC 52)"))
                .key("clipboard-read-target")
                .font(ui(11.5))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );

    let deny = dialogs::safe_default(pill(
        "clipboard-read-deny",
        "Deny",
        Pill::Neutral,
        32.,
        |s, tx| s.deny_clipboard_read(Some(tx)),
    ))
    .tab_index(1);

    let allow = pill(
        "clipboard-read-allow",
        "Allow",
        Pill::Primary,
        32.,
        |s, tx| s.allow_clipboard_read(tx),
    )
    .tab_index(2);
    let allow = if ready {
        allow
    } else {
        allow.disabled(true).opacity(0.45)
    };

    col()
        .gap(12.)
        .child(dialogs::title(&panel.title))
        .child(attribution)
        .child(
            text(warning)
                .key("clipboard-read-warning")
                .font(ui(13.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        )
        .child(
            text("Change this behavior in Settings -> Terminal -> Permissions.")
                .font(ui(11.5))
                .color(rgb(muted_on_popover()))
                .wrap(),
        )
        .child(row().gap(8.).justify_end().child(deny).child(allow))
}
