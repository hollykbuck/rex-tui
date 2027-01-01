//! The Download dialog and the Downloads popover. Both only read the workspace; every press
//! goes back to it (`downloads.rs`).
use super::{
    dialogs::{field, safe_default, title},
    downloads::{
        Dialog, FOLDER_CHARS, Row, folder_text, progress_text, question, state_line, tilde, too_old,
    },
    input::global_key,
    popups::overlay,
    theme::*,
    widgets::{Pill, pill},
    workspace::{HostId, Workspace},
};
use rex_rune::download::{self, State, Transfer};
use rune::{El, KeyEvent, LiveRegion, Tx, col, el, row, text};

/// Lines of a row's state text before it is cut with an ellipsis.
const STATE_LINES: usize = 4;

/// A paragraph of the dialog. Text with no break opportunity (a 255-byte name, a long path in
/// Rex's error) wraps inside the word instead of running through the dialog's edge, and a
/// paragraph past `lines` is cut with an ellipsis; the accessibility text keeps all of it.
fn paragraph(message: String, size: f32, tone: u32, lines: usize) -> El {
    text(message)
        .font(ui(size))
        .color(rgb(tone))
        .wrap()
        .wrap_anywhere()
        .max_lines(lines)
        .min_w(0.)
}

fn note(message: String, tone: u32) -> El {
    paragraph(message, 13., tone, 6)
}

fn buttons(left: El, right: Option<El>) -> El {
    row().gap(8.).justify_end().child(left).children(right)
}

/// Enter applies a folder typed in the field; Escape is the dialog's own.
fn folder_key(s: &mut Workspace, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == rune::Key::Enter {
        s.apply_download_folder();
        return true;
    }
    global_key(s, ev, tx)
}

/// The Download from <host> dialog: ask, wait for Rex, question, or an error before any bytes.
pub fn dialog(s: &Workspace, d: &Dialog) -> El {
    let panel = s.panel.as_ref().expect("download panel");
    let host = panel
        .target
        .as_ref()
        .map_or("this host", |t| s.settings.hosts[t.host].label.as_str());
    let mut body = col().gap(12.).child(title(&panel.title));

    // A host whose Rex can't send files: the message, and nothing to start.
    if panel
        .target
        .as_ref()
        .is_some_and(|t| s.download_unsupported(t.host))
        && d.id.is_none()
    {
        return body
            .child(note(too_old(host), warning_on_tint()).key("download-old-server"))
            .child(buttons(
                pill("cancel-download", "Close", Pill::Neutral, 32., |s, tx| {
                    s.cancel_panel(tx)
                })
                .default_button(),
                None,
            ));
    }

    // Asked, and Rex has not answered, or has and wants a yes.
    if d.id.is_some() {
        let transfer = s.dialog_transfer();
        let name = transfer.map_or_else(
            || download::name::sanitize(panel.inputs[0].text.trim()),
            Transfer::display_name,
        );
        if let Some(Transfer {
            state: State::AwaitingConfirmation(confirmation),
            directory,
            resolved,
            ..
        }) = transfer
        {
            let mut b = body.child(
                note(
                    question(&name, &folder_text(directory, FOLDER_CHARS), confirmation),
                    ink(),
                )
                .key("download-question"),
            );
            if let Some(path) = resolved {
                b = b.child(
                    paragraph(format!("{host}: {path}"), 12., muted_on_popover(), 3)
                        .key("download-resolved"),
                );
            }
            return b.child(buttons(
                safe_default(pill(
                    "cancel-download",
                    "Cancel",
                    Pill::Neutral,
                    32.,
                    |s, tx| s.cancel_panel(tx),
                ))
                .tab_index(1),
                Some(
                    // Tinted like the close confirmation's "Close and end programs": the
                    // question is a warning and Cancel, focused, is the quiet safe answer.
                    pill(
                        "confirm-download",
                        "Download",
                        Pill::Warning,
                        32.,
                        |s, _| s.confirm_download(),
                    )
                    .label(format!("Download {name}"))
                    .tab_index(2),
                ),
            ));
        }
        return body
            .child(
                note(format!("Asking {host} for {name}…"), muted_on_popover())
                    .key("download-waiting"),
            )
            .child(buttons(
                // Not the default button and out of the Tab order: an Enter still held down from
                // starting the download must not cancel it. Escape and a click still do.
                pill("cancel-download", "Cancel", Pill::Neutral, 32., |s, tx| {
                    s.cancel_panel(tx)
                })
                .focusable(false),
                None,
            ));
    }

    body = body.child(field(s, 0).on_key(global_key));
    if d.changing {
        body = body.child(field(s, 1).on_key(folder_key))
            .child(
                paragraph(
                    "An absolute folder, or one starting with ~/. Leave it empty for your system's Downloads folder.".into(),
                    12.,
                    muted_on_popover(),
                    3,
                ),
            );
    } else {
        let full = tilde(&s.download_folder());
        let folder = folder_text(&s.download_folder(), FOLDER_CHARS);
        body = body.child(
            row()
                .key("save-in")
                .radius(8.)
                .fill(tint(0.045))
                .border(1., border_subtle())
                .px(10.)
                .py(6.)
                .role("group")
                .label(format!("Save in {full}"))
                .w_full()
                .gap(10.)
                .center_y()
                .child(
                    text("Save in")
                        .font(medium(12.))
                        .color(rgb(muted_on_card_inset()))
                        .a11y_hidden(),
                )
                .child(
                    text(folder.clone())
                        .key("save-in-folder")
                        .font(ui(13.))
                        .color(rgb(ink()))
                        .truncate_middle()
                        .help(full)
                        .grow(1.)
                        .shrink()
                        .a11y_hidden(),
                )
                .child(
                    pill("change-folder", "Change", Pill::Neutral, 26., |s, _| {
                        s.change_download_folder()
                    })
                    .label("Change the folder downloads are saved in"),
                ),
        );
    }
    if let Some(error) = &panel.error {
        body = body.child(
            note(error.clone(), danger_on_popover())
                .role("alert")
                .live_region(LiveRegion::Assertive)
                .key("download-error"),
        );
    }
    let cancel = if d.changing {
        pill("cancel-download", "Cancel", Pill::Neutral, 32., |s, _| {
            s.stop_changing_folder()
        })
    } else {
        pill("cancel-download", "Cancel", Pill::Neutral, 32., |s, tx| {
            s.cancel_panel(tx)
        })
    };
    let go = if d.changing {
        pill("use-folder", "Use folder", Pill::Primary, 32., |s, _| {
            s.apply_download_folder()
        })
    } else {
        pill("start-download", "Download", Pill::Primary, 32., |s, _| {
            s.start_download()
        })
    };
    body.child(buttons(cancel, Some(go.default_button())))
}

/// One row of the popover: name, host and state, and the buttons that state allows.
fn download_row(s: &Workspace, r: &Row<'_>) -> El {
    let t = r.transfer;
    let name = t.display_name();
    let id = t.id;
    let host: HostId = r.host;
    let state = state_line(r.label, t);
    let (tone, running) = match &t.state {
        State::Failed(_) => (danger_on_popover(), false),
        State::Requested | State::AwaitingConfirmation(_) | State::Receiving { .. } => {
            (muted_on_popover(), true)
        }
        _ => (muted_on_popover(), false),
    };
    let tooltip = match &t.resolved {
        Some(path) => format!("{}: {path}", r.label),
        None => format!("{}: {}", r.label, t.requested),
    };
    // Keyed by state: when a transfer ends, its Cancel is gone, and focus must not slide onto
    // the Show in folder that takes its place.
    let mut actions = row()
        .key(format!(
            "download-actions:{id}:{}",
            if running { "running" } else { "done" }
        ))
        .gap(6.)
        .center_y();
    if running {
        actions = actions.child(
            pill(
                &format!("download-cancel:{id}"),
                "Cancel",
                Pill::Neutral,
                24.,
                move |s, _| s.cancel_download(host, id),
            )
            .label(format!("Cancel download of {name}")),
        );
    }
    if matches!(t.state, State::Saved { .. }) {
        actions = actions.child(
            pill(
                &format!("download-show:{id}"),
                "Show in folder",
                Pill::Neutral,
                24.,
                move |s, _| s.show_download(host, id),
            )
            .label(format!("Show {name} in its folder")),
        );
    }
    let mut details = col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .gap(2.)
        .child(
            // Cut by width in the middle, so the extension stays however narrow the column is.
            text(name.clone())
                .key(format!("download-name:{id}"))
                .font(medium(13.))
                .color(rgb(ink()))
                .truncate_middle()
                .help(tooltip),
        )
        .child(
            text(format!("{} · {state}", r.label))
                .key(format!("download-state:{id}"))
                .font(ui(11.5))
                .color(rgb(tone))
                // A long error with no spaces breaks anywhere, as in the dialog, and is cut
                // after a few lines so one bad row can't take the list.
                .wrap()
                .wrap_anywhere()
                .max_lines(STATE_LINES)
                .min_w(0.),
        );
    if let State::Receiving { received, hint } = &t.state {
        let fraction = t.fraction();
        let bar = row()
            .key(format!("download-progress:{id}"))
            .role("progressbar")
            .label(format!("Progress of {name}"))
            .w_full()
            .h(3.)
            .mt(3.)
            .radius(1.5)
            .a11y_value(progress_text(*received, *hint));
        details = details.child(match fraction {
            Some(f) => {
                let f = f.clamp(0.02, 1.);
                bar.range_value(f64::from(f), 0., 1.)
                    .fill(tint(if palette().dark { 0.12 } else { 0.14 }))
                    .child(el().grow(f).h_full().radius(1.5).fill(rgb(accent())))
                    .child(el().grow((1. - f).max(0.0001)))
            }
            None => bar.fill(rgb(accent())).opacity(0.35),
        });
    }
    let row = row()
        .key(format!("download:{id}"))
        .role("listitem")
        .label(format!("{name}, {}, {state}", r.label))
        .w_full()
        .px(10.)
        .py(8.)
        .gap(10.)
        .center_y()
        .child(details)
        .child(actions);
    let State::Saved { path, .. } = &t.state else {
        return row;
    };
    let path = path.clone();
    row.opacity(if s.downloads.dragging == Some((host, id)) {
        super::drag::DIM
    } else {
        1.
    })
    .drag_out(move |_: &Workspace| {
        // Only at gesture start, never when laying out or drawing the download list.
        path.is_file().then(|| rune::DragItem::new().file(&path))
    })
    .on_drag_start(move |s: &mut Workspace, _| {
        s.downloads.dragging = Some((host, id));
        #[cfg(test)]
        s.downloads.drag_starts.push((host, id));
    })
    .on_drag_end(move |s: &mut Workspace, _, _| {
        if s.downloads.dragging == Some((host, id)) {
            s.downloads.dragging = None;
        }
    })
}

/// The Downloads popover: every transfer of this launch, running first.
pub fn popover(s: &Workspace, viewport: [f32; 2]) -> El {
    let [vw, vh] = viewport;
    let width = 440f32.min(vw - 16.);
    let rows = s.download_rows();
    let mut list = col()
        .key("downloads-list")
        .role("list")
        .label("Downloads")
        .w_full();
    if rows.is_empty() {
        let mut empty = col().px(12.).py(14.).gap(10.).child(
            text("No downloads yet. Right-click a pane and choose Download file…")
                .key("downloads-empty")
                .font(ui(13.))
                .color(rgb(muted_on_popover()))
                .wrap()
                .min_w(0.),
        );
        if s.model().connected
            && !s.download_unsupported(s.active)
            && rex_rune::platform::downloads::available().is_ok()
            && s.active_terminal().is_some_and(|term| term.status().live)
            && let Some(target) = s.model().focused().and_then(|id| s.target(id))
            && s.is_terminal_pane(&target)
        {
            empty = empty.child(row().child(pill(
                "download-file",
                "Download file…",
                Pill::Primary,
                28.,
                move |s, tx| {
                    use super::panel::{Intent, PaneAction};
                    s.perform(Intent::Pane(target.clone(), PaneAction::Download), tx);
                },
            )));
        }
        list = list.child(empty);
    }
    for r in &rows {
        list = list.child(download_row(s, r));
    }
    let max_h = vh - super::toolbar_reveal::bar_height(s) - 16.;
    let frame = col()
        .key("downloads-popover")
        .role("dialog")
        .label("Downloads")
        .w(width)
        .max_h(max_h);
    let content = col()
        .key("downloads-content")
        .max_h(max_h)
        .child(
            row().h(26.).px(10.).center_y().child(
                text("Downloads")
                    .font(medium(11.5))
                    .color(rgb(muted_on_popover()))
                    .truncate(),
            ),
        )
        .child(el().role("separator").h(1.).mx(10.).fill(border_subtle()))
        .child(
            col()
                .key("downloads-scroll")
                .w_full()
                .min_h(0.)
                // Opens with focus here, not on a button: a stray Enter does nothing.
                .focusable(true)
                .autofocus()
                .scroll(rune::ScrollSpec {
                    stick_bottom: false,
                })
                // As Commands does: rows leave under a short fade, not a hard cut.
                .scroll_edge_fade(10.)
                .child(list),
        );
    let surface = super::popups::popup_frame(frame, content);
    // Under the chip that opened it; from Commands, at the bar's right end.
    let x = match s.panel.as_ref().and_then(|p| p.anchor) {
        Some((x, _)) => x.min(vw - width - 8.).max(8.),
        None => (vw - width - MARGIN - 6.).max(8.),
    };
    overlay()
        .modal_tx(true, |s: &mut Workspace, tx: &mut Tx| s.close_panel(tx))
        .child(surface.absolute(x, super::toolbar_reveal::bar_height(s) - 4.))
}

/// What the toolbar chip says while transfers are running.
pub struct ChipText {
    /// `↓ build.log` for one transfer, `↓ 3 files` for several.
    pub label: String,
    /// `↓` or `↓ 3`, for a bar with no room to spare.
    pub short: String,
    /// Show `short`: the bar is short of room for the tab strip.
    pub compact: bool,
    pub percent: Option<String>,
}

/// Window width below which the chip is `↓ 42%`, so the tab strip keeps room for the active
/// tab. The full text stays in its tooltip and accessible name.
pub(super) const CHIP_FULL_WIDTH: f32 = 1000.;

/// The chip's text, or `None` when nothing is being received. A transfer still waiting for
/// Rex or for an answer to a question is not running yet: its dialog is the place for it.
///
/// The tab strip gives way to every chip, so: the chip is short in a narrow window and while a
/// key sequence is pending, and in a narrow window it steps aside for the pending-sequence chip
/// (a moment's gap, and the strip keeps what little room it has). Sidebar tabs leave room for
/// the full label unless an active mode needs room on a narrow bar or beside a pending
/// sequence, or window buttons beside Close leave the bar less room than the smallest window
/// has. Width is measured in toolbar points, after interface zoom and less the window
/// buttons' share (`Workspace::bar_room`).
pub fn chip_label(s: &Workspace) -> Option<ChipText> {
    let pending = s.bindings.sequence.depth > 0;
    let narrow = s.bar_room() < CHIP_FULL_WIDTH;
    let track = super::toolbar::has_tab_track(s);
    if track && narrow && pending {
        return None;
    }
    // Window buttons beside Close can leave less of the bar than the smallest window has.
    let squeezed = s.bar_room() < super::toolbar::SMALLEST_BAR;
    // Sidebar tabs leave the unified row to the pane's name, status and controls.
    let pane_title = s.unified_title && super::title_row::merged(s);
    let compact = (track
        || pane_title
        || !s.sidebar_tabs()
        || s.has_mode_chip()
        || s.has_waiting_prompt()
        || squeezed)
        && (narrow || pending);
    let rows = s.download_rows();
    let running: Vec<&Row> = rows
        .iter()
        .filter(|r| matches!(r.transfer.state, State::Receiving { .. }))
        .collect();
    match running.as_slice() {
        [] => None,
        [one] => Some(ChipText {
            label: format!("↓ {}", one.transfer.display_name()),
            short: "↓".into(),
            compact,
            percent: one
                .transfer
                .fraction()
                .map(|f| format!("{}%", (f * 100.).floor() as u32)),
        }),
        many => Some(ChipText {
            label: format!("↓ {} files", many.len()),
            short: format!("↓ {}", many.len()),
            compact,
            percent: None,
        }),
    }
}
