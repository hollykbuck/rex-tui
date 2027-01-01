//! The Rune front end.
mod about;
mod actions;
mod activity;
mod activity_chip;
mod activity_list;
mod appearance;
mod bindings;
mod clipboard_read;
mod commands;
mod compatibility;
mod copy_mode;
mod cursor_blink;
mod dialogs;
mod directory;
mod discover;
mod downloads;
mod downloads_view;
mod drag;
pub mod exit;
mod find;
mod first_run;
mod floating;
mod floating_drag;
mod focus_history;
mod font_page;
mod font_picker;
mod font_size;
mod fonts;
mod help;
mod home;
mod input;
mod integrations;
mod keycaps;
mod keys;
mod matching;
mod navigation;
mod notify;
mod server_page;
mod server_pairing;
mod server_tailscale;
mod session_link;
mod sounds;
mod tailnet_relay;
pub use notify::notify_restart_failure;
mod host_key;
mod pair_device;
mod pane_focus;
mod pane_header;
mod pane_moves;
mod pane_verbs;
mod panel;
mod panes;
mod pinned_tabs;
pub(crate) mod platform;
mod popups;
mod ports;
mod program_icons;
mod program_resume;
mod prompts;
mod recorder;
mod remote;
mod rex_config;
mod select_copy;
mod settings_kit;
mod settings_nav;
mod settings_shell;
mod settings_view;
mod shared_hosts;
mod shortcuts_page;
mod sidebar;
mod slots;
mod splits;
mod sprites;
mod ssh_agent;
mod ssh_install;
mod ssh_setup;
mod stats;
mod tab_icons;
mod tab_rail;
mod tabs;
mod term;
mod terminal_list;
mod terminal_page;
mod terminals;
mod theme;
mod title_row;
mod titles;
mod toolbar;
mod toolbar_reveal;
mod updates;
mod upload;
mod widgets;
mod window_controls;
mod workspace;

use rex_rune::{connection::Options, settings::Settings};
use rune::{AppSpec, Cx, El, ResizeEdge, Tx, col, el, row};
use std::time::Duration;
use theme::*;
use workspace::Workspace;

const APP_ICON: &[u8] = include_bytes!("../../resources/icons/256x256/apps/dev.shuv.rex-rune.png");

/// The app id windows carry unless `--app-id` names another; the launcher's name and
/// `StartupWMClass`.
const APP_ID: &str = "dev.shuv.rex-rune";

/// The app id for this launch: `requested` when a desktop can use it (not empty, no control
/// characters, at most 255 bytes), else [`APP_ID`], saying why on `log`.
fn app_id(requested: Option<&str>, log: &mut impl std::io::Write) -> String {
    match requested {
        None => APP_ID.into(),
        Some(id) if !id.is_empty() && id.len() <= 255 && !id.chars().any(char::is_control) => {
            id.into()
        }
        Some(id) => {
            let _ = writeln!(
                log,
                "Ignoring --app-id {id:?}: it must be 1 to 255 bytes with no control characters. Using {APP_ID}."
            );
            APP_ID.into()
        }
    }
}

fn resize_band(e: ResizeEdge) -> El {
    let b = 6.;
    let corner = 12.;
    let el = el().key(format!("resize:{e:?}")).window_resize(e);
    match e {
        ResizeEdge::North => el.pin(Some(corner), Some(0.), Some(corner), None).h(b),
        ResizeEdge::South => el.pin(Some(corner), None, Some(corner), Some(0.)).h(b),
        ResizeEdge::West => el.pin(Some(0.), Some(corner), None, Some(corner)).w(b),
        ResizeEdge::East => el.pin(None, Some(corner), Some(0.), Some(corner)).w(b),
        ResizeEdge::NorthWest => el.pin(Some(0.), Some(0.), None, None).size(corner, corner),
        ResizeEdge::NorthEast => el.pin(None, Some(0.), Some(0.), None).size(corner, corner),
        ResizeEdge::SouthWest => el.pin(Some(0.), None, None, Some(0.)).size(corner, corner),
        ResizeEdge::SouthEast => el.pin(None, None, Some(0.), Some(0.)).size(corner, corner),
    }
}

pub(crate) fn view(s: &Workspace, cx: &mut Cx<Workspace>) -> El {
    set_palette(s.chrome.palette.clone());
    theme::set_see_through(s.background_opacity() < 1.);
    let scale = s.ui_scale();
    let viewport = s.viewport.map(|v| v / scale);
    let maximized = cx.is_maximized();
    let full_screen = cx.is_full_screen();
    let insets = cx.chrome_insets();
    s.window_state
        .set(window_controls::WindowState::of(cx, maximized));
    // The poll that steps the cursor's blink has no view context to ask.
    s.cursor_blink.reduced_motion.set(cx.is_reduced_motion());
    if s.unified_title {
        // The title row grows with the interface zoom, and the traffic lights stay centred in it.
        cx.titlebar_height(platform::chrome::TITLE_ROW * scale);
    }
    let mut body = row().key("body").grow(1.).w_full().min_h(0.);
    if s.sidebar.is_open() {
        body = body
            .child(sidebar::sidebar(s, cx).pt(toolbar_reveal::top_margin(s)))
            .child(sidebar::sidebar_edge(s));
    }
    // Device pixels per point, so terminal box drawing lands on whole pixels.
    let mut toasts = dialogs::toasts(s, viewport);
    body = body.child(panes::area(s, cx.env().scale * scale, &mut toasts));
    // A floating window only: one that is maximized, full screen or tiled against an edge
    // stays square, as does one whose corners the desktop would show as black.
    let rounded = s.rounds_window()
        && !maximized
        && !full_screen
        && !cx.tiled_edges().is_some_and(|edges| edges.any());
    // Below 1 only where the desktop can show what is behind the window.
    let opacity = s.background_opacity();
    let mut root = el()
        .key("root")
        .absolute(0., 0.)
        .size(viewport[0], viewport[1])
        .origin(0., 0.)
        .scale(scale)
        .scale_motion(STILL);
    // A rounded window paints the ground once, on the element that is clipped: a second
    // fill under the same curve would make its antialiased edge more opaque. So does a
    // translucent one, where a second fill would make the ground more opaque.
    if !rounded && opacity >= 1. {
        root = root.fill(rgb(ground()));
    }
    root = root.child(
        col()
            .absolute(0., 0.)
            .size(viewport[0], viewport[1])
            .pt(toolbar_reveal::row_height(s))
            .child(body),
    );
    let bar = |s: &Workspace| {
        if s.unified_title {
            title_row::title_row(s)
        } else {
            toolbar::toolbar(s)
        }
    };
    if toolbar_reveal::shows_title_strip(s)
        && toolbar_reveal::placement(s) == toolbar_reveal::Placement::None
    {
        root = root.child(title_row::title_strip(s).absolute(0., 0.));
    }
    root = match toolbar_reveal::placement(s) {
        toolbar_reveal::Placement::Row => root.child(bar(s).absolute(0., 0.)),
        toolbar_reveal::Placement::Floating => root.child(toolbar_reveal::floating(s, bar(s))),
        // The title strip draws them.
        toolbar_reveal::Placement::None if toolbar_reveal::shows_title_strip(s) => root,
        toolbar_reveal::Placement::None => {
            root.children(toolbar::floating_status(s).map(|status| {
                let status = if let Some(stack) = &toasts
                    && s.settings.notice_position == rex_rune::settings::NoticePosition::TopRight
                {
                    status.max_w(stack.status_room())
                } else {
                    status
                };
                s.rearrange
                    .measure_status(toolbar_reveal::sequence_float(status))
            }))
        }
    };
    if let Some(toasts) = toasts {
        root = root.child(toasts.place(s, viewport));
    }
    let open = match &s.panel {
        Some(panel) if matches!(panel.kind, panel::PanelKind::Fonts(_)) => {
            Some(font_picker::popup(s, viewport))
        }
        Some(panel) if panel.is_list() => Some(popups::list_popup(s, viewport)),
        Some(panel) if matches!(panel.kind, panel::PanelKind::Downloads) => {
            Some(downloads_view::popover(s, viewport))
        }
        Some(panel) if matches!(panel.kind, panel::PanelKind::PairDevice(_)) => {
            let panel::PanelKind::PairDevice(d) = &panel.kind else {
                unreachable!()
            };
            Some(pair_device::dialog(s, d, viewport, cx.env().scale * scale))
        }
        Some(panel) if matches!(panel.kind, panel::PanelKind::PairingSheet(_)) => {
            let panel::PanelKind::PairingSheet(d) = &panel.kind else {
                unreachable!()
            };
            Some(server_pairing::dialog(
                s,
                d,
                viewport,
                cx.env().scale * scale,
            ))
        }
        Some(panel) if matches!(panel.kind, panel::PanelKind::Prompt(_)) => {
            Some(prompts::dialog(s, viewport))
        }
        Some(_) => dialogs::dialog(s, viewport),
        None => None,
    };
    s.rearrange.finish_view();
    // The insertion bar is under a popup, except the switcher's own, which is over it.
    let (under, over) = if s.rearrange.in_switcher() {
        (None, s.rearrange.bar(scale))
    } else {
        (s.rearrange.bar(scale), None)
    };
    root = root
        .children(s.rearrange.drop_cue(scale))
        .children(under)
        .child(open.unwrap_or_else(popups::overlay))
        .children(over);
    let mut window = el()
        .key(input::TERMINAL_FOCUS)
        // Rune delivers physical events only to the focused element. Keep this out of
        // the tab order and yield to any actual control, especially the find field.
        .tab_index(-1)
        .focusable(s.option_choice && s.panel.is_none())
        .no_focus_ring()
        .on_key_preview(input::cancel_drag_escape)
        // Take terminal keys before Rune's activation and traversal. This also
        // makes clicking the grid focus its keyboard-owning ancestor, not blur it.
        .on_key(|s: &mut Workspace, ev, tx| {
            tx.focused() == Some(input::TERMINAL_FOCUS) && input::on_key(s, ev, tx)
        })
        .on_physical_input(input::on_physical_input)
        .pointer_buttons([rune::PointerButton::Back, rune::PointerButton::Forward])
        .on_press(|s: &mut Workspace, tx: &mut Tx| {
            if s.panel.is_some()
                || s.drag.is_some()
                || s.slot_drag.is_some()
                || s.layer_drag.is_some()
                || s.rearrange.gesture.is_some()
            {
                return;
            }
            let action = match tx.button() {
                rune::PointerButton::Back => actions::HISTORY_BACK,
                rune::PointerButton::Forward => actions::HISTORY_FORWARD,
                _ => return,
            };
            actions::run(s, action, &serde_json::Value::Null, tx);
        })
        // With no focused control, Rune sends releases only to the outermost node.
        .on_key_up(input::on_key_up)
        // Rune delivers native window focus to the view's first element only.
        .on_window_focus(|s: &mut Workspace, focused, _| s.window_focus(focused))
        .w_full()
        .h_full()
        .fill(rgb(ground()).alpha(opacity))
        .on_layout(move |s: &mut Workspace, r| {
            s.window_resized([r[2], r[3]], maximized, full_screen)
        })
        .children(s.unified_title.then(|| {
            // The insets also change with no resize (full screen), and a rect that moves is
            // what reports them.
            el().key("traffic-lights")
                .absolute(0., 0.)
                .size(insets.leading, insets.height)
                .inert()
                .on_layout(move |s: &mut Workspace, r| {
                    s.window_full_screen = full_screen;
                    s.traffic_lights(r[2], r[3])
                })
        }))
        .child(root);
    if rounded {
        // Outside the interface zoom, so the radius is in window points. The resize bands
        // are added after this and stay rectangular.
        window = window
            .continuous_corners()
            .clip_rounded(platform::chrome::WINDOW_RADIUS);
    }
    let hover =
        s.settings.interface.toolbar == rex_rune::settings::interface::ToolbarBehavior::OnHover;
    if hover {
        window = window
            .on_pointer_move_local(toolbar_reveal::pointer)
            .on_hover_change(toolbar_reveal::window_hover);
    }
    if hover || s.settings.terminal.local_echo != rex_rune::settings::terminal::LocalEcho::Off {
        window = window.on_any_press(toolbar_reveal::pointer_press);
    }
    // Native resize targets stay in window points at every content zoom. A corner above a
    // window button that is drawn belongs to the button rather than the resize band.
    if s.own_frame && !maximized && !full_screen {
        let [left, right] = window_controls::corners(s);
        let corners = [
            (ResizeEdge::NorthWest, !left),
            (ResizeEdge::NorthEast, !right),
        ];
        let bands = [
            ResizeEdge::South,
            ResizeEdge::West,
            ResizeEdge::East,
            ResizeEdge::SouthWest,
            ResizeEdge::SouthEast,
            ResizeEdge::North,
        ]
        .into_iter()
        .chain(
            corners
                .into_iter()
                .filter_map(|(e, free)| free.then_some(e)),
        );
        for edge in bands {
            window = window.child(resize_band(edge));
        }
    }
    window
}

fn poll(s: &mut Workspace, clock: f64, tx: &mut Tx) -> bool {
    let appearance_changed = s.system_appearance(tx);
    let now = std::time::Instant::now();
    s.sync_option_layout();
    if s.option_choice && s.panel.is_none() && tx.focused().is_none() {
        tx.focus(input::TERMINAL_FOCUS, false);
    }
    let (activity_changed, next_activity) = s.refresh_activity_at(now);
    if let Some(delay) = next_activity {
        tx.wake_after(delay);
    }
    let (terminals_changed, next_terminal) = s.poll_terminal_list(now);
    if let Some(delay) = next_terminal {
        tx.wake_after(delay);
    }
    let (server_changed, next_server) = s.refresh_server_at(now);
    if let Some(delay) = next_server {
        tx.wake_after(delay);
    }
    let remote_changed = s.poll_remote_navigation(now) | s.poll_remote_mutes(now);
    if let Some(delay) = s.next_remote_mute_deadline(now) {
        tx.wake_after(delay);
    }
    let updates_changed = s.poll_updates(now, tx);
    let settings_changed = s.poll_settings(now, tx);
    let prompts_changed = s.poll_prompts(now, tx);
    let clipboard_read_changed = s.poll_clipboard_read(now, tx);
    let focus_history_changed = s.poll_focus_history(now, tx);
    let link_changed = s.poll_session_link(now, tx);
    let toolbar_changed = toolbar_reveal::poll(s, clock) | s.poll_cursor_blink(clock, tx);
    let mut changed = s.poll_navigation(now, tx)
        || remote_changed
        || updates_changed
        || settings_changed
        || prompts_changed
        || clipboard_read_changed
        || focus_history_changed
        || link_changed
        || toolbar_changed
        || activity_changed
        || terminals_changed
        || server_changed
        || appearance_changed;
    changed |= s.sync_rearrange() | s.end_switcher_drag_outside(tx);
    if let Some(panel) = &mut s.panel
        && std::mem::take(&mut panel.reveal)
    {
        tx.scroll_into_view(panel.entry_key(
            panel.selected,
            panel.row.as_ref().map(|(_, id)| id.as_str()),
        ));
        changed = true;
    }
    // Reveal the active tab after selection, resize, sidebar and window-button changes, and
    // again on the next frame once the strip has its new width.
    // A tab that moved within its session's order is revealed again where it now is.
    let place = s.active_tab_place();
    let tab = place.as_ref().map(|(id, _)| id.clone());
    let reveal = (
        place,
        s.area[2].round() as i32,
        s.sidebar.is_open(),
        s.bar_chips(),
        window_controls::widths(s),
    );
    let again = std::mem::take(&mut s.reveal_tab_again);
    if reveal != s.last_tab || again {
        if let Some(id) = &tab {
            tx.scroll_into_view(id.clone());
        }
        s.reveal_tab_again = reveal != s.last_tab;
        s.last_tab = reveal;
        changed = true;
    }
    changed |= s.reveal_slot_tabs(tx);
    if s.expire_notices() {
        changed = true;
    }
    let saving_size = s.resized.is_some();
    if let Some(next) = s.save_window_size() {
        tx.wake_after(next);
    } else if saving_size {
        // Saving may have added a Preferences not saved notice.
        changed = true;
    }
    let failed: Vec<String> = s
        .terminals
        .values_mut()
        .filter_map(|t| t.notice.take())
        .collect();
    for notice in failed {
        s.notify(notice);
        changed = true;
    }
    if s.notices.iter().any(|n| !n.sticky) {
        tx.wake_after(Duration::from_secs(1));
    }
    // A pane waiting for a frame at its size draws anyway at its deadline, and a pane with
    // pending local-echo predictions wakes to underline or expire them.
    let now = std::time::Instant::now();
    for term in s.terminals.values_mut() {
        if term.draw_anyway(now) {
            changed = true;
        } else if let Some(deadline) = term.draws_anyway_at() {
            tx.wake_after(deadline - now);
        }
    }
    if s.settings.terminal.local_echo != rex_rune::settings::terminal::LocalEcho::Off {
        let active = s
            .window_focused
            .then(|| s.focused_block())
            .flatten()
            .map(|id| s.term_key(&id));
        for (key, term) in &mut s.terminals {
            if Some(key) != active.as_ref() || s.panel.is_some() || term.search.is_some() {
                term.clear_local_echo();
                continue;
            }
            let (redraw, wake) = term.poll_local_echo(now);
            changed |= redraw;
            if let Some(time) = wake {
                tx.wake_after(time.saturating_duration_since(now));
            }
        }
    }
    changed
}

#[cfg(test)]
mod physical_input_tests;
#[cfg(test)]
mod present_mode_tests;
#[cfg(test)]
pub(crate) mod scratch;
#[cfg(test)]
mod tests;

pub(crate) fn placeholder() -> Workspace {
    unreachable!("App::init builds the workspace")
}

/// Hands this launch's link to a Rex Rune window already open for the same settings on this
/// display: true once one took it, and this launch has nothing more to do.
pub fn forward_link(options: &Options) -> bool {
    let Some(link) = &options.session_link else {
        return false;
    };
    let settings = options.config.clone().unwrap_or_else(Settings::path);
    let folder = platform::session_link::folder(&rex_rune::platform::dirs::runtime(), &settings);
    platform::session_link::forward(
        &folder,
        link,
        platform::session_link::activation_token().as_deref(),
    )
}

pub enum StartupNotice {
    Error(String),
    Info(String),
}

/// Runs the app until it quits, which ends the process (`exit`): Restart to finish hands the
/// installed binary to `restart` there. Returns only from a headless tooling run or an event
/// loop that ended without a quit or an error (`exit::after_run`, which never restarts). On a
/// startup or display error Rune's `App::run` prints the error and exits 1 itself: nothing
/// here runs after it and nothing restarts. `prepare_workspace` lets the native fixture seed a
/// completed update before the first frame.
pub fn run(
    mut options: Options,
    recovery_notice: Option<StartupNotice>,
    prepare_workspace: impl FnOnce(&mut Workspace) + 'static,
    restart: exit::Restart,
) -> anyhow::Result<()> {
    // Before settings are read: they are resolved against this platform's defaults.
    platform::keys::init();
    let (mut settings, path) = match &options.config {
        Some(path) => (Settings::load(path)?, path.clone()),
        None => Settings::load_default()?,
    };
    // A move from rex-linux or an update recovery that did not finish may have left this
    // person's settings behind: this is no first launch, so its appearance default is not a
    // new install's, and its notice never sits over the setup view (`end_first_run` below).
    let recovery_failed = matches!(recovery_notice, Some(StartupNotice::Error(_)));
    if recovery_failed && settings.fresh_install {
        settings.fresh_install = false;
        settings.match_system_appearance = false;
        settings.rebase(&["match_system_appearance"])?;
    }
    let size = options.startup_size(&settings);
    let transparent = workspace::transparent_window(&settings, options.background_opacity);
    let (family, fallbacks) = options.fonts(&settings);
    let fonts = fonts::launch(family, fallbacks);
    // Before any window exists: Rune keeps the first id it is given.
    rune::set_app_id(app_id(options.app_id.as_deref(), &mut std::io::stderr()));
    if let Err(error) = rune::set_app_icon(APP_ICON) {
        eprintln!("Could not load the Rex window icon: {error}");
    }
    Workspace::clean_up_download_leftovers();
    let rune_args = std::mem::take(&mut options.rune);
    let app = rune::App::new(AppSpec {
        min_size: Some((640., 480.)),
        fonts: fonts.files,
        families: fonts.families,
        setup: Some(|s: &mut Workspace, wake| {
            let images = rune::ImageCache::new(wake);
            s.logo = Some(images.load(APP_ICON));
            s.images = Some(images);
        }),
        on_key: Some(input::on_window_key),
        poll: Some(poll),
        ..AppSpec::new("Rex", size, placeholder, view)
    });
    let handle = app.handle();
    // Before the button layout's watch starts Rune's portal worker, so its first answer about
    // the desktop's light or dark preference reaches the window.
    let appearance_handle = handle.clone();
    platform::appearance::follow(move || appearance_handle.wake());
    // The window buttons Rex draws follow the desktop's layout, from the first answer on.
    let layout_handle = handle.clone();
    let _button_layout = platform::chrome::buttons::follow(move |layout| {
        layout_handle.update_if(move |s: &mut Workspace, _| {
            let changed = s.window_buttons != layout;
            s.window_buttons = layout;
            changed
        });
    });
    let terminal = fonts.terminal;
    let restart_request = exit::Target::default();
    let sounds = sounds::Sounds::default();
    let coord = if cfg!(test) {
        rex_rune::notify_coord::Coordinator::isolated()
    } else {
        rex_rune::notify_coord::Coordinator::runtime()
    };
    // Later launches with a `rex://session` link hand it to this window; a tooling run
    // (Rune's flags) and the test build take none.
    let links = if cfg!(test) || !rune_args.is_empty() {
        platform::session_link::Registration::default()
    } else {
        let folder = platform::session_link::folder(&rex_rune::platform::dirs::runtime(), &path);
        let link_handle = handle.clone();
        platform::session_link::listen(
            &folder,
            Box::new(move |link, token| session_link::deliver(&link_handle, link, token)),
        )
    };
    exit::arm(
        sounds.shutdown(),
        coord.clone(),
        links.clone(),
        restart_request.clone(),
        restart,
    );
    let mut app = app
        .init(move || {
            let mut workspace = Workspace::new(options, settings, path, handle, terminal);
            workspace.fonts.drawn_in(&fonts);
            workspace.restart = restart_request;
            workspace.sounds = sounds;
            workspace.notify_coord = coord;
            workspace.links.registration = links;
            workspace.sync_presence();
            workspace.font_catalog();
            workspace.check_compositing();
            if recovery_failed {
                workspace.end_first_run();
            }
            match recovery_notice {
                Some(StartupNotice::Error(notice)) => workspace.notify(notice),
                Some(StartupNotice::Info(notice)) => workspace.inform(notice),
                None => {}
            }
            prepare_workspace(&mut workspace);
            workspace
        })
        .args(rune_args)
        .chrome(platform::chrome::FRAME)
        .window_options(
            rune::WindowOptions::default()
                .borderless(platform::chrome::OWN_FRAME)
                .transparent(transparent)
                .min_size((640., 480.)),
        )
        .on_ime(input::on_ime)
        .srgb_blend(true);
    if let Some(titlebar) = platform::chrome::TITLEBAR {
        app = app.titlebar(titlebar);
    }
    if stats::FrameStats::enabled() {
        let mut frames = stats::FrameStats::default();
        app = app.on_frame_encoded(move |f| frames.record(f));
    }
    // A quit ends the process inside `run` (`exit`), and a startup or display error exits 1
    // inside it too. Only a headless run, or a loop that ended on its own, returns here.
    app.run();
    exit::after_run();
    Ok(())
}
