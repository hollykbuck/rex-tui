//! Explicit personal-server setup, separate from automatic attachment and reconnect.
use super::{panel::PanelKind, workspace::Workspace};
use rex_rune::{
    connection::HostCommand,
    ssh::{Problem, SetupOffer, Target, setup},
};
use rune::Tx;

#[derive(Default)]
pub struct Setup {
    details: super::widgets::ScrollFx,
    pub running: Option<String>,
    pub attachment: std::collections::HashMap<String, setup::Attachment>,
    /// One-shot starts headless tests would have run.
    #[cfg(test)]
    pub ran: Vec<String>,
}

impl Workspace {
    pub(super) fn ssh_offer(&self, host: usize) -> Option<SetupOffer> {
        rex_rune::platform::local::require_ssh().ok()?;
        let state = &self.hosts.get(host)?.model;
        if state.connected {
            return None;
        }
        let target = Target::parse(&self.settings.hosts.get(host)?.endpoint).ok()??;
        target.setup_offer(state.ssh_problem.as_ref()?)
    }

    pub fn can_start_ssh(&self, host: usize) -> bool {
        self.ssh_offer(host) == Some(SetupOffer::Start)
    }

    pub fn preview_ssh_start(&mut self, host: usize) {
        if !self.can_start_ssh(host) {
            return;
        }
        let endpoint = self.settings.hosts[host].endpoint.clone();
        let label = self.settings.hosts[host].label.clone();
        self.open_panel(
            PanelKind::StartSsh { endpoint },
            &format!("Start a personal server on {label}?"),
            &[],
        );
    }

    pub fn start_ssh(&mut self, endpoint: String) {
        if self.install_is_live()
            || self.ssh_setup.running.is_some()
            || self.ssh_setup.attachment.contains_key(&endpoint)
            || !self.panel.as_ref().is_some_and(
                |p| matches!(&p.kind, PanelKind::StartSsh { endpoint: e } if e == &endpoint),
            )
        {
            return;
        }
        // The preview captures the endpoint. An edit/removal or successful attachment must
        // not turn a stale confirmation into a start on a different host.
        if !self
            .settings
            .hosts
            .iter()
            .enumerate()
            .any(|(i, h)| h.endpoint == endpoint && self.can_start_ssh(i))
        {
            if let Some(panel) = &mut self.panel {
                panel.error = Some("This host changed or already connected. Close this dialog and check its connection.".into());
            }
            return;
        }
        self.ssh_setup.running = Some(endpoint.clone());
        if let Some(panel) = &mut self.panel {
            panel.error = None;
        }
        #[cfg(test)]
        self.ssh_setup.ran.push(endpoint);
        #[cfg(not(test))]
        self.spawn_ssh_start(endpoint);
    }

    #[cfg(not(test))]
    fn spawn_ssh_start(&mut self, endpoint: String) {
        let handle = self.handle.clone();
        let task_endpoint = endpoint.clone();
        let agent = self.ssh_agent_socket();
        let spawned = std::thread::Builder::new()
            .name("rex-ssh-setup".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| setup::Failure::from(anyhow::Error::from(e)))
                    .and_then(|runtime| {
                        runtime.block_on(setup::start_personal(&task_endpoint, agent.as_deref()))
                    });
                handle.update(move |s, tx| s.ssh_start_finished(&task_endpoint, result, tx));
            });
        if let Err(error) = spawned {
            self.ssh_setup.running = None;
            if let Some(panel) = &mut self.panel {
                panel.error = Some(format!("Couldn't start setup: {error}"));
            }
        }
    }

    /// One read-only lookup, only while this saved host still needs a connection.
    pub(super) fn reconnect_ssh_if_needed(&mut self, endpoint: &str) -> &'static str {
        let Some(host) = self
            .settings
            .hosts
            .iter()
            .position(|h| h.endpoint == endpoint)
        else {
            return "The host is no longer saved; no connection was requested.";
        };
        if self.hosts.get(host).is_none_or(|h| h.model.connected) {
            return "No new connection was requested; the host is already connected or unavailable.";
        }
        self.send(host, HostCommand::Reconnect);
        "Checking the connection through SSH without starting a server."
    }

    pub fn save_ssh_socket(&mut self, endpoint: &str, tx: &mut Tx) {
        let Some(setup::Attachment::Review {
            endpoint: Some(proposed),
            ..
        }) = self.ssh_setup.attachment.get(endpoint).cloned()
        else {
            return;
        };
        let Some(host) = self
            .settings
            .hosts
            .iter()
            .position(|h| h.endpoint == endpoint)
        else {
            return;
        };
        if self.hosts.get(host).is_none_or(|h| h.model.connected) {
            return;
        }
        let saved = self.settings.hosts[host].clone();
        self.close_panel(tx);
        if self.is_shared_managed(host) {
            if let Some(reason) = self.shared_write_blocked(host) {
                self.inform(format!("{} cannot be updated: {reason}.", saved.label));
                return;
            }
            let editing_shared_id = saved.shared.as_ref().map(|l| l.id.as_str());
            if self
                .settings
                .hosts
                .iter()
                .enumerate()
                .any(|(i, h)| i != host && rex_rune::hosts::same_endpoint(&h.endpoint, &proposed))
                || self.has_pending_shared_write_endpoint(&proposed, editing_shared_id)
            {
                self.inform(format!(
                    "Cannot save {}: that endpoint is already in the workspace.",
                    proposed
                ));
                return;
            }
            if let Err(reason) =
                self.start_shared_edit(host, saved.label, proposed, None, Some(endpoint.to_owned()))
            {
                self.inform(reason);
            }
            return;
        }
        self.edit_host(host, saved.label, proposed, saved.shell);
        self.ssh_setup.attachment.remove(endpoint);
        self.inform(
            "Saved the reported socket endpoint. Connecting through SSH without starting a server.",
        );
    }

    pub fn ssh_start_finished(
        &mut self,
        endpoint: &str,
        result: Result<setup::Attachment, setup::Failure>,
        tx: &mut Tx,
    ) {
        if self.ssh_setup.running.as_deref() != Some(endpoint) {
            return;
        }
        self.ssh_setup.running = None;
        let showing = self.panel.as_ref().is_some_and(
            |p| matches!(&p.kind, PanelKind::StartSsh { endpoint: e } if e == endpoint),
        );
        match result {
            Ok(setup::Attachment::Automatic) => {
                if showing {
                    self.close_panel(tx);
                }
                let connection = self.reconnect_ssh_if_needed(endpoint);
                self.inform(format!(
                    "Personal server answered on {endpoint}. {connection} No session was created."
                ));
            }
            Ok(review @ setup::Attachment::Review { .. }) => {
                if let setup::Attachment::Review {
                    reason,
                    endpoint: proposed,
                } = &review
                    && !showing
                {
                    let proposal = proposed
                        .as_ref()
                        .map(|p| format!(" Save {p} in Edit host."))
                        .unwrap_or_default();
                    self.notify(format!("{reason}{proposal}"));
                }
                self.ssh_setup.attachment.insert(endpoint.into(), review);
            }
            Err(error) => {
                let connection = if error.may_have_started {
                    self.reconnect_ssh_if_needed(endpoint)
                } else {
                    "Preflight failed; no server start was requested."
                };
                let message = format!(
                    "{error}\n{connection} No automatic setup retry. Check the host before choosing Start personal server again."
                );
                if showing {
                    self.panel.as_mut().unwrap().error = Some(message);
                } else {
                    self.notify(message);
                }
            }
        }
    }
}

/// Preserve the exact preview for both the clipboard and assistive technology.
/// Keep switches and the empty JSON object together at line boundaries.
pub(super) fn command_well(label: &str, command: &str, copy: rune::El) -> rune::El {
    use super::theme::*;
    use rune::{col, row, text};
    let tokens = command
        .match_indices(' ')
        .map(|(i, _)| i + 1)
        .chain(std::iter::once(0))
        .filter_map(|start| {
            let token = command[start..].split(' ').next()?;
            (token.starts_with("--") || token == "{}").then_some(start..start + token.len())
        });
    row()
        .w_full()
        .px(10.)
        .py(8.)
        .gap(8.)
        .center_y()
        .radius(8.)
        .fill(tint(0.045))
        .border(1., border_subtle())
        .child(
            col()
                .grow(1.)
                .shrink()
                .min_w(0.)
                .gap(4.)
                .child(
                    text(label)
                        .font(medium(11.5))
                        .color(rgb(muted_on_popover())),
                )
                .child(
                    text(command)
                        .font(mono(11.5))
                        .color(rgb(ink()))
                        .wrap_anywhere()
                        .no_wrap_ranges(tokens),
                ),
        )
        .child(copy)
}

fn preview(key: &str, label: &str, command: &str, tab: i32) -> rune::El {
    let value = command.to_owned();
    let copy = super::widgets::pill(
        key,
        "Copy",
        super::widgets::Pill::Neutral,
        24.,
        move |_, tx| tx.copy(value.clone()),
    )
    .label(format!("Copy command · {label}"))
    .tab_index(tab);
    command_well(label, command, copy)
}

pub fn dialog(s: &Workspace, endpoint: &str) -> rune::El {
    use super::{
        theme::*,
        widgets::{Pill, pill},
    };
    use rune::{col, row, text};
    let panel = s.panel.as_ref().expect("setup panel");
    let busy = s.ssh_setup.running.is_some();
    let review = s.ssh_setup.attachment.get(endpoint);
    let target = Target::parse(endpoint).ok().flatten();
    let command = target
        .as_ref()
        .and_then(|t| setup::command_preview(t).ok())
        .unwrap_or_default();
    let host = target.as_ref().map_or("the host", |t| t.host.as_str());
    let linux = s.settings.hosts.iter().position(|h| h.endpoint == endpoint)
        .and_then(|i| s.hosts.get(i))
        .is_some_and(|h| matches!(&h.model.ssh_problem, Some(Problem::NoServer(facts)) if facts.os == "Linux"));
    let install_hint = if linux {
        format!(
            "\n\nFor a server that starts on demand and survives logout, run rex server install {} from this computer. The installer needs systemd on the host; accept its prompt to enable lingering.",
            setup::quote_arg(endpoint)
        )
    } else {
        "\n\nFor other server setups, see docs/hosts.md.".into()
    };
    let mut body = col().gap(12.).min_h(0.).shrink().child(
        text(panel.title.clone())
            .font(strong(17.))
            .color(rgb(ink()))
            .wrap(),
    );
    if let Some(error) = &panel.error {
        body = body.child(
            col()
                .max_h(140.)
                .pb(1.)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    text(error.clone())
                        .font(ui(12.))
                        .color(rgb(danger_on_popover()))
                        .wrap(),
                ),
        );
    }
    let lead = "Starts a personal server as the SSH login user only if none is running. This is one attempt, not permission to auto-start on reconnect.";
    let note = format!(
        "Uses your SSH configuration and the Rex executable already installed on both machines (preview.14 or newer). SSH must already work without a password prompt. No packages, system services or sessions are created. The server may create its own user config/state files.\n\n\
         The server keeps running after this app closes, until it is stopped or the host restarts. On Linux with systemd, logging out of {host} also ends it and every session in it unless lingering is on for that login (loginctl enable-linger). This action does not turn lingering on.{install_hint}"
    );
    let details = col()
        .key("ssh-start-details")
        .w_full()
        .pr(8.)
        .min_h(0.)
        .shrink()
        .gap(10.)
        .scroll(rune::ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(10.)
        .on_scroll_offset(s.ssh_setup.details.auto_thumb(0., 4.))
        .child(text(lead).font(ui(13.)).color(rgb(ink())).wrap())
        .child(preview("copy-ssh-start", "On this machine", &command, 4))
        .child(preview(
            "copy-ssh-version",
            "On host, via your SSH",
            "rex version --json",
            5,
        ))
        .child(preview(
            "copy-ssh-server",
            "Then on host (chosen by Rex)",
            "rex server start --json",
            6,
        ))
        .child(
            text(note)
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap_anywhere(),
        );
    body = body
        .child(
            text(endpoint)
                .font(mono(11.5))
                .color(rgb(muted_on_popover()))
                .truncate_middle()
                .help_when_truncated(endpoint.to_owned()),
        )
        .child(
            col()
                .min_h(0.)
                .shrink()
                .w_full()
                .child(details)
                .child(s.ssh_setup.details.thumb_el().key("ssh-start-thumb")),
        );
    if let Some(running) = &s.ssh_setup.running {
        body = body.child(
            text(format!(
                "Starting {running}… Closing this dialog does not cancel the requested start."
            ))
            .font(ui(12.))
            .color(rgb(muted_on_popover()))
            .wrap(),
        );
    }
    if let Some(setup::Attachment::Review {
        reason,
        endpoint: proposed,
    }) = review
    {
        body = body.child(text(reason.clone()).font(ui(12.)).color(rgb(ink())).wrap());
        if let Some(proposed) = proposed {
            body = body.child(
                text(proposed.clone())
                    .font(ui(12.).mono())
                    .color(rgb(ink()))
                    .wrap(),
            );
            let endpoint = endpoint.to_owned();
            body = body.child(
                pill(
                    "save-ssh-socket",
                    "Save socket endpoint",
                    Pill::Primary,
                    32.,
                    move |s, tx| s.save_ssh_socket(&endpoint, tx),
                )
                .tab_index(3),
            );
        }
    }
    let start = pill(
        "confirm-ssh-start",
        if panel.error.is_some() {
            "Start personal server again"
        } else {
            "Start personal server"
        },
        Pill::Primary,
        32.,
        |s, tx| s.submit(tx),
    )
    .tab_index(2);
    let start = if busy || review.is_some() {
        start.opacity(0.45).inert()
    } else {
        start
    };
    let actions = row()
        .gap(8.)
        .justify_end()
        .child(
            super::dialogs::safe_default(pill(
                "cancel-ssh-start",
                if busy { "Close" } else { "Not now" },
                Pill::Neutral,
                32.,
                |s, tx| s.cancel_panel(tx),
            ))
            .tab_index(1),
        )
        .child(start);
    body.child(actions)
}
