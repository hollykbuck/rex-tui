//! Modal forms, the destructive confirmations and notices.
use super::widgets::{Pill, glyph, pill};
use super::{
    panel::{Form, PanelKind},
    popups::{overlay, target_outline},
    theme::*,
    workspace::{NoticeTone, Workspace},
};
use rex_rune::settings::NoticePosition;
use rune::{Cursor, El, Icon, Tx, col, el, row, text};
use rune_kit::{Switch, TextField};

fn modal(s: &Workspace, viewport: [f32; 2], body: El) -> El {
    let panel = col()
        .w(500f32.min(viewport[0] * 0.9))
        .max_h(viewport[1] * 0.85)
        .padding(22.)
        .gap(14.)
        .child(body);
    modal_over_settings(s, viewport, panel)
}

/// Keep the Settings layer and its keyed scroll areas in place. The new scrim
/// and focus trap belong to the child alone. Prompts use a separate frame.
pub(super) fn modal_over_settings(s: &Workspace, viewport: [f32; 2], surface: El) -> El {
    if s.panel
        .as_ref()
        .is_some_and(super::settings_kit::has_settings_ancestor)
    {
        let mut layer = super::settings_view::settings_under(s, viewport);
        if let Some(trigger) = s.panel.as_ref().and_then(|p| p.anchor_to.as_ref()) {
            // Reset all replaces its menu, and the dry-run opener was disabled
            // before this dialog mounted. Both still return to their trigger.
            layer = layer.child(
                el().key("list-focus-return")
                    .absolute(0., 0.)
                    .size(0., 0.)
                    .focus_return(trigger.clone()),
            );
        }
        layer.child(modal_frame(s, surface).key("settings-modal-layer"))
    } else {
        modal_frame(s, surface)
    }
}

/// A centered dialog surface over a dark scrim; `surface` sets its own size and padding.
pub fn modal_frame(s: &Workspace, surface: El) -> El {
    modal_layer_with(s, surface, false, 0., true)
}

/// Like [`modal_frame`], but clicking the dark scrim outside the dialog does nothing.
/// Used for `rex.ui` prompts where cancelling ends the prompt on every connected client.
pub fn modal_frame_persistent(s: &Workspace, surface: El) -> El {
    modal_layer_with(s, surface, false, 0., false)
}

/// [`modal_frame`], or with `under` the same layer and dialog drawn but inert, for a list
/// opened from one of the dialog's controls to sit on: the dialog keeps its place, its scroll
/// position and its rects, and takes no input until the list closes. `top` keeps the dialog
/// that far below the window's top edge: it is centred in what is left, under the scrim,
/// which still covers the whole window.
pub fn modal_layer(s: &Workspace, surface: El, under: bool, top: f32) -> El {
    modal_layer_with(s, surface, under, top, true)
}

fn modal_layer_with(s: &Workspace, surface: El, under: bool, top: f32, scrim_dismiss: bool) -> El {
    // Padding, dividers and disabled controls must not pass a press to the dismiss scrim.
    // Children still handle their own input; empty space leaves the keyboard focus alone.
    let name = s
        .panel
        .as_ref()
        .map(|p| p.title.clone())
        .unwrap_or_default();
    let nested = !under
        && scrim_dismiss
        && s.panel
            .as_ref()
            .is_some_and(super::settings_kit::has_settings_ancestor);
    let surface = surface
        .key(if nested { "settings-modal" } else { "dialog" })
        .role("dialog")
        .label(if under { "Settings".into() } else { name })
        .preserve_focus_on_press(true)
        .on_press(|_: &mut Workspace| {});
    let settings = under || matches!(s.panel.as_ref().map(|p| &p.kind), Some(PanelKind::Settings));
    let mut panel = surface
        .fill(rgb(popover()))
        .border(1., border_strong())
        .radius(if settings { 16. } else { 12. })
        .continuous_corners()
        .box_shadow(shadow(
            0.,
            16.,
            40.,
            rune::Color::BLACK.alpha(if palette().dark { 0.50 } else { 0.18 }),
        ))
        .transition(pop_in());
    let mut layer = overlay().center().pt(top);
    if under && s.panel.as_ref().is_some_and(|p| p.is_list()) {
        // Some lists handle their keys with nothing focused. A parent trap
        // would take their keys, so explicitly disable the page instead.
        panel = panel.inert();
    } else {
        // A secondary dialog's own trap makes this page inert and records
        // the focused control. An explicit inert() would drop it too early.
        layer = layer.modal(false, |s: &mut Workspace| s.cancel_panel_quiet());
    }
    let mut scrim = el()
        .key(if nested {
            "settings-modal-scrim"
        } else {
            "scrim"
        })
        .pin(Some(0.), Some(0.), Some(0.), Some(0.))
        // No blur: it would hide the pane a confirmation names, and re-blur every
        // frame while terminals stream behind it.
        .fill(scrim());
    scrim = if scrim_dismiss {
        scrim.on_press(|s: &mut Workspace, tx: &mut Tx| s.cancel_panel(tx))
    } else {
        scrim
            .preserve_focus_on_press(true)
            .on_press(|_: &mut Workspace| {})
    };
    let mut layer = layer.child(scrim);
    if let Some(outline) = target_outline(s) {
        layer = layer.child(outline);
    }
    layer.child(panel)
}

pub(super) fn title(t: &str) -> El {
    text(t.to_owned())
        .font(strong(17.))
        .color(rgb(ink()))
        .wrap()
}

/// The default remains visible even before the first Tab. Rune still owns
/// traversal and activation, including the platform's Return convention.
pub(super) fn safe_default(button: El) -> El {
    button
        .default_button()
        .autofocus()
        .focus_ring_always()
        .fill(tint(0.09))
        .border(1.5, border_strong())
}

pub(super) fn input_well(e: El) -> El {
    e.w_full()
        .h(34.)
        .radius(8.)
        .continuous_corners()
        .fill(tint(0.045))
        .border(1., border_strong())
        .focus_within_ring(1.5, -1.5, rgb(palette().focus_border))
}

pub(super) fn field(s: &Workspace, i: usize) -> El {
    let panel = s.panel.as_ref().expect("form panel");
    let (label, placeholder) = &panel.fields[i];
    let input = TextField::new(label.clone(), &panel.inputs[i])
        .hide_label()
        .ghost()
        .placeholder(placeholder.clone())
        .on_edit(move |s: &mut Workspace| s.edit_input(i))
        .build(palette().kit());
    col()
        .key(format!("field:{i}"))
        .gap(6.)
        .w_full()
        .child(
            text(label)
                .font(medium(12.))
                .color(rgb(muted_on_popover()))
                .a11y_hidden(),
        )
        .child(input_well(row().center_y()).child(input))
}

fn form(s: &Workspace, form: &Form) -> El {
    let panel = s.panel.as_ref().expect("form panel");
    let palette = palette();
    let k = palette.kit();
    let mut body = col().gap(12.).child(title(&panel.title));
    for i in 0..panel.inputs.len() {
        body = body.child(field(s, i).on_key(super::input::global_key));
    }
    if let Some(error) = &panel.error {
        body = body.child(
            text(error.clone())
                .font(ui(13.))
                .color(rgb(danger_on_popover()))
                .wrap()
                .key("form-error"),
        );
    }
    if let Form::EditHost(host) = form {
        let note = if s.is_shared_managed(*host) {
            "Name and endpoint changes update Rex's shared host list. A new endpoint connects to a different server; sessions on the old one keep running. The default shell stays on this client."
        } else {
            "A new endpoint connects to a different server; sessions on the old one keep running. The shell applies to new sessions, tabs and splits."
        };
        body = body.child(
            text(note)
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    if let Form::AddSsh(index) = form {
        body = body.child(
            text(s.machine_form_note(*index))
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    if let Form::Discovered(note) = form {
        body = body.child(
            col()
                .max_h(240.)
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                .child(
                    text(note.clone())
                        .font(ui(12.))
                        .color(rgb(muted_on_popover()))
                        .wrap(),
                ),
        );
    }
    if let Form::AddHost = form {
        if s.can_save_shared_host() || panel.save_shared {
            body = body.child(
                row()
                    .key("save-shared-host-row")
                    .w_full()
                    .center_y()
                    .gap(12.)
                    .child(
                        text("Save to shared Rex host list")
                            .font(ui(13.))
                            .color(rgb(ink()))
                            .grow(1.),
                    )
                    .child(
                        Switch::new(panel.save_shared)
                            .flat()
                            .label("Save to shared Rex host list")
                            .hide_label()
                            .on_toggle(|s: &mut Workspace| {
                                if let Some(panel) = &mut s.panel {
                                    panel.save_shared = !panel.save_shared;
                                    panel.error = None;
                                }
                            })
                            .build(k)
                            .key("save-shared-host"),
                    ),
            );
        }
        body = body.child(
            text("https:// reaches a Rex server over the network (a bare host name is tried on port 443, then 7297); ssh://user@host[/socket] forwards a server's socket over SSH; unix:// is a socket on this machine.")
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    if let Form::HostShell(_) = form {
        body = body.child(
            text("Used for new sessions, tabs and splits on this host. Running terminals are unchanged.")
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    if panel.edits_ssh_host() {
        let label = "Pause automatic retries";
        body = body.child(
            col()
                .key("pause-retries-row")
                .w_full()
                .gap(4.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(12.)
                        .child(text(label).font(ui(13.)).color(rgb(ink())).grow(1.))
                        .child(
                            Switch::new(panel.pause_retries)
                                .flat()
                                .label(label)
                                .hide_label()
                                .on_toggle(|s: &mut Workspace| {
                                    if let Some(panel) = &mut s.panel {
                                        panel.pause_retries = !panel.pause_retries;
                                    }
                                })
                                .build(k)
                                .key("pause-retries"),
                        ),
                )
                .child(
                    text("For hardware security keys that need a touch. When this host disconnects, Rex Rune connects again only when you press Retry.")
                        .font(ui(12.))
                        .color(rgb(muted_on_popover()))
                        .wrap(),
                ),
        );
    }
    if let Form::DownloadFolder = form {
        body = body.child(
            text("Where Download file… saves. Empty uses the system's Downloads folder. The folder must exist; nothing is overwritten.")
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    if let Form::SshAgentSocket = form {
        body = body.child(
            text("Path to a Unix SSH agent socket (/… or ~/…). Saved even if the agent is not running yet; IdentityAgent in ~/.ssh/config still chooses the agent for hosts it names.")
                .font(ui(12.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        );
    }
    // A tab the user named can go back to the title its program sets.
    let named_tab = matches!(form, Form::RenameWindow(_))
        && panel.tab.as_ref().is_some_and(|tab| s.tab_named(tab));
    if let Form::RenameWindow(_) = form {
        body = body.child(
            text(if named_tab {
                "Use default title restores the program's title or your preferred generated title."
            } else {
                "This tab follows the program's title or your preferred generated title. A name saved here replaces it."
            })
            .font(ui(12.))
            .color(rgb(muted_on_popover()))
            .wrap(),
        );
    }
    let primary = if matches!(form, Form::AddHost | Form::Discovered(_) | Form::AddSsh(_)) {
        "Connect"
    } else {
        "Save"
    };
    let mut buttons = row().gap(8.).justify_end();
    if named_tab {
        buttons = buttons
            .child(pill(
                "default-title",
                "Use default title",
                Pill::Neutral,
                32.,
                |s, tx| s.use_default_tab_title(tx),
            ))
            .child(el().grow(1.));
    }
    body.child(
        buttons
            .child(pill(
                "cancel-form",
                "Cancel",
                Pill::Neutral,
                32.,
                |s, tx| s.cancel_panel(tx),
            ))
            .child(
                pill("save-form", primary, Pill::Primary, 32., |s, tx| {
                    s.submit(tx)
                })
                .default_button(),
            ),
    )
}

fn confirm(panel_title: &str, description: &str, blocked: Option<&str>) -> El {
    confirmation(
        panel_title,
        description,
        "Keep running",
        "Close and end programs",
        blocked,
    )
}

fn confirm_with(panel_title: &str, description: &str, keep: &str, danger: &str) -> El {
    confirmation(panel_title, description, keep, danger, None)
}

fn confirmation(
    panel_title: &str,
    description: &str,
    keep: &str,
    danger: &str,
    blocked: Option<&str>,
) -> El {
    let body = col().gap(12.).child(title(panel_title)).child(
        text(description.to_owned())
            .font(ui(13.))
            .color(rgb(muted_on_popover()))
            .wrap(),
    );
    let body = if let Some(reason) = blocked {
        body.child(
            text(reason.to_owned())
                .font(ui(13.))
                .color(rgb(muted_on_popover()))
                .wrap(),
        )
    } else {
        body
    };
    let disabled = blocked.is_some();
    let close = pill("confirm-close", danger, Pill::Danger, 32., move |s, tx| {
        if !disabled {
            s.submit(tx);
        }
    })
    .tab_index(2);
    body.child(
        row()
            .gap(8.)
            .justify_end()
            .child(
                safe_default(pill("cancel-close", keep, Pill::Neutral, 32., |s, tx| {
                    s.cancel_panel(tx)
                }))
                .tab_index(1),
            )
            .child(if disabled {
                close.disabled(true).opacity(0.5)
            } else {
                close
            }),
    )
}

pub fn dialog(s: &Workspace, viewport: [f32; 2]) -> Option<El> {
    let panel = s.panel.as_ref()?;
    let body = match &panel.kind {
        PanelKind::Form(f) => form(s, f),
        PanelKind::ClipboardRead(pending) => super::clipboard_read::dialog_body(s, pending),
        PanelKind::Confirm {
            method,
            description,
            ..
        } if method == "server.stop" => {
            confirm_with(&panel.title, description, "Cancel", "Stop server")
        }
        PanelKind::Confirm {
            method,
            description,
            ..
        } if method == super::server_tailscale::DISABLE => {
            confirm_with(&panel.title, description, "Cancel", "Turn off")
        }
        PanelKind::Confirm {
            method,
            description,
            ..
        } if method == super::server_tailscale::LOGOUT => {
            confirm_with(&panel.title, description, "Cancel", "Sign out")
        }
        PanelKind::Confirm {
            method,
            description,
            ..
        } if method == super::server_pairing::REMOVE => {
            confirm_with(&panel.title, description, "Cancel", "Remove device")
        }
        PanelKind::Confirm { description, .. } => confirm(
            &panel.title,
            description,
            panel.layer.as_ref().and(panel.error.as_deref()),
        ),
        PanelKind::Settings => return Some(super::settings_view::settings(s, viewport)),
        PanelKind::RemoveHost(host) => {
            let label = &s.settings.hosts[*host].label;
            if s.is_shared_managed(*host) {
                confirm_with(
                    &panel.title,
                    &format!(
                        "Removes {label} from Rex's shared host list for every client connected to this server. Its sessions and programs keep running on that server, and you can add it again later."
                    ),
                    "Keep host",
                    "Remove from shared list",
                )
            } else {
                confirm_with(
                    &panel.title,
                    &format!(
                        "Rex Rune stops connecting to {label} and forgets it. Its sessions and programs keep running on that server, and you can add it again later."
                    ),
                    "Keep host",
                    "Remove host",
                )
            }
        }
        PanelKind::DeleteWorkspace(_) => confirm_with(
            &panel.title,
            "Its sessions and tabs keep running on their servers.",
            "Cancel",
            "Delete",
        ),
        PanelKind::ResetShortcuts => confirm_with(
            &panel.title,
            &s.reset_shortcuts_words(),
            "Keep shortcuts",
            "Reset all",
        ),
        PanelKind::StartSsh { endpoint } => super::ssh_setup::dialog(s, endpoint),
        PanelKind::InstallSsh { endpoint } => super::ssh_install::dialog(s, endpoint),
        PanelKind::HostKey { endpoint } => super::host_key::dialog(s, endpoint),
        PanelKind::Download(d) => super::downloads_view::dialog(s, d),
        PanelKind::AgentChange { change, steps } => {
            super::integrations::confirm(s, &panel.title, change, steps)
        }
        _ => return None,
    };
    Some(modal(s, viewport, body))
}

pub(super) static ALERT: Icon = Icon {
    name: "rex-alert",
    view: 20.,
    body: r#"<path d="M10 3 18 17H2L10 3Zm0 5v3m0 3v.1" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};
static ERROR: Icon = Icon {
    name: "rex-error",
    view: 20.,
    body: r#"<path d="M17.5 10a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0ZM10 6v5m0 3v.1" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/>"#,
};
static UPDATE: Icon = Icon {
    name: "rex-update",
    view: 20.,
    body: r#"<path d="M10 3v10m-4-4 4 4 4-4m-11 4v3h14v-3" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

pub(super) fn notice_icon(tone: NoticeTone) -> El {
    let (icon, color, label) = match tone {
        NoticeTone::Info => (&CHECK, accent(), "Information"),
        NoticeTone::Warning => (&ALERT, chip_ink(warning()), "Warning"),
        NoticeTone::Error => (&ERROR, chip_ink(danger()), "Error"),
        NoticeTone::Update => (&UPDATE, accent(), "Update"),
    };
    glyph(icon, 14., rgb(color)).key(icon.name).label(label)
}

fn toast(
    key: String,
    message: String,
    tone: NoticeTone,
    width: f32,
    close: impl Fn(&mut Workspace) + 'static,
) -> El {
    glass(
        row()
            .key(key)
            .role("status")
            .w(width)
            .pl(14.)
            .pr(6.)
            .py(8.)
            .gap(10.)
            .center_y(),
        12.,
        false,
    )
    .transition(pop_in())
    .preserve_focus_on_press(true)
    .child(notice_icon(tone))
    .child(
        text(message)
            .font(ui(12.5))
            .color(rgb(ink()))
            .wrap_anywhere()
            .grow(1.)
            .shrink(),
    )
    .child(
        row()
            .role("button")
            .label("Dismiss")
            .size(24., 24.)
            .center()
            .radius(8.)
            .hover(tint(0.08))
            .cursor(Cursor::Pointer)
            .preserve_focus_on_press(true)
            .on_press(close)
            .child(glyph(&CLOSE, 13., rgb(muted()))),
    )
}

/// The pane pass supplies the very rectangles it draws. No second layout walk,
/// no lookup by a block name that can occur on two different hosts.
pub(super) struct Toasts {
    region: El,
    left: f32,
    height: f32,
    occupied: Vec<(f32, f32)>,
}

impl Toasts {
    /// A floating status row starts 8 pt from the left and can shrink its
    /// labels to fit beside a top-right notice, even at minimum width.
    pub(super) fn status_room(&self) -> f32 {
        (self.left - 8. - 6.).max(0.)
    }

    pub(super) fn avoid(&mut self, [x, y, w, h]: [f32; 4]) {
        if x + w > self.left && h > 0. {
            self.occupied.push((y - 6., y + h + 6.));
        }
    }

    /// Take the first free interval from the preferred corner which fits the
    /// stack. If all are shorter, scroll within the largest one.
    pub(super) fn place(mut self, s: &Workspace, viewport: [f32; 2]) -> El {
        let top = (super::toolbar_reveal::shown_height(s) + 4.).max(MARGIN);
        let bottom = viewport[1] - NOTICE_MARGIN;
        let from_top = s.settings.notice_position == NoticePosition::TopRight;
        self.occupied.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut start = top;
        let mut best = (top, 0.);
        for (end, next) in self.occupied.into_iter().chain([(bottom, bottom)]) {
            let room = end.min(bottom) - start;
            if room > best.1 || (!from_top && room >= self.height) {
                best = (start, room);
            }
            if from_top && room >= self.height {
                break;
            }
            start = start.max(next);
        }
        let (start, room) = best;
        let mut region = self.region;
        if self.height > room {
            region = region.max_h(room).scroll(rune::ScrollSpec {
                stick_bottom: false,
            });
        }
        region.pin(
            None,
            from_top.then_some(start),
            Some(NOTICE_MARGIN),
            (!from_top).then_some(viewport[1] - start - room),
        )
    }
}

const NOTICE_MARGIN: f32 = MARGIN + 6.;

pub(super) fn toasts(s: &Workspace, viewport: [f32; 2]) -> Option<Toasts> {
    let host = s.model().notice.as_deref();
    let update = super::updates::toast_card(s);
    if s.notices.is_empty() && host.is_none() && update.is_none() {
        return None;
    }
    let mut region = col().key("toasts").role("status").items_end().gap(8.);
    let mut width = 0f32;
    let mut height = 0.;
    let room = 3 - usize::from(host.is_some()) - usize::from(update.is_some());
    if let Some((card, h)) = update {
        region = region.child(card);
        width = 340.;
        height = h;
    }
    // Each message has 20 pt of padding, two gaps, a 14 pt icon and a 24 pt button.
    let host = host.map(|message| (None, message, NoticeTone::Warning));
    let notices = s
        .notices
        .iter()
        .rev()
        .take(room)
        .map(|n| (Some(n.id), n.text.as_str(), n.tone));
    for (id, message, tone) in host.into_iter().chain(notices) {
        let (w, h) = rune::text::measure_with(
            message,
            &[],
            ui(12.5),
            Some(340. - 78.),
            rune::text::RichLayoutOptions::default().wrap_anywhere(),
        );
        let card_width = (w.ceil() + 78.).clamp(220., 340.);
        width = width.max(card_width);
        height += h.max(24.) + 16. + if height == 0. { 0. } else { 8. };
        let key = id.map_or_else(|| "toast-host".into(), |id| format!("toast-{id}"));
        let active = s.active;
        region = region.child(toast(
            key,
            message.to_owned(),
            tone,
            card_width,
            move |s| match id {
                Some(id) => s.dismiss_notice(id),
                None => s.dismiss_host_notice(active),
            },
        ));
    }
    Some(Toasts {
        region: region.w(width),
        left: viewport[0] - NOTICE_MARGIN - width,
        height,
        occupied: Vec::new(),
    })
}
