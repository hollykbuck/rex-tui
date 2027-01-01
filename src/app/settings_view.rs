//! Settings: a section list on the left and the chosen section's page on the right. Pages are
//! built from `settings_kit` (sections, cards, rows and their controls).
use super::settings_nav::{PAGE_INSET, header_height};
use super::{
    appearance::ChromeSlot,
    dialogs::modal_layer,
    panel::{Intent, SettingsSection},
    settings_kit::{
        INSET, NAV_WIDTH, PANEL_HEIGHT, PANEL_WIDTH, Segment, button, card, disclosure, footnote,
        page, row_frame, section, section_with_action, segment_width, segmented_fixed, select_row,
        select_row_with_notes, setting, setting_wide, stepper, theme_popup, unavailable,
    },
    theme::*,
    widgets::{Pill, glyph, offline_word},
    workspace::Workspace,
};
use rex_rune::settings::{
    NoticePosition, NotificationsConfig, PaneDensity, PaneHeader, TabPosition,
    interface::{CloseConfirm, InterfaceConfig, ToolbarBehavior, UndoClose},
    workspaces::MAX_WORKSPACES,
};
use rune::{El, KeyEvent, PointerButton, ScrollPos, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Switch;

/// The least space between the dialog and the toolbar above it, and the window's bottom edge.
const CLEARANCE: f32 = 12.;

/// The Pane headers choices, in the order the control lists them.
const PANE_HEADERS: [PaneHeader; 4] = [
    PaneHeader::Auto,
    PaneHeader::Always,
    PaneHeader::OnHover,
    PaneHeader::Hidden,
];

const TOOLBARS: [ToolbarBehavior; 3] = [
    ToolbarBehavior::Always,
    ToolbarBehavior::OnHover,
    ToolbarBehavior::Hidden,
];

/// The Close confirmation choices, in the order the control lists them.
const CLOSE_CONFIRMS: [CloseConfirm; 3] = [
    CloseConfirm::Always,
    CloseConfirm::IfProgram,
    CloseConfirm::Never,
];
const NO_UNDO_CLOSE_NOTE: &str = "Closes without undo are permanent.";
const IF_PROGRAM_CLOSE_NOTE: &str = "Best effort. Undo close can bring it back.";
const IF_PROGRAM_CLOSE_FOOTNOTE: &str = "If a program is running is a best-effort check. A \
     close goes ahead without asking only when every pane it ends shows its shell, with nothing \
     working or waiting for you. Undo close in Commands brings such a close back for up to 10 \
     minutes, whatever the Undo Close time limit. Floating layers always ask. So do servers \
     too old to hold a close that long.";
const UNDO_CLOSE_FOOTNOTE: &str = "Undo close in Commands reopens the last close while Rex still \
     holds it. Choosing the time needs Rex Server API 33 or later (Rex 1.0.2-preview.1 or \
     newer). Rex servers on API 20 to 32 hold a close for 1 minute unless this is Off, and \
     earlier servers cannot undo a close.";
/// Said under the limit unless the footnote above it already says so.
const SKIPPED_CLOSE_SENTENCE: &str = " A close that skipped its question under If a program is \
     running is held for 10 minutes, whatever this limit.";

fn pane_switch(
    key: &str,
    label: &str,
    on: bool,
    field: fn(&mut InterfaceConfig) -> &mut bool,
) -> El {
    Switch::new(on)
        .flat()
        .label(label.to_owned())
        .hide_label()
        .on_toggle(move |s: &mut Workspace| {
            let value = field(&mut s.settings.interface);
            *value = !*value;
            s.save();
        })
        .build(palette().kit())
        .key(key.to_owned())
}

fn appearance(s: &Workspace, percent: i32) -> El {
    const MATCH_SYSTEM: &str = "Match system appearance";
    const CUSTOM: &str = "Custom themes";
    let follow = s.settings.match_system_appearance;
    let picker = |slot, key, helper| {
        let (_, theme) = s.chrome_choice(slot);
        setting(slot.label(), helper, theme_popup(key, theme, slot))
    };
    let mut rows = vec![setting(
        MATCH_SYSTEM,
        "Switch between light and dark themes with the system.",
        Switch::new(follow)
            .flat()
            .label(MATCH_SYSTEM)
            .hide_label()
            .on_toggle_tx(Workspace::toggle_system_appearance)
            .build(palette().kit())
            .key("match-system-appearance"),
    )];
    if follow {
        super::settings_nav::index_row(
            ChromeSlot::Manual.label(),
            "Used when not matching the system.",
        );
        rows.push(picker(ChromeSlot::Light, "light-chrome-theme", ""));
        rows.push(picker(ChromeSlot::Dark, "dark-chrome-theme", ""));
    } else {
        for slot in [ChromeSlot::Light, ChromeSlot::Dark] {
            super::settings_nav::index_row(slot.label(), "Available when matching the system.");
        }
        rows.push(picker(
            ChromeSlot::Manual,
            "chrome-theme",
            "Terminals take the matching theme until you choose one.",
        ));
    }
    rows.push(setting(
        "Interface zoom",
        "Chrome and terminals together, from 70% to 150%.",
        row()
            .gap(8.)
            .center_y()
            .child(stepper(
                "zoom",
                format!("{percent}%"),
                |s, tx| s.change_ui_scale(-1, tx),
                |s, tx| s.change_ui_scale(1, tx),
            ))
            .child(if percent == 100 {
                unavailable("zoom-reset", "Reset", "Already at 100%")
            } else {
                button("zoom-reset", "Reset", Pill::Neutral, |s, tx| {
                    s.change_ui_scale(0, tx)
                })
            }),
    ));
    if super::platform::chrome::ROUND_WINDOW && s.own_frame {
        const LABEL: &str = "Rounded window corners";
        rows.push(setting(
            LABEL,
            "Square when maximized, full screen or tiled, and on X11 without a compositor.",
            Switch::new(s.settings.interface.rounded_window_corners)
                .flat()
                .label(LABEL)
                .hide_label()
                .on_toggle_tx(|s: &mut Workspace, tx: &mut Tx| {
                    let rounded = &mut s.settings.interface.rounded_window_corners;
                    *rounded = !*rounded;
                    tx.set_window_transparent(s.window_transparent());
                    s.check_compositing();
                    s.save();
                    tx.instant();
                })
                .build(palette().kit())
                .key("rounded-window-corners"),
        ));
    }
    if super::platform::chrome::TRANSLUCENT_WINDOW {
        const OPACITY: &str = "Background opacity";
        const CELLS: &str = "Background opacity for coloured cells";
        let percent = s.background_opacity_percent();
        let opaque = s.background_opacity_setting() >= 1.;
        rows.push(setting(
            OPACITY,
            "The window and terminal background. Opaque on X11 without a compositor.",
            row()
                .gap(8.)
                .center_y()
                .child(stepper(
                    "background-opacity",
                    format!("{percent}%"),
                    |s, tx| s.change_background_opacity(-1, tx),
                    |s, tx| s.change_background_opacity(1, tx),
                ))
                .child(if opaque {
                    unavailable("background-opacity-reset", "Reset", "Already at 100%")
                } else {
                    button(
                        "background-opacity-reset",
                        "Reset",
                        Pill::Neutral,
                        |s, tx| s.change_background_opacity(0, tx),
                    )
                }),
        ));
        const CELLS_HELP: &str = "Cells a program colours take it too; inverse video stays opaque.";
        if !opaque {
            rows.push(setting(
                CELLS,
                CELLS_HELP,
                Switch::new(s.settings.interface.background_opacity_cells)
                    .flat()
                    .label(CELLS)
                    .hide_label()
                    .on_toggle_tx(|s: &mut Workspace, tx: &mut Tx| {
                        let cells = &mut s.settings.interface.background_opacity_cells;
                        *cells = !*cells;
                        s.save();
                        tx.instant();
                    })
                    .build(palette().kit())
                    .key("background-opacity-cells"),
            ));
        } else {
            super::settings_nav::index_row(
                CELLS,
                "Available when Background opacity is below 100%.",
            );
        }
    }
    let dirs = rex_rune::platform::dirs::themes_dir_for(&s.settings_path);
    let folder = super::downloads::tilde_in(&dirs, Some(&rex_rune::platform::dirs::home()));
    let colour = rgb(if super::settings_nav::will_mark(CUSTOM) {
        ink()
    } else {
        muted_on_card_inset()
    });
    let note = super::settings_nav::row(CUSTOM, &folder, row().w_full().px(INSET).gap(5.))
        .child(text("Custom themes:").font(ui(11.5)).color(colour))
        .child(
            text(folder)
                .font(mono(11.))
                .color(colour)
                .grow(1.)
                .min_w(0.)
                .wrap_anywhere()
                .selectable(true),
        );
    section("Appearance", [card(rows), note])
}

fn interface(s: &Workspace) -> El {
    let palette = palette();
    let k = palette.kit();
    let percent = (s.settings.ui_scale * 100.).round() as i32;
    let densities = [
        Segment::new("Comfortable").icon(&PANES_APART),
        Segment::new("Compact").icon(&PANES_JOINED),
    ];
    let positions = [
        Segment::new("Top").icon(&TABS_TOP),
        Segment::new("Sidebar").icon(&SIDEBAR),
        Segment::new("By state").icon(&BY_STATE),
    ];
    let each = segment_width(densities.iter().chain(&positions));
    let corner = match s.settings.notice_position {
        NoticePosition::TopRight => 0,
        NoticePosition::BottomRight => 1,
    };
    page([
        appearance(s, percent),
        section(
            "Toolbar",
            [
                card([
                    select_row(
                        "toolbar-behavior",
                        "Toolbar visibility",
                        if s.unified_title {
                            "Show on hover and Hidden keep only a title strip beside the window's \
                             buttons, and in full screen give its row to the terminals."
                        } else {
                            "Show on hover and Hidden give its row to the terminals."
                        },
                        &["Always show", "Show on hover", "Hidden"],
                        TOOLBARS
                            .iter()
                            .position(|t| *t == s.settings.interface.toolbar)
                            .unwrap_or_default(),
                        |s, i, tx| s.set_toolbar(TOOLBARS[i.min(TOOLBARS.len() - 1)], tx),
                    ),
                    setting(
                        "Hide toolbar buttons",
                        "Use Commands or keyboard shortcuts.",
                        Switch::new(s.settings.interface.hide_toolbar_buttons)
                            .flat()
                            .label("Hide toolbar buttons")
                            .hide_label()
                            .on_toggle(|s: &mut Workspace| {
                                s.settings.interface.hide_toolbar_buttons =
                                    !s.settings.interface.hide_toolbar_buttons;
                                s.reveal_tab_again = true;
                                s.save();
                            })
                            .build(k)
                            .key("hide-toolbar-buttons"),
                    ),
                ]),
                {
                    let keys =
                        s.shortcut_detail(super::toolbar_reveal::TOGGLE, &serde_json::Value::Null);
                    let reveal = if keys.is_empty() {
                        "Reveal toolbar, in Commands,".to_owned()
                    } else {
                        format!("Reveal toolbar ({keys}, and in Commands)")
                    };
                    footnote(format!("{reveal} floats the toolbar until run again. Window-manager Move and Close still work."))
                        .key("toolbar-reveal-note")
                },
            ],
        ),
        section(
            "Panes",
            [
                card([
                    setting_wide(
                        "Pane density",
                        "Compact joins panes edge to edge, with no gaps.",
                        segmented_fixed(
                            "pane-density",
                            each * 2.,
                            &densities,
                            Some(usize::from(s.settings.pane_density == PaneDensity::Compact)),
                            |s, i, tx| {
                                s.settings.pane_density =
                                    [PaneDensity::Comfortable, PaneDensity::Compact][i];
                                s.save();
                                tx.instant();
                            },
                        ),
                    ),
                    select_row(
                        "pane-header",
                        "Pane headers",
                        "Auto uses a row in Comfortable or shares a wide slot header.",
                        &["Auto", "Always", "On hover", "Hidden"],
                        PANE_HEADERS
                            .iter()
                            .position(|h| *h == s.settings.pane_header)
                            .unwrap_or_default(),
                        |s, i, tx| {
                            s.settings.pane_header = PANE_HEADERS[i.min(PANE_HEADERS.len() - 1)];
                            // A header that was brought out by hand goes back with the old choice.
                            s.header_reveal = Default::default();
                            s.save();
                            tx.instant();
                        },
                    ),
                    select_row(
                        "active-pane-outline",
                        "Active pane outline",
                        "Auto follows density. A single edge-to-edge pane has no outline.",
                        &["Auto", "On", "Off"],
                        match s.settings.interface.highlight_active_pane {
                            None => 0,
                            Some(true) => 1,
                            Some(false) => 2,
                        },
                        |s, i, tx| {
                            s.settings.interface.highlight_active_pane = match i {
                                1 => Some(true),
                                2 => Some(false),
                                _ => None,
                            };
                            s.save();
                            tx.instant();
                        },
                    ),
                    setting(
                        "Fade inactive pane headers",
                        "For panes without the keyboard.",
                        pane_switch(
                            "fade-inactive-headers",
                            "Fade inactive pane headers",
                            s.settings.interface.fade_inactive_pane_headers,
                            |i| &mut i.fade_inactive_pane_headers,
                        ),
                    ),
                    setting(
                        "Fade headers in inactive windows",
                        "While this window is not focused.",
                        pane_switch(
                            "fade-headers-inactive-window",
                            "Fade headers in inactive windows",
                            s.settings.interface.fade_pane_headers_in_inactive_window,
                            |i| &mut i.fade_pane_headers_in_inactive_window,
                        ),
                    ),
                    setting(
                        "Fade inactive panes",
                        "Dims the terminals of panes without the keyboard.",
                        pane_switch(
                            "fade-inactive-panes",
                            "Fade inactive panes",
                            s.settings.interface.fade_inactive_panes,
                            |i| &mut i.fade_inactive_panes,
                        ),
                    ),
                    setting(
                        "Focus follows mouse",
                        "Move the pointer into a pane to focus it.",
                        pane_switch(
                            "focus-follows-mouse",
                            "Focus follows mouse",
                            s.settings.interface.focus_follows_mouse,
                            |i| &mut i.focus_follows_mouse,
                        ),
                    ),
                ]),
                footnote(
                    "Header fading changes only names and available buttons. Fade inactive panes also lays a veil over those panes' terminals, and changes nothing they draw. Activity, progress and exceptions stay at full strength.",
                ),
            ],
        ),
        section(
            "Sidebar and tabs",
            [card([
                setting(
                    "Session sidebar",
                    "Hosts and their sessions beside the terminals.",
                    Switch::new(s.sidebar.is_open())
                        .flat()
                        .label("Show session sidebar")
                        .hide_label()
                        .on_toggle_tx(|s: &mut Workspace, tx: &mut Tx| {
                            s.perform(Intent::Sidebar, tx)
                        })
                        .build(k)
                        .key("sidebar-switch"),
                ),
                setting_wide(
                    "Tab position",
                    "Sidebar and By state show tabs in the toolbar when the sidebar is closed.",
                    segmented_fixed(
                        "tab-position",
                        (3. * each).min(row_room(s)),
                        &positions,
                        Some(s.settings.tab_position() as usize),
                        |s, i, _| {
                            s.set_tab_position(
                                [TabPosition::Top, TabPosition::Sidebar, TabPosition::ByState][i],
                            )
                        },
                    ),
                ),
                setting(
                    "Show tab icons",
                    "0–5 distinct programs; focused pane first.",
                    stepper(
                        "tab-icons",
                        s.settings.interface.tab_icon_count.to_string(),
                        |s, _| s.step_tab_icons(-1),
                        |s, _| s.step_tab_icons(1),
                    ),
                ),
                select_row(
                    "tab-icon-color",
                    "Use colour for tab icons",
                    if s.settings.interface.tab_icon_count == 0 {
                        "No icons are shown while Show tab icons is 0."
                    } else {
                        "Active pane colours only its first icon in the tab on screen."
                    },
                    &["Always", "Active pane", "Active tab", "Never"],
                    match s.settings.interface.tab_icon_color {
                        rex_rune::settings::interface::TabIconColor::Always => 0,
                        rex_rune::settings::interface::TabIconColor::ActivePane => 1,
                        rex_rune::settings::interface::TabIconColor::ActiveTab => 2,
                        rex_rune::settings::interface::TabIconColor::Never => 3,
                    },
                    |s, i, _| {
                        use rex_rune::settings::interface::TabIconColor;
                        s.settings.interface.tab_icon_color = [
                            TabIconColor::Always,
                            TabIconColor::ActivePane,
                            TabIconColor::ActiveTab,
                            TabIconColor::Never,
                        ][i];
                        s.save();
                    },
                ),
                super::tab_icons::preview(s),
                setting(
                    "Tabs fill available space",
                    "Horizontal tabs share the available width.",
                    Switch::new(s.settings.interface.tabs_fill_available_space)
                        .flat()
                        .label("Tabs fill available space")
                        .hide_label()
                        .on_toggle(|s: &mut Workspace| {
                            s.settings.interface.tabs_fill_available_space =
                                !s.settings.interface.tabs_fill_available_space;
                            s.reveal_tab_again = true;
                            s.save();
                        })
                        .build(k)
                        .key("tabs-fill"),
                ),
                setting(
                    "Number tabs",
                    "Each tab's position, as Go to tab counts it.",
                    Switch::new(s.settings.interface.tab_numbers)
                        .flat()
                        .label("Number tabs")
                        .hide_label()
                        .on_toggle(|s: &mut Workspace| {
                            s.settings.interface.tab_numbers = !s.settings.interface.tab_numbers;
                            s.reveal_tab_again = true;
                            s.save();
                        })
                        .build(k)
                        .key("tab-numbers"),
                ),
            ])],
        ),
        section(
            "Prompts",
            [card([setting(
                "Prompt cool-down",
                "Wait 10 s before another question can open after you cancel one.",
                Switch::new(s.settings.prompt_cancel_cooldown)
                    .flat()
                    .label("Prompt cool-down")
                    .hide_label()
                    .on_toggle(|s: &mut Workspace| {
                        s.settings.prompt_cancel_cooldown = !s.settings.prompt_cancel_cooldown;
                        if !s.settings.prompt_cancel_cooldown {
                            s.prompts.cooldowns.clear();
                        }
                        s.save();
                    })
                    .build(k)
                    .key("prompt-cool-down"),
            )])],
        ),
        section(
            "Closing",
            [card([
                select_row_with_notes(
                    "close-confirm",
                    "Ask before closing",
                    match s.settings.interface.close_confirm {
                        CloseConfirm::Always => "Panes, tabs, sessions and floating layers.",
                        CloseConfirm::IfProgram => {
                            "Unless every pane that closes is an idle shell."
                        }
                        CloseConfirm::Never => NO_UNDO_CLOSE_NOTE,
                    },
                    &["Always", "If a program is running", "Never"],
                    &[None, Some(IF_PROGRAM_CLOSE_NOTE), Some(NO_UNDO_CLOSE_NOTE)],
                    CLOSE_CONFIRMS
                        .iter()
                        .position(|c| *c == s.settings.interface.close_confirm)
                        .unwrap_or_default(),
                    |s, i, _| {
                        s.settings.interface.close_confirm =
                            CLOSE_CONFIRMS[i.min(CLOSE_CONFIRMS.len() - 1)];
                        s.save();
                    },
                ),
                select_row(
                    "undo-close",
                    "Undo Close time limit",
                    if s.settings.interface.undo_close == UndoClose::Off {
                        "Closed programs end right away."
                    } else {
                        "Closed programs keep running until the time is up."
                    },
                    &UndoClose::ALL.map(UndoClose::name),
                    UndoClose::ALL
                        .iter()
                        .position(|limit| *limit == s.settings.interface.undo_close)
                        .unwrap_or_default(),
                    |s, i, _| {
                        s.settings.interface.undo_close =
                            UndoClose::ALL[i.min(UndoClose::ALL.len() - 1)];
                        s.save();
                    },
                ),
            ])]
            .into_iter()
            .chain(
                (s.settings.interface.close_confirm == CloseConfirm::IfProgram)
                    .then(|| footnote(IF_PROGRAM_CLOSE_FOOTNOTE).key("close-confirm-footnote")),
            )
            .chain([footnote(
                // The footnote above already says how long a skipped question is held.
                if s.settings.interface.close_confirm == CloseConfirm::IfProgram {
                    UNDO_CLOSE_FOOTNOTE.to_owned()
                } else {
                    format!("{UNDO_CLOSE_FOOTNOTE}{SKIPPED_CLOSE_SENTENCE}")
                },
            )
            .key("undo-close-footnote")]),
        ),
        section(
            "Downloads",
            [card([disclosure(
                s,
                "download-folder",
                "Download folder",
                "Where Download file… saves.",
                &super::downloads::folder_text(
                    &s.download_folder(),
                    super::downloads::FOLDER_CHARS,
                ),
                |s, tx| s.perform(Intent::DownloadFolder, tx),
            )])],
        ),
        section(
            "Notices",
            [card([select_row(
                "notice-position",
                "Position",
                "Where in-app notices appear.",
                &["Top right", "Bottom right"],
                corner,
                |s, i, _| {
                    s.set_notice_position(if i == 0 {
                        NoticePosition::TopRight
                    } else {
                        NoticePosition::BottomRight
                    })
                },
            )])],
        ),
    ])
}

/// Where a notification switch keeps its value.
type Field = fn(&mut NotificationsConfig) -> &mut bool;

/// A switch for one notification preference, saved as soon as it flips.
fn notify_switch(key: &str, label: &str, on: bool, disabled: bool, field: Field) -> El {
    Switch::new(on)
        .flat()
        .label(label.to_owned())
        .hide_label()
        .disabled(disabled)
        .on_toggle(move |s: &mut Workspace| {
            let value = field(&mut s.settings.notifications);
            *value = !*value;
            if !s.settings.notifications.play_sounds {
                s.sound_request(super::sounds::Request::Cancel);
            }
            s.save();
        })
        .build(palette().kit())
        .key(key.to_owned())
}

fn notifications(s: &Workspace) -> El {
    use super::notify::{Command, Service, TestResult};
    use super::platform::notify::{SERVICE_DETAIL, SERVICE_SECTION, TEST_FOOTNOTE};
    use super::settings_kit::{ChipTone, state_chip};
    let health = &s.notification_health;
    let (status, tone) = match &health.service {
        Service::Unchecked => ("Not checked yet", ChipTone::Off),
        Service::Available => ("Available", ChipTone::Good),
        Service::NotFound => ("Not found", ChipTone::Attention),
        Service::Unreachable(_) => ("Unreachable", ChipTone::Attention),
        Service::Rejected => ("Rejected", ChipTone::Attention),
        Service::Unavailable(_) => ("Unavailable", ChipTone::Attention),
    };
    // A platform that cannot post says why in the row itself: a bare macOS executable and
    // a withheld permission are things the person acts on, not tooltips.
    let service_detail = match &health.service {
        Service::Unavailable(reason) => reason.clone(),
        _ => SERVICE_DETAIL.to_owned(),
    };
    let test = match &health.test {
        TestResult::None => "No test sent yet.".to_owned(),
        TestResult::Sending => "Sending test…".to_owned(),
        TestResult::Sent => "Last test: sent to the service.".to_owned(),
        TestResult::Failed(reason) => format!("Last test failed: {reason}."),
    };
    let n = &s.settings.notifications;
    let off = !n.system_notifications;
    let states: [(&str, &str, &str, bool, Field); 4] = [
        (
            "notify-blocked",
            "Needs you",
            "Waiting for approval, an answer or a sign-in.",
            n.blocked,
            |n| &mut n.blocked,
        ),
        ("notify-error", "Fails", "Reports an error.", n.error, |n| {
            &mut n.error
        }),
        (
            "notify-done",
            "Finishes",
            "Stops working, or reports that it's done.",
            n.done,
            |n| &mut n.done,
        ),
        (
            "notify-working",
            "Starts working",
            "Begins running or reports progress.",
            n.working,
            |n| &mut n.working,
        ),
    ];
    page([
        section(
            "",
            [card([
                setting(
                    "Activity in tabs",
                    "A word on a tab that needs you, failed, or finished while you were away.",
                    notify_switch(
                        "notify-tabs",
                        "Show activity in tabs",
                        n.show_in_tabs,
                        false,
                        |n| &mut n.show_in_tabs,
                    ),
                ),
                setting(
                    "Working in tabs",
                    "A muted Working word on tabs, sidebar rows and the session switcher while a \
                     program reports it is working (tabs with a progress bar keep the bar alone). \
                     Needs Activity in tabs.",
                    notify_switch(
                        "notify-working-tabs",
                        "Show working in tabs",
                        n.show_working_in_tabs,
                        !n.show_in_tabs,
                        |n| &mut n.show_working_in_tabs,
                    ),
                ),
                setting(
                    "Desktop notifications",
                    "For tabs you aren't looking at. Clicking one shows its tab.",
                    notify_switch(
                        "notify-system",
                        "Desktop notifications",
                        n.system_notifications,
                        false,
                        |n| &mut n.system_notifications,
                    ),
                ),
                setting_wide(
                    "Play sounds",
                    s.sound_health.text(),
                    row()
                        .gap(8.)
                        .center_y()
                        .children((!s.sound_health.available()).then(|| {
                            state_chip(
                                "sound-health",
                                "Unavailable",
                                ChipTone::Attention,
                                s.sound_health.text(),
                            )
                        }))
                        .child(if s.sound_health.available() {
                            button("sound-test", "Play", Pill::Neutral, |s, _| {
                                s.sound_request(super::sounds::Request::Test)
                            })
                        } else {
                            unavailable("sound-test", "Play", s.sound_health.text())
                        })
                        .child(notify_switch(
                            "notify-sounds",
                            "Play sounds",
                            n.play_sounds,
                            false,
                            |n| &mut n.play_sounds,
                        )),
                ),
            ])],
        ),
        section(
            "Notify when a program",
            [card(states.into_iter().map(
                |(key, label, detail, on, field)| {
                    let disabled = off && (key == "notify-working" || !n.play_sounds);
                    setting(
                        label,
                        detail,
                        notify_switch(key, label, on, disabled, field),
                    )
                },
            ))],
        ),
        section(
            "Programs",
            [card([setting(
                "Messages from programs",
                "Notifications programs send themselves with OSC 9 or OSC 777.",
                notify_switch(
                    "notify-messages",
                    "Messages from programs",
                    n.program_messages,
                    off,
                    |n| &mut n.program_messages,
                ),
            )])],
        ),
        section(
            SERVICE_SECTION,
            [
                card([
                    setting(
                        "Notification service",
                        &service_detail,
                        state_chip("notification-health", status, tone, health.service.reason()),
                    ),
                    setting(
                        "Send test notification",
                        &test,
                        row()
                            .gap(6.)
                            .center_y()
                            .children(matches!(health.test, TestResult::Failed(_)).then(|| {
                                state_chip(
                                    "notification-test-failed",
                                    "Failed",
                                    ChipTone::Attention,
                                    &test,
                                )
                            }))
                            .child(button(
                                "notification-test",
                                "Send test",
                                Pill::Neutral,
                                |s, _| {
                                    s.notification_command(Command::Test);
                                },
                            )),
                    ),
                ]),
                footnote(TEST_FOOTNOTE),
            ],
        ),
    ])
}

fn terminal(s: &Workspace) -> El {
    super::terminal_page::terminal(s)
}

fn host_card(s: &Workspace, i: usize, last: bool) -> El {
    let host = &s.settings.hosts[i];
    let managed = s.is_shared_managed(i);
    let blocked = s.shared_write_blocked(i);
    let shared_record = s.shared_host_record(i);
    let connected = s.hosts.get(i).is_some_and(|h| h.model.connected);
    let mut actions = row().gap(6.).center_y();
    // Quiet when healthy: only trouble gets words, beside the action that fixes it.
    if !connected {
        actions = actions
            .child(
                text(offline_word(&s.hosts[i].model, "Offline"))
                    .key(format!("host-offline:{i}"))
                    .help(s.hosts[i].model.status_line())
                    .font(medium(12.))
                    .color(rgb(warning_on_tint())),
            )
            .child(button(
                &format!("host-retry:{i}"),
                "Retry",
                Pill::Warning,
                move |s, tx| s.perform(Intent::RetryHost(i), tx),
            ));
    }
    actions = actions.child(if let Some(reason) = &blocked {
        unavailable(&format!("host-edit:{i}"), "Edit…", reason)
    } else {
        button(
            &format!("host-edit:{i}"),
            "Edit…",
            Pill::Neutral,
            move |s, tx| s.perform(Intent::EditHost(i), tx),
        )
    });
    actions = actions.child(if let Some(reason) = &blocked {
        unavailable(&format!("host-remove:{i}"), "Remove…", reason)
    } else if last {
        unavailable(
            &format!("host-remove:{i}"),
            "Remove…",
            "The workspace needs at least one host",
        )
    } else {
        button(
            &format!("host-remove:{i}"),
            "Remove…",
            Pill::Danger,
            move |s, tx| s.perform(Intent::RemoveHost(i), tx),
        )
    });
    let mut address = row().gap(6.).center_y().min_w(0.).child(
        text(host.endpoint.clone())
            .font(mono(11.))
            .color(rgb(muted_on_card_inset()))
            .truncate()
            .selectable(true),
    );
    if let Some(shell) = &host.shell {
        address = address.child(
            text(format!("· {shell}"))
                .font(mono(11.))
                .color(rgb(muted_on_card_inset())),
        );
    }
    let mut header_info = col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        .child(
            text(host.label.clone())
                .font(medium(13.))
                .color(rgb(ink()))
                .truncate(),
        )
        .child(address);
    if managed {
        let provenance = match shared_record.and_then(|r| r.source.as_deref()) {
            Some(src) => format!("Shared via rex hosts · Declared in {src} (read-only)"),
            None => match &blocked {
                Some(reason) => format!("Shared via rex hosts · {reason}"),
                None => "Shared via rex hosts".to_owned(),
            },
        };
        header_info = header_info.child(
            text(provenance)
                .font(ui(11.))
                .color(rgb(muted_on_card_inset()))
                .truncate()
                .key(format!("host-shared:{i}")),
        );
    }
    let mut rows = vec![
        row_frame(true)
            .key(format!("host-row:{i}"))
            .gap(12.)
            .child(glyph(s.host_icon(i), 16., rgb(muted_on_card_inset())))
            .child(header_info)
            .child(actions),
    ];
    if managed {
        let shell_detail = match &host.shell {
            Some(shell) => format!("Local preference: {shell}."),
            None => "Server default. Local preference for new terminals on this host.".into(),
        };
        rows.push(setting(
            "Default shell",
            &shell_detail,
            button(
                &format!("host-shell-btn:{i}"),
                "Shell…",
                Pill::Neutral,
                move |s, tx| s.perform(Intent::HostShell(i), tx),
            ),
        ));
    }
    rows.push(setting(
        "Remote control",
        if super::platform::open::URL_SUPPORTED {
            "Let rex commands and other clients on this host change the view, mute tabs, and open web links on this computer."
        } else {
            "Let rex do and other clients on this host change the view and mute tabs in this window."
        },
        Switch::new(host.remote_control)
            .flat()
            .label(format!("Remote control for {}", host.label))
            .hide_label()
            .on_toggle(move |s: &mut Workspace| s.toggle_remote_control(i))
            .build(palette().kit())
            .key(format!("remote-control:{i}")),
    ));
    rows.push(setting(
        "Allow script prompts",
        "Let Lua scripts and rex.ui actions on this host ask questions in this window.",
        Switch::new(host.prompts)
            .flat()
            .label(format!("Allow script prompts for {}", host.label))
            .hide_label()
            .on_toggle_tx(move |s: &mut Workspace, tx: &mut Tx| s.toggle_host_prompts(i, Some(tx)))
            .build(palette().kit())
            .key(format!("host-prompts:{i}")),
    ));
    card(rows)
}

fn hosts(s: &Workspace) -> El {
    let last = s.settings.hosts.len() == 1;
    let cards = (0..s.settings.hosts.len()).map(|i| host_card(s, i, last));
    let add = button(
        "settings-add-host",
        "Add host…",
        Pill::Neutral,
        |s, tx| s.perform(Intent::AddHost, tx),
    );
    let mut sections = vec![
        section_with_action("Hosts", Some(add), cards.chain([footnote(
            "Removing a local host only stops this app connecting to it; removing a shared host also removes it from Rex's shared host list. Sessions keep running.",
        )])),
        super::shared_hosts::section(s),
    ];
    sections.extend(super::ssh_agent::section(s));
    sections.push(section(
        "This client",
        [card([disclosure(
            s,
            "client-label",
            "Client label",
            "Its name on every host. Takes effect when you reopen the app.",
            &s.settings.client_label(),
            |s, tx| s.perform(Intent::ClientLabel, tx),
        )])],
    ));
    page(sections)
}

pub(super) const MULTI_SERVER: &str = "Multi-server workspaces";

fn experimental(s: &Workspace) -> El {
    let banner = row()
        .key("experimental-banner")
        .w_full()
        .px(INSET)
        .py(10.)
        .gap(8.)
        .center_y()
        .radius(CARD_RADIUS)
        .continuous_corners()
        .fill(rgb(warning()).alpha(0.08))
        .border(1., rgb(warning()).alpha(0.24))
        .child(glyph(
            super::settings_shell::section_icon(SettingsSection::Experimental),
            15.,
            rgb(warning()),
        ))
        .child(
            text("Early previews that may change")
                .font(medium(12.))
                .color(rgb(ink()))
                .wrap()
                .shrink(),
        );
    let create = if !s.multi_server_enabled() {
        unavailable(
            "experimental-new-workspace",
            "New workspace",
            "Turn on Multi-server workspaces first.",
        )
    } else if s.settings.workspaces.len() >= MAX_WORKSPACES {
        unavailable(
            "experimental-new-workspace",
            "New workspace",
            super::slots::workspaces::LIMIT_NOTICE,
        )
    } else {
        button(
            "experimental-new-workspace",
            "New workspace",
            Pill::Neutral,
            Workspace::new_workspace_from_settings,
        )
    };
    page([
        banner,
        section(
            "Workspaces",
            [
                card([setting(
                    MULTI_SERVER,
                    "Group sessions and tabs from different Rex servers into named workspaces, side by side in one window. Takes effect right away, no restart needed.",
                    Switch::new(s.multi_server_enabled())
                        .flat()
                        .label(MULTI_SERVER)
                        .hide_label()
                        .on_toggle_tx(Workspace::toggle_multi_server_workspaces)
                        .build(palette().kit())
                        .key("experimental-multi-server-workspaces"),
                ), row_frame(false).justify_end().child(create)]),
                col().w_full().gap(6.).px(INSET).children([
                    ("create", "1. Create a workspace", "In the sidebar, press + beside Workspaces."),
                    ("add", "2. Add sessions and tabs", "Drag a session or tab from the sidebar onto the workspace, or right-click it and choose Open in split. A workspace holds up to four."),
                    ("back", "3. Return to one server", "Click any server or session in the sidebar. Your workspaces stay in the sidebar until you delete them."),
                ].map(|(key, title, detail)| col().key(format!("experimental-howto-{key}")).gap(2.)
                    .child(text(title).font(medium(13.)).color(rgb(ink())))
                    .child(text(detail).font(ui(11.5)).color(rgb(muted_on_card_inset())).wrap()))),
                footnote(
                    "Turning this off closes nothing on any server. Saved workspaces and pinned tabs stay on disk and return when you turn it on again. Server splits (rex split) stay inside each slot.",
                ),
            ],
        ),
    ])
}

/// The headings of the Shortcuts page, in order. Every action's `category()` is one of them
/// (a test checks), and an action this client does not know is listed under Server.
pub(super) const SHORTCUT_CATEGORIES: [&str; 6] = [
    "Navigate",
    "Create and close",
    "Panes",
    "Text and view",
    "Interface",
    "Server",
];

/// Build only the page content. Search reads these same labelled Settings-kit rows.
pub(super) fn body(s: &Workspace, page: super::settings_nav::Page) -> El {
    let section = match page {
        super::settings_nav::Page::Section(section) => section,
        super::settings_nav::Page::Sub(super::settings_nav::SubPage::AdvancedFont) => {
            return super::font_page::advanced(s);
        }
    };
    match section {
        SettingsSection::Server => super::server_page::section(s),
        SettingsSection::Interface => interface(s),
        SettingsSection::Terminal => terminal(s),
        SettingsSection::Notifications => notifications(s),
        SettingsSection::Integrations => super::integrations::section(s),
        SettingsSection::Hosts => hosts(s),
        SettingsSection::Shortcuts => super::shortcuts_page::page(s),
        SettingsSection::Updates => super::updates::section(s),
        SettingsSection::About => super::about::section(s),
        SettingsSection::Experimental => experimental(s),
    }
}

fn widths(window: f32) -> (f32, f32) {
    let width = PANEL_WIDTH.min(window * 0.92);
    (width, NAV_WIDTH.min(width * 0.3))
}

pub(super) fn page_width(s: &Workspace) -> f32 {
    let (width, nav_width) = widths(s.viewport[0] / s.ui_scale());
    width - nav_width - 1.
}

fn row_room(s: &Workspace) -> f32 {
    page_width(s) - 2. * (PAGE_INSET + INSET)
}

/// The dialog's surface: the section list, and the page under its header. The page scrolls
/// with a fade at whichever edge hides content and a thumb while there is more than fits.
fn surface(s: &Workspace, viewport: [f32; 2]) -> El {
    let section = s.settings_page();
    let body = super::settings_nav::draw(s, section);
    let (width, nav_width) = widths(viewport[0]);
    // Under the toolbar, which stays whole above it, with a margin at both ends.
    let height = PANEL_HEIGHT
        .min((viewport[1] - super::toolbar_reveal::row_height(s) - 2. * CLEARANCE).max(0.));
    let pinned = (section == SettingsSection::Shortcuts)
        .then(|| super::shortcuts_page::filter_field(s, PAGE_INSET));
    let above = header_height(height)
        + pinned
            .as_ref()
            .map_or(0., |_| super::shortcuts_page::FILTER);
    let (page_width, page_height) = (width - nav_width - 1., height - above);
    let thumb = s.settings_fx.thumb.clone();
    let offset = s.settings_nav.offset();
    let header_line = rune::Live::new(if offset.get() > 0. { 1. } else { 0. });
    let line = header_line.clone();
    let scroller = col()
        .key(format!("settings-scroll:{}", section.key()))
        .grow(1.)
        .min_h(0.)
        .w_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_edge_fade(if pinned.is_some() { 10. } else { 16. })
        .on_scroll_offset(move |at: ScrollPos| {
            offset.set(at.offset[1]);
            line.set(if at.offset[1] > 0. { 1. } else { 0. });
            let hidden = at.max[1];
            if hidden < 1. {
                thumb.set([0.; 4]);
                return;
            }
            let length = (page_height * page_height / (page_height + hidden)).max(24.);
            let top = at.offset[1] / hidden * (page_height - length - 8.);
            thumb.set([page_width - 7., top + 4., 4., length]);
        })
        .child(body.px(PAGE_INSET).pt(2.).pb(24.));
    let content = col()
        .grow(1.)
        .min_w(0.)
        .h_full()
        .child(super::settings_shell::header(
            s,
            section,
            height,
            &header_line,
        ))
        .children(pinned)
        .child(
            col()
                .grow(1.)
                .min_h(0.)
                .w_full()
                .child(scroller)
                .child(s.settings_fx.thumb_el()),
        );
    let frame = row()
        .key("settings-frame")
        .w_full()
        .h_full()
        .pointer_buttons([PointerButton::Back, PointerButton::Forward])
        .preserve_focus_on_press(true)
        .on_press(|s: &mut Workspace, tx: &mut Tx| {
            let direction = match tx.button() {
                PointerButton::Back => -1,
                PointerButton::Forward => 1,
                _ => return,
            };
            s.settings_history(direction, tx);
        })
        .child(super::settings_shell::sidebar(s, nav_width, height))
        .child(el().w(1.).h_full().fill(border_subtle()))
        .child(content);
    row()
        .w(width)
        .h(height)
        .on_key(|s: &mut Workspace, ev: &KeyEvent, tx: &mut Tx| s.settings_key(ev, tx))
        .child(frame)
}

pub fn settings(s: &Workspace, viewport: [f32; 2]) -> El {
    modal_layer(
        s,
        surface(s, viewport),
        false,
        super::toolbar_reveal::row_height(s),
    )
}

/// Settings under a list opened from one of its controls: drawn where it was, taking no input.
pub fn settings_under(s: &Workspace, viewport: [f32; 2]) -> El {
    modal_layer(
        s,
        surface(s, viewport),
        true,
        super::toolbar_reveal::row_height(s),
    )
}
