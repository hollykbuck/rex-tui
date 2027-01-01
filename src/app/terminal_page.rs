//! Terminal display and selection settings. Previews reuse the real grid renderer.
use super::widgets::Pill;
use super::{
    panel::Intent,
    settings_kit::{
        ChipTone, button, card, disclosure, footnote, page, preview_well, row_frame, section,
        select_row, setting, state_chip, stepper, value_popup,
    },
    term::{
        self,
        preview::{Run, Sample, plain},
    },
    theme::*,
    workspace::Workspace,
};
use rex_rune::settings::terminal::{
    ClipboardReadAccess, CursorBlink, CursorStyle, LocalEcho, OptionKey, SelectionColor,
    TerminalConfig,
};
use rune::{El, TextStyle, Tx, col, row, text};

/// What the previews draw in: the colours panes draw in now, and the terminal's default
/// text, cursor and a few of its palette's colours.
pub(super) struct Inks {
    colors: term::TermColors,
    text: u32,
    cursor: u32,
    /// The prompt's directory, its branch, and a warning: ANSI blue, magenta and yellow of
    /// the declared theme, or the chrome's nearest tokens when it names none.
    path: u32,
    branch: u32,
    caution: u32,
}

impl Inks {
    pub(super) fn of(s: &Workspace) -> Self {
        let theme = s.term_theme.as_ref();
        let ansi = |index: u8, otherwise: u32| {
            theme
                .and_then(|t| t.palette.iter().find(|(i, _)| *i == index))
                .map_or(otherwise, |(_, color)| *color)
        };
        let text = theme.and_then(|t| t.foreground).unwrap_or(ink());
        Self {
            colors: s
                .term_colors()
                .with_transparent_cell_bg(false)
                .with_translucent_window(false),
            text,
            cursor: theme.and_then(|t| t.cursor).unwrap_or(text),
            path: ansi(4, accent()),
            branch: ansi(5, accent2()),
            caution: ansi(3, warning()),
        }
    }

    fn sample<'a>(&self, lines: Vec<Vec<Run<'a>>>) -> Sample<'a> {
        Sample {
            lines,
            text: self.text,
            cursor_color: self.cursor,
            ..Sample::default()
        }
    }
}

/// A preview well showing `sample` as the terminals set their text now.
pub(super) fn preview(
    s: &Workspace,
    key: &str,
    label: &str,
    inks: &Inks,
    sample: &Sample<'_>,
) -> El {
    let m = s.metrics();
    let (_, height) = term::preview::size(sample, &m);
    preview_well(
        key,
        label,
        inks.colors.background,
        height,
        term::preview::sample(&format!("{key}-sample"), sample, &m, &inks.colors),
    )
}

/// A switch for one of the terminal settings, saved as soon as it flips.
fn toggle(key: &str, label: &str, on: bool, field: fn(&mut TerminalConfig) -> &mut bool) -> El {
    rune_kit::Switch::new(on)
        .flat()
        .label(label.to_owned())
        .hide_label()
        .on_toggle(move |s: &mut Workspace| {
            let value = field(&mut s.settings.terminal);
            *value = !*value;
            s.save();
        })
        .build(palette().kit())
        .key(key.to_owned())
}

/// Regular, bold and italic text, as a build's output has them.
pub(super) fn typography_sample(inks: &Inks) -> Sample<'static> {
    inks.sample(vec![
        vec![
            plain("~/rex ").color(inks.path),
            plain("main ").color(inks.branch),
            plain("$ cargo build && cargo test"),
        ],
        vec![
            plain("warning").color(inks.caution).bold(),
            plain(": unused variable: `frame`"),
        ],
        vec![
            plain("Finished").bold(),
            plain(" dev profile "),
            plain("(1.24 s)").italic(),
        ],
    ])
}

fn cursor(s: &Workspace, inks: &Inks) -> El {
    let config = &s.settings.terminal;
    let mut sample = inks.sample(vec![vec![plain("~/rex ").color(inks.path), plain("$ ")]]);
    sample.cursor = Some(((8, 0), config.cursor_style.shape()));
    sample.blink_off = s.cursor_blink.hides_preview();
    let custom = (config.cursor_blink == CursorBlink::Custom).then(|| {
        let (least, most) = CursorBlink::CUSTOM_MS;
        setting(
            "Blink cycle",
            "One blink, on and off, from 400 to 10,000 ms.",
            rune_kit::NumberField::new(&s.blink_cycle_input)
                .label("Blink cycle in milliseconds")
                .controlled_value(config.blink_cycle_ms().map(f64::from))
                .integer()
                .min(f64::from(least))
                .max(f64::from(most))
                .allow_empty(false)
                .suffix("ms")
                .width(Some(104.))
                .height(26.)
                .text_style(ui(13.))
                .on_edit(|s: &mut Workspace| &mut s.blink_cycle_input)
                .on_commit(|s: &mut Workspace, value| {
                    if let Some(ms) = value
                        && s.settings.terminal.cursor_blink_ms != ms as u32
                    {
                        s.settings.terminal.cursor_blink_ms = ms as u32;
                        s.save();
                    }
                })
                .build(palette().kit())
                .key("cursor-blink-cycle"),
        )
    });
    section(
        "Cursor",
        [
            card(
                [
                    preview(
                        s,
                        "cursor-preview",
                        "Cursor preview: the chosen cursor at a terminal prompt.",
                        inks,
                        &sample,
                    )
                    // The blink runs only while the preview can be seen.
                    .on_visible(|s: &mut Workspace, shown, _| s.cursor_blink.preview_shown = shown),
                    select_row(
                        "cursor-style",
                        "Cursor style",
                        "",
                        &CursorStyle::ALL.map(CursorStyle::name),
                        CursorStyle::ALL
                            .iter()
                            .position(|style| *style == config.cursor_style)
                            .unwrap_or_default(),
                        |s, i, _| {
                            s.set_cursor_style(CursorStyle::ALL[i.min(CursorStyle::ALL.len() - 1)])
                        },
                    ),
                    setting(
                        "Force style",
                        "Ignore programs' requests for a cursor shape or a steady cursor.",
                        toggle("cursor-force", "Force style", config.cursor_force, |c| {
                            &mut c.cursor_force
                        }),
                    ),
                    select_row(
                        "cursor-blink",
                        "Blink speed",
                        "Blinks the cursor of the pane you type in.",
                        &CursorBlink::ALL.map(CursorBlink::name),
                        CursorBlink::ALL
                            .iter()
                            .position(|speed| *speed == config.cursor_blink)
                            .unwrap_or_default(),
                        |s, i, _| {
                            s.settings.terminal.cursor_blink =
                                CursorBlink::ALL[i.min(CursorBlink::ALL.len() - 1)];
                            s.save();
                        },
                    ),
                ]
                .into_iter()
                .chain(custom),
            ),
            footnote(
                "A program that asks for a steady cursor keeps it unless Force style is on. A \
                 pane without the keyboard shows a hollow block, which never blinks. Nothing \
                 blinks while the system asks for reduced motion.",
            ),
        ],
    )
}

fn keyboard(s: &Workspace) -> El {
    let hints = setting(
        "Show key sequence hints",
        "The keys pressed so far of a multi-key shortcut, in the toolbar.",
        toggle(
            "sequence-hints",
            "Show key sequence hints",
            s.settings.terminal.key_sequence_hints,
            |c| &mut c.key_sequence_hints,
        ),
    );
    let option = s.option_choice.then(|| {
        select_row(
            "option-key",
            "Option key",
            "Automatic sends Alt on a U.S. layout and types characters on others. Left sends \
             Alt and Right sends Alt keep the other Option for characters.",
            &OptionKey::ALL.map(OptionKey::name),
            OptionKey::ALL
                .iter()
                .position(|key| *key == s.settings.terminal.option_key)
                .unwrap_or_default(),
            |s, i, _| {
                s.settings.terminal.option_key = OptionKey::ALL[i.min(OptionKey::ALL.len() - 1)];
                s.save();
            },
        )
    });
    let local_echo = select_row(
        "local-echo",
        "Local echo",
        "Show pending keystrokes while waiting for the server to echo them.",
        &LocalEcho::ALL.map(LocalEcho::name),
        LocalEcho::ALL
            .iter()
            .position(|mode| *mode == s.settings.terminal.local_echo)
            .unwrap_or_default(),
        |s, i, _| s.set_local_echo(LocalEcho::ALL[i.min(LocalEcho::ALL.len() - 1)]),
    );
    section(
        "Keyboard",
        [card(option.into_iter().chain([hints, local_echo]))],
    )
}

/// The choice at `index` of a selection colour's list.
fn selection_color(index: usize) -> SelectionColor {
    SelectionColor::ALL[index.min(SelectionColor::ALL.len() - 1)]
}

fn selection(s: &Workspace, inks: &Inks) -> El {
    let config = &s.settings.terminal;
    let mut sample = inks.sample(vec![vec![
        plain("On branch "),
        plain("feature/tabs").color(inks.branch),
    ]]);
    // "branch feature/tabs": text in two colours, so the cell-colour choices show.
    sample.selection = Some((0, 3, 21));
    let names = SelectionColor::ALL.map(SelectionColor::name);
    let at = |color: SelectionColor| {
        SelectionColor::ALL
            .iter()
            .position(|c| *c == color)
            .unwrap_or_default()
    };
    section(
        "Selection",
        [
            card(
                [
                    preview(
                        s,
                        "selection-preview",
                        "Selection preview: selected terminal text in the chosen colours.",
                        inks,
                        &sample,
                    ),
                    setting(
                        "Copy on selection",
                        "Copy selected text when you release the pointer.",
                        toggle(
                            "copy-on-selection",
                            "Copy on selection",
                            config.copy_on_selection,
                            |c| &mut c.copy_on_selection,
                        ),
                    ),
                ]
                .into_iter()
                // A desktop without a primary selection is not offered the setting.
                .chain(super::platform::selection::AVAILABLE.then(|| {
                    setting(
                        "Primary selection",
                        "Selecting also sets the primary selection, and a middle-click pastes it.",
                        toggle(
                            "primary-selection",
                            "Primary selection",
                            config.primary_selection,
                            |c| &mut c.primary_selection,
                        ),
                    )
                }))
                .chain([
                    select_row(
                        "selection-foreground",
                        "Foreground",
                        "",
                        &names,
                        at(config.selection_foreground),
                        |s, i, _| {
                            s.settings.terminal.selection_foreground = selection_color(i);
                            s.save();
                        },
                    ),
                    select_row(
                        "selection-background",
                        "Background",
                        "",
                        &names,
                        at(config.selection_background),
                        |s, i, _| {
                            s.settings.terminal.selection_background = selection_color(i);
                            s.save();
                        },
                    ),
                    setting(
                        "Rounded corners",
                        "",
                        toggle(
                            "selection-rounded",
                            "Rounded corners",
                            config.selection_rounded,
                            |c| &mut c.selection_rounded,
                        ),
                    ),
                ]),
            ),
            footnote(
                "Theme uses the terminal theme's selection colours; Cell foreground and Cell background use each selected cell's own.",
            ),
            footnote("A middle-click goes to a program that tracks the mouse instead of pasting."),
        ],
    )
}

fn terminal_font(s: &Workspace) -> El {
    let saved = &s.settings.font_family;
    let (label, helper) = ("Terminal font", "Every terminal follows at once.");
    // The saved family is not installed: terminals asked for it and got a stand-in
    // instead, or the installed families, once read, have none of that name.
    let missing = if s.fonts.terminal.is_none() && saved.eq_ignore_ascii_case(&s.fonts.requested) {
        true
    } else {
        s.fonts.installed(saved) == Some(false)
    };
    // The name gets its own line instead of competing with the label and Choose at 640 pt.
    let mut heading = row()
        .gap(8.)
        .center_y()
        .child(text(label).font(ui(13.)).color(rgb(ink())));
    if missing {
        heading = heading.child(state_chip(
            "font-missing",
            "Not installed",
            ChipTone::Attention,
            &format!(
                "{}. An unavailable primary uses {}.",
                super::platform::fonts::NOT_FOUND,
                super::fonts::stand_in_words()
            ),
        ));
    }
    let title = col()
        .grow(1.)
        .shrink()
        .min_w(0.)
        .gap(2.)
        .child(heading)
        .child(
            text(saved.clone())
                .key("font-name")
                .font(if missing {
                    ui(13.)
                } else {
                    TextStyle::new(13., 400.).family(super::fonts::named(saved))
                })
                .color(rgb(ink()))
                .truncate()
                .help_when_truncated(saved.clone()),
        )
        .child(
            text(helper)
                .font(ui(11.5))
                .color(rgb(if super::settings_nav::will_mark(label) {
                    ink()
                } else {
                    muted_on_card_inset()
                }))
                .wrap(),
        );
    super::settings_nav::row(label, helper, row_frame(true).py(4.))
        .child(title)
        .child(button(
            "font-choose",
            "Choose…",
            Pill::Neutral,
            |s, tx| s.open_anchored("font-choose", Intent::Fonts, tx),
        ))
}

fn typography(s: &Workspace, inks: &Inks) -> El {
    let saved = &s.settings.font_family;
    let active = s.fonts.drawn().unwrap_or("IBM Plex Mono (bundled)");
    let requested = &s.fonts.requested;
    // The row's helper is one sentence. What terminals are drawn in now goes under the card,
    // and only while that isn't the family the row names.
    let drawn = if s.fonts.terminal.is_none() {
        Some(format!(
            "{requested} isn't installed, so terminals use {active}."
        ))
    } else if !saved.eq_ignore_ascii_case(requested) {
        Some(format!(
            "This launch uses --font {requested} instead of the saved family, until you choose a font here."
        ))
    } else {
        None
    };
    section(
        "Typography",
        [card([
            preview(
                s,
                "typography-preview",
                "Typography preview: regular, bold and italic text as terminals set it.",
                inks,
                &typography_sample(inks),
            ),
            terminal_font(s),
            super::font_page::weight_row(s),
            setting(
                "Font size",
                "From 8 to 48 pt, for every terminal.",
                stepper(
                    "font",
                    format!("{} pt", s.settings.font_size),
                    |s, _| s.change_font(-1.),
                    |s, _| s.change_font(1.),
                ),
            ),
            disclosure(
                s,
                "open-advanced-font",
                "Advanced font settings",
                "",
                &super::font_page::summary(s),
                |s, tx| s.open_advanced_fonts(tx),
            ),
        ])]
        .into_iter()
        .chain(drawn.map(|words| footnote(words).key("font-drawn"))),
    )
}

fn padding_row(key: &str, label: &str, value: f32, vertical: bool) -> El {
    let step = move |by| {
        move |s: &mut Workspace, tx: &mut rune::Tx| {
            s.settings.step_padding(vertical, by);
            s.save();
            tx.instant();
        }
    };
    let help = if vertical {
        "Space above and below the terminal."
    } else {
        "Space to the left and right of the terminal."
    };
    let words = super::settings_kit::words(label, help).w(112.);
    let frame = row_frame(true)
        .py(1.)
        .flex_wrap()
        .gaps(4., 6.)
        .justify_end();
    super::settings_nav::row(label, help, frame)
        .child(words)
        .child(stepper(key, format!("{value} pt"), step(-1.), step(1.)).label(label.to_owned()))
}

fn padding_card(s: &Workspace) -> El {
    let (x, y) = s.settings.padding();
    let horizontal = padding_row("pane-padding", "Horizontal padding", x, false);
    let vertical = padding_row("pane-padding-y", "Vertical padding", y, true);
    if super::settings_view::page_width(s) < 420. {
        card([horizontal, vertical])
    } else {
        card([row()
            .w_full()
            .center_y()
            .child(horizontal.w(0.).grow(1.))
            .child(vertical.w(0.).grow(1.))])
    }
}

pub fn terminal(s: &Workspace) -> El {
    let inks = Inks::of(s);
    let shells = s.settings.hosts.iter().enumerate().map(|(i, host)| {
        disclosure(
            s,
            &format!("host-shell:{i}"),
            &host.label,
            "",
            host.shell.as_deref().unwrap_or("Server default"),
            move |s, tx| s.perform(Intent::HostShell(i), tx),
        )
    });
    page([
        typography(s, &inks),
        section(
            "Layout",
            [
                padding_card(s),
                footnote(
                    "Padding ranges from 0 to 32 pt per axis. Only panes this client owns resize.",
                ),
            ],
        ),
        section(
            "Colours",
            [
                card([
                    setting(
                        "Theme",
                        "",
                        value_popup(
                            "terminal-theme",
                            Workspace::theme_label(&s.settings.terminal_theme),
                            Intent::ChooseTheme,
                        ),
                    ),
                    setting(
                        "Keep program backgrounds",
                        "On this client, show the background a program sets for its pane (OSC 11).",
                        toggle(
                            "program-background",
                            "Keep program backgrounds",
                            s.settings.terminal.keep_program_background,
                            |c| &mut c.keep_program_background,
                        ),
                    ),
                ]),
                footnote(
                    "Themes apply to panes this client owns or nobody owns. Follow server sends nothing until you set a theme, then resets each pane to Rex's colours once per connection.",
                ),
            ],
        ),
        cursor(s, &inks),
        keyboard(s),
        selection(s, &inks),
        section(
            "Default shell",
            [
                card(shells),
                footnote(
                    "What new sessions, tabs and splits start on each host. Running terminals keep theirs.",
                ),
            ],
        ),
        super::titles::titles(s),
        section(
            "Path browser",
            [
                card([setting(
                    "Show recently used paths",
                    "",
                    rune_kit::Switch::new(s.settings.terminal.show_recent_paths)
                        .flat()
                        .label("Show recently used paths")
                        .hide_label()
                        .on_toggle(|s: &mut Workspace| {
                            s.set_show_recent_paths(!s.settings.terminal.show_recent_paths);
                        })
                        .build(palette().kit())
                        .key("show-recent-paths"),
                )]),
                footnote(
                    "Insert path and Go to directory remember paths per host, on this computer. Turning this off forgets them.",
                ),
            ],
        ),
        section(
            "Permissions",
            [
                card([select_row(
                    "clipboard-read-access",
                    "Clipboard read access",
                    "When a terminal program asks to read your clipboard (OSC 52).",
                    &ClipboardReadAccess::ALL.map(ClipboardReadAccess::name),
                    ClipboardReadAccess::ALL
                        .iter()
                        .position(|mode| *mode == s.settings.terminal.clipboard_read)
                        .unwrap_or_default(),
                    |s, i, tx| {
                        if let Some(&mode) = ClipboardReadAccess::ALL.get(i) {
                            s.set_clipboard_read_access(mode, tx);
                        }
                    },
                )]),
                footnote(
                    "Applies only to the focused terminal pane you own in an active window. Background, unfocused and unowned panes are ignored. Primary selection reads (p) also require Primary selection to be enabled.",
                ),
            ],
        ),
    ])
    .gap(12.)
}
impl Workspace {
    pub fn set_show_recent_paths(&mut self, show: bool) {
        self.settings.terminal.show_recent_paths = show;
        if !show {
            self.settings.recent_paths.clear();
            // Normally Settings replaces the browser. Also forget already-built rows
            // if this preference is changed while a browser is held open.
            self.hide_recent_paths();
        }
        self.save();
    }

    pub fn set_clipboard_read_access(&mut self, mode: ClipboardReadAccess, tx: &mut Tx) {
        if self.settings.terminal.clipboard_read != mode {
            self.settings.terminal.clipboard_read = mode;
            self.save();
        }
        if mode == ClipboardReadAccess::Deny {
            self.revoke_in_flight_clipboard_replies();
            self.dismiss_clipboard_read(Some(tx));
        }
    }

    /// The cursor every terminal draws until its program asks for a shape of its own: saved,
    /// and told to each pane's worker, which shows it at once where no program has chosen.
    pub fn set_cursor_style(&mut self, style: CursorStyle) {
        self.settings.terminal.cursor_style = style;
        for term in self.terminals.values_mut() {
            term.set_cursor_style(style.shape());
        }
        self.save();
    }

    /// Whether typed characters are predicted locally before the server echoes them.
    pub fn set_local_echo(&mut self, mode: LocalEcho) {
        self.settings.terminal.local_echo = mode;
        for host in &self.hosts {
            host.model.rtt.enable(mode != LocalEcho::Off);
        }
        for term in self.terminals.values_mut() {
            term.set_local_echo(mode);
        }
        self.save();
    }
}
