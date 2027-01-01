//! Settings → Terminal and what its cursor, keyboard and selection settings do in a pane.
use super::pane_verb_tests::{Camera, app_fonts, framed_terminal, rect};
use super::*;
use crate::app::{panel::SettingsSection, select_copy::memory, term};
use rex_rune::{
    connection::Command,
    settings::terminal::{CursorStyle, LocalEcho, OptionKey, SelectionColor},
    terminal::{CursorShape, Renderer, selection},
};
use std::sync::Arc;

fn settle(rt: &mut Runtime<Workspace>) {
    for _ in 0..90 {
        rt.frame(1. / 60.);
    }
}

/// Settings open on Terminal over a live pane, in a window that fits the dialog.
fn terminal_settings(prepare: impl FnOnce(&mut Workspace)) -> Runtime<Workspace> {
    let mut ws = workspace_hosts(2);
    prepare(&mut ws);
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_section(SettingsSection::Terminal);
    let mut rt = runtime_at(ws, (1440., 1000.));
    settle(&mut rt);
    rt
}

fn element(rt: &Runtime<Workspace>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
}

/// Scroll the page until the control keyed `key` is well inside it.
fn reveal(rt: &mut Runtime<Workspace>, key: &str) {
    let (page, control) = (rect(rt, "settings-scroll:terminal"), rect(rt, key));
    let (x, middle) = (page[0] + page[2] / 2., page[1] + page[3] / 2.);
    let off = control[1] + control[3] / 2. - middle;
    if off.abs() > page[3] / 2. - 60. {
        rt.pointer_move(x, middle);
        rt.wheel(x, middle, -off);
        settle(rt);
    }
}

/// Flip the switch keyed `key`, wherever it is on the page.
fn flip(rt: &mut Runtime<Workspace>, key: &str) {
    reveal(rt, key);
    click(rt, key);
    settle(rt);
}

/// Choose `label` from the popup of the control keyed `control`.
fn choose(rt: &mut Runtime<Workspace>, control: &str, label: &str) {
    reveal(rt, control);
    click(rt, control);
    settle(rt);
    let row = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "menuitem" && e.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label} in the list of {control}"))
        .rect;
    // The list is against its control wherever the page has scrolled to: right under it,
    // or right above.
    let (at, list) = (rect(rt, control), rect(rt, "menu-surface"));
    let (under, over) = (list[1] - (at[1] + at[3]), at[1] - (list[1] + list[3]));
    assert!(
        (0. ..=8.).contains(&under) || (0. ..=8.).contains(&over),
        "the list of {control} is against it: {list:?} and {at:?}"
    );
    rt.pointer_down(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    rt.pointer_up(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    settle(rt);
}

#[test]
fn the_page_is_headed_cards_in_order_with_a_preview_in_three_of_them() {
    let rt = terminal_settings(|_| {});
    let page = rect(&rt, "settings-scroll:terminal");
    let mut headings: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "heading" && e.path.contains("settings-scroll:"))
        .map(|e| (e.rect[1], e.text.unwrap_or_default()))
        .collect();
    headings.sort_by(|a, b| a.0.total_cmp(&b.0));
    let names: Vec<&str> = headings.iter().map(|(_, name)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "Typography",
            "Layout",
            "Colours",
            "Cursor",
            "Keyboard",
            "Selection",
            "Default shell",
            "Titles",
            "Path browser",
            "Permissions"
        ]
    );
    // Each preview is the first row of its card: under its heading, inside the page, an
    // image to assistive technology and never a control.
    for (key, heading) in [
        ("typography-preview", "Typography"),
        ("cursor-preview", "Cursor"),
        ("selection-preview", "Selection"),
    ] {
        let well = element(&rt, key);
        let top = headings.iter().find(|(_, name)| name == heading).unwrap().0;
        let next = headings
            .iter()
            .map(|(y, _)| *y)
            .find(|y| *y > top)
            .unwrap_or(f32::MAX);
        assert!(
            well.rect[1] > top && well.rect[1] < top + 40. && well.rect[1] < next,
            "{key} opens the {heading} card: {:?} under {top}",
            well.rect
        );
        assert!(
            well.rect[0] > page[0] && well.rect[0] + well.rect[2] < page[0] + page[2],
            "{key} is inside the page: {:?} in {page:?}",
            well.rect
        );
        assert_eq!(well.role, "img");
        assert!(!well.focusable);
        assert!(well.label.is_some_and(|label| label.contains("preview")));
    }
    // The settings file's path moved to About.
    let path = rt.state.settings_path.display().to_string();
    let shown = |rt: &Runtime<Workspace>| {
        rt.elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref() == Some(path.as_str()))
    };
    assert!(!shown(&rt), "not on the Terminal page");
    let mut rt = rt;
    rt.update(|s, _| s.open_section(SettingsSection::About));
    settle(&mut rt);
    assert!(shown(&rt), "About names the file");
    assert_eq!(
        element(&rt, "about-settings-path").text.as_deref(),
        Some(path.as_str())
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_cursor_preview_draws_the_chosen_shape_and_the_choice_is_saved() {
    let mut rt = terminal_settings(|_| {});
    let cell = term::metrics(rt.state.settings.font_size).cell;
    let cursor = |rt: &Runtime<Workspace>| element(rt, "cursor-preview-sample/cursor");
    // Where the page stays while the styles are chosen.
    reveal(&mut rt, "cursor-style");
    let block = cursor(&rt);
    assert!(
        (block.rect[2] - cell.0).abs() < 0.5 && (block.rect[3] - cell.1).abs() < 0.5,
        "a block is one cell: {:?}",
        block.rect
    );
    assert!(block.fill.a > 0.);

    choose(&mut rt, "cursor-style", "Bar");
    assert_eq!(rt.state.settings.terminal.cursor_style, CursorStyle::Bar);
    assert!(matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Settings)
    ));
    let bar = cursor(&rt);
    assert!(
        (bar.rect[2] - 2.).abs() < 0.5 && (bar.rect[3] - cell.1).abs() < 0.5,
        "a bar is 2 pt wide and a cell tall: {:?}",
        bar.rect
    );
    assert!(
        (bar.rect[0] - block.rect[0]).abs() < 0.5,
        "on the same cell"
    );

    choose(&mut rt, "cursor-style", "Underline");
    let under = cursor(&rt);
    assert!(
        (under.rect[2] - cell.0).abs() < 0.5 && (under.rect[3] - 2.).abs() < 0.5,
        "an underline is a cell wide and 2 pt tall: {:?}",
        under.rect
    );
    assert!(
        (under.rect[1] + under.rect[3] - block.rect[1] - block.rect[3]).abs() < 0.5,
        "at the cell's foot"
    );

    flip(&mut rt, "cursor-force");
    assert!(rt.state.settings.terminal.cursor_force);
    let saved = Settings::load(&rt.state.settings_path).unwrap();
    assert_eq!(saved.terminal.cursor_style, CursorStyle::Underline);
    assert!(saved.terminal.cursor_force);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn blink_speed_is_chosen_saved_and_shown_in_the_preview_with_a_custom_cycle() {
    use rex_rune::settings::terminal::CursorBlink;
    let mut rt = terminal_settings(|_| {});
    rt.poll = Some(crate::app::poll);
    let preview = "cursor-preview-sample/cursor";
    let disk = |rt: &Runtime<Workspace>| -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(&rt.state.settings_path).unwrap()).unwrap()
    };
    assert_eq!(rt.state.settings.terminal.cursor_blink, CursorBlink::Off);
    assert!(
        !has(&rt, "cursor-blink-cycle"),
        "no cycle field until Custom"
    );
    for _ in 0..8 {
        rt.frame(0.25);
        assert!(has(&rt, preview), "steady while off");
    }

    choose(&mut rt, "cursor-blink", "Fast");
    assert_eq!(disk(&rt)["terminal"]["cursor_blink"], "fast");
    assert!(disk(&rt)["terminal"].get("cursor_blink_ms").is_none());
    // The preview blinks at the chosen speed, 400 ms on and 400 ms off, on the same cell.
    let mut phases = Vec::new();
    for _ in 0..32 {
        rt.frame(0.05);
        let cell = has(&rt, preview).then(|| rect(&rt, preview));
        if phases.last() != Some(&cell) {
            phases.push(cell);
        }
    }
    assert!((4..=5).contains(&phases.len()), "two cycles: {phases:?}");
    let drawn: Vec<_> = phases.iter().flatten().collect();
    assert!(
        drawn.windows(2).all(|pair| pair[0] == pair[1]),
        "{phases:?}"
    );
    assert!(phases.iter().any(Option::is_none), "{phases:?}");

    choose(&mut rt, "cursor-blink", "Custom");
    assert_eq!(disk(&rt)["terminal"]["cursor_blink"], "custom");
    reveal(&mut rt, "cursor-blink-cycle");
    click(&mut rt, "cursor-blink-cycle");
    assert!(rt.state.blink_cycle_input.is_focused());
    assert_eq!(rt.state.blink_cycle_input.text(), "1200");
    let retype = |rt: &mut Runtime<Workspace>, digits: &str| {
        press(rt, Key::End);
        for _ in 0..rt.state.blink_cycle_input.text().len() {
            press(rt, Key::Backspace);
        }
        for digit in digits.chars() {
            press(rt, Key::Text(digit.to_string()));
        }
    };
    retype(&mut rt, "1500");
    assert_eq!(rt.state.settings.terminal.cursor_blink_ms, 1200);
    press(&mut rt, Key::Enter);
    assert_eq!(disk(&rt)["terminal"]["cursor_blink_ms"], 1500);
    // Leaving the field saves too, and a number out of range is held to the range.
    retype(&mut rt, "90");
    press(&mut rt, Key::Tab);
    let saved = Settings::load(&rt.state.settings_path).unwrap().terminal;
    assert_eq!(saved.blink_cycle_ms(), Some(400));

    // The cycle is found by name while it is shown.
    rt.update(|s, _| {
        s.settings_nav.search.text = "blink cycle".into();
        s.settings_search_changed();
        assert!(
            s.settings_nav
                .hits()
                .iter()
                .any(|h| h.label == "Blink cycle")
        );
    });

    choose(&mut rt, "cursor-blink", "Off");
    assert!(disk(&rt)["terminal"].get("cursor_blink").is_none());
    assert!(!has(&rt, "cursor-blink-cycle"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

/// What a pane's worker was sent, besides selection events.
fn other_commands(rx: &flume::Receiver<HostCommand>) -> Vec<String> {
    rx.try_iter()
        .filter_map(|c| match c {
            HostCommand::Terminal { block, command, .. } => Some(match command {
                Command::Selection(_) => return None,
                Command::CursorStyle(shape) => format!("{block} cursor {shape:?}"),
                Command::Paste(text) => format!("{block} paste {text}"),
                Command::Mouse(mouse) => format!("{block} mouse {}", mouse["action"]),
                Command::Resize(..) => format!("{block} resize"),
                Command::TakeControl => format!("{block} take control"),
                Command::Key(_) | Command::KeyWithPrefix { .. } | Command::SendKey(_) => {
                    format!("{block} key")
                }
                _ => format!("{block} other"),
            }),
            HostCommand::Request { method, .. } => Some(format!("request {method}")),
            _ => Some("host command".into()),
        })
        .collect()
}

#[test]
fn a_cursor_style_reaches_every_pane_worker_once_and_claims_nothing() {
    let (mut ws, _host) = tabbed_workspace("split");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:b", &sender, b"$ ");
    framed_terminal(&mut ws, "block:c", &sender, b"$ ");
    assert!(other_commands(&sent).is_empty());

    ws.set_cursor_style(CursorStyle::Bar);
    let mut told = other_commands(&sent);
    told.sort();
    assert_eq!(told, ["block:b cursor Bar", "block:c cursor Bar"]);
    // The same style again says nothing, and the block every pane starts with is never sent.
    ws.set_cursor_style(CursorStyle::Bar);
    assert!(other_commands(&sent).is_empty());
    ws.set_cursor_style(CursorStyle::Block);
    assert_eq!(other_commands(&sent).len(), 2);
    let mut fresh = term::Term::new(ws.terminals[&ws.term_key("block:b")].connection.clone());
    fresh.set_cursor_style(CursorShape::Block);
    assert!(
        other_commands(&sent).is_empty(),
        "a new pane at the default"
    );
    fresh.set_cursor_style(CursorShape::Underline);
    assert_eq!(other_commands(&sent), ["block:b cursor Underline"]);
    std::fs::remove_file(&ws.settings_path).ok();
}

#[test]
fn force_style_draws_the_chosen_cursor_over_a_programs_own() {
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, _sent) = flume::unbounded();
    // The program asks for a steady block: `printf '\e[2 q'`.
    framed_terminal(&mut ws, "block:a", &sender, b"$ \x1b[2 q");
    ws.settings.terminal.cursor_style = CursorStyle::Bar;
    let mut rt = runtime(ws);
    settle(&mut rt);
    let cell = term::metrics(rt.state.settings.font_size).cell;
    let width = |rt: &Runtime<Workspace>| element(rt, "gblock:a/cursor").rect[2];
    assert!(
        (width(&rt) - cell.0).abs() < 0.5,
        "the program's block, without Force style"
    );
    rt.update(|s, _| s.settings.terminal.cursor_force = true);
    settle(&mut rt);
    assert!(
        (width(&rt) - 2.).abs() < 0.5,
        "a bar whatever was asked: {}",
        width(&rt)
    );
    // A pane without the keyboard still shows the hollow block.
    rt.update(|s, _| s.window_focused = false);
    settle(&mut rt);
    let hollow = element(&rt, "gblock:a/cursor");
    assert!((hollow.rect[2] - cell.0).abs() < 0.5 && hollow.fill.a == 0.);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

/// A pane with the terminal, renderer and selection controller that stand in for its worker.
struct Pane {
    rt: Runtime<Workspace>,
    sent: flume::Receiver<HostCommand>,
    terminal: ghostty_vt::Terminal,
    renderer: Renderer,
    controller: selection::Controller,
    clipboard: rune::clipboard::MemoryClipboard,
    /// What the pane was sent besides selection events, so far.
    others: Vec<String>,
}

impl Pane {
    fn new(output: &[u8], prepare: impl FnOnce(&mut Workspace)) -> Self {
        Self::with_runtime(output, prepare, runtime)
    }

    fn with_runtime(
        output: &[u8],
        prepare: impl FnOnce(&mut Workspace),
        build: impl FnOnce(Workspace) -> Runtime<Workspace>,
    ) -> Self {
        let (mut ws, _host) = tabbed_workspace("single");
        prepare(&mut ws);
        let (sender, sent) = flume::unbounded();
        let terminal = framed_terminal(&mut ws, "block:a", &sender, output);
        let mut rt = build(ws);
        settle(&mut rt);
        let clipboard = rune::clipboard::memory();
        clipboard.set_text("sentinel");
        rt.use_clipboard(&clipboard);
        memory::set("primary sentinel".into());
        Self {
            rt,
            sent,
            terminal,
            renderer: Renderer::new().unwrap(),
            controller: selection::Controller::new().unwrap(),
            clipboard,
            others: Vec::new(),
        }
    }

    /// The point `col` cells along the first row, at its middle height.
    fn at(&self, col: f32) -> (f32, f32) {
        let grid = rect(&self.rt, "grid:block:a");
        let cell = self.rt.state.metrics().cell;
        (grid[0] + cell.0 * col, grid[1] + cell.1 / 2.)
    }

    /// Press, release and let the handlers run.
    fn click(&mut self, col: f32) {
        let (x, y) = self.at(col + 0.5);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(1. / 60.);
    }

    fn middle_click(&mut self, col: f32) {
        let (x, y) = self.at(col + 0.5);
        self.rt.button_down(x, y, rune::PointerButton::Middle);
        self.rt.frame(1. / 60.);
        self.rt.button_up(x, y, rune::PointerButton::Middle);
        self.rt.frame(1. / 60.);
    }

    /// Drag across cells `from` to `to` of the first row, both whole, and let go.
    fn drag(&mut self, from: f32, to: f32) {
        let (start, end) = (self.at(from + 0.1), self.at(to + 0.9));
        self.rt.pointer_down(start.0, start.1);
        self.rt
            .pointer_move((start.0 + end.0) / 2., (start.1 + end.1) / 2.);
        self.rt.pointer_move(end.0, end.1);
        self.rt.pointer_up(end.0, end.1);
        self.rt.frame(1. / 60.);
    }

    /// The worker's turn: apply the selection events sent so far and publish the frame.
    fn worker(&mut self) {
        for command in self.sent.try_iter() {
            match command {
                HostCommand::Terminal {
                    command: Command::Selection(input),
                    ..
                } => self.controller.apply(&self.terminal, input).unwrap(),
                HostCommand::Terminal { command, .. } => self.others.push(match command {
                    Command::Paste(text) => format!("paste {text}"),
                    Command::Mouse(mouse) => format!("mouse {}", mouse["action"]),
                    Command::Resize(..) => "resize".into(),
                    Command::TakeControl => "take control".into(),
                    _ => "other".into(),
                }),
                HostCommand::Request { method, .. } => {
                    self.others.push(format!("request {method}"))
                }
                _ => self.others.push("host command".into()),
            }
        }
        let mut frame = self.renderer.frame(&self.terminal).unwrap();
        frame.selection_revision = self.controller.revision;
        let key = self.rt.state.term_key("block:a");
        self.rt.state.terminals[&key]
            .connection
            .model
            .lock()
            .unwrap()
            .frame = Some(Arc::new(frame));
        self.rt.update(move |s, tx| s.terminal_woke(&key, tx));
        self.rt.frame(1. / 60.);
    }

    fn clipboard(&self) -> String {
        self.clipboard
            .text()
            .as_deref()
            .cloned()
            .unwrap_or_default()
    }
}

#[test]
fn selecting_copies_nothing_until_copy_on_selection_is_on() {
    let mut pane = Pane::new(b"alpha beta gamma", |_| {});
    pane.drag(0., 4.);
    pane.worker();
    assert!(pane.rt.state.terminals.values().all(|t| t.has_selection()));
    assert_eq!(pane.clipboard(), "sentinel");
    assert_eq!(memory::get(), "primary sentinel");
    assert!(pane.others.is_empty(), "{:?}", pane.others);
    std::fs::remove_file(&pane.rt.state.settings_path).ok();
}

#[test]
fn copy_on_selection_copies_a_finished_selection_once_its_text_arrives() {
    let mut pane = Pane::new(b"alpha beta gamma", |ws| {
        ws.settings.terminal.copy_on_selection = true;
    });
    pane.drag(0., 4.);
    assert_eq!(
        pane.clipboard(),
        "sentinel",
        "the text comes with the worker's frame, not before"
    );
    pane.worker();
    assert_eq!(pane.clipboard(), "alpha");
    assert_eq!(memory::get(), "primary sentinel", "its own setting");

    // Once: a later frame of the same selection copies nothing again.
    pane.clipboard.set_text("something else since");
    pane.worker();
    assert_eq!(pane.clipboard(), "something else since");

    // A double-click selects a word, and copies it.
    pane.click(7.);
    pane.click(7.);
    pane.worker();
    assert_eq!(pane.clipboard(), "beta");

    // A click alone selects nothing, so the clipboard keeps what it had.
    pane.rt.frame(1.);
    pane.click(12.);
    pane.worker();
    assert!(!pane.rt.state.terminals.values().any(|t| t.has_selection()));
    assert_eq!(pane.clipboard(), "beta");

    // Select all from the menu is not a pointer selection: nothing is copied.
    pane.clipboard.set_text("kept");
    pane.rt.update(|s, _| {
        let key = s.term_key("block:a");
        s.terminals.get_mut(&key).unwrap().select_all();
    });
    pane.worker();
    assert_eq!(pane.clipboard(), "kept");

    // Selecting is no input to the program and no request to the server: the pane was
    // sent selection events only, so nothing claimed it or resized it.
    assert!(pane.others.is_empty(), "{:?}", pane.others);
    std::fs::remove_file(&pane.rt.state.settings_path).ok();
}

#[test]
fn fractional_cell_widths_preserve_the_pointer_half_for_selection() {
    use rex_rune::settings::typography::SpacingUnit;
    for mono in ["IBM Plex Mono", "Inter", "ui-monospace"] {
        let families = ("Inter", mono);
        let _fonts = rune::text::with_fonts(rune_theme_opencode::FONTS, families);
        let mut pane = Pane::with_runtime(
            b"alpha beta gamma",
            |ws| {
                ws.settings.terminal.copy_on_selection = true;
                ws.settings.terminal.font.spacing_unit = SpacingUnit::Percent;
                ws.settings.terminal.font.spacing = 1;
            },
            |ws| {
                let text = rune::text::TextSystem::new(rune_theme_opencode::FONTS, families);
                Runtime::with_text(ws, view, (1024., 700.), Env::new(true, 1.), text)
            },
        );
        let width = pane.rt.state.metrics().cell.0;
        assert_ne!(
            width,
            width.ceil(),
            "{mono}: fixture needs a fractional width"
        );
        pane.drag(0., 4.);
        pane.worker();
        assert_eq!(pane.clipboard(), "alpha", "{mono}: {width} pt");
        std::fs::remove_file(&pane.rt.state.settings_path).ok();
    }
}

#[test]
fn a_smooth_drag_never_walks_its_selection_edge_backwards() {
    let mut pane = Pane::new(b"alpha beta gamma delta", |_| {});
    let cell = pane.rt.state.metrics().cell;

    // How many cells the pane paints its selection over on the first row.
    let painted = |rt: &Runtime<Workspace>| -> Option<f32> {
        let grid = rect(rt, "grid:block:a");
        let fill = crate::app::theme::rgb(term::TermColors::default().selection_bg);
        rt.elements()
            .into_iter()
            .find(|e| {
                !e.exiting && e.fill == fill && ((e.rect[1] - grid[1]) / cell.1).round() == 0.
            })
            .map(|e| (e.rect[2] / cell.0).round())
    };

    // A press at the left edge, then one cell at a time to the right, as a hand moves. Each
    // frame that paints must paint at least as much as the frame before: the cell under the
    // pointer may not flick back and forth between the pane's guess and the terminal's answer.
    let (x0, y0) = pane.at(0.1);
    pane.rt.pointer_down(x0, y0);
    pane.rt.frame(1. / 60.);
    let mut painted_widths = Vec::new();
    for col in 1..12 {
        let (x, y) = pane.at(col as f32 + 0.5);
        pane.rt.pointer_move(x, y);
        pane.rt.frame(1. / 60.);
        painted_widths.extend(painted(&pane.rt));
        // The worker applies what it was sent and publishes its frame.
        pane.worker();
        painted_widths.extend(painted(&pane.rt));
    }
    pane.rt.pointer_up(pane.at(11.9).0, pane.at(11.9).1);
    pane.rt.frame(1. / 60.);

    assert!(
        painted_widths.windows(2).all(|w| w[1] >= w[0]),
        "a rightward drag shrank its selection: {painted_widths:?}"
    );
    assert_eq!(
        painted_widths.last().copied(),
        Some(11.),
        "the drag selects every cell it crossed: {painted_widths:?}"
    );
}

#[test]
fn a_selection_changed_before_its_text_arrives_is_not_copied() {
    let mut pane = Pane::new(b"alpha beta gamma", |ws| {
        ws.settings.terminal.copy_on_selection = true;
    });
    pane.drag(0., 4.);
    // Before the worker answers, a click clears the selection.
    pane.rt.frame(1.);
    pane.click(12.);
    pane.worker();
    assert_eq!(pane.clipboard(), "sentinel");
    std::fs::remove_file(&pane.rt.state.settings_path).ok();
}

#[test]
fn the_primary_selection_is_set_by_selecting_and_pasted_by_a_middle_click() {
    let mut pane = Pane::new(b"alpha beta gamma", |ws| {
        ws.settings.terminal.primary_selection = true;
    });
    pane.drag(0., 4.);
    pane.worker();
    assert_eq!(memory::get(), "alpha");
    assert_eq!(
        pane.clipboard(),
        "sentinel",
        "the clipboard has its own setting"
    );

    let (x, y) = pane.at(20.5);
    pane.rt.button_down(x, y, rune::PointerButton::Middle);
    pane.rt.frame(1. / 60.);
    assert!(
        other_commands(&pane.sent).is_empty(),
        "nothing on the press"
    );
    pane.rt.button_up(x, y, rune::PointerButton::Middle);
    pane.rt.frame(1. / 60.);
    assert_eq!(other_commands(&pane.sent), ["block:a paste alpha"]);
    assert!(pane.rt.state.last_terminal_input.take().is_some());

    // An empty primary selection pastes nothing.
    memory::set(String::new());
    pane.middle_click(20.);
    assert!(other_commands(&pane.sent).is_empty());
    assert!(pane.rt.state.last_terminal_input.is_none());
    std::fs::remove_file(&pane.rt.state.settings_path).ok();
}

#[test]
fn a_middle_click_goes_to_a_program_that_tracks_the_mouse_and_nowhere_when_off() {
    // Tracking (mode 1000): the program gets the button, as before, and nothing is pasted.
    let mut pane = Pane::new(b"\x1b[?1000hmenu", |ws| {
        ws.settings.terminal.primary_selection = true;
    });
    memory::set("not for a program".into());
    pane.middle_click(2.);
    let sent = other_commands(&pane.sent);
    assert!(
        sent.iter().any(|c| c.contains("mouse")) && !sent.iter().any(|c| c.contains("paste")),
        "{sent:?}"
    );
    std::fs::remove_file(&pane.rt.state.settings_path).ok();

    // The setting off, the default: a middle-click on a pane does nothing at all.
    let mut pane = Pane::new(b"plain", |_| {});
    memory::set("unused".into());
    pane.middle_click(2.);
    assert!(other_commands(&pane.sent).is_empty());
    std::fs::remove_file(&pane.rt.state.settings_path).ok();
}

#[test]
fn selection_colours_and_corners_follow_their_settings_in_panes_and_the_preview() {
    let mut rt = terminal_settings(|_| {});
    assert_eq!(
        rt.state.term_colors().selection,
        term::SelectionLook {
            foreground: SelectionColor::Theme,
            background: SelectionColor::Theme,
            rounded: false,
        }
    );
    choose(&mut rt, "selection-background", "Cell foreground");
    choose(&mut rt, "selection-foreground", "Cell background");
    flip(&mut rt, "selection-rounded");
    flip(&mut rt, "copy-on-selection");
    flip(&mut rt, "primary-selection");
    let look = rt.state.term_colors().selection;
    assert_eq!(look.background, SelectionColor::CellForeground);
    assert_eq!(look.foreground, SelectionColor::CellBackground);
    assert!(look.rounded);
    let saved = Settings::load(&rt.state.settings_path).unwrap().terminal;
    assert_eq!(saved, rt.state.settings.terminal);
    assert!(saved.copy_on_selection && saved.primary_selection && saved.selection_rounded);
    assert!(matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Settings)
    ));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_option_key_setting_is_mac_only_and_automatic_follows_the_layout() {
    let rt = terminal_settings(|_| {});
    assert!(!has(&rt, "option-key"), "only where Alt is Option");
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = terminal_settings(|ws| {
        ws.option_choice = true;
        ws.us_layout = Some(false);
    });
    rt.poll = Some(crate::app::poll);
    let alt =
        |rt: &Runtime<Workspace>| rt.state.terminal_option_as_alt() == rune::OptionAsAlt::Both;
    assert!(!alt(&rt), "a German layout types");
    choose(&mut rt, "option-key", "Acts as Alt");
    assert_eq!(rt.state.settings.terminal.option_key, OptionKey::Alt);
    let saved = Settings::load(&rt.state.settings_path).unwrap();
    assert_eq!(saved.terminal.option_key, OptionKey::Alt);
    assert!(alt(&rt));
    rt.update(|s, _| {
        s.settings_nav.search.text = "option".into();
        s.settings_search_changed();
    });
    assert!(
        rt.state
            .settings_nav
            .hits()
            .iter()
            .any(|h| h.label == "Option key" && h.place == "Terminal"),
        "found by search"
    );

    rt.update(|s, _| s.settings.terminal.option_key = OptionKey::Automatic);
    assert!(!alt(&rt), "a German layout types");
    rt.update(|s, _| s.us_layout = Some(true));
    assert!(alt(&rt), "a U.S. layout's Option is Alt");
    rt.update(|s, _| s.settings.terminal.option_key = OptionKey::Characters);
    assert!(!alt(&rt));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_character_option_composes_reaches_the_program_without_alt() {
    let (mut ws, _rx) = tabbed_workspace("split");
    let (sender, sent) = flume::unbounded();
    for block in ["block:b", "block:c"] {
        live_terminal(&mut ws, block, &sender);
    }
    let mut rt = polled_runtime(ws);
    let mods = |shift, ctrl, alt| Mods {
        shift,
        ctrl,
        cmd: ctrl,
        alt,
        ..Mods::default()
    };
    let send = |rt: &mut Runtime<Workspace>, text: Option<&str>, mods: Mods| {
        use rune::{PhysicalInput, PhysicalKeyCode as Code};
        let (key, code, base) = match text {
            None => (Key::Left, Code::ArrowLeft, None),
            Some(t) => {
                let (code, base) = match t {
                    "@" => (Code::KeyL, 'l'),
                    "€" => (Code::KeyE, 'e'),
                    "x" => (Code::KeyX, 'x'),
                    _ => (Code::KeyB, 'b'),
                };
                (Key::Text(t.into()), code, Some(base))
            }
        };
        for pressed in [true, false] {
            let input = PhysicalInput::Key {
                key: code,
                mods,
                pressed,
                repeat: false,
                text: if pressed {
                    text.map(str::to_owned)
                } else {
                    None
                },
                consumed_mods: Mods {
                    alt: pressed && matches!(text, Some("@" | "€")),
                    ..Mods::default()
                },
            };
            let key = if pressed {
                key.clone()
            } else {
                base.map_or_else(|| key.clone(), |c| Key::Text(c.to_string()))
            };
            let event = KeyEvent { key, mods };
            rt.physical_key_input(input, event, base);
            for _ in 0..3 {
                rt.frame(1. / 60.);
            }
        }
        let keys = sent_keys(&sent);
        assert_eq!(keys.len(), 2, "{text:?} {mods:?} sent {keys:?}");
        let (press, release) = (&keys[0], &keys[1]);
        assert_eq!(release["action"], "release");
        assert_eq!(
            release["consumed_mods"], press["consumed_mods"],
            "a release as its press"
        );
        assert_eq!(release["text"], "", "the release does not type again");
        [&press["text"], &press["mods"], &press["consumed_mods"]]
            .map(|v| v.as_str().unwrap().to_owned())
    };
    let option = mods(false, false, true);
    // Where Alt is not a Mac's Option, it is always Alt.
    assert_eq!(send(&mut rt, Some("@"), option), ["@", "alt", ""]);

    rt.update(|s, _| {
        s.option_choice = true;
        s.us_layout = Some(false);
    });
    rt.frame(1. / 60.);
    assert_eq!(send(&mut rt, Some("@"), option), ["@", "alt", "alt"]);
    let shifted = mods(true, false, true);
    assert_eq!(
        send(&mut rt, Some("€"), shifted),
        ["€", "shift+alt", "shift+alt"]
    );
    // A key that types nothing, and Option with Control, keep Alt.
    assert_eq!(send(&mut rt, None, option), ["", "alt", ""]);
    assert_eq!(
        send(&mut rt, Some("x"), mods(false, true, true)),
        ["x", "ctrl+alt", ""]
    );
    let command = Mods {
        logo: true,
        ..option
    };
    assert_eq!(send(&mut rt, Some("x"), command), ["x", "alt+super", ""]);

    rt.update(|s, _| s.settings.terminal.option_key = OptionKey::Alt);
    rt.frame(1. / 60.);
    assert_eq!(rt.state.terminal_option_as_alt(), rune::OptionAsAlt::Both);
    assert_eq!(send(&mut rt, Some("b"), option), ["b", "alt", ""]);
    assert_eq!(
        send(&mut rt, Some("B"), shifted),
        ["B", "shift+alt", "shift"]
    );
    // Rex's own fields keep Option's characters: the find bar's, from the frame that focuses
    // it, and the pane has Alt again from the frame that closes it.
    let shortcut = |rt: &mut Runtime<Workspace>, key: Key, mods: Mods| {
        rt.key(KeyEvent { key, mods });
        rt.frame(1. / 60.);
        rt.elements()
            .iter()
            .any(|node| !node.exiting && node.key.as_deref() == Some("gblock:b/ime"))
    };
    let find = Mods {
        ctrl: true,
        shift: true,
        ..Mods::default()
    };
    assert!(
        !shortcut(&mut rt, Key::Text("F".into()), find),
        "find has the keyboard"
    );
    let type_option = |rt: &mut Runtime<Workspace>, character: &str| {
        use rune::{PhysicalInput, PhysicalKeyCode};
        let text = character.to_owned();
        // Rune's native editor inserts an Alt-modified text event only on macOS.
        // Elsewhere feed the resulting character without the editor's Alt shortcut.
        let editor_mods = if cfg!(target_os = "macos") {
            option
        } else {
            Mods::default()
        };
        for pressed in [true, false] {
            rt.physical_key_input(
                PhysicalInput::Key {
                    key: PhysicalKeyCode::KeyB,
                    mods: option,
                    pressed,
                    repeat: false,
                    text: pressed.then(|| text.clone()),
                    consumed_mods: if pressed { option } else { Mods::default() },
                },
                KeyEvent {
                    key: Key::Text(text.clone()),
                    mods: editor_mods,
                },
                Some('b'),
            );
            rt.frame(1. / 60.);
        }
        assert!(sent_keys(&sent).is_empty(), "the field kept Option text");
    };
    type_option(&mut rt, "∫");
    assert_eq!(
        rt.state
            .active_terminal()
            .unwrap()
            .search
            .as_ref()
            .unwrap()
            .text,
        "∫"
    );
    assert!(
        shortcut(&mut rt, Key::Escape, Mods::default()),
        "Escape gives it back"
    );
    assert_eq!(send(&mut rt, Some("b"), option), ["b", "alt", ""]);
    rt.update(|s, tx| s.perform(Intent::Settings, tx));
    settle(&mut rt);
    click(&mut rt, "settings-search");
    assert!(!has(&rt, "gblock:b/ime"), "Settings has the keyboard");
    type_option(&mut rt, "∫");
    assert_eq!(rt.state.settings_nav.search.text, "∫");
}

#[test]
fn mac_terminal_focus_keeps_keys_and_option_without_painting_a_window_ring() {
    use rune::{PhysicalInput, PhysicalKeyCode as Code};
    let (mut ws, _rx) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, b"terminal");
    ws.option_choice = true;
    ws.settings.terminal.option_key = OptionKey::LeftAlt;
    let mut rt = crate::app::fonts::test_runtime(
        ws,
        |s, cx| {
            view(s, cx).child(
                rune::el()
                    .key("other-control")
                    .role("navigation")
                    .size(10., 10.)
                    .absolute(1., 1.)
                    .focusable(true),
            )
        },
        (1024., 700.),
        Env::new(true, 1.),
    );
    rt.on_key = Some(crate::app::input::on_window_key);
    rt.poll = Some(crate::app::poll);
    rt.set_full_keyboard_access(true);
    settle(&mut rt);
    let window = crate::app::input::TERMINAL_FOCUS;
    assert!(element(&rt, window).focused);
    let [x, y, w, h] = rect(&rt, window);
    assert!(element(&rt, "other-control").focusable);
    let option = Mods {
        alt: true,
        ..Mods::default()
    };
    let plain = Mods::default();
    let shifted = Mods {
        shift: true,
        ..plain
    };
    for (key, mods, expected) in [
        (Key::Text(" ".into()), plain, "space"),
        (Key::Tab, plain, "tab"),
        (Key::Tab, shifted, "tab"),
        (Key::Function(6), plain, "f6"),
        (Key::Left, plain, "arrow_left"),
        (Key::Right, plain, "arrow_right"),
        (Key::Up, plain, "arrow_up"),
        (Key::Down, plain, "arrow_down"),
        (Key::Home, plain, "home"),
        (Key::End, plain, "end"),
        (Key::PageUp, plain, "page_up"),
        (Key::PageDown, plain, "page_down"),
    ] {
        rt.key(KeyEvent { key, mods });
        rt.frame(1. / 60.);
        let keys = sent_keys(&sent);
        assert_eq!(keys.len(), 1, "{expected}: {keys:?}");
        assert_eq!(keys[0]["key"], expected);
        assert!(element(&rt, window).focused, "{expected} moved focus");
    }
    assert!(
        element(&rt, window).focus_visible,
        "keyboard navigation requests rings"
    );
    assert!(
        !rt.instances
            .iter()
            .any(|q| q.params[0] == 3. && q.rect == [x - 3., y - 3., w + 6., h + 6.]),
        "the terminal focus target must not paint the default window-sized ring"
    );
    rt.physical_input(PhysicalInput::Key {
        key: Code::AltLeft,
        mods: option,
        pressed: true,
        repeat: false,
        text: None,
        consumed_mods: plain,
    });
    rt.frame(0.);
    assert!(rt.state.held_option.left);
    click(&mut rt, "grid:block:a");
    assert!(element(&rt, window).focused && rt.state.held_option.left);
    let _ = sent_keys(&sent);
    let mods = Mods {
        shift: true,
        ..option
    };
    rt.physical_key_input(
        PhysicalInput::Key {
            key: Code::KeyB,
            mods,
            pressed: true,
            repeat: false,
            text: Some("B".into()),
            consumed_mods: mods,
        },
        KeyEvent {
            key: Key::Text("B".into()),
            mods,
        },
        Some('b'),
    );
    rt.frame(1. / 60.);
    let keys = sent_keys(&sent);
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0]["mods"], "shift+alt");
    assert_eq!(keys[0]["text"], "B");
    assert_eq!(keys[0]["consumed_mods"], "shift");
}

#[test]
fn one_option_key_alone_is_offered_found_and_told_to_the_window() {
    use rune::OptionAsAlt;
    let mut rt = terminal_settings(|ws| {
        ws.option_choice = true;
        ws.us_layout = Some(true);
    });
    rt.poll = Some(crate::app::poll);
    let told = |rt: &Runtime<Workspace>| rt.state.terminal_option_as_alt();
    assert_eq!(
        told(&rt),
        OptionAsAlt::Both,
        "a U.S. layout's Option is Alt"
    );
    reveal(&mut rt, "option-key");
    click(&mut rt, "option-key");
    settle(&mut rt);
    let listed: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "menuitem")
        .filter_map(|e| e.label)
        .collect();
    assert_eq!(listed, OptionKey::ALL.map(OptionKey::name));
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    });
    settle(&mut rt);

    for (label, key, alt) in [
        ("Left sends Alt", OptionKey::LeftAlt, OptionAsAlt::Left),
        ("Right sends Alt", OptionKey::RightAlt, OptionAsAlt::Right),
    ] {
        choose(&mut rt, "option-key", label);
        assert_eq!(rt.state.settings.terminal.option_key, key);
        let saved = Settings::load(&rt.state.settings_path).unwrap();
        assert_eq!(saved.terminal.option_key, key);
        assert_eq!(told(&rt), alt, "whatever the layout");
        rt.update(|s, _| s.us_layout = Some(false));
        assert_eq!(told(&rt), alt);
        rt.update(|s, _| s.us_layout = Some(true));
    }
    for query in ["left sends alt", "right sends"] {
        rt.update(|s, _| {
            s.settings_nav.search.text = query.into();
            s.settings_search_changed();
        });
        assert!(
            rt.state
                .settings_nav
                .hits()
                .iter()
                .any(|h| h.label == "Option key" && h.place == "Terminal"),
            "{query:?} finds the Option key row"
        );
    }
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn one_option_key_alone_sends_alt_and_the_other_composes() {
    use rune::{PhysicalInput, PhysicalKeyCode as Code};
    let (sender, sent) = flume::unbounded();
    let pane = |choice: OptionKey| {
        let (mut ws, _rx) = tabbed_workspace("split");
        for block in ["block:b", "block:c"] {
            live_terminal(&mut ws, block, &sender);
        }
        ws.option_choice = true;
        ws.us_layout = Some(true);
        ws.settings.terminal.option_key = choice;
        ws.settings.shortcut_file.overrides = rex_rune::keymap::Overrides::parse(
            &serde_json::json!([{"keys": "alt+e", "action": "client.settings"}]),
        );
        ws.local_keymap = crate::app::actions::resolve(&ws.settings.shortcut_file.overrides);
        ws.keymap_generation += 1;
        let mut rt = polled_runtime(ws);
        rt.frame(1. / 60.);
        rt
    };
    let option = |ctrl: bool, logo: bool| Mods {
        alt: true,
        ctrl,
        cmd: ctrl,
        logo,
        ..Mods::default()
    };
    // A native pair reports whether Option produced text, not which key was held.
    let send = |rt: &mut Runtime<Workspace>, key: Key, code: Code, mods: Mods, composed: bool| {
        let base = match code {
            Code::KeyB => Some('b'),
            Code::KeyE => Some('e'),
            Code::KeyX => Some('x'),
            _ => None,
        };
        for pressed in [true, false] {
            let input = PhysicalInput::Key {
                key: code,
                mods,
                pressed,
                repeat: false,
                text: match &key {
                    Key::Text(text) if pressed => Some(text.clone()),
                    _ => None,
                },
                consumed_mods: Mods {
                    alt: pressed && composed,
                    ..Mods::default()
                },
            };
            let event = KeyEvent {
                key: key.clone(),
                mods,
            };
            rt.physical_key_input(input, event, base);
            for _ in 0..3 {
                rt.frame(1. / 60.);
            }
        }
        let keys = sent_keys(&sent);
        let (press, release) = match &keys[..] {
            [] => return None,
            [press, release] => (press, release),
            _ => panic!("{key:?} sent {keys:?}"),
        };
        assert_eq!(release["action"], "release");
        assert_eq!(
            release["consumed_mods"], press["consumed_mods"],
            "a release as its press"
        );
        let s = |k: &str| press[k].as_str().unwrap().to_owned();
        let composing = press["composing"].as_bool().unwrap();
        Some([
            s("text"),
            s("mods"),
            s("consumed_mods"),
            composing.to_string(),
        ])
    };
    let text = |t: &str| Key::Text(t.into());
    let row = |press: [&str; 4]| Some(press.map(String::from));

    for (choice, alt, characters) in [
        (OptionKey::LeftAlt, Code::AltLeft, Code::AltRight),
        (OptionKey::RightAlt, Code::AltRight, Code::AltLeft),
    ] {
        let mut rt = pane(choice);
        let plain = option(false, false);
        let option_edge = |rt: &mut Runtime<Workspace>, key, pressed, still_alt| {
            rt.physical_input(PhysicalInput::Key {
                key,
                mods: Mods {
                    alt: still_alt,
                    ..Mods::default()
                },
                pressed,
                repeat: false,
                text: None,
                consumed_mods: Mods::default(),
            });
            rt.frame(0.);
        };
        option_edge(&mut rt, alt, true, true);
        // The side that sends Alt: Option+B is Alt+B (ESC b), Shift kept.
        let b = send(&mut rt, text("b"), Code::KeyB, plain, false);
        assert_eq!(b, row(["b", "alt", "", "false"]), "{choice:?}");
        let shifted = Mods {
            shift: true,
            ..plain
        };
        let big = send(&mut rt, text("B"), Code::KeyB, shifted, true);
        assert_eq!(big, row(["B", "shift+alt", "shift", "false"]), "{choice:?}");
        let modifiers = |rt: &mut Runtime<Workspace>| {
            assert_eq!(
                send(rt, text("x"), Code::KeyX, option(true, false), true),
                row(["x", "ctrl+alt", "", "false"])
            );
            assert_eq!(
                send(rt, text("x"), Code::KeyX, option(false, true), true),
                row(["x", "alt+super", "", "false"])
            );
            assert_eq!(
                send(rt, Key::Left, Code::ArrowLeft, plain, false),
                row(["", "alt", "", "false"])
            );
        };
        modifiers(&mut rt);
        option_edge(&mut rt, characters, true, true);
        assert_eq!(
            send(&mut rt, text("B"), Code::KeyB, shifted, true),
            row(["B", "shift+alt", "shift", "false"]),
            "both Options"
        );
        option_edge(&mut rt, alt, false, true);
        option_edge(&mut rt, characters, true, true);
        // The other side types what Option composes: ∫ on U.S.
        let composed = send(&mut rt, text("∫"), Code::KeyB, plain, true);
        assert_eq!(composed, row(["∫", "alt", "alt", "false"]), "{choice:?}");
        modifiers(&mut rt);
        option_edge(&mut rt, characters, false, false);
        assert_eq!(
            send(&mut rt, text("∫"), Code::KeyB, plain, true),
            row(["∫", "alt", "alt", "false"]),
            "no recorded Option side"
        );
        // Option+E on the composing side is the system's dead key: the window hands it to the
        // input method, which sends no key, so the Alt+E shortcut never sees it, and the pane
        // gets the accented letter it composes with the next key. On the Alt side the window
        // sends Alt+E, the shortcut's.
        rt.update(|s, tx| {
            crate::app::input::on_ime(s, &rune::Ime::Preedit("´".into(), None, vec![]), tx);
            crate::app::input::on_ime(s, &rune::Ime::Commit("é".into()), tx);
        });
        let pasted: Vec<String> = sent
            .try_iter()
            .filter_map(|c| match c {
                HostCommand::Terminal {
                    command: Command::Paste(text),
                    ..
                } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(pasted, ["é"], "{choice:?}");
        assert!(
            rt.state.panel.is_none(),
            "{choice:?}: a dead key is no shortcut"
        );
        let shortcut = send(&mut rt, text("e"), Code::KeyE, plain, false);
        assert_eq!(shortcut, None, "{choice:?}: the shortcut took it");
        assert!(
            rt.state.panel.is_some(),
            "{choice:?}: Alt+E opened Settings"
        );
    }
}

#[test]
fn key_sequence_hints_can_be_turned_off_without_changing_the_sequence() {
    use rune::{PhysicalInput, PhysicalKeyCode as Code};
    let pending = |hints: bool, hidden: bool| {
        let mut ws = workspace();
        ws.settings.terminal.key_sequence_hints = hints;
        if hidden {
            ws.settings.interface.toolbar = rex_rune::settings::interface::ToolbarBehavior::Hidden;
        }
        ws.settings.shortcut_file.overrides = rex_rune::keymap::Overrides::parse(
            &serde_json::json!([{"keys":"ctrl+b>c","action":"client.tab.new"}]),
        );
        ws.local_keymap = crate::app::actions::resolve(&ws.settings.shortcut_file.overrides);
        ws.keymap_generation += 1;
        let mut rt = runtime(ws);
        let mods = Mods {
            ctrl: true,
            ..Mods::default()
        };
        rt.physical_key_input(
            PhysicalInput::Key {
                key: Code::KeyB,
                mods,
                pressed: true,
                repeat: false,
                text: None,
                consumed_mods: Mods::default(),
            },
            KeyEvent {
                key: Key::Command('b'),
                mods,
            },
            None,
        );
        rt.frame(1. / 60.);
        let state = (
            rt.state.bindings.sequence.depth,
            has(&rt, "pending-sequence"),
        );
        std::fs::remove_file(&rt.state.settings_path).ok();
        state
    };
    for hidden in [false, true] {
        assert_eq!(pending(true, hidden), (1, true), "shown by default");
        assert_eq!(
            pending(false, hidden),
            (1, false),
            "the sequence still waits"
        );
    }
}

#[test]
fn held_selection_and_lost_focus_never_copy() {
    for cancel in [false, true] {
        let mut pane = Pane::new(b"alpha beta", |s| {
            s.settings.terminal.copy_on_selection = true;
            s.settings.terminal.primary_selection = true;
        });
        let (a, b) = (pane.at(0.1), pane.at(4.9));
        pane.rt.pointer_down(a.0, a.1);
        pane.rt.pointer_move(b.0, b.1);
        pane.worker();
        assert_eq!(pane.clipboard(), "sentinel", "not before release");
        assert_eq!(memory::get(), "primary sentinel");
        if cancel {
            pane.rt.update(|s, _| s.window_focus(false));
            pane.rt.pointer_move(b.0 + 5., b.1);
            pane.rt.frame(1. / 60.);
            assert!(!pane.rt.state.terminals.values().any(|t| t.selecting));
        }
        pane.rt.pointer_up(b.0, b.1);
        if !cancel {
            // The release happened, but focus was lost before the worker replied.
            pane.rt.update(|s, _| s.window_focus(false));
        }
        pane.worker();
        assert_eq!(pane.clipboard(), "sentinel");
        assert_eq!(memory::get(), "primary sentinel");
    }
}

#[test]
fn primary_drag_and_shift_over_mouse_program_never_paste() {
    let mut pane = Pane::new(b"plain", |s| s.settings.terminal.primary_selection = true);
    let (a, b) = (pane.at(1.), pane.at(10.));
    pane.rt.button_down(a.0, a.1, rune::PointerButton::Middle);
    pane.rt.pointer_move(b.0, b.1);
    pane.rt.pointer_move(a.0, a.1);
    pane.rt.button_up(a.0, a.1, rune::PointerButton::Middle);
    assert!(
        other_commands(&pane.sent).is_empty(),
        "dragging back is not a click"
    );

    let mut pane = Pane::new(b"\x1b[?1000hmenu", |s| {
        s.settings.terminal.primary_selection = true
    });
    pane.rt.physical_input(rune::PhysicalInput::Modifiers(Mods {
        shift: true,
        ..Default::default()
    }));
    pane.middle_click(2.);
    assert!(
        !other_commands(&pane.sent)
            .iter()
            .any(|c| c.contains("paste"))
    );
}

#[test]
fn terminal_controls_are_indexed_and_reachable_at_minimum_size() {
    for size in [(1024., 700.), (640., 480.)] {
        let mut ws = workspace_hosts(1);
        ws.perform(Intent::Settings, &mut rune::Tx::default());
        let mut rt = runtime_at(ws, size);
        settle(&mut rt);
        for (query, label, key) in [
            (
                "program background",
                "Keep program backgrounds",
                "program-background",
            ),
            ("osc 11", "Keep program backgrounds", "program-background"),
            ("cursor style", "Cursor style", "cursor-style"),
            ("force style", "Force style", "cursor-force"),
            ("blink", "Blink speed", "cursor-blink"),
            (
                "copy on selection",
                "Copy on selection",
                "copy-on-selection",
            ),
            (
                "primary selection",
                "Primary selection",
                "primary-selection",
            ),
            ("selection foreground", "Foreground", "selection-foreground"),
            ("selection background", "Background", "selection-background"),
            ("rounded corners", "Rounded corners", "selection-rounded"),
            ("key sequence", "Show key sequence hints", "sequence-hints"),
            (
                "recently used paths",
                "Show recently used paths",
                "show-recent-paths",
            ),
            (
                "generated titles",
                "Prefer generated titles",
                "generated-titles",
            ),
        ] {
            rt.update(|s, tx| {
                s.settings_nav.search.text = query.into();
                s.settings_search_changed();
                let index = s
                    .settings_nav
                    .hits()
                    .iter()
                    .position(|h| h.label == label && h.place == "Terminal")
                    .unwrap_or_else(|| panic!("missing {query}"));
                s.open_settings_hit(index, tx);
            });
            settle(&mut rt);
            let (control, scroll) = (rect(&rt, key), rect(&rt, "settings-scroll:terminal"));
            assert!(
                control[0] >= scroll[0] && control[0] + control[2] <= scroll[0] + scroll[2] + 0.5,
                "{size:?} {key} horizontal: {control:?} in {scroll:?}"
            );
            assert!(
                control[1] >= scroll[1] && control[1] + control[3] <= scroll[1] + scroll[3] + 0.5,
                "{size:?} {key} vertical: {control:?} in {scroll:?}"
            );
        }
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

/// A window at 2×, in the app's fonts while the camera is on.
fn studio(ws: Workspace, camera: bool) -> Runtime<Workspace> {
    let size = if std::env::var_os("REX_M25_MINIMUM").is_some() {
        (640., 480.)
    } else {
        (1024., 700.)
    };
    let mut rt = super::pane_verb_tests::studio(ws, size, Env::new(true, 2.), camera);
    settle(&mut rt);
    rt
}

/// The Terminal page as drawn from top to bottom, then with a bar cursor and an inverted,
/// square selection, and a selection of several rows in a pane with each corner style (see
/// `Camera`; run it alone: `-- the_terminal_page_draws --test-threads=1`).
#[test]
fn the_terminal_page_draws_its_cards_and_previews() {
    let on = Camera::new().is_some();
    if on {
        // Before anything is measured.
        drop(app_fonts());
    }
    // A camera per window: a painter keeps the glyphs of the first window it drew.
    let snap = |camera: &mut Option<Camera>, rt: &mut Runtime<Workspace>, name: &str| {
        if let Some(camera) = camera {
            camera.snap(rt, name);
        }
    };
    let page = |prepare: fn(&mut Workspace)| {
        let mut ws = workspace_hosts(2);
        prepare(&mut ws);
        ws.perform(Intent::Settings, &mut rune::Tx::default());
        ws.open_section(SettingsSection::Terminal);
        studio(ws, on)
    };
    let scroll_by = |rt: &mut Runtime<Workspace>, points: f32| {
        let scroll = rect(rt, "settings-scroll:terminal");
        let (x, y) = (scroll[0] + scroll[2] / 2., scroll[1] + scroll[3] / 2.);
        rt.pointer_move(x, y);
        rt.wheel(x, y, -points);
        settle(rt);
    };
    let mut rt = page(|_| {});
    let mut camera = Camera::new();
    snap(&mut camera, &mut rt, "terminal-page-1");
    for key in ["cursor-style", "selection-background", "generated-titles"] {
        reveal(&mut rt, key);
        snap(&mut camera, &mut rt, &format!("terminal-page-{key}"));
    }
    scroll_by(&mut rt, -10000.);
    for shot in 2..=4 {
        scroll_by(&mut rt, 420.);
        snap(&mut camera, &mut rt, &format!("terminal-page-{shot}"));
    }
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = page(|ws| {
        let t = &mut ws.settings.terminal;
        t.cursor_style = CursorStyle::Bar;
        t.selection_background = SelectionColor::CellForeground;
        t.selection_rounded = false;
    });
    scroll_by(&mut rt, 330.);
    snap(&mut Camera::new(), &mut rt, "terminal-page-bar-inverted");
    assert!(has(&rt, "selection-preview") || has(&rt, "cursor-preview"));
    std::fs::remove_file(&rt.state.settings_path).ok();

    for (control, label) in [
        ("cursor-style", "Bar"),
        ("selection-background", "Cell foreground"),
        ("selection-foreground", "Cell background"),
    ] {
        let mut rt = page(|_| {});
        reveal(&mut rt, control);
        click(&mut rt, control);
        settle(&mut rt);
        snap(&mut Camera::new(), &mut rt, &format!("picker-{control}"));
        press(&mut rt, Key::Escape);
        choose(&mut rt, control, label);
        std::fs::remove_file(&rt.state.settings_path).ok();
    }

    // A list opened from a control on the scrolled page, and the path's new home.
    let mut rt = page(|_| {});
    let mut camera = Camera::new();
    reveal(&mut rt, "selection-background");
    click(&mut rt, "selection-background");
    settle(&mut rt);
    snap(&mut camera, &mut rt, "terminal-page-list");
    press(&mut rt, Key::Escape);
    rt.update(|s, _| s.open_section(SettingsSection::About));
    settle(&mut rt);
    snap(&mut camera, &mut rt, "about-settings-path");
    std::fs::remove_file(&rt.state.settings_path).ok();

    // A large font: the samples grow with the terminals and are cut at the well's edge.
    let mut rt = page(|ws| ws.settings.font_size = 32.);
    snap(&mut Camera::new(), &mut rt, "terminal-page-large-font");
    let (well, sample) = (
        rect(&rt, "typography-preview"),
        rect(&rt, "typography-preview-sample"),
    );
    assert!(
        sample[1] >= well[1] && sample[1] + sample[3] <= well[1] + well[3],
        "every line is inside the well: {sample:?} in {well:?}"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();

    for (name, style, force) in [
        ("pane-cursor-program-block", CursorStyle::Bar, false),
        ("pane-cursor-forced-bar", CursorStyle::Bar, true),
        ("pane-cursor-forced-underline", CursorStyle::Underline, true),
    ] {
        let (mut ws, _host) = tabbed_workspace("single");
        ws.settings.terminal.cursor_style = style;
        ws.settings.terminal.cursor_force = force;
        let (sender, _sent) = flume::unbounded();
        framed_terminal(
            &mut ws,
            "block:a",
            &sender,
            b"Program requested a block (CSI 2 SP q)\r\n$ \x1b[2 q",
        );
        let mut rt = studio(ws, on);
        snap(&mut Camera::new(), &mut rt, name);
        std::fs::remove_file(&rt.state.settings_path).ok();
    }

    // A selection from the middle of one row to the middle of the third, in a pane.
    for (name, rounded, background) in [
        ("pane-selection-rounded", true, SelectionColor::Theme),
        ("pane-selection-square", false, SelectionColor::Theme),
        (
            "pane-selection-inverted",
            true,
            SelectionColor::CellForeground,
        ),
    ] {
        let (mut ws, _host) = tabbed_workspace("single");
        ws.settings.terminal.selection_rounded = rounded;
        ws.settings.terminal.selection_background = background;
        let (sender, _sent) = flume::unbounded();
        framed_terminal(
            &mut ws,
            "block:a",
            &sender,
            b"$ git status\r\nOn branch \x1b[35mfeature/tabs\x1b[0m\r\nnothing to commit, \x1b[32mworking tree clean\x1b[0m\r\n$ ",
        );
        let mut rt = studio(ws, on);
        let grid = rect(&rt, "grid:block:a");
        let cell = term::metrics(rt.state.settings.font_size).cell;
        let at = |col: f32, row: f32| (grid[0] + cell.0 * col, grid[1] + cell.1 * (row + 0.5));
        let (from, to) = (at(6.2, 0.), at(28.8, 2.));
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(to.0 - 20., to.1);
        rt.pointer_move(to.0, to.1);
        rt.pointer_up(to.0, to.1);
        settle(&mut rt);
        assert!(rt.state.terminals.values().all(|t| t.has_selection()));
        snap(&mut Camera::new(), &mut rt, name);
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

#[test]
fn keep_program_backgrounds_saves_locally_and_fills_osc11_panes_without_changing_geometry() {
    let (mut ws, host_rx) = tabbed_workspace("single");
    let (sender, term_rx) = flume::unbounded();
    framed_terminal(
        &mut ws,
        "block:a",
        &sender,
        b"\x1b]11;#1d2a2b\x1b\\hello\x1b[7mX\x1b[0m",
    );
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_section(SettingsSection::Terminal);
    let mut rt = runtime_at(ws, (1440., 1000.));
    settle(&mut rt);

    assert!(!rt.state.settings.terminal.keep_program_background);
    flip(&mut rt, "program-background");
    assert!(rt.state.settings.terminal.keep_program_background);
    assert!(
        Settings::load(&rt.state.settings_path)
            .unwrap()
            .terminal
            .keep_program_background
    );
    assert!(
        other_commands(&host_rx).is_empty(),
        "local-only: toggling sends no HostCommands"
    );
    assert!(
        other_commands(&term_rx).is_empty(),
        "local-only: toggling sends no terminal commands"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();

    // Pane rendering: off draws the chrome card; on fills both pane body and grid rows with
    // OSC 11 (0x1d2a2b) while keeping padding/grid geometry unchanged and sending nothing.
    let (mut ws, host_rx) = tabbed_workspace("single");
    let (sender, term_rx) = flume::unbounded();
    framed_terminal(
        &mut ws,
        "block:a",
        &sender,
        b"\x1b]11;#1d2a2b\x1b\\hello\x1b[7mX\x1b[0m",
    );
    let mut rt = runtime(ws);
    settle(&mut rt);

    let key = rt.state.term_key("block:a");
    let osc11 = crate::app::theme::rgb(0x1d2a2b);
    let osc11_fill = osc11.premul_srgb(1.);
    let grid_before = rect(&rt, "grid:block:a");
    assert_eq!(
        rt.state.terminals[&key].body(&rt.state.term_colors()),
        crate::app::theme::MIDNIGHT.card
    );
    assert!(
        !rt.elements().iter().any(|e| !e.exiting && e.fill == osc11),
        "OSC 11 fill is absent while off"
    );
    assert!(
        !rt.instances
            .iter()
            .any(|q| q.params[1] == rune::render::KIND_GLYPH && q.fill == osc11_fill),
        "inverse glyph does not use OSC 11 while off"
    );

    rt.update(|s, _| s.settings.terminal.keep_program_background = true);
    settle(&mut rt);

    assert_eq!(
        rt.state.terminals[&key].body(&rt.state.term_colors()),
        0x1d2a2b
    );
    assert!(
        rt.elements().iter().any(|e| !e.exiting && e.fill == osc11),
        "pane body fills with 0x1d2a2b when on"
    );
    assert!(
        rt.instances
            .iter()
            .any(|q| q.params[1] == rune::render::KIND_GLYPH && q.fill == osc11_fill),
        "grid row redraws with 0x1d2a2b when on"
    );
    assert_eq!(
        rect(&rt, "grid:block:a"),
        grid_before,
        "padding and grid geometry are unchanged"
    );
    assert!(other_commands(&host_rx).is_empty());
    assert!(other_commands(&term_rx).is_empty());
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[path = "local_echo_tests.rs"]
mod local_echo_tests;
