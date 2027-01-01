//! Settings → Updates and the non-blocking in-app update notice.
//! Checks signed metadata; verified install.sh installs can update in a background worker,
//! and a pacman install can ask its package's root helper to (`rex_rune::update::pacman`).
use super::{
    panel::{Intent, PanelKind, SettingsSection},
    settings_kit::{self, button, card, page, row_frame, setting, unavailable, value, words},
    theme::*,
    widgets::{Pill, glyph, pill},
    workspace::Workspace,
};
use rex_rune::update::{
    AvailableUpdate, CHECK_INTERVAL_SECS, ChannelGuidance, CheckConfig, CheckOutcome,
    InstallChannel, InstallStatus, Installed, STARTUP_DELAY, UpdateState, check_for_updates,
    installer::{self, Progress},
    now_epoch_secs,
    pacman::{CLIENT, Helper, Outcome},
};
use rune::{Cursor, El, Tx, col, el, row, text};
use rune_kit::Switch;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Default)]
pub enum Installation {
    #[default]
    Idle,
    Working(String),
    Ready(PathBuf, Option<String>),
    Failed(String),
}

impl Installation {
    fn busy(&self) -> bool {
        matches!(self, Self::Working(_) | Self::Ready(..))
    }
}

pub struct Updates {
    pub channel: InstallChannel,
    pub state: UpdateState,
    pub config: CheckConfig,
    pub checking: bool,
    showing: bool,
    #[cfg(test)]
    pub disk_status: Option<InstallStatus>,
    pub installation: Installation,
    pub last_error: Option<String>,
    pub next_check: Option<Instant>,
    pub env_opt_out: bool,
    /// The pacman package's update helper and `pkexec`, when this is that package's
    /// install and both are there. Without it a pacman install gets instructions only.
    pub pacman: Option<Helper>,
}

/// The pacman install's own words once Update now can be offered for it.
const PACMAN_DETAIL: &str = "Installed from the signed Arch repository. Update now asks for your password (an administrator's) and upgrades this one package; restart when ready.";
const OMARCHY_DETAIL: &str = "Installed from the signed Arch / Omarchy repository. `omarchy update` is the recommended way: it updates Rex Rune with the rest of the system. Update now asks for your password (an administrator's) and upgrades this one package on its own.";

/// Whether this pacman install is Rex's own package, which is the one that has the helper.
/// A package from elsewhere says how to update it in its marker (`custom_hint`).
fn own_package(channel: &InstallChannel) -> bool {
    matches!(
        channel,
        InstallChannel::Pacman {
            custom_hint: None,
            ..
        }
    )
}

impl Default for Updates {
    fn default() -> Self {
        #[cfg(test)]
        {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let config = CheckConfig {
                state_path: std::env::temp_dir().join(format!(
                    "rex-rune-test-updates-{}-{id}.json",
                    std::process::id()
                )),
                ..CheckConfig::default()
            };
            Self {
                channel: InstallChannel::Source,
                state: UpdateState::default(),
                config,
                checking: false,
                showing: false,
                disk_status: None,
                last_error: None,
                next_check: None,
                env_opt_out: false,
                installation: Installation::Idle,
                pacman: None,
            }
        }
        #[cfg(not(test))]
        {
            let channel = InstallChannel::detect();
            let config = CheckConfig::default();
            let state = UpdateState::load(&config.state_path);
            let env_opt_out = rex_rune::update::env_disabled();
            let pacman = own_package(&channel).then(Helper::installed).flatten();
            Self {
                channel,
                state,
                config,
                checking: false,
                showing: false,
                last_error: None,
                next_check: None,
                env_opt_out,
                installation: Installation::Idle,
                pacman,
            }
        }
    }
}

impl Updates {
    fn apply_status(&mut self, status: InstallStatus) {
        match status {
            InstallStatus::Restart(Installed { binary, version }) => {
                self.channel = InstallChannel::Tarball;
                self.last_error = None;
                self.installation = Installation::Ready(binary, Some(version));
            }
            InstallStatus::Channel(channel) => {
                if self.channel != channel
                    || matches!(self.installation, Installation::Ready(_, Some(_)))
                {
                    // Discard a stale Retry or restart target when the install changed.
                    self.installation = Installation::Idle;
                }
                self.channel = channel;
            }
        }
    }

    /// Available update for the running version, if one has been verified.
    pub fn available(&self) -> Option<AvailableUpdate> {
        if matches!(self.installation, Installation::Ready(..)) {
            return None;
        }
        self.state.available_update(&self.config.current_version)
    }

    /// Available update that has not been dismissed for this version, when update checks are not opted out.
    pub fn visible_notice(&self, setting_enabled: bool) -> Option<AvailableUpdate> {
        if !setting_enabled || self.env_opt_out {
            return None;
        }
        self.available().filter(|u| !u.dismissed)
    }

    /// The helper to ask, when Update now can be offered for a pacman install.
    pub fn pacman_helper(&self) -> Option<&Helper> {
        self.pacman.as_ref().filter(|_| own_package(&self.channel))
    }

    /// Whether Update now can install `available` here: an install.sh install, or Rex's
    /// pacman package with its helper.
    pub fn can_install(&self, available: &AvailableUpdate) -> bool {
        available.unsupported_floor.is_none()
            && (self.channel == InstallChannel::Tarball || self.pacman_helper().is_some())
    }

    /// The channel's instructions, saying Update now where a pacman install has it. The
    /// command stays as the fallback.
    pub fn guidance(&self, version: &str) -> ChannelGuidance {
        let mut guidance = self.channel.guidance(version);
        if self.pacman_helper().is_some() {
            let omarchy = matches!(self.channel, InstallChannel::Pacman { omarchy: true, .. });
            let version = rex_rune::format_version(version);
            guidance.summary = if omarchy {
                format!(
                    "Rex Rune {version} is available. Run `omarchy update`, or open Settings → Updates to install it."
                )
            } else {
                format!("Rex Rune {version} is available. Open Settings → Updates to install it.")
            };
            guidance.detail = if omarchy {
                OMARCHY_DETAIL
            } else {
                PACMAN_DETAIL
            }
            .into();
        }
        guidance
    }

    /// Whether automatic background checks are enabled by channel, environment, and preference.
    pub fn auto_check_enabled(&self, setting_enabled: bool) -> bool {
        setting_enabled && !self.env_opt_out && self.channel.checks_by_default()
    }

    /// Schedule or clear the next background check deadline from `last_checked`.
    pub fn schedule(&mut self, setting_enabled: bool, now: Instant) {
        if !self.auto_check_enabled(setting_enabled) {
            self.next_check = None;
            return;
        }
        let now_secs = now_epoch_secs();
        let wait = match self.state.last_checked {
            Some(last) => {
                let elapsed = now_secs.saturating_sub(last);
                if elapsed >= CHECK_INTERVAL_SECS {
                    STARTUP_DELAY
                } else {
                    Duration::from_secs(CHECK_INTERVAL_SECS - elapsed).max(STARTUP_DELAY)
                }
            }
            None => STARTUP_DELAY,
        };
        self.next_check = Some(now + wait);
    }

    /// Back off for a full check interval (~24h) after a failed check so offline/429/rollback errors never retry every 30s.
    pub fn schedule_after_failure(&mut self, setting_enabled: bool, now: Instant) {
        if !self.auto_check_enabled(setting_enabled) {
            self.next_check = None;
            return;
        }
        self.next_check = Some(now + Duration::from_secs(CHECK_INTERVAL_SECS));
    }
}

pub fn section(s: &Workspace) -> El {
    let palette = palette();
    let k = palette.kit();
    let u = &s.updates;
    let current = &rex_rune::format_version(&u.config.current_version);
    let channel_label = u.channel.label();
    let auto_allowed = u.channel.checks_by_default() && !u.env_opt_out;
    let switch_on = s.settings.updates.check && auto_allowed;

    let toggle_detail = if u.env_opt_out {
        "Turned off by REX_RUNE_NO_UPDATE_CHECK=1 in the environment."
    } else if !u.channel.checks_by_default() {
        "Source builds never check on their own; use Check now."
    } else {
        "Reads signed release metadata once a day. Installation is a separate choice."
    };

    let status_detail = if u.checking {
        "Checking for updates…".to_owned()
    } else if let Installation::Ready(_, Some(version)) = &u.installation {
        format!(
            "Rex Rune {} is installed. Restart to use it.",
            rex_rune::format_version(version)
        )
    } else if matches!(u.installation, Installation::Ready(..)) {
        "Update installed. Restart to finish.".to_owned()
    } else if let Some(err) = &u.last_error {
        format!("Check failed: {err}")
    } else if let Some(avail) = u.available() {
        match &avail.unsupported_floor {
            Some(floor) => format!(
                "Rex Rune {} is available (requires upgrading to {floor}+ first).",
                rex_rune::format_version(&avail.version)
            ),
            None => format!(
                "Rex Rune {} is available.",
                rex_rune::format_version(&avail.version)
            ),
        }
    } else if u.state.last_checked.is_some() {
        format!("Rex Rune {current} is up to date.")
    } else {
        "Not checked yet.".into()
    };

    let check_button = if u.installation.busy() {
        unavailable(
            "updates-check-now",
            "Check now",
            "Restart after the update to check again",
        )
    } else if u.checking {
        unavailable("updates-checking", "Checking…", "")
    } else {
        button("updates-check-now", "Check now", Pill::Neutral, |s, _| {
            s.check_updates_now();
        })
    };

    let mut sections = vec![settings_kit::section(
        "",
        [card([
            setting(
                "Running version",
                &channel_label,
                value(current.clone()).key("updates-current-version"),
            ),
            setting(
                "Automatic update checks",
                toggle_detail,
                Switch::new(switch_on)
                    .flat()
                    .label("Check for updates automatically")
                    .hide_label()
                    .disabled(!auto_allowed)
                    .on_toggle(|s: &mut Workspace| {
                        s.set_update_check(!s.settings.updates.check);
                    })
                    .build(k)
                    .key("updates-auto-switch"),
            ),
            setting("Release status", &status_detail, check_button).key("updates-status-row"),
        ])],
    )];

    let install_detail = match &u.installation {
        Installation::Idle => None,
        Installation::Ready(..) | Installation::Failed(_) if u.checking => None,
        Installation::Working(detail) => Some(detail.clone()),
        Installation::Ready(..) => {
            Some("Your server sessions keep running when Rex restarts.".into())
        }
        Installation::Failed(error) => Some(format!(
            "Update failed: {error}. You can retry or use Copy command."
        )),
    };
    if let Some(detail) = install_detail {
        let action = if matches!(u.installation, Installation::Ready(..)) {
            button(
                "updates-restart",
                "Restart to finish",
                Pill::Primary,
                |s, tx| s.restart_after_update(tx),
            )
        } else if matches!(u.installation, Installation::Failed(_)) {
            settings_kit::state_chip(
                "updates-install-failed",
                "Failed",
                settings_kit::ChipTone::Attention,
                &detail,
            )
        } else {
            value("Updating…")
        };
        sections.push(settings_kit::section(
            "Installation",
            [card([
                setting("App update", &detail, action).key("updates-install-status")
            ])],
        ));
    }

    if let Some(avail) = u.available() {
        let guidance = u.guidance(&avail.version);
        let notes_url = avail.notes_url.clone();
        let version_for_dismiss = avail.version.clone();
        let can_install = u.can_install(&avail);
        let mut actions = row_frame(false)
            .gap(8.)
            .key("updates-actions")
            .child(button(
                "updates-whats-new",
                "What's new",
                Pill::Neutral,
                move |s, _| s.open_link(notes_url.clone()),
            ));
        if !avail.dismissed {
            actions = actions.child(
                button("updates-dismiss", "Dismiss", Pill::Neutral, move |s, _| {
                    s.dismiss_update_version(&version_for_dismiss)
                })
                .label("Dismiss for this version")
                .help("Dismiss for this version"),
            );
        }
        if can_install && !u.installation.busy() && !u.checking {
            let retry = matches!(u.installation, Installation::Failed(_));
            actions = actions.child(el().grow(1.)).child(settings_kit::on_return(
                pill(
                    "updates-install-now",
                    if retry { "Retry" } else { "Update now" },
                    Pill::Primary,
                    28.,
                    |s, _| s.install_update_now(),
                ),
                |s, _| s.install_update_now(),
            ));
        }
        let detail = match &avail.unsupported_floor {
            Some(floor) => format!(
                "{} Manual upgrade required: this release supports direct updates from {floor} and newer.",
                guidance.detail
            ),
            None => guidance.detail.clone(),
        };
        let mut rows = vec![
            setting(
                &format!("Rex Rune {}", rex_rune::format_version(&avail.version)),
                &detail,
                el(),
            )
            .key("updates-available-row"),
        ];
        if let Some(cmd) = guidance.command {
            let cmd_copy = cmd.clone();
            rows.push(
                row_frame(true)
                    .key("updates-command-row")
                    .child(
                        words("Upgrade command", "").child(
                            text(cmd)
                                .font(mono(11.5))
                                .color(rgb(muted_on_card_inset()))
                                .wrap_anywhere()
                                .selectable(true),
                        ),
                    )
                    .child(button(
                        "updates-copy-command",
                        "Copy command",
                        Pill::Neutral,
                        move |s, tx| {
                            tx.copy(cmd_copy.clone());
                            s.inform("Copied upgrade command to clipboard.");
                        },
                    )),
            );
        }
        rows.push(actions);
        sections.push(settings_kit::section("Available update", [card(rows)]));
    }

    if u.channel == InstallChannel::Tarball {
        sections.push(settings_kit::section("", [card([setting(
            "Install updates automatically",
            "Install verified updates after a check and offer restart. Never restarts for you. Requires automatic checks.",
            Switch::new(s.settings.updates.install_automatically)
                .flat()
                .label("Install updates automatically").hide_label()
                .disabled(!switch_on)
                .on_toggle(|s: &mut Workspace| {
                    s.settings.updates.install_automatically = !s.settings.updates.install_automatically;
                    s.save();
                }).build(k).key("updates-install-auto-switch"),
        )])]));
    }
    page(sections)
}

/// Non-blocking toast card for an available update, with What's new, Updates…, and Dismiss.
pub fn toast_card(s: &Workspace) -> Option<(El, f32)> {
    let avail = s.updates.visible_notice(s.settings.updates.check)?;
    let guidance = s.updates.guidance(&avail.version);
    let summary = match &avail.unsupported_floor {
        Some(floor) => format!(
            "Rex Rune {} is available (manual upgrade via {floor}+ required).",
            rex_rune::format_version(&avail.version)
        ),
        None => guidance.summary,
    };
    let notes_url = avail.notes_url;
    let version = avail.version;
    let version_dismiss = version.clone();

    // The icon, button, gaps and side padding leave 260 pt for the summary.
    let lines = rune::text::measure(&summary, &[], ui(12.5), Some(260.)).1;
    Some((
        glass(
            col()
                .key("toast-update")
                .role("status")
                .w(340.)
                .pl(14.)
                .pr(8.)
                .py(10.)
                .gap(8.),
            12.,
            false,
        )
        .transition(pop_in())
        .preserve_focus_on_press(true)
        .child(
            row()
                .w_full()
                .gap(10.)
                .center_y()
                .child(super::dialogs::notice_icon(
                    super::workspace::NoticeTone::Update,
                ))
                .child(
                    text(summary)
                        .font(ui(12.5))
                        .color(rgb(ink()))
                        .wrap()
                        .grow(1.)
                        .shrink(),
                )
                .child(
                    row()
                        .key("toast-update-dismiss")
                        .role("button")
                        .label("Dismiss for this version")
                        .size(24., 24.)
                        .center()
                        .radius(8.)
                        .hover(tint(0.08))
                        .cursor(Cursor::Pointer)
                        .preserve_focus_on_press(true)
                        .on_press(move |s: &mut Workspace| {
                            s.dismiss_update_version(&version_dismiss);
                        })
                        .child(glyph(&CLOSE, 13., rgb(muted()))),
                ),
        )
        .child(
            row()
                .pl(24.)
                .gap(8.)
                .center_y()
                .child(
                    pill(
                        "toast-update-whats-new",
                        "What's new",
                        Pill::Primary,
                        24.,
                        move |s: &mut Workspace, _: &mut Tx| {
                            s.open_link(notes_url.clone());
                        },
                    )
                    .preserve_focus_on_press(true),
                )
                .child(
                    pill(
                        "toast-update-open",
                        "Updates…",
                        Pill::Neutral,
                        24.,
                        |s: &mut Workspace, tx: &mut Tx| {
                            s.perform(Intent::Updates, tx);
                        },
                    )
                    .preserve_focus_on_press(true),
                ),
        ),
        lines.max(24.) + 20. + 8. + 24.,
    ))
}

enum Check {
    Local,
    Manual,
    Automatic,
}

impl Workspace {
    // Settings-only actions: intentionally absent from Commands and remote client.perform.
    // Installing and re-exec must remain local, deliberate actions (or explicit saved opt-in).
    pub fn install_update_now(&mut self) {
        if self.updates.installation.busy() || self.updates.checking {
            return;
        }
        let Some(available) = self
            .updates
            .available()
            .filter(|u| self.updates.can_install(u))
        else {
            return;
        };
        if let Some(helper) = self.updates.pacman_helper().cloned() {
            return self.update_pacman_package(helper, available.version);
        }
        self.updates.installation =
            Installation::Working("Verifying install receipt and signed release…".into());
        let config = self.updates.config.clone();
        let handle = self.handle.clone();
        let spawn = std::thread::Builder::new()
            .name("rex-install-update".into())
            .spawn(move || {
                let result = installer::install(&config, &available.version, |progress| {
                    let detail = match progress {
                        Progress::Verifying => "Verifying signed release…".into(),
                        Progress::Downloading { received, total } => {
                            format!("Downloading update… {}%", received * 100 / total)
                        }
                        Progress::Extracting => "Verifying and extracting update…".into(),
                        Progress::Installing => "Installing update…".into(),
                    };
                    handle
                        .update(move |s, _| s.updates.installation = Installation::Working(detail));
                });
                // If the install changed during the download, refresh the channel and
                // actions together instead of offering Retry on an unrelated binary.
                let result =
                    result.map_err(|error| (error, installer::status(&config.current_version)));
                handle.update(move |s, _| s.finish_tarball_update(result));
            });
        if let Err(error) = spawn {
            self.updates.installation =
                Installation::Failed(format!("could not start update worker: {error}"));
        }
    }

    pub(super) fn finish_tarball_update(
        &mut self,
        result: Result<Installed, (anyhow::Error, InstallStatus)>,
    ) {
        let status = match result {
            Ok(installed) => InstallStatus::Restart(installed),
            Err((error, status)) => {
                self.updates.installation = Installation::Failed(format!("{error:#}"));
                status
            }
        };
        self.finish_install_status(status, true);
    }

    /// Ask the package's root helper for `version`, on a worker: it waits for polkit's
    /// dialog and then for the whole update. The helper reports nothing until it ends.
    fn update_pacman_package(&mut self, helper: Helper, version: String) {
        self.updates.installation = Installation::Working(format!(
            "Waiting for your password, then downloading, checking and installing Rex Rune {}…",
            rex_rune::format_version(&version)
        ));
        let handle = self.handle.clone();
        let spawn = std::thread::Builder::new()
            .name("rex-pacman-update".into())
            .spawn(move || {
                let outcome = helper.update(&version);
                handle.update(move |s, _| s.finish_pacman_update(outcome));
            });
        if let Err(error) = spawn {
            self.updates.installation =
                Installation::Failed(format!("could not start update worker: {error}"));
        }
    }

    /// What the helper's exit means here. Only an upgrade offers Restart, into the client
    /// the package installs; a closed dialog is not a failure; anything else names the
    /// reason and leaves the command to copy.
    pub fn finish_pacman_update(&mut self, outcome: Outcome) {
        self.updates.installation = match outcome {
            Outcome::Installed => {
                self.inform("Update installed. Settings → Updates offers Restart to finish.");
                Installation::Ready(CLIENT.into(), None)
            }
            Outcome::Dismissed => {
                self.inform("Update cancelled. Nothing was installed.");
                Installation::Idle
            }
            Outcome::Refused(refusal) => Installation::Failed(refusal.sentence()),
        };
    }

    fn restart_after_update(&mut self, tx: &mut Tx) {
        if self.updates.checking {
            return;
        }
        let Installation::Ready(binary, _) = &self.updates.installation else {
            return;
        };
        let binary = binary.clone();
        self.save();
        *self.restart.lock().unwrap() = Some(binary);
        // Closing the last window quits through Rune's fast exit, whose last step (`exit`) ends
        // the hosts and starts this binary. Never an orderly exit: its teardown crashed in
        // libwayland-client on GNOME Wayland (#256).
        tx.close_window();
    }

    pub fn init_updates(&mut self) {
        self.updates
            .schedule(self.settings.updates.check, Instant::now());
    }

    pub fn set_update_check(&mut self, enabled: bool) {
        self.settings.updates.check = enabled;
        self.save();
        self.updates.schedule(enabled, Instant::now());
    }

    pub fn dismiss_update_version(&mut self, version: &str) {
        match UpdateState::dismiss(&self.updates.config.state_path, version) {
            Ok(state) => self.updates.state = state,
            Err(error) => self.notify(format!("Could not save update dismissal: {error:#}")),
        }
    }

    pub fn open_updates_settings(&mut self) {
        self.revoke_in_flight_clipboard_replies();
        self.exit_copy_mode();
        self.cancel_layer_drag();
        self.cancel_rearrange();
        self.leave_install_dialog();
        self.settings_nav.opened();
        self.bindings.sequence.clear();
        self.reload_shortcuts();
        let back = self.take_panel();
        self.settings_section = SettingsSection::Updates;
        self.panel = Some(super::panel::Panel::new(
            PanelKind::Settings,
            "Settings",
            &[],
        ));
        self.panel.as_mut().unwrap().target = back.and_then(|p| p.target);
        self.refresh_session_inspector_watches();
        self.sync_panel_terminal_guard();
    }

    fn finish_install_status(&mut self, status: InstallStatus, announce: bool) {
        self.updates.apply_status(status);
        if announce {
            self.announce_installed();
        }
    }

    fn announce_installed(&mut self) {
        if let Installation::Ready(_, Some(version)) = &self.updates.installation {
            self.inform(format!(
                "Rex Rune {} is installed. Restart from Settings → Updates to use it.",
                rex_rune::format_version(version)
            ));
        }
    }

    /// Explicit user-requested check (from Settings → Updates or Commands).
    pub fn check_updates_now(&mut self) {
        if matches!(self.updates.installation, Installation::Ready(..)) {
            self.announce_installed();
        } else {
            self.spawn_update_check(Check::Manual);
        }
    }

    /// Poll background update timer in `app::poll`.
    pub fn poll_updates(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let showing = self.settings_section == SettingsSection::Updates
            && self
                .panel
                .as_ref()
                .is_some_and(|p| matches!(p.kind, PanelKind::Settings));
        let entering = showing && !self.updates.showing;
        self.updates.showing = showing;
        if self.updates.checking {
            return false;
        }
        // Opening the page verifies local files even with network checks disabled.
        if entering
            && matches!(
                self.updates.channel,
                InstallChannel::Tarball | InstallChannel::ManualTarball | InstallChannel::Unmanaged
            )
            && !matches!(self.updates.installation, Installation::Working(_))
        {
            self.spawn_update_check(Check::Local);
            return true;
        }
        let Some(deadline) = self.updates.next_check else {
            return false;
        };
        if now >= deadline {
            self.updates.next_check = Some(now + Duration::from_secs(CHECK_INTERVAL_SECS));
            if self.updates.auto_check_enabled(self.settings.updates.check) {
                self.spawn_update_check(Check::Automatic);
            }
            return true;
        }
        tx.wake_after(deadline - now);
        false
    }

    fn spawn_update_check(&mut self, check: Check) {
        let local = matches!(check, Check::Local);
        let manual = matches!(check, Check::Manual);
        if self.updates.checking || (!local && self.updates.installation.busy()) {
            return;
        }
        self.updates.checking = true;
        if manual {
            self.updates.last_error = None;
        }
        // Headless tests supply the disk result without reading the host's receipt.
        #[cfg(test)]
        if let Some(status) = self.updates.disk_status.take() {
            self.finish_check_status(status, manual, None);
            return;
        } else if local {
            self.updates.checking = false;
            return;
        }
        let config = self.updates.config.clone();
        let handle = self.handle.clone();
        let spawn = std::thread::Builder::new()
            .name("rex-update-check".into())
            .spawn(move || {
                let status = installer::status(&config.current_version);
                let result = (!local && !matches!(status, InstallStatus::Restart(_)))
                    .then(|| check_for_updates(&config, manual));
                handle.update(move |s, _| s.finish_check_status(status, manual, result));
            });
        if let Err(error) = spawn {
            self.updates.checking = false;
            self.updates.last_error = Some(format!("could not start update check: {error}"));
        }
    }

    fn finish_check_status(
        &mut self,
        status: InstallStatus,
        manual: bool,
        result: Option<anyhow::Result<(CheckOutcome, UpdateState)>>,
    ) {
        self.updates.checking = false;
        self.finish_install_status(status, manual);
        if let Some(result) = result {
            self.finish_update_check(manual, result);
        }
    }

    pub fn finish_update_check(
        &mut self,
        manual: bool,
        result: anyhow::Result<(CheckOutcome, UpdateState)>,
    ) {
        self.updates.checking = false;
        let now = Instant::now();
        match result {
            Ok((outcome, mut state)) => {
                self.updates.last_error = None;
                match &outcome {
                    CheckOutcome::UpdateAvailable { version, .. }
                    | CheckOutcome::UnsupportedFloor {
                        latest: version, ..
                    } => {
                        match UpdateState::announce(
                            &self.updates.config.state_path,
                            version,
                            manual,
                        ) {
                            Ok(latest) => state = latest,
                            Err(error) => {
                                if manual {
                                    self.notify(format!("Could not save update notice: {error:#}"));
                                }
                            }
                        }
                    }
                    CheckOutcome::UpToDate { version } => {
                        if manual {
                            self.inform(format!("Rex Rune {version} is up to date."));
                        }
                    }
                }
                self.updates.state = state;
                self.updates.schedule(self.settings.updates.check, now);
                // Never on its own for a pacman install: that would open a password dialog
                // nobody asked for.
                if self.settings.updates.install_automatically
                    && self.updates.channel == InstallChannel::Tarball
                    && self.updates.auto_check_enabled(self.settings.updates.check)
                    && matches!(self.updates.installation, Installation::Idle)
                {
                    self.install_update_now();
                }
            }
            Err(error) => {
                // Background checks fail silently: no toast, no modal, no crash.
                if manual {
                    let msg = format!("{error:#}");
                    self.updates.last_error = Some(msg.clone());
                    self.notify(format!("Update check failed: {msg}"));
                }
                self.updates
                    .schedule_after_failure(self.settings.updates.check, now);
            }
        }
    }
}
