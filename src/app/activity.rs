//! Program activity per tab: one state folded from every record of every block in a Rex
//! window, the program its pill shows, the word trouble carries, and which changes become
//! desktop notifications.
use super::{
    notify::{Command, Kind, Note, NoteTarget},
    program_icons::{ProgramIcon, program_icon, shell},
    theme::*,
    workspace::{HostId, Workspace},
};
use rex_rune::connection::{
    DEFAULT_TAB_LABEL, HostModel,
    activity::{
        BlockedKind, ProgramState, StatusRecord, TERMINAL as TERMINAL_CREATOR, TerminalProgress,
    },
};
use rex_rune::notify_coord::{Claim, Request, SeenSnapshot, Server};
use rexrs::api::session;
use rune::{El, Tx, el, row};
use std::{borrow::Cow, collections::HashMap};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabActivity {
    pub state: ProgramState,
    pub kind: Option<BlockedKind>,
    /// The deciding record's message, for the tooltip; plain text from the program.
    pub msg: Option<String>,
    /// The deciding record arrived live rather than from a query.
    pub live: bool,
    /// The program behind the deciding record.
    pub source: Option<String>,
    /// The focused block's program: the one reporting, else the foreground process.
    pub program: Option<String>,
    /// The executable behind the focused block's foreground process, for its icon.
    pub executable: Option<String>,
    /// The path of the focused block's foreground script, for its icon.
    pub script: Option<String>,
    /// The tab's OSC 9;4 progress: an error, else a pause, else progress, across its panes.
    pub progress: Option<TerminalProgress>,
}

fn blocks(window: &session::Window) -> impl Iterator<Item = &str> + Clone {
    window
        .layers
        .iter()
        .flat_map(|l| &l.blocks)
        .filter_map(|b| b.block_id.as_deref())
}

fn focused_block(window: &session::Window) -> Option<&str> {
    window
        .focused_block_id
        .as_deref()
        .filter(|f| blocks(window).any(|b| b == *f))
        .or_else(|| blocks(window).next())
}

/// Whether a tab still has a default label, so it shows its program's title: no label, the
/// one the server makes from the window's ID (what a new tab gets), or the label this
/// client's versions through 0.24 gave new tabs.
pub fn default_title(window: &session::Window) -> bool {
    let label = window.label.as_deref().filter(|l| !l.is_empty());
    // The server's default uses the last eight ID characters. Match this window's
    // own ID so an explicitly named "Window ..." on another window stays intact.
    let generated = label
        .and_then(|l| l.strip_prefix("Window "))
        .is_some_and(|suffix| {
            suffix.len() == 8
                && window
                    .window_id
                    .as_deref()
                    .is_some_and(|id| id.ends_with(suffix))
        });
    generated || label.is_none_or(|l| l == DEFAULT_TAB_LABEL)
}

/// What a tab is called: its chosen name, or for a default label, its focused program's
/// terminal title (or generated program and directory, when preferred). With neither, an
/// untitled tab is [`DEFAULT_TAB_LABEL`] here, whichever default label the server holds.
pub fn tab_name(model: &HostModel, window: &session::Window, generated: bool) -> String {
    tab_name_or(model, window, generated, || DEFAULT_TAB_LABEL.to_owned())
}

/// The global inventory can give an untitled shell a name from its session.
pub(super) fn tab_name_or(
    model: &HostModel,
    window: &session::Window,
    generated: bool,
    fallback: impl FnOnce() -> String,
) -> String {
    if !default_title(window) {
        return window.label.clone().expect("explicit tab label");
    }
    focused_block(window)
        .and_then(|b| model.shown_title(b, generated))
        .map(Cow::into_owned)
        .unwrap_or_else(fallback)
}

fn default_pane_label(block: &session::LayerBlock) -> bool {
    block.creator_name.as_deref() == Some(TERMINAL_CREATOR)
        && block.label.as_deref().is_none_or(|l| {
            l.is_empty() || block.flavor.as_deref().and_then(|f| f.rsplit('.').next()) == Some(l)
        })
}

/// Only a chosen label on the focused pane can stand in for a missing tab title.
pub(super) fn focused_pane_label(window: &session::Window) -> Option<&str> {
    let id = focused_block(window)?;
    window
        .layers
        .iter()
        .flat_map(|layer| &layer.blocks)
        .find(|b| b.block_id.as_deref() == Some(id) && !default_pane_label(b))?
        .label
        .as_deref()
        .filter(|label| !label.trim().is_empty())
}

/// What a pane is called: its server label, or while that is still the default its terminal
/// gets (its flavor's last word, such as `shell`), its program's terminal title. Display only:
/// the server label is never changed.
pub fn pane_name(model: &HostModel, block: &session::LayerBlock, generated: bool) -> String {
    let label = block.label.as_deref().filter(|l| !l.is_empty());
    let title = default_pane_label(block)
        .then(|| {
            block
                .block_id
                .as_deref()
                .and_then(|b| model.shown_title(b, generated))
        })
        .flatten();
    title.as_deref().or(label).unwrap_or("Terminal").to_owned()
}

/// A pane's legacy icon source: its deciding status record's app, else foreground process.
/// Kept shared so count one is exactly the old TabActivity.program policy.
pub(super) fn block_program(model: &HostModel, block: &str) -> Option<String> {
    model
        .activity
        .get(block)
        .and_then(|records| deciding(records.values()))
        .and_then(|r| r.app.clone())
        .or_else(|| model.programs.get(block).cloned())
}

/// What a pane runs, for its icon: the program [`block_program`] names, and the executable
/// and script behind its foreground process.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneProgram {
    pub name: Option<String>,
    pub executable: Option<String>,
    pub script: Option<String>,
}

impl PaneProgram {
    pub fn of(model: &HostModel, block: &str) -> Self {
        Self {
            name: block_program(model, block),
            executable: model.executables.get(block).cloned(),
            script: model.scripts.get(block).cloned(),
        }
    }

    pub fn icon(&self) -> &'static ProgramIcon {
        program_icon(
            self.name.as_deref(),
            self.script.as_deref(),
            self.executable.as_deref(),
        )
    }
}

impl TabActivity {
    /// The focused pane's icon.
    pub fn icon(&self) -> &'static ProgramIcon {
        program_icon(
            self.program.as_deref(),
            self.script.as_deref(),
            self.executable.as_deref(),
        )
    }
}

/// Cached programs, focused pane first then stable server layer/block order.
/// Aggregate tab severity never sorts panes. Missing focus falls back to the first block.
pub fn tab_programs(model: &HostModel, window: &session::Window) -> Vec<PaneProgram> {
    let focused = focused_block(window);
    focused
        .into_iter()
        .chain(blocks(window).filter(|b| Some(*b) != focused))
        .map(|b| PaneProgram::of(model, b))
        .collect()
}

/// Fold a tab's records with Blocked > Error > Working > Done > Idle.
pub fn tab_activity(model: &HostModel, window: &session::Window) -> TabActivity {
    fold_activity(model, blocks(window), focused_block(window))
}

/// One pane's activity: the same fold as its tab's, over its own records.
pub fn pane_activity(model: &HostModel, block: &str) -> TabActivity {
    fold_activity(model, std::iter::once(block), Some(block))
}

/// The record that speaks for a set: the highest state; among equals one that reports
/// progress, so a percentage doesn't depend on record or pane order; then the one whose state
/// began last, so the newest task's message speaks, not the one whose id sorts last.
fn deciding<'a>(records: impl Iterator<Item = &'a StatusRecord>) -> Option<&'a StatusRecord> {
    records.max_by(|a, b| {
        (a.state, a.progress.is_some())
            .cmp(&(b.state, b.progress.is_some()))
            .then_with(|| match (a.age, b.age) {
                (Some(a), Some(b)) => a.cmp_start(b),
                (Some(_), None) => std::cmp::Ordering::Greater,
                (None, Some(_)) => std::cmp::Ordering::Less,
                (None, None) => std::cmp::Ordering::Equal,
            })
    })
}

fn fold_activity<'a>(
    model: &'a HostModel,
    blocks: impl Iterator<Item = &'a str> + Clone,
    focused: Option<&str>,
) -> TabActivity {
    let top = deciding(
        blocks
            .clone()
            .filter_map(|b| model.activity.get(b))
            .flat_map(|records| records.values()),
    );
    let program = focused.and_then(|b| block_program(model, b));
    let executable = focused.and_then(|b| model.executables.get(b).cloned());
    let script = focused.and_then(|b| model.scripts.get(b).cloned());
    // A program's own OSC 9;4 report wins over the percentage in its status record.
    let progress = blocks
        .filter_map(|b| model.progress.get(b).copied())
        .max_by_key(|p| p.rank())
        .or_else(|| {
            top.filter(|r| r.state == ProgramState::Working)
                .and_then(|r| r.progress)
                .map(|n| TerminalProgress::Set(Some(n)))
        });
    TabActivity {
        state: top.map(|r| r.state).unwrap_or_default(),
        kind: top.and_then(|r| r.kind),
        msg: top.and_then(|r| r.msg.clone().or_else(|| r.title.clone())),
        live: top.is_some_and(|r| r.live),
        source: top.and_then(|r| r.app.clone()),
        program,
        executable,
        script,
        progress,
    }
}

/// The word a pill shows after its label, with its colour: trouble always, then a bell that
/// rang while the tab was out of sight, then a paused or failed progress report, and Done
/// until the tab is seen. Idle and Working records show nothing: a program's progress while
/// it works is a bar ([`tab_progress`]), not a word. Settings → Notifications' opt-in Working
/// word is [`tab_word_with_working`].
pub fn tab_word(
    activity: &TabActivity,
    unseen_done: bool,
    unseen_bell: bool,
) -> Option<(Cow<'static, str>, u32)> {
    tab_word_with_working(activity, unseen_done, unseen_bell, false)
}

/// The same word, plus Settings → Notifications' **Working in tabs**: a working program with
/// no progress report adds "Working" in `MUTED`, after every other word. A reported progress
/// is already a bar on the pill, so this never doubles it.
pub fn tab_word_with_working(
    activity: &TabActivity,
    unseen_done: bool,
    unseen_bell: bool,
    working: bool,
) -> Option<(Cow<'static, str>, u32)> {
    use TerminalProgress::{Error, Paused};
    match activity.state {
        ProgramState::Blocked => Some((blocked_word(activity.kind).into(), warning())),
        ProgramState::Error => Some(("Error".into(), danger())),
        _ if unseen_bell => Some(("Bell".into(), warning())),
        _ => match activity.progress {
            Some(Error(_)) => Some(("Error".into(), danger())),
            Some(Paused(Some(n))) => Some((format!("Paused {n}%").into(), warning())),
            Some(Paused(None)) => Some(("Paused".into(), warning())),
            _ if unseen_done => Some(("Done".into(), accent())),
            _ if working
                && activity.state == ProgramState::Working
                && activity.progress.is_none() =>
            {
                Some(("Working".into(), muted()))
            }
            _ => None,
        },
    }
}

/// The bar a pill draws under its label for a program's progress report: how far along, when
/// the program said, and its colour (`ACCENT` while it works, `WARNING` paused, `DANGER`
/// failed). None without a report, or while OSC 7501 trouble has the pill's attention.
pub fn tab_progress(activity: &TabActivity) -> Option<(Option<u8>, u32)> {
    use TerminalProgress::{Error, Indeterminate, Paused, Set};
    match activity.state {
        ProgramState::Blocked | ProgramState::Error => None,
        _ => match activity.progress? {
            Set(n) => Some((n, accent())),
            Indeterminate => Some((None, accent())),
            Paused(n) => Some((n, warning())),
            Error(n) => Some((n, danger())),
        },
    }
}

/// A 2 pt progress bar pinned along the bottom of a pill, inset to its text. A known
/// percentage fills that much of a faint track; an unknown one is the whole track in the
/// report's colour, dimmed. It never animates.
pub fn progress_bar(key: String, (percent, tone): (Option<u8>, u32), inset: f32) -> El {
    let bar = row()
        .key(key)
        .pin(Some(inset), None, Some(inset), Some(3.))
        .h(2.)
        .radius(1.);
    match percent {
        Some(percent) => {
            let fraction = (f32::from(percent.min(100)) / 100.).max(0.02);
            bar.fill(tint(0.08))
                .child(el().grow(fraction).h_full().radius(1.).fill(rgb(tone)))
                .child(el().grow(1. - fraction))
        }
        None => bar.fill(rgb(tone)).opacity(0.35),
    }
}

pub(super) fn blocked_word(kind: Option<BlockedKind>) -> &'static str {
    match kind {
        Some(BlockedKind::Permission) => "Needs approval",
        Some(BlockedKind::Question) => "Question",
        Some(BlockedKind::Auth) => "Needs sign-in",
        None => "Needs input",
    }
}

fn finished(before: ProgramState, now: ProgramState) -> bool {
    matches!(before, ProgramState::Working | ProgramState::Blocked)
        && matches!(now, ProgramState::Done | ProgramState::Idle)
}

impl Workspace {
    fn notification_server(&self, host: usize) -> Server {
        Server::new(&self.hosts[host].model, &self.settings.hosts[host].endpoint)
    }

    fn current_seen(&self) -> SeenSnapshot {
        let mut seen = SeenSnapshot::default();
        if !self.window_focused {
            return seen;
        }
        let mut include = |slot| {
            if let Some(cx) = self.slot_ctx(slot)
                && cx.model.connected
                && let (Some(session), Some(window)) = (cx.session, cx.window)
                && let Some(id) = window.window_id.as_deref()
            {
                seen.add(
                    &self.notification_server(cx.host),
                    session,
                    id,
                    blocks(window),
                );
            }
        };
        if self.slots.in_workspace() {
            for slot in &self.slots.leaves {
                include(Some(slot.id));
            }
        } else if self.active < self.hosts.len() {
            include(None);
        }
        seen
    }

    pub(super) fn sync_presence(&mut self) {
        // During host removal the settings still have the old indices. The
        // following update_visibility publishes the settled selection.
        if self.hosts.len() != self.settings.hosts.len() {
            return;
        }
        let seen = self.current_seen();
        if seen != self.last_published_seen && self.notify_coord.publish(&seen) {
            self.last_published_seen = seen;
        }
    }

    pub(super) fn dismiss_shared_tab(&self, host: usize, session: &str, window: &str) {
        let tab = self.hosts[host].model.views.get(session).and_then(|v| {
            v.windows
                .iter()
                .find(|w| w.window_id.as_deref() == Some(window))
        });
        let mut seen = SeenSnapshot::default();
        seen.add(
            &self.notification_server(host),
            session,
            window,
            tab.into_iter().flat_map(blocks),
        );
        self.notify_coord.dismiss(&seen);
    }

    /// The tab this window shows, whether or not the window has focus.
    pub fn tab_in_front(&self, index: usize, session: &str, window: &str) -> bool {
        if self.slots.in_workspace() {
            return self
                .slots
                .leaves
                .iter()
                .filter_map(|s| self.slot_ctx(Some(s.id)))
                .any(|cx| {
                    cx.host == index
                        && cx.model.connected
                        && cx.session == Some(session)
                        && cx.window.and_then(|w| w.window_id.as_deref()) == Some(window)
                });
        }
        let model = &self.hosts[index].model;
        index == self.active
            && model.selected.as_deref() == Some(session)
            && model.is_active_window(session, window)
    }

    /// The tab is in front of the user: this window has focus and shows that tab.
    pub fn tab_seen(&self, index: usize, session: &str, window: &str) -> bool {
        self.window_focused && self.tab_in_front(index, session, window)
    }

    /// Compare each tab of host `index` with its last state: latch unseen Done, clear what
    /// the user now sees, and notify about live changes in tabs they can't see.
    pub fn track_activity(&mut self, index: usize) {
        self.sync_presence();
        self.track_activity_times_at(index, std::time::Instant::now());
        let id = self.hosts[index].id;
        let epoch = self.hosts[index].model.activity_epoch;
        if self.activity_epochs.insert(id, epoch) != Some(epoch) {
            self.tab_states.retain(|(host, _), _| *host != id);
        }
        let mut now = HashMap::new();
        let mut notes = Vec::new();
        let mut seen_tabs = Vec::new();
        let model = &self.hosts[index].model;
        for (session, view) in &model.views {
            for window in &view.windows {
                let Some(window_id) = window.window_id.clone() else {
                    continue;
                };
                let activity = tab_activity(model, window);
                let key = (id, window_id.clone());
                let seen = self.tab_seen(index, session, &window_id);
                if seen {
                    seen_tabs.push(NoteTarget {
                        host: id,
                        session: session.clone(),
                        window: Some(window_id.clone()),
                    });
                }
                let before = self.tab_states.get(&key).copied();
                let state = activity.state;
                let done = before.is_some_and(|b| finished(b, state));
                // Queries only restore what was already true; only live reports are news.
                let news = before != Some(state)
                    && (done || (activity.live && state != ProgramState::Idle));
                let shown = if done { ProgramState::Done } else { state };
                let latch = news && !seen && shown == ProgramState::Done;
                now.insert(key.clone(), (state, seen, latch));
                if news {
                    notes.push((shown, session.clone(), window_id, activity, seen));
                }
            }
        }
        for (key, (state, seen, latch)) in &now {
            if *latch {
                self.unseen_done.insert(key.clone());
            }
            if *seen || matches!(state, ProgramState::Working | ProgramState::Blocked) {
                self.unseen_done.remove(key);
            }
        }
        self.unseen_done
            .retain(|key| key.0 != id || now.contains_key(key));
        // A bell shows until its tab is in front, and goes with its tab.
        self.unseen_bells
            .retain(|key| key.0 != id || now.get(key).is_some_and(|(_, seen, _)| !seen));
        self.tab_states.retain(|(host, _), _| *host != id);
        self.tab_states
            .extend(now.into_iter().map(|(k, (state, ..))| (k, state)));
        for target in seen_tabs {
            self.close_tab_notification(target);
        }
        // A disconnect can leave reports queued. Keep the local tab state above,
        // but let a connected window decide whether to alert.
        if notes.is_empty() || !self.hosts[index].model.connected {
            return;
        }
        let server = self.notification_server(index);
        let config = &self.settings.notifications;
        let requests = notes
            .iter()
            .map(|(state, session, window, _, seen)| {
                let enabled = !self.tab_muted(index, window)
                    && match state {
                        ProgramState::Working => config.working,
                        ProgramState::Blocked => config.blocked,
                        ProgramState::Error => config.error,
                        ProgramState::Done => config.done,
                        ProgramState::Idle => false,
                    };
                Request {
                    event: server.activity(session, window, *state),
                    seen: *seen,
                    desktop: enabled && config.system_notifications,
                    sound: enabled
                        && config.play_sounds
                        && super::sounds::Sound::for_state(*state).is_some(),
                }
            })
            .collect();
        for ((state, session, window, activity, _), claim) in notes
            .into_iter()
            .zip(self.notify_coord.claim_batch(requests))
        {
            self.notify_state(index, state, session, window, &activity, claim);
        }
    }

    fn notify_state(
        &mut self,
        index: usize,
        state: ProgramState,
        session: String,
        window: String,
        activity: &TabActivity,
        claim: Claim,
    ) {
        // The same news, visibility, mute and event-kind decision feeds both channels, so
        // a sound is heard for exactly what a notification would be posted for. That
        // includes the usual way a program finishes: its status record is removed, which
        // leaves the tab with no record at all (and so nothing marked live).
        if claim.sound
            && let Some(sound) = super::sounds::Sound::for_state(state)
        {
            self.sound_request(super::sounds::Request::Event(sound));
        }
        if !claim.desktop {
            return;
        }
        let word = match state {
            ProgramState::Blocked => blocked_word(activity.kind),
            ProgramState::Error => "Error",
            ProgramState::Done => "Done",
            _ => "Working",
        };
        let (tab, place) = self.describe_tab(index, &session, Some(&window));
        let summary = match activity.source.as_ref().or(activity.program.as_ref()) {
            Some(program) => format!("{program} · {word}"),
            None => format!("{tab} · {word}"),
        };
        let body = match &activity.msg {
            Some(msg) => format!("{msg}\n{place}"),
            None => place,
        };
        let host = self.hosts[index].id;
        self.deliver(Note {
            summary,
            body,
            target: Some(NoteTarget {
                host,
                session,
                window: Some(window),
            }),
            kind: Kind::Activity(state),
            note_gen: claim.note_gen,
        });
    }

    /// Pass on what programs asked to tell the user, unless their tab is in front.
    pub fn deliver_program_notices(
        &mut self,
        index: usize,
        notices: Vec<rex_rune::connection::activity::DesktopNotice>,
    ) {
        if notices.is_empty() {
            return;
        }
        self.sync_presence();
        if !self.hosts[index].model.connected {
            return;
        }
        let enabled = self.settings.notifications.system_notifications
            && self.settings.notifications.program_messages;
        let server = self.notification_server(index);
        let (notes, requests): (Vec<_>, Vec<_>) = notices
            .into_iter()
            .map(|notice| {
                let window = self.hosts[index]
                    .model
                    .views
                    .get(&notice.session)
                    .and_then(|v| {
                        v.windows
                            .iter()
                            .find(|w| blocks(w).any(|b| b == notice.block))
                            .and_then(|w| w.window_id.clone())
                    });
                let request = Request {
                    event: server.program(&notice, window.as_deref()),
                    seen: window
                        .as_deref()
                        .is_some_and(|w| self.tab_seen(index, &notice.session, w)),
                    desktop: enabled
                        && !window.as_deref().is_some_and(|w| self.tab_muted(index, w)),
                    sound: false,
                };
                ((notice, window), request)
            })
            .unzip();
        for ((notice, window), claim) in notes
            .into_iter()
            .zip(self.notify_coord.claim_batch(requests))
        {
            if !claim.desktop {
                continue;
            }
            let (tab, place) = self.describe_tab(index, &notice.session, window.as_deref());
            let summary = if notice.title.is_empty() {
                tab
            } else {
                notice.title
            };
            let body = if notice.body.is_empty() {
                place
            } else {
                format!("{}\n{place}", notice.body)
            };
            let host = self.hosts[index].id;
            self.deliver(Note {
                summary,
                body,
                target: Some(NoteTarget {
                    host,
                    session: notice.session,
                    window,
                }),
                kind: Kind::Program,
                note_gen: claim.note_gen,
            });
        }
    }

    /// A tab's label, and "session · host" for a notification body.
    pub(super) fn describe_tab(
        &self,
        index: usize,
        session: &str,
        window: Option<&str>,
    ) -> (String, String) {
        let model = &self.hosts[index].model;
        let view = model.views.get(session);
        let tab = view
            .and_then(|v| v.windows.iter().find(|w| w.window_id.as_deref() == window))
            .map_or_else(
                || "Terminal".into(),
                |w| tab_name(model, w, self.generated_titles()),
            );
        let session = model
            .sessions
            .iter()
            .find(|s| s.session_id == session)
            .map(|s| s.label.clone())
            .or_else(|| view.and_then(|v| v.label.clone()))
            .unwrap_or_else(|| "session".into());
        (
            tab,
            format!("{session} · {}", self.settings.hosts[index].label),
        )
    }

    fn deliver(&mut self, note: Note) {
        if cfg!(test) {
            self.outbox.push(note.clone());
        }
        // Only a tab can be seen; a message whose tab is unknown closes on a click.
        if let Some(target) = note.target.as_ref().filter(|t| t.window.is_some()) {
            self.notified_tabs.insert(target.clone());
        }
        self.notification_command(Command::Send(note));
    }

    /// A notification was clicked: raise the window and show its session and tab.
    pub fn open_note(&mut self, target: NoteTarget, token: Option<String>, tx: &mut Tx) {
        self.handle.activate(token.unwrap_or_default());
        self.show_noted_tab(target, tx);
    }

    /// Show the tab a notification or an Activity row is about, and close what this client
    /// sent about it. The window is already in front for a row; only a click raises it.
    pub fn show_noted_tab(&mut self, target: NoteTarget, tx: &mut Tx) {
        self.close_notifications(target.clone());
        let Some(index) = self.host_index(target.host) else {
            return;
        };
        if let Some(window) = target.window {
            self.dismiss_shared_tab(index, &target.session, &window);
            self.select_window(index, target.session, window, tx);
        } else {
            self.select(index, target.session, tx);
        }
    }

    /// Latch the bells programs rang, as (session, block), on tabs the user can't see.
    pub fn ring_bells(&mut self, index: usize, bells: Vec<(String, String)>) {
        let id = self.hosts[index].id;
        for (session, block) in bells {
            let window = self.hosts[index]
                .model
                .views
                .get(&session)
                .and_then(|v| v.windows.iter().find(|w| blocks(w).any(|b| b == block)))
                .and_then(|w| w.window_id.clone());
            if let Some(window) = window
                && !self.tab_seen(index, &session, &window)
            {
                self.unseen_bells.insert((id, window));
            }
        }
    }

    /// Whether `window` on the active host shows "Done" until seen.
    #[cfg(test)]
    pub fn unseen(&self, window: &str) -> bool {
        self.unseen_on(self.active, window)
    }

    /// The word that speaks for a session whose tabs are out of sight: the most pressing of
    /// its tabs' own words (needs you, then error, then a bell or pause, then an unseen
    /// Done, then an optional Working), with the tab it comes from. Tabs that show no word
    /// say nothing here either: muted ones, and all of them when activity in tabs is
    /// switched off.
    pub fn session_word(
        &self,
        host: usize,
        session: &str,
    ) -> Option<(Cow<'static, str>, u32, String)> {
        self.attention_word(host, &self.hosts[host].model.views.get(session)?.windows)
    }

    /// A closed disclosure uses the very same priority and mute rules as its children.
    pub(super) fn collapsed_word(&self, host: usize) -> Option<(Cow<'static, str>, u32, String)> {
        let model = &self.hosts[host].model;
        self.attention_word(
            host,
            model
                .sessions
                .iter()
                .filter_map(|session| model.views.get(&session.session_id))
                .flat_map(|view| &view.windows),
        )
    }

    fn attention_word<'a>(
        &self,
        host: usize,
        windows: impl IntoIterator<Item = &'a session::Window>,
    ) -> Option<(Cow<'static, str>, u32, String)> {
        let model = &self.hosts[host].model;
        // What a host said before its connection dropped is not news: the Activity list
        // and the toolbar chip leave such hosts out too.
        if !model.connected {
            return None;
        }
        let generated = self.generated_titles();
        let working = self.settings.notifications.show_working_in_tabs;
        windows
            .into_iter()
            .filter_map(|window| {
                let id = window.window_id.as_deref()?;
                if !self.tab_activity_shown(host, id) {
                    return None;
                }
                let activity = tab_activity(model, window);
                let (word, tone) = tab_word_with_working(
                    &activity,
                    self.unseen_on(host, id),
                    self.bell_on(host, id),
                    working,
                )
                // A session row has no progress bar: a working program with a percentage
                // still says "Working" there, below every other word.
                .or_else(|| {
                    (working && activity.state == ProgramState::Working)
                        .then(|| (Cow::Borrowed("Working"), muted()))
                })?;
                let rank = match activity.state {
                    ProgramState::Blocked => 0,
                    _ if tone == danger() => 1,
                    _ if tone == warning() => 2,
                    _ if word == "Working" => 4,
                    _ => 3,
                };
                Some((rank, word, tone, tab_name(model, window, generated)))
            })
            // The first tab of the most pressing rank, in the server's tab order.
            .min_by_key(|(rank, ..)| *rank)
            .map(|(_, word, tone, tab)| (word, tone, tab))
    }

    /// A session's icon: its current tab's focused program, else its first tab's; Shell for a
    /// session whose layout this client hasn't read.
    pub fn session_icon(&self, host: usize, session: &str) -> &'static ProgramIcon {
        let model = &self.hosts[host].model;
        model
            .window_of(session)
            .and_then(focused_block)
            .map_or_else(shell, |block| PaneProgram::of(model, block).icon())
    }

    pub fn unseen_on(&self, host: usize, window: &str) -> bool {
        self.unseen_done
            .contains(&(self.hosts[host].id, window.to_owned()))
    }

    /// Whether `window` on host `host` rang its bell while out of sight.
    pub fn bell_on(&self, host: usize, window: &str) -> bool {
        self.unseen_bells
            .contains(&(self.hosts[host].id, window.to_owned()))
    }
}

pub type TabStates = HashMap<(HostId, String), ProgramState>;

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: &str, label: Option<&str>) -> (HostModel, session::Window) {
        let mut model = HostModel::default();
        model
            .titles
            .insert("block".into(), ("dotfiles".into(), None));
        let window = session::Window {
            window_id: Some(id.into()),
            label: label.map(str::to_owned),
            focused_block_id: Some("block".into()),
            layers: vec![session::Layer {
                blocks: vec![session::LayerBlock {
                    block_id: Some("block".into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        (model, window)
    }

    #[test]
    fn the_newest_record_of_a_state_speaks_whatever_its_id() {
        use rex_rune::connection::activity::time::Age;
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let working = |title: &str, minutes: u64| StatusRecord {
            state: ProgramState::Working,
            title: Some(title.into()),
            age: Some(Age {
                observed: now,
                initial: Duration::from_secs(60 * minutes),
                reported: true,
            }),
            ..Default::default()
        };
        let (mut model, window) = tab("window", None);
        // A program's background tasks, each a record of its own: the id that sorts last
        // started first.
        model.activity.insert(
            "block".into(),
            [
                ("task-a".into(), working("Wait for the build", 2)),
                ("task-b".into(), working("Read the logs", 40)),
            ]
            .into(),
        );
        assert_eq!(
            tab_activity(&model, &window).msg.as_deref(),
            Some("Wait for the build")
        );
        // A higher state still speaks first, and among equals a percentage.
        let mut blocked = working("Approve the deploy", 90);
        blocked.state = ProgramState::Blocked;
        let mut counted = working("Copy files", 60);
        counted.progress = Some(40);
        let block = "block".to_owned();
        model
            .activity
            .get_mut(&block)
            .unwrap()
            .insert("task-c".into(), counted);
        assert_eq!(
            tab_activity(&model, &window).msg.as_deref(),
            Some("Copy files")
        );
        model
            .activity
            .get_mut(&block)
            .unwrap()
            .insert("task-d".into(), blocked);
        assert_eq!(
            tab_activity(&model, &window).msg.as_deref(),
            Some("Approve the deploy")
        );
    }

    #[test]
    fn records_older_than_any_boot_uptime_still_order_by_start() {
        use rex_rune::connection::activity::time::Age;
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let record = |title: &str, days: u64| StatusRecord {
            state: ProgramState::Working,
            title: Some(title.into()),
            age: Some(Age {
                observed: now,
                initial: Duration::from_secs(days * 86400),
                reported: true,
            }),
            ..Default::default()
        };
        let (mut model, window) = tab("window", None);
        // Both starts lie before any real boot, so subtracting them from the monotonic
        // clock would leave nothing to compare; the newer one still speaks, though its id
        // sorts first.
        model.activity.insert(
            "block".into(),
            [
                ("task-a".into(), record("Report from ten months ago", 300)),
                ("task-z".into(), record("Report from last year", 360)),
            ]
            .into(),
        );
        assert_eq!(
            tab_activity(&model, &window).msg.as_deref(),
            Some("Report from ten months ago")
        );
        // A record with no clock at all sorts below one that has one.
        let mut clockless = record("No clock", 1);
        clockless.age = None;
        model
            .activity
            .get_mut("block")
            .unwrap()
            .insert("task-zz".into(), clockless);
        assert_eq!(
            tab_activity(&model, &window).msg.as_deref(),
            Some("Report from ten months ago")
        );
    }

    #[test]
    fn generated_window_labels_use_current_terminal_titles() {
        for (id, label, title) in [
            (
                "window:01a1aa89-4009-757a-a7b9-1ce89dcd0a4c",
                "Window 9dcd0a4c",
                "dotfiles",
            ),
            (
                "window:01a1ad21-2a48-7290-8bd0-6c4d624e75b5",
                "Window 624e75b5",
                "bedcontrol",
            ),
        ] {
            let (mut model, window) = tab(id, Some(label));
            model.titles.insert("block".into(), (title.into(), None));
            assert_eq!(tab_name(&model, &window, false), title);
        }
    }

    #[test]
    fn explicit_window_names_keep_their_labels() {
        for label in ["Work", "Window 624e75b5", "Window notes", "Shell commands"] {
            let (model, window) = tab("window:01a1aa89-4009-757a-a7b9-1ce89dcd0a4c", Some(label));
            assert_eq!(tab_name(&model, &window, false), label);
        }
        let (model, mut window) = tab("short", Some("Window 9dcd0a4c"));
        assert_eq!(tab_name(&model, &window, false), "Window 9dcd0a4c");
        window.window_id = None;
        assert_eq!(tab_name(&model, &window, false), "Window 9dcd0a4c");
    }

    #[test]
    fn untitled_windows_are_called_shell_without_a_current_title() {
        // The server's own default (what a tab created without a label gets, #523), the
        // label older versions sent, and no label at all: none is a name to show.
        for label in [
            Some("Window 9dcd0a4c"),
            Some(DEFAULT_TAB_LABEL),
            None,
            Some(""),
        ] {
            let (mut model, window) = tab("window:01a1aa89-4009-757a-a7b9-1ce89dcd0a4c", label);
            model.titles.clear();
            assert_eq!(tab_name(&model, &window, false), "Shell", "{label:?}");
            model
                .titles
                .insert("block".into(), ("stale".into(), Some(42)));
            model.foreground.insert("block".into(), vec![99]);
            assert_eq!(tab_name(&model, &window, false), "Shell", "{label:?}");
        }
    }

    fn pane(label: Option<&str>) -> (HostModel, session::LayerBlock) {
        let mut model = HostModel::default();
        model
            .titles
            .insert("block".into(), ("Claude Code".into(), Some(7)));
        model.foreground.insert("block".into(), vec![7, 1]);
        let block = session::LayerBlock {
            block_id: Some("block".into()),
            label: label.map(str::to_owned),
            creator_name: Some("com.superlogical.terminal".into()),
            flavor: Some("com.superlogical.terminal.shell".into()),
            ..Default::default()
        };
        (model, block)
    }

    #[test]
    fn default_pane_labels_show_the_current_terminal_title() {
        for label in [Some("shell"), None, Some("")] {
            let (model, block) = pane(label);
            assert_eq!(pane_name(&model, &block, false), "Claude Code");
        }
    }

    #[test]
    fn untitled_panes_and_tabs_share_generated_names_but_user_labels_win() {
        // Adapted from ohporter/e94fe1d's untitled pane test; use the M2.10 spelling
        // and preference for both panes and tabs, not a separate pane-only fallback.
        for generated in [false, true] {
            for label in [Some("shell"), None, Some("")] {
                let (mut model, block) = pane(label);
                let (_, window) = tab("window", Some(DEFAULT_TAB_LABEL));
                model.titles.clear();
                model.programs.insert("block".into(), "vim".into());
                model.places.insert(
                    "block".into(),
                    rex_rune::connection::titles::Place {
                        cwd: Some("/home/u/rex".into()),
                        home: Some("/home/u".into()),
                        shell: Some(1),
                    },
                );
                assert_eq!(
                    pane_name(&model, &block, generated),
                    if generated {
                        "vim - ~/rex"
                    } else {
                        label.filter(|l| !l.is_empty()).unwrap_or("Terminal")
                    }
                );
                assert_eq!(
                    tab_name(&model, &window, generated),
                    if generated {
                        "vim - ~/rex"
                    } else {
                        DEFAULT_TAB_LABEL
                    }
                );

                let mut named_block = block.clone();
                named_block.label = Some("build".into());
                let mut named_tab = window.clone();
                named_tab.label = Some("work".into());
                assert_eq!(pane_name(&model, &named_block, generated), "build");
                assert_eq!(tab_name(&model, &named_tab, generated), "work");

                // A program's own title remains authoritative on both surfaces.
                model
                    .titles
                    .insert("block".into(), ("notes - VIM".into(), Some(7)));
                model.foreground.insert("block".into(), vec![7, 1]);
                assert_eq!(pane_name(&model, &block, generated), "notes - VIM");
                assert_eq!(tab_name(&model, &window, generated), "notes - VIM");
            }
        }
    }

    #[test]
    fn renamed_panes_keep_their_labels() {
        for label in ["build", "Shell", "server", "Claude"] {
            let (model, block) = pane(Some(label));
            assert_eq!(pane_name(&model, &block, false), label);
        }
    }

    #[test]
    fn pane_titles_go_stale_with_their_program() {
        let (mut model, block) = pane(Some("shell"));
        model.foreground.insert("block".into(), vec![1]);
        assert_eq!(pane_name(&model, &block, false), "shell");
        model.titles.clear();
        let (_, mut bare) = pane(None);
        bare.flavor = None;
        assert_eq!(pane_name(&model, &bare, false), "Terminal");
    }

    #[test]
    fn only_terminal_blocks_take_titles() {
        let (model, mut block) = pane(Some("shell"));
        block.creator_name = Some("com.example.other".into());
        assert_eq!(pane_name(&model, &block, false), "shell");
    }

    #[test]
    fn shell_and_unlabelled_windows_keep_their_title_fallback() {
        for label in [Some(DEFAULT_TAB_LABEL), None, Some("")] {
            let (model, window) = tab("window", label);
            assert_eq!(tab_name(&model, &window, false), "dotfiles");
        }
    }

    #[test]
    fn the_working_word_is_opt_in_and_ranks_below_every_other_word() {
        use rex_rune::connection::activity::TerminalProgress::{Paused, Set};
        let mut activity = TabActivity {
            state: ProgramState::Working,
            ..Default::default()
        };
        // The default is the old wordless Working.
        assert_eq!(tab_word(&activity, false, false), None);
        assert_eq!(
            tab_word_with_working(&activity, false, false, true)
                .map(|(word, tone)| (word.into_owned(), tone)),
            Some(("Working".into(), muted()))
        );
        // A report already draws a bar on the pill.
        activity.progress = Some(Set(Some(25)));
        assert_eq!(tab_word_with_working(&activity, false, false, true), None);
        // Done, a pause, trouble and a bell all outrank it.
        activity.progress = None;
        assert_eq!(
            tab_word_with_working(&activity, true, false, true).map(|(word, _)| word.into_owned()),
            Some("Done".into())
        );
        activity.progress = Some(Paused(Some(30)));
        assert_eq!(
            tab_word_with_working(&activity, true, false, true).map(|(word, _)| word.into_owned()),
            Some("Paused 30%".into())
        );
        activity.progress = None;
        activity.state = ProgramState::Blocked;
        assert_eq!(
            tab_word_with_working(&activity, true, false, true).map(|(word, _)| word.into_owned()),
            Some("Needs input".into())
        );
        activity.state = ProgramState::Idle;
        assert_eq!(tab_word_with_working(&activity, false, false, true), None);
    }
}
