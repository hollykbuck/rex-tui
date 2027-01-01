//! Settings → Terminal's font picker, its Advanced font settings page, and what the
//! typography settings do to a pane. The pickers list `font_picker::TEST_FAMILIES`, not this
//! machine's fonts.
use super::pane_verb_tests::{Camera, app_fonts, framed_terminal, rect};
use super::*;
use crate::app::{
    font_picker::{FontPick, FontPurpose},
    fonts::Family,
    panel::SettingsSection,
    settings_nav::{Page, SubPage},
    term,
};
use rex_rune::{
    connection::Command,
    settings::typography::{BoldItalic, FontStyle, SpacingUnit, Typography},
};

/// Where a test opens Settings: a section's own page, or Advanced font settings.
#[derive(Clone, Copy)]
pub(super) enum Place {
    Section(SettingsSection),
    AdvancedFont,
}
pub(super) const TERMINAL: Place = Place::Section(SettingsSection::Terminal);
const TERMINAL_PAGE: Page = Page::Section(SettingsSection::Terminal);
const ADVANCED: Page = Page::Sub(SubPage::AdvancedFont);

const MONO: [&str; 4] = [
    "DejaVu Sans Mono",
    "Hack Nerd Font Mono",
    "IBM Plex Mono",
    "JetBrainsMono Nerd Font",
];
const ALL: [&str; 9] = [
    "DejaVu Sans Mono",
    "Hack Nerd Font Mono",
    "IBM Plex Mono",
    "Inter",
    "JetBrainsMono Nerd Font",
    "Noto Color Emoji",
    "Noto Sans",
    "Noto Sans CJK JP",
    "Symbols Nerd Font",
];

pub(super) fn settle(rt: &mut Runtime<Workspace>) {
    for _ in 0..90 {
        rt.frame(1. / 60.);
    }
}

/// Settings open on `section` in a window that fits the dialog.
pub(super) fn settings_on(
    section: Place,
    prepare: impl FnOnce(&mut Workspace),
) -> Runtime<Workspace> {
    let mut ws = workspace_hosts(2);
    prepare(&mut ws);
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    match section {
        Place::AdvancedFont => ws.open_advanced_fonts(&mut rune::Tx::default()),
        Place::Section(section) => ws.open_section(section),
    }
    // The app's own frame hook: it scrolls a list's selection into view.
    let mut rt = polled_runtime_at(ws, (1440., 1000.));
    settle(&mut rt);
    rt
}

pub(super) fn element(rt: &Runtime<Workspace>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("missing {key}"))
}

pub(super) fn tap(rt: &mut Runtime<Workspace>, key: &str) {
    rt.update(|_, tx| tx.scroll_into_view(key));
    settle(rt);
    click(rt, key);
    settle(rt);
}

fn pick(rt: &Runtime<Workspace>) -> Option<FontPick> {
    match rt.state.panel.as_ref()?.kind {
        PanelKind::Fonts(pick) => Some(pick),
        _ => None,
    }
}

pub(super) fn on_settings(rt: &Runtime<Workspace>) -> bool {
    matches!(
        rt.state.panel.as_ref().map(|p| &p.kind),
        Some(PanelKind::Settings)
    )
}

/// The families the open picker has built rows for, top to bottom.
fn listed(rt: &Runtime<Workspace>) -> Vec<String> {
    let mut rows: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.role == "menuitem" && e.path.contains("menu-surface"))
        .map(|e| (e.rect[1], e.label.unwrap_or_default()))
        .collect();
    rows.sort_by(|a, b| a.0.total_cmp(&b.0));
    rows.into_iter().map(|(_, label)| label).collect()
}

/// Press the picker's row for `family`.
pub(super) fn choose_family(rt: &mut Runtime<Workspace>, family: &str) {
    let find = |rt: &Runtime<Workspace>| {
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.role == "menuitem" && e.label.as_deref() == Some(family))
            .unwrap_or_else(|| panic!("{family} is not listed"))
    };
    // The list is as tall as its side of the control allows: scroll to a row further down.
    let list = element(rt, "results-scroll").rect;
    for _ in 0..40 {
        let row = find(rt);
        if row.visible[3] >= row.rect[3] - 0.5 {
            break;
        }
        let below = row.rect[1] + row.rect[3] > list[1] + list[3];
        rt.wheel(
            list[0] + list[2] / 2.,
            list[1] + list[3] / 2.,
            if below { -40. } else { 40. },
        );
        for _ in 0..12 {
            rt.frame(1. / 60.);
        }
    }
    let row = find(rt).rect;
    rt.pointer_down(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    rt.pointer_up(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    settle(rt);
}

fn type_text(rt: &mut Runtime<Workspace>, text: &str) {
    for c in text.chars() {
        press(rt, Key::Text(c.to_string()));
    }
    settle(rt);
}

fn shrink_font_picker(park_pointer: bool) -> Runtime<Workspace> {
    let mut rt = settings_on(TERMINAL, |ws| {
        ws.settings.font_family = "IBM Plex Mono".into()
    });
    rt.set_viewport((640., 546.), 1.);
    settle(&mut rt);
    tap(&mut rt, "font-choose");
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    let third = rect(&rt, "entry:2");
    if park_pointer {
        let [x, y, w, h] = third;
        rt.pointer_move(x + w / 2., y + h / 2.);
        settle(&mut rt);
    }
    for _ in 0..2 {
        press(&mut rt, Key::Down);
    }
    settle(&mut rt);
    for (h, rows) in [(546., 5.), (545., 4.)] {
        rt.set_viewport((640., h), 1.);
        settle(&mut rt);
        let list = rect(&rt, "results-scroll");
        let row = rect(&rt, "entry:4");
        assert_eq!(list[3], rows * 29.);
        assert!(
            row[1] >= list[1] && row[1] + row[3] <= list[1] + list[3] + 0.1,
            "{row:?} in {list:?}"
        );
        assert_eq!(rt.state.panel.as_ref().unwrap().selected, 4);
    }
    if park_pointer {
        assert_eq!(rect(&rt, "entry:3"), third);
    }
    rt
}

#[test]
fn shrinking_the_font_picker_keeps_the_fifth_choice_visible() {
    let mut rt = shrink_font_picker(false);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.settings.font_family, ALL[4]);
}

#[test]
fn shrinking_the_font_picker_under_a_parked_pointer_keeps_the_keyboard_target() {
    let mut rt = shrink_font_picker(true);
    press(&mut rt, Key::Enter);
    assert_eq!(rt.state.settings.font_family, ALL[4]);

    for move_first in [false, true] {
        let mut rt = shrink_font_picker(true);
        // The fourth font has scrolled under the pointer where the third used to be.
        let [x, y, w, h] = rect(&rt, "entry:3");
        let (mut x, y) = (x + w / 2., y + h / 2.);
        if move_first {
            x += 1.;
            rt.pointer_move(x, y);
            settle(&mut rt);
            assert_eq!(rt.state.panel.as_ref().unwrap().selected, 3);
        }
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        settle(&mut rt);
        assert_eq!(rt.state.settings.font_family, ALL[3]);
    }
}

#[test]
fn minimum_font_picker_fits_four_whole_rows_above_the_sample() {
    let mut rt = settings_on(TERMINAL, |ws| {
        ws.settings.font_family = "IBM Plex Mono".into()
    });
    rt.set_viewport((640., 480.), 1.);
    settle(&mut rt);
    tap(&mut rt, "font-choose");
    let frame = rect(&rt, "menu-surface");
    assert_popup_shadow(&rt, "menu-surface", "menu-content");
    let list = rect(&rt, "results-scroll");
    let selected = rect(&rt, "entry:2");
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 2);
    assert!(
        frame[1] >= 100. && frame[1] + frame[3] <= 472.1,
        "{frame:?}"
    );
    assert!(list[3] >= 116. && list[3] % 29. == 0., "{list:?}");
    assert!(selected[1] >= list[1] && selected[1] + selected[3] <= list[1] + list[3]);
    assert!(list[1] + list[3] <= rect(&rt, "font-sample-rule")[1]);
}

/// Choose `label` from the popup of the control keyed `control`.
pub(super) fn choose(rt: &mut Runtime<Workspace>, control: &str, label: &str) {
    tap(rt, control);
    let row = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.role == "menuitem" && e.label.as_deref() == Some(label))
        .unwrap_or_else(|| panic!("no {label} in the list of {control}"))
        .rect;
    rt.pointer_down(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    rt.pointer_up(row[0] + row[2] / 2., row[1] + row[3] / 2.);
    settle(rt);
}

#[test]
fn the_font_picker_finds_families_by_abbreviation_best_first() {
    let mut rt = settings_on(TERMINAL, |_| {});
    tap(&mut rt, "font-choose");
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    assert_eq!(listed(&rt), ALL);
    type_text(&mut rt, "jbm");
    assert_eq!(listed(&rt), ["JetBrainsMono Nerd Font"]);
    // The row is still one label for assistive technology, and one text element.
    let label = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some("JetBrainsMono Nerd Font"));
    assert!(label.is_some(), "the label is drawn whole");
    for _ in 0..3 {
        press(&mut rt, Key::Backspace);
    }
    // A word inside each name: best placed first, not alphabetical. JetBrainsMono's is
    // furthest in, so it is last.
    type_text(&mut rt, "nerd");
    assert_eq!(
        listed(&rt),
        [
            "Symbols Nerd Font",
            "Hack Nerd Font Mono",
            "JetBrainsMono Nerd Font"
        ]
    );
}

#[test]
fn the_font_picker_opens_under_its_button_on_monospaced_with_the_font_in_use_selected() {
    let mut rt = settings_on(TERMINAL, |_| {});
    let before = rt.state.settings.font_fallbacks.clone();
    assert_eq!(
        element(&rt, "font-name").text.as_deref(),
        Some("JetBrainsMono Nerd Font"),
        "the row names the saved family"
    );
    tap(&mut rt, "font-choose");
    assert_eq!(
        pick(&rt),
        Some(FontPick {
            purpose: FontPurpose::Terminal,
            mono: true
        })
    );
    // Monospaced lists only families fontconfig calls fixed pitch, and the bundled one.
    assert_eq!(listed(&rt), MONO);
    let entries = rt.state.entries();
    let current: Vec<&str> = entries
        .iter()
        .filter(|e| e.current)
        .map(|e| e.label.as_str())
        .collect();
    assert_eq!(current, ["JetBrainsMono Nerd Font"], "only it is checked");
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 3);

    // Against the button, over the page, which stays where it was; the field has the keys.
    let (button, list) = (rect(&rt, "font-choose"), rect(&rt, "menu-surface"));
    let gap = list[1] - (button[1] + button[3]);
    assert!((0. ..=8.).contains(&gap), "{list:?} under {button:?}");
    assert!(
        (list[0] + list[2] - button[0] - button[2]).abs() < 1.,
        "trailing edges meet: {list:?} and {button:?}"
    );
    assert!(has(&rt, "dialog") && element(&rt, "dialog").inert);
    assert!(focused(&rt).unwrap().contains("popup-search"));

    // Tab lists every family, and the selection stays on the font in use.
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    assert_eq!(pick(&rt).map(|p| p.mono), Some(false));
    assert_eq!(listed(&rt), ALL);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 4);
    assert!(focused(&rt).unwrap().contains("popup-search"));

    // Typing searches the scope on screen, whatever the case.
    type_text(&mut rt, "NOTO");
    assert_eq!(
        listed(&rt),
        ["Noto Color Emoji", "Noto Sans", "Noto Sans CJK JP"]
    );
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    assert!(listed(&rt).is_empty());
    assert_eq!(
        element(&rt, "font-none").text.as_deref(),
        Some("No monospaced fonts match. Tab lists all fonts.")
    );
    // The segments press too, and leave the keyboard in the field.
    tap(&mut rt, "font-scope:all");
    assert_eq!(listed(&rt).len(), 3);
    assert!(focused(&rt).unwrap().contains("popup-search"));
    tap(&mut rt, "font-scope:mono");
    assert!(listed(&rt).is_empty());

    // Escape closes the picker only, and the keyboard goes back to the button.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(on_settings(&rt));
    assert!(
        focused(&rt).is_some_and(|path| path.contains("font-choose")),
        "{:?}",
        focused(&rt)
    );
    assert_eq!(rt.state.settings.font_family, "JetBrainsMono Nerd Font");
    assert_eq!(
        rt.state.settings.font_fallbacks, before,
        "picker cancellation changes no preferences"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn choosing_a_font_saves_it_draws_it_at_once_and_asks_no_server() {
    let mut ws = workspace_hosts(2);
    let requests = capture_host(&mut ws, 0);
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_section(SettingsSection::Terminal);
    let mut rt = runtime_at(ws, (1440., 1000.));
    settle(&mut rt);
    assert!(shown(
        &rt,
        "JetBrainsMono Nerd Font isn't installed, so terminals use IBM Plex Mono (bundled)."
    ));
    let launched = rt.font_families().1.to_owned();

    tap(&mut rt, "font-choose");
    type_text(&mut rt, "hack");
    assert_eq!(listed(&rt), ["Hack Nerd Font Mono"]);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(on_settings(&rt), "back on the page it was opened from");
    assert_eq!(rt.state.settings_section, SettingsSection::Terminal);
    assert_eq!(rt.state.settings.font_family, "Hack Nerd Font Mono");
    assert_eq!(
        element(&rt, "font-name").text.as_deref(),
        Some("Hack Nerd Font Mono")
    );
    // It is what terminals are drawn in now: nothing waits for a relaunch, so the page
    // has nothing pending to explain and no notice says to reopen anything.
    assert!(shown(&rt, "Every terminal follows at once."));
    assert!(!has(&rt, "font-drawn") && !has(&rt, "font-missing"));
    assert!(rt.state.notices.is_empty());
    assert_eq!(rt.state.fonts.requested, "Hack Nerd Font Mono");
    assert_eq!(rt.state.fonts.terminal, Some("Hack Nerd Font Mono"));
    // The stack a launch with it would load is behind the mono slot of this window.
    let stack = (rt.state.fonts.load)("Hack Nerd Font Mono", &[]).families.1;
    assert_ne!(launched, stack);
    assert_eq!(rt.font_families().1, stack);
    let saved = Settings::load(&rt.state.settings_path).unwrap();
    assert_eq!(saved.font_family, "Hack Nerd Font Mono");
    assert!(saved.font_fallbacks.is_empty());

    // It is the checked one now.
    tap(&mut rt, "font-choose");
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 1);
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    // Back to the family this launch started with.
    tap(&mut rt, "font-choose");
    choose_family(&mut rt, "JetBrainsMono Nerd Font");
    assert_eq!(rt.state.settings.font_family, "JetBrainsMono Nerd Font");
    assert_eq!(rt.state.fonts.terminal, Some("JetBrainsMono Nerd Font"));
    assert!(rt.state.notices.is_empty());
    assert!(
        requests.try_iter().next().is_none(),
        "font preferences are entirely local"
    );
    std::fs::remove_file(&rt.state.settings_path).unwrap();
}

#[test]
fn a_proportional_font_in_use_opens_the_picker_on_all_fonts() {
    let mut rt = settings_on(TERMINAL, |ws| ws.settings.font_family = "Noto Sans".into());
    tap(&mut rt, "font-choose");
    assert_eq!(pick(&rt).map(|p| p.mono), Some(false));
    assert_eq!(listed(&rt), ALL);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 6);
    // A family that isn't installed at all is in neither list: Monospaced, nothing checked.
    let mut rt = settings_on(TERMINAL, |ws| ws.settings.font_family = "MonoLisa".into());
    tap(&mut rt, "font-choose");
    assert_eq!(pick(&rt).map(|p| p.mono), Some(true));
    assert!(rt.state.entries().iter().all(|e| !e.current));
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 0);
}

#[test]
fn a_picker_opened_before_the_fonts_are_read_moves_to_all_fonts_for_a_proportional_font() {
    // Nothing read yet: the picker can't tell, so it opens on Monospaced.
    let mut rt = settings_on(TERMINAL, |ws| {
        ws.settings.font_family = "Noto Sans".into();
        ws.fonts.catalog = Some(Vec::new());
    });
    tap(&mut rt, "font-choose");
    assert_eq!(pick(&rt).map(|p| p.mono), Some(true));
    rt.state.fonts.catalog = Some(crate::app::fonts::catalog(
        crate::app::font_picker::TEST_FAMILIES.iter().copied(),
    ));
    rt.state.font_catalog_read();
    settle(&mut rt);
    assert_eq!(pick(&rt).map(|p| p.mono), Some(false));
    assert_eq!(listed(&rt), ALL);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 6);
}

#[test]
fn a_long_list_builds_only_the_rows_near_the_window_and_reveals_the_font_in_use() {
    let mut rt = settings_on(TERMINAL, |ws| {
        ws.fonts.catalog = Some(
            (0..3000)
                .map(|i| Family::new(&format!("Family {i:04}"), i % 10 == 0))
                .collect(),
        );
        ws.settings.font_family = "Family 2500".into();
    });
    tap(&mut rt, "font-choose");
    assert_eq!(rt.state.entries().len(), 300, "the monospaced tenth");
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    assert_eq!(rt.state.entries().len(), 3000);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 2500);
    let built = listed(&rt);
    assert!(built.len() < 120, "{} of 3000 rows were built", built.len());
    // The font in use is in view, inside the list.
    let inside = |rt: &Runtime<Workspace>, family: &str| {
        let view = rect(rt, "results-scroll");
        rt.elements()
            .into_iter()
            .find(|e| !e.exiting && e.role == "menuitem" && e.label.as_deref() == Some(family))
            .is_some_and(|row| {
                row.rect[1] >= view[1] - 1. && row.rect[1] + row.rect[3] <= view[1] + view[3] + 1.
            })
    };
    assert!(inside(&rt, "Family 2500"), "{built:?}");
    let list = rect(&rt, "menu-surface");
    assert!(
        list[3] < 450.,
        "about ten rows plus the family sample: {list:?}"
    );
    let [_, _, _, thumb] = rt.state.switcher_fx.thumb.get();
    assert!(thumb > 0., "a thumb says there is more");

    // Page Down moves a screenful and keeps the selection in view; arrows one row.
    press(&mut rt, Key::PageDown);
    press(&mut rt, Key::Down);
    settle(&mut rt);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 2511);
    assert!(inside(&rt, "Family 2511"));
    for _ in 0..80 {
        press(&mut rt, Key::PageDown);
    }
    settle(&mut rt);
    assert_eq!(rt.state.panel.as_ref().unwrap().selected, 2999);
    assert!(inside(&rt, "Family 2999"));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.settings.font_family, "Family 2999");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn advanced_font_settings_is_a_page_of_terminal_that_back_and_escape_leave() {
    let mut rt = settings_on(TERMINAL, |_| {});
    let selected = |rt: &Runtime<Workspace>| element(rt, "settings-section:terminal").fill.a > 0.;
    assert!(selected(&rt));
    tap(&mut rt, "open-advanced-font");
    assert_eq!(rt.state.settings_page(), ADVANCED);
    assert!(shown(&rt, "Advanced font settings"));
    assert!(selected(&rt), "Terminal stays selected in the section list");
    for key in [
        "settings-back",
        "advanced-font-preview",
        "line-height-larger",
        "char-spacing-larger",
        "char-spacing-unit",
        "bold-italic",
        "fallback-add",
    ] {
        assert!(has(&rt, key), "{key} is on the page");
    }
    assert!(
        !has(&rt, "font-choose"),
        "the Terminal page is not under it"
    );

    // Escape goes back to Terminal, Settings still open, the keyboard on the row.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(on_settings(&rt));
    assert_eq!(rt.state.settings_page(), TERMINAL_PAGE);
    assert!(
        focused(&rt).is_some_and(|path| path.contains("open-advanced-font")),
        "{:?}",
        focused(&rt)
    );
    // Return on the row opens it again; Back leaves it as Escape does.
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.settings_page(), ADVANCED);
    // The row went with its page: the keyboard is on Back, which Return presses.
    assert!(
        focused(&rt).is_some_and(|path| path.contains("settings-back")),
        "{:?}",
        focused(&rt)
    );
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.settings_page(), TERMINAL_PAGE);
    assert!(focused(&rt).is_some_and(|path| path.contains("open-advanced-font")));
    tap(&mut rt, "open-advanced-font");
    tap(&mut rt, "settings-back");
    assert_eq!(rt.state.settings_page(), TERMINAL_PAGE);
    assert!(on_settings(&rt));
    // On a section's own page Escape closes Settings, as it always has.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.panel.is_none());

    // Another section, then Terminal again: the section's own page, not the one under it.
    let mut rt = settings_on(Place::AdvancedFont, |_| {});
    tap(&mut rt, "settings-section:interface");
    tap(&mut rt, "settings-section:terminal");
    assert_eq!(rt.state.settings_page(), TERMINAL_PAGE);
    assert!(has(&rt, "font-choose"));
}

/// What a pane's worker was told its size is, in order: (columns, rows, cell width, cell
/// height).
fn resizes(sent: &flume::Receiver<HostCommand>) -> Vec<(u16, u16, u16, u16)> {
    sent.try_iter()
        .filter_map(|c| match c {
            HostCommand::Terminal {
                command: Command::Resize(cols, rows, w, h),
                ..
            } => Some((cols, rows, w, h)),
            _ => None,
        })
        .collect()
}

#[test]
fn line_height_and_character_spacing_change_the_rows_and_columns_a_server_is_told() {
    let _families = rune::text::with_families("Inter", "Inter");
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, b"$ ");
    // This client sizes the pane.
    for term in ws.terminals.values_mut() {
        term.connection.model.lock().unwrap().owner = true;
    }
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_advanced_fonts(&mut rune::Tx::default());
    let mut rt = runtime_at(ws, (1440., 1000.));
    settle(&mut rt);
    let key = rt.state.term_key("block:a");
    let pane = rt.state.terminals[&key].rect;
    // Rows/columns use the exact local cell; only the wire cell dimensions round up.
    let expected_resize = |(cw, ch): (f32, f32)| {
        (
            (pane[2] / cw).floor() as u16,
            (pane[3] / ch).floor() as u16,
            cw.ceil() as u16,
            ch.ceil() as u16,
        )
    };
    let plain = *resizes(&sent).last().expect("the pane's size");
    // The natural row height at the saved size in points, converted to pixels.
    let natural =
        (rt.state.settings.font_size * crate::app::platform::fonts::PT_TO_PX * 1.4).ceil();
    assert_eq!(plain.3, natural as u16);
    assert_eq!(plain, expected_resize(rt.state.metrics().cell));

    // +20%: four steps of the stepper.
    for _ in 0..4 {
        tap(&mut rt, "line-height-larger");
    }
    assert_eq!(rt.state.settings.terminal.font.line_height, 20);
    let tall_height = (natural * 1.2).ceil();
    assert_eq!(rt.state.metrics().cell.1, tall_height);
    let told = resizes(&sent);
    assert_eq!(told.len(), 4, "one size for each step: {told:?}");
    let tall = told[3];
    assert_eq!(
        tall.3, tall_height as u16,
        "the cell's new height in points"
    );
    assert_eq!(tall, expected_resize(rt.state.metrics().cell));
    assert!(tall.1 < plain.1, "fewer rows: {plain:?} then {tall:?}");
    // The preview's three lines are three of the new rows.
    let sample = rect(&rt, "advanced-font-preview-sample");
    assert!((sample[3] - 3. * tall_height).abs() < 0.5, "{sample:?}");

    // Two points of character spacing: wider cells, so fewer columns, and the same rows.
    tap(&mut rt, "char-spacing-larger");
    tap(&mut rt, "char-spacing-larger");
    let told = resizes(&sent);
    assert_eq!(told.len(), 2, "{told:?}");
    let wide = told[1];
    assert_eq!(wide, expected_resize(rt.state.metrics().cell));
    assert_eq!((wide.1, wide.3), (tall.1, tall.3), "the same rows");
    let font = rt.state.settings.terminal.font.clone();
    assert_eq!(font.spacing, 2);
    let size = rt.state.settings.font_size * crate::app::platform::fonts::PT_TO_PX;
    let before = term::metrics_for(size, &Typography::default()).cell.0;
    let after = term::metrics_for(size, &font).cell.0;
    assert!((after - before - 2. * crate::app::platform::fonts::PT_TO_PX).abs() < 1e-3);
    assert!((pane[2] / after).floor() < (pane[2] / before).floor());

    // A step at the end of the range changes nothing and tells the server nothing.
    rt.update(|s, _| s.edit_typography(|font| font.line_height = 100));
    settle(&mut rt);
    resizes(&sent);
    tap(&mut rt, "line-height-larger");
    assert_eq!(rt.state.settings.terminal.font.line_height, 100);
    assert!(resizes(&sent).is_empty());

    let saved = Settings::load(&rt.state.settings_path)
        .unwrap()
        .terminal
        .font;
    assert_eq!((saved.line_height, saved.spacing), (100, 2));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_pane_this_client_does_not_size_is_never_told_a_size() {
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, sent) = flume::unbounded();
    framed_terminal(&mut ws, "block:a", &sender, b"$ ");
    let mut rt = runtime(ws);
    settle(&mut rt);
    rt.update(|s, _| {
        s.edit_typography(|font| {
            font.line_height = 40;
            font.spacing = 3;
        })
    });
    settle(&mut rt);
    assert!(resizes(&sent).is_empty(), "another client owns its size");
    // It is drawn on the new grid all the same: its cursor is one of the new cells.
    // +40% over the natural height at the saved size in points, in pixels.
    let natural =
        (rt.state.settings.font_size * crate::app::platform::fonts::PT_TO_PX * 1.4).ceil();
    let height = (natural * 1.4).ceil();
    assert_eq!(rt.state.metrics().cell.1, height);
    let cursor = rect(&rt, "gblock:a/cursor");
    assert_eq!(cursor[3], height, "{cursor:?} is a cell tall");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn the_style_spacing_unit_and_bold_italic_choices_save_and_apply_at_once() {
    // A family with Regular and Bold alone, as the style list always offered.
    let mut rt = settings_on(TERMINAL, |ws| ws.fonts.weights = &[400, 700]);
    choose(&mut rt, "font-weight", "Bold");
    assert!(on_settings(&rt));
    tap(&mut rt, "open-advanced-font");
    tap(&mut rt, "font-italic");
    // Regular and Bold are saved as the style they always were, with no new key.
    assert_eq!(rt.state.settings.terminal.font.style, FontStyle::BoldItalic);
    assert_eq!(rt.state.settings.terminal.font.weight, None);
    let style = rt.state.metrics().style;
    assert_eq!((style.weight, style.italic), (700., true));
    // The value says its unit, one name for it everywhere: points are "pt".
    let spacing = |rt: &Runtime<Workspace>| {
        let stepper = element(rt, "char-spacing-smaller").rect;
        rt.elements()
            .into_iter()
            .filter(|e| {
                !e.exiting && e.rect[0] > stepper[0] && (e.rect[1] - stepper[1]).abs() < 12.
            })
            .find_map(|e| e.text.filter(|t| t.ends_with("pt") || t.ends_with('%')))
            .expect("the spacing's value")
    };
    assert_eq!(spacing(&rt), "0 pt");
    assert!(shown(&rt, "Points, from \u{2212}3 to +12."));
    assert!(!shown(&rt, "px"));
    tap(&mut rt, "char-spacing-larger");
    assert_eq!(spacing(&rt), "+1 pt");
    // Sharing a row with the unit toggle keeps both steppers aligned.
    let edges = |rt: &Runtime<Workspace>, key: &str| {
        let (less, more) = (
            element(rt, &format!("{key}-smaller")).rect,
            element(rt, &format!("{key}-larger")).rect,
        );
        (less[0], more[0] + more[2])
    };
    assert_eq!(edges(&rt, "line-height"), edges(&rt, "char-spacing"));
    let [x, y, w, h] = element(&rt, "char-spacing-unit").rect;
    assert_eq!(w, 76.);
    assert_eq!(element(&rt, "character-spacing").rect[3], 48.);
    rt.pointer_down(x + w * 0.75, y + h / 2.);
    rt.pointer_up(x + w * 0.75, y + h / 2.);
    settle(&mut rt);
    assert!(on_settings(&rt));
    let font = rt.state.settings.terminal.font.clone();
    assert_eq!((font.spacing, font.spacing_unit), (1, SpacingUnit::Percent));
    assert_eq!(spacing(&rt), "+1%");
    press(&mut rt, Key::Left);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(
        rt.state.settings.terminal.font.spacing_unit,
        SpacingUnit::Px
    );
    press(&mut rt, Key::Right);
    press(&mut rt, Key::Text(" ".into()));
    assert_eq!(
        rt.state.settings.terminal.font.spacing_unit,
        SpacingUnit::Percent
    );
    assert!(shown(&rt, "A share of the character's width"));
    assert_eq!(edges(&rt, "line-height"), edges(&rt, "char-spacing"));
    tap(&mut rt, "char-spacing-larger");
    assert_eq!(rt.state.settings.terminal.font.spacing, 6, "5% a step");
    tap(&mut rt, "char-spacing-smaller");
    tap(&mut rt, "char-spacing-smaller");
    assert_eq!(rt.state.settings.terminal.font.spacing, -4);

    choose(&mut rt, "bold-italic", "Italic only");
    let m = rt.state.metrics();
    assert!(!m.bold && m.italic);
    assert_eq!(rt.state.settings_page(), ADVANCED);

    let saved = Settings::load(&rt.state.settings_path)
        .unwrap()
        .terminal
        .font;
    assert_eq!(
        saved,
        Typography {
            style: FontStyle::BoldItalic,
            weight: None,
            bold_weight: None,
            line_height: 0,
            spacing: -4,
            spacing_unit: SpacingUnit::Percent,
            ligatures: false,
            bold_italic: BoldItalic::ItalicOnly,
        }
    );
    // The Terminal page's row says what is away from its default; more than two would
    // not fit the row, so they are counted.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(shown(&rt, "3 changes"));
    rt.update(|s, _| s.edit_typography(|font| font.set_italic(false)));
    settle(&mut rt);
    assert!(shown(&rt, "Spacing \u{2212}4% · Italic only"));
    rt.update(|s, _| s.edit_typography(|font| font.line_height = 10));
    settle(&mut rt);
    assert!(shown(&rt, "3 changes"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn fallback_fonts_are_added_from_all_fonts_and_kept_in_the_order_given() {
    let mut rt = settings_on(Place::AdvancedFont, |_| {});
    assert!(!has(&rt, "fallback:0"), "none to begin with");
    let note = "Every terminal follows a change to the list at once. After the list come the bundled IBM Plex Mono and Symbols Nerd Font, then the system's own fallbacks for other scripts and symbols.";
    assert_eq!(element(&rt, "fallback-note").text.as_deref(), Some(note));
    let launched = rt.font_families().1.to_owned();

    for family in ["Noto Color Emoji", "Symbols Nerd Font", "Noto Sans CJK JP"] {
        tap(&mut rt, "fallback-add");
        assert_eq!(
            pick(&rt),
            Some(FontPick {
                purpose: FontPurpose::Fallback,
                mono: false
            }),
            "a fallback's picker opens on All fonts"
        );
        assert_eq!(listed(&rt), ALL);
        choose_family(&mut rt, family);
        assert!(on_settings(&rt));
        assert_eq!(rt.state.settings_page(), ADVANCED);
    }
    let order = |rt: &Runtime<Workspace>| rt.state.settings.font_fallbacks.clone();
    assert_eq!(
        order(&rt),
        ["Noto Color Emoji", "Symbols Nerd Font", "Noto Sans CJK JP"]
    );
    assert!(has(&rt, "fallback:2") && !has(&rt, "fallback:3"));
    // Nothing is pending: the note is the same and the stack is in use already, in the
    // order given.
    assert_eq!(element(&rt, "fallback-note").text.as_deref(), Some(note));
    assert!(rt.state.notices.is_empty());
    let stack = |rt: &Runtime<Workspace>| {
        (rt.state.fonts.load)(
            &rt.state.settings.font_family,
            &rt.state.settings.font_fallbacks,
        )
        .families
        .1
    };
    assert_ne!(rt.font_families().1, launched);
    assert_eq!(rt.font_families().1, stack(&rt));

    // The picker can't add a family twice, or the terminal font: both say why.
    tap(&mut rt, "fallback-add");
    let entries = rt.state.entries();
    let unavailable: Vec<(&str, &str)> = entries
        .iter()
        .filter(|e| !e.enabled)
        .map(|e| (e.label.as_str(), e.detail.as_str()))
        .collect();
    assert_eq!(
        unavailable,
        [
            ("JetBrainsMono Nerd Font", "Terminal font"),
            ("Noto Color Emoji", "Added"),
            ("Noto Sans CJK JP", "Added"),
            ("Symbols Nerd Font", "Added"),
        ]
    );
    assert_eq!(
        rt.state.panel.as_ref().unwrap().selected,
        0,
        "the selection starts on a family that can be added"
    );
    choose_family(&mut rt, "Noto Color Emoji");
    assert!(pick(&rt).is_some(), "an added family does nothing");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert_eq!(order(&rt).len(), 3);
    assert!(focused(&rt).is_some_and(|path| path.contains("fallback-add")));

    // Move up, move down and remove; the ends of the list can't move past them.
    tap(&mut rt, "fallback-up:Noto Sans CJK JP");
    assert_eq!(
        order(&rt),
        ["Noto Color Emoji", "Noto Sans CJK JP", "Symbols Nerd Font"]
    );
    tap(&mut rt, "fallback-up:Noto Color Emoji");
    tap(&mut rt, "fallback-down:Symbols Nerd Font");
    assert_eq!(order(&rt).len(), 3);
    assert_eq!(order(&rt)[0], "Noto Color Emoji");
    tap(&mut rt, "fallback-down:Noto Color Emoji");
    assert_eq!(
        order(&rt),
        ["Noto Sans CJK JP", "Noto Color Emoji", "Symbols Nerd Font"]
    );
    tap(&mut rt, "fallback-remove:Noto Color Emoji");
    assert_eq!(order(&rt), ["Noto Sans CJK JP", "Symbols Nerd Font"]);
    assert!(!has(&rt, "fallback:2"));
    assert_eq!(rt.font_families().1, stack(&rt), "moves and removals too");

    // From the keyboard: a family moved to an end keeps the keyboard, on the button that
    // moves it back, and removing one hands the keyboard to the family that takes its place.
    let on =
        |rt: &Runtime<Workspace>, key: &str| focused(rt).is_some_and(|path| path.contains(key));
    while !on(&rt, "fallback-up:Symbols Nerd Font") {
        press(&mut rt, Key::Tab);
    }
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(order(&rt), ["Symbols Nerd Font", "Noto Sans CJK JP"]);
    assert!(
        on(&rt, "fallback-down:Symbols Nerd Font"),
        "{:?}",
        focused(&rt)
    );
    press(&mut rt, Key::Tab);
    assert!(on(&rt, "fallback-remove:Symbols Nerd Font"));
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(order(&rt), ["Noto Sans CJK JP"]);
    assert!(
        on(&rt, "fallback-remove:Noto Sans CJK JP"),
        "{:?}",
        focused(&rt)
    );
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert!(order(&rt).is_empty());
    assert!(on(&rt, "fallback-add"), "{:?}", focused(&rt));
    for family in ["Noto Sans CJK JP", "Symbols Nerd Font"] {
        tap(&mut rt, "fallback-add");
        choose_family(&mut rt, family);
    }

    let saved = Settings::load(&rt.state.settings_path).unwrap();
    assert_eq!(saved.font_fallbacks, order(&rt));
    assert_eq!(saved.font_family, "JetBrainsMono Nerd Font");
    // The Terminal page counts them.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(shown(&rt, "2 fallbacks"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_fallback_that_is_not_installed_says_so_and_the_terminal_font_leaves_the_list() {
    let mut rt = settings_on(Place::AdvancedFont, |ws| {
        ws.settings.font_fallbacks = vec!["Hack Nerd Font Mono".into(), "Gone Sans".into()];
    });
    assert!(!has(&rt, "fallback-missing:0"));
    assert_eq!(
        element(&rt, "fallback-missing:1").label.as_deref(),
        Some("Not installed")
    );
    // Hack becomes the terminal font: it can't be its own fallback.
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    tap(&mut rt, "font-choose");
    choose_family(&mut rt, "Hack Nerd Font Mono");
    assert_eq!(rt.state.settings.font_family, "Hack Nerd Font Mono");
    assert_eq!(rt.state.settings.font_fallbacks, ["Gone Sans"]);
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn font_fallback_on_the_command_line_overrides_the_saved_list_until_the_list_changes() {
    let endpoint = "unix:///nonexistent/rex-test.sock";
    let options = Options::parse_from([
        "rex-rune",
        "--endpoint",
        endpoint,
        "--font-fallback",
        "Noto Sans CJK JP",
        "--font-fallback",
        "Inter",
    ]);
    let settings = Settings {
        hosts: vec![Host {
            label: "test".into(),
            endpoint: endpoint.into(),
            remote_control: false,
            prompts: true,
            pause_retries: false,
            collapsed: false,
            shell: None,
            shared: None,
        }],
        font_fallbacks: vec!["Noto Color Emoji".into()],
        ..Settings::default()
    };
    // What the launch loads: the flags' list, in the order given, not the saved one.
    assert_eq!(
        options.fonts(&settings),
        (
            "JetBrainsMono Nerd Font",
            &["Noto Sans CJK JP".to_owned(), "Inter".to_owned()][..]
        )
    );
    let handle = rune::App::new(AppSpec::new("Rex", (1024., 700.), placeholder, view)).handle();
    let scratch = crate::app::scratch::Folder::new("font-override");
    let path = scratch.join("workspace.json");
    let mut ws = Workspace::new(options, settings, path, handle, None);
    ws.window_focused = true;
    ws.test_folder = Some(scratch);
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_advanced_fonts(&mut rune::Tx::default());
    let mut rt = runtime_at(ws, (1440., 1000.));
    settle(&mut rt);
    // The page lists what is saved, and says this launch uses something else.
    assert_eq!(listed_fallbacks(&rt), ["Noto Color Emoji"]);
    assert_eq!(
        element(&rt, "fallback-override").text.as_deref(),
        Some(
            "This launch was started with --font-fallback, so it uses Noto Sans CJK JP, Inter in place of the list until the list changes."
        )
    );
    assert_eq!(
        rt.state.fallbacks_in_use(),
        ["Noto Sans CJK JP".to_owned(), "Inter".to_owned()]
    );
    // Copy debug info counts the fallbacks in use: the flags' two, not the saved one.
    let debug = |rt: &Runtime<Workspace>| crate::app::about::debug_info(&rt.state);
    assert!(debug(&rt).contains(" pt, 2 fallbacks\n"), "{}", debug(&rt));
    // Editing the list saves the list and never the flags, and the list is what
    // terminals use from then on: a change made here is drawn at once.
    tap(&mut rt, "fallback-add");
    choose_family(&mut rt, "Symbols Nerd Font");
    let saved = Settings::load(&rt.state.settings_path).unwrap();
    assert_eq!(
        saved.font_fallbacks,
        ["Noto Color Emoji", "Symbols Nerd Font"]
    );
    assert!(!has(&rt, "fallback-override"));
    assert_eq!(rt.state.fallbacks_in_use(), saved.font_fallbacks);
    // The flags no longer count once the list is what is drawn: one saved fallback left.
    tap(&mut rt, "fallback-remove:Symbols Nerd Font");
    assert!(debug(&rt).contains(" pt, 1 fallback\n"), "{}", debug(&rt));
    tap(&mut rt, "fallback-add");
    choose_family(&mut rt, "Symbols Nerd Font");
    assert_eq!(
        rt.font_families().1,
        (rt.state.fonts.load)("JetBrainsMono Nerd Font", &saved.font_fallbacks)
            .families
            .1
    );
    std::fs::remove_file(&rt.state.settings_path).ok();

    // Without the flag nothing is said.
    let rt = settings_on(Place::AdvancedFont, |_| {});
    assert!(!has(&rt, "fallback-override"));
}

#[test]
fn advanced_controls_are_searchable_and_pickers_fit_the_minimum_window() {
    let mut ws = workspace_hosts(1);
    ws.settings.font_family = "A very long missing family with an apostrophe's name".into();
    ws.settings.font_fallbacks = vec!["Gone fallback with a long family name".into()];
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    let mut rt = polled_runtime_at(ws, (640., 480.));
    settle(&mut rt);
    let mut camera = Camera::new();
    for (query, label, control) in [
        ("line height", "Line height", "line-height-larger"),
        (
            "character spacing",
            "Character spacing",
            "char-spacing-larger",
        ),
        ("bold weight", "Bold weight", "bold-weight"),
        ("render bold", "Render bold and italic", "bold-italic"),
        ("ligatures", "Ligatures", "ligatures"),
        ("fallback font", "Add a fallback font", "fallback-add"),
    ] {
        rt.update(|s, tx| {
            s.settings_nav.search.text = query.into();
            s.settings_search_changed();
            let at = s
                .settings_nav
                .hits()
                .iter()
                .position(|h| h.label == label)
                .expect("indexed kit row");
            s.open_settings_hit(at, tx);
        });
        settle(&mut rt);
        assert_eq!(rt.state.settings_page(), ADVANCED);
        let r = element(&rt, control).rect;
        assert!(
            r[0] >= 0. && r[0] + r[2] <= 640. && r[1] >= 0. && r[1] + r[3] <= 480.,
            "{control}: {r:?}"
        );
    }
    tap(&mut rt, "fallback-add");
    let r = element(&rt, "menu-surface").rect;
    let header = element(&rt, "settings-header").rect;
    assert!(
        r[1] >= header[1] + header[3] - 1. && r[1] + r[3] <= 480.,
        "{r:?}"
    );
    assert!(focused(&rt).unwrap().contains("popup-search"));
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(focused(&rt).unwrap().contains("fallback-add"));
    assert_eq!(rt.state.settings_nav.search.text, "fallback font");
    rt.update(|s, _| {
        s.clear_settings_search();
        s.navigate(SettingsSection::Terminal);
    });
    settle(&mut rt);
    tap(&mut rt, "font-choose");
    let r = element(&rt, "menu-surface").rect;
    assert!(
        r[0] >= 0. && r[0] + r[2] <= 640. && r[1] + r[3] <= 480.,
        "{r:?}"
    );
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    if let Some(camera) = &mut camera {
        camera.snap(&mut rt, "font-long-missing-minimum");
    }
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_launch_font_override_is_distinct_from_the_saved_family() {
    let mut rt = settings_on(TERMINAL, |s| {
        s.fonts.terminal = Some("Inter");
        s.fonts.requested = "Inter".into();
    });
    assert_eq!(
        element(&rt, "font-drawn").text.as_deref(),
        Some(
            "This launch uses --font Inter instead of the saved family, until you choose a font here."
        )
    );
    assert_eq!(
        element(&rt, "font-name").text.as_deref(),
        Some("JetBrainsMono Nerd Font")
    );
    // Copy debug info names what the launch asked for while that is what is drawn.
    let debug = |rt: &Runtime<Workspace>| crate::app::about::debug_info(&rt.state);
    assert!(
        debug(&rt).contains("Terminal font: Inter "),
        "{}",
        debug(&rt)
    );
    // A family chosen here, the saved one again included, is the one drawn from then on.
    tap(&mut rt, "font-choose");
    choose_family(&mut rt, "JetBrainsMono Nerd Font");
    assert!(
        debug(&rt).contains("Terminal font: JetBrainsMono Nerd Font "),
        "{}",
        debug(&rt)
    );
    assert_eq!(rt.state.fonts.requested, "JetBrainsMono Nerd Font");
    assert_eq!(rt.state.fonts.terminal, Some("JetBrainsMono Nerd Font"));
    assert!(!has(&rt, "font-drawn"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

/// The fallback rows' names, top to bottom.
fn listed_fallbacks(rt: &Runtime<Workspace>) -> Vec<String> {
    (0..)
        .map_while(|index| {
            has(rt, &format!("fallback:{index}")).then(|| {
                element_text(rt, &format!("fallback:{index}"))
                    .into_iter()
                    .nth(1)
                    .unwrap_or_default()
            })
        })
        .collect()
}

/// The font settings as drawn: the Typography card, the picker on each scope, and the
/// Advanced font settings page plain and with its settings changed (see `Camera`; run it
/// alone: `-- the_font_settings_draw --test-threads=1`).
#[test]
fn the_font_settings_draw_their_picker_and_pages() {
    let on = Camera::new().is_some();
    if on {
        drop(app_fonts());
    }
    let studio = |section: Place, prepare: fn(&mut Workspace)| {
        let (mut ws, _host) = tabbed_workspace("single");
        let (sender, _sent) = flume::unbounded();
        framed_terminal(
            &mut ws,
            "block:a",
            &sender,
            b"$ cargo test\r\n\x1b[1mrunning 12 tests\x1b[0m\r\n\xe2\x94\x8c\xe2\x94\x80\xe2\x94\x80\xe2\x94\x90 \xe2\x96\x88\xe2\x96\x88\r\n\xe2\x94\x94\xe2\x94\x80\xe2\x94\x80\xe2\x94\x98 \xe2\x96\x88\xe2\x96\x88",
        );
        if on {
            ws.settings.font_family = "IBM Plex Mono".into();
            ws.fonts.requested = "IBM Plex Mono".into();
            ws.fonts.terminal = Some("IBM Plex Mono");
        }
        prepare(&mut ws);
        ws.perform(Intent::Settings, &mut rune::Tx::default());
        match section {
            Place::AdvancedFont => ws.open_advanced_fonts(&mut rune::Tx::default()),
            Place::Section(section) => ws.open_section(section),
        }
        let size = if std::env::var_os("REX_M26_MINIMUM").is_some() {
            (640., 480.)
        } else {
            (1024., 700.)
        };
        let env = Env::new(true, 2.);
        let mut rt = if on {
            Runtime::with_text(ws, view, size, env, app_fonts())
        } else {
            crate::app::fonts::test_runtime(ws, view, size, env)
        };
        rt.on_key = Some(crate::app::input::on_key);
        rt.poll = Some(crate::app::poll);
        settle(&mut rt);
        rt
    };
    let snap = |camera: &mut Option<Camera>, rt: &mut Runtime<Workspace>, name: &str| {
        if let Some(camera) = camera {
            camera.snap(rt, name);
        }
    };

    let mut rt = studio(TERMINAL, |_| {});
    let mut camera = Camera::new();
    snap(&mut camera, &mut rt, "font-typography-card");
    tap(&mut rt, "font-choose");
    snap(&mut camera, &mut rt, "font-picker-monospaced");
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    snap(&mut camera, &mut rt, "font-picker-all");
    type_text(&mut rt, "noto");
    snap(&mut camera, &mut rt, "font-picker-search");
    press(&mut rt, Key::Tab);
    settle(&mut rt);
    snap(&mut camera, &mut rt, "font-picker-none");
    let list = rect(&rt, "menu-surface");
    assert!(
        list[1] >= 0. && list[1] + list[3] <= 1400.,
        "the picker is on screen: {list:?}"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = studio(TERMINAL, |ws| {
        ws.fonts.catalog = Some(
            (0..600)
                .map(|i| Family::new(&format!("Family {i:03} Mono"), i % 3 == 0))
                .collect(),
        );
        ws.settings.font_family = "Family 300 Mono".into();
    });
    let mut camera = Camera::new();
    tap(&mut rt, "font-choose");
    snap(&mut camera, &mut rt, "font-picker-long");
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = studio(TERMINAL, |s| {
        s.settings.font_family = "A very long missing family with an apostrophe\'s name".into();
        s.font_catalog();
    });
    snap(&mut Camera::new(), &mut rt, "font-long-missing");
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = studio(Place::AdvancedFont, |_| {});
    let mut camera = Camera::new();
    snap(&mut camera, &mut rt, "font-advanced");
    tap(&mut rt, "fallback-add");
    snap(&mut camera, &mut rt, "font-fallback-picker");
    std::fs::remove_file(&rt.state.settings_path).ok();

    let mut rt = studio(Place::AdvancedFont, |ws| {
        ws.settings.font_fallbacks = vec![
            "Noto Color Emoji".into(),
            "Symbols Nerd Font".into(),
            "Gone Sans".into(),
        ];
        ws.settings.terminal.font = Typography {
            style: FontStyle::Regular,
            weight: None,
            bold_weight: Some(500),
            line_height: 20,
            spacing: 20,
            spacing_unit: SpacingUnit::Percent,
            ligatures: false,
            bold_italic: BoldItalic::BoldOnly,
        };
    });
    let mut camera = Camera::new();
    snap(&mut camera, &mut rt, "font-advanced-changed");
    rt.update(|_, tx| tx.scroll_into_view("fallback:2"));
    settle(&mut rt);
    snap(&mut camera, &mut rt, "font-fallback-list");
    rt.update(|_, tx| tx.scroll_into_view("char-spacing-unit"));
    settle(&mut rt);
    snap(&mut camera, &mut rt, "font-spacing-unit");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    snap(&mut camera, &mut rt, "font-typography-card-changed");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    assert!(rt.state.panel.is_none());
    snap(&mut camera, &mut rt, "font-pane-changed");
    std::fs::remove_file(&rt.state.settings_path).ok();
}

/// The real renderer, selection and forced cursor on a synthetic grid, never a live endpoint.
#[test]
fn the_adjusted_grid_draws_wide_combining_selection_and_forced_cursor() {
    let on = Camera::new().is_some();
    if on {
        drop(app_fonts());
    }
    for (name, adjusted) in [("grid-default", false), ("grid-metrics-20", true)] {
        let (mut ws, _host) = tabbed_workspace("single");
        ws.settings.terminal.cursor_force = true;
        ws.settings.terminal.cursor_style = rex_rune::settings::terminal::CursorStyle::Bar;
        if adjusted {
            ws.settings.terminal.font.line_height = 20;
            ws.settings.terminal.font.spacing = 20;
            ws.settings.terminal.font.spacing_unit = SpacingUnit::Percent;
        }
        let (sender, _sent) = flume::unbounded();
        framed_terminal(&mut ws, "block:a", &sender,
            "┌─────────┬─────────┐ ██▐▌\r\n│ 世界 e\u{301}  │ aligned │\r\n└─────────┴─────────┘\r\n\u{1b}[1mbold\u{1b}[0m \u{1b}[3mitalic\u{1b}[0m $ \u{1b}[2 q".as_bytes());
        let size = if std::env::var_os("REX_M26_MINIMUM").is_some() {
            (640., 480.)
        } else {
            (1024., 700.)
        };
        let mut rt = if on {
            Runtime::with_text(ws, view, size, Env::new(true, 2.), app_fonts())
        } else {
            crate::app::fonts::test_runtime(ws, view, size, Env::new(true, 2.))
        };
        rt.on_key = Some(crate::app::input::on_key);
        settle(&mut rt);
        let grid = rect(&rt, "grid:block:a");
        let cell = rt.state.metrics().cell;
        let at = |col: f32, row: f32| (grid[0] + col * cell.0, grid[1] + (row + 0.5) * cell.1);
        let (from, to) = (at(2.1, 1.), at(9.8, 1.));
        rt.pointer_down(from.0, from.1);
        rt.pointer_move(to.0 - 5., to.1);
        rt.pointer_move(to.0, to.1);
        rt.pointer_up(to.0, to.1);
        settle(&mut rt);
        let key = rt.state.term_key("block:a");
        let term = &rt.state.terminals[&key];
        assert!(term.has_selection());
        assert_eq!(
            term.index(from.0 - grid[0], from.1 - grid[1], cell)
                % term.frame.as_ref().unwrap().cols as usize,
            2
        );
        let cursor = rect(&rt, "gblock:a/cursor");
        assert_eq!(cursor[3], cell.1);
        assert!(cursor[2] < cell.0 / 2., "forced bar in the adjusted cell");
        if let Some(mut camera) = Camera::new() {
            camera.snap(&mut rt, name);
        }
        std::fs::remove_file(&rt.state.settings_path).ok();
    }
}

#[test]
fn ligature_switch_saves_only_on_and_resumes_at_zero_spacing() {
    let mut rt = settings_on(Place::AdvancedFont, |_| {});
    let cell = rt.state.metrics().cell;
    assert!(!rt.state.settings.terminal.font.ligatures);
    assert!(!element(&rt, "ligatures").disabled);
    tap(&mut rt, "ligatures");
    assert!(rt.state.metrics().ligatures);
    assert_eq!(rt.state.metrics().cell, cell);
    tap(&mut rt, "char-spacing-larger");
    assert!(element(&rt, "ligatures").disabled);
    assert_eq!(
        rt.elements()
            .iter()
            .filter(|e| e.text.as_deref() == Some("Ligatures need character spacing set to 0."))
            .count(),
        1
    );
    assert!(!rt.state.metrics().ligatures);
    tap(&mut rt, "ligatures");
    assert!(
        Settings::load(&rt.state.settings_path)
            .unwrap()
            .terminal
            .font
            .ligatures
    );
    tap(&mut rt, "char-spacing-smaller");
    assert!(rt.state.metrics().ligatures);
    assert!(!element(&rt, "ligatures").disabled);
    assert_eq!(rt.state.metrics().cell, cell);
    tap(&mut rt, "ligatures");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&rt.state.settings_path).unwrap()).unwrap();
    assert!(!rt.state.settings.terminal.font.ligatures);
    assert!(saved["terminal"]["font"].get("ligatures").is_none());
}

#[test]
#[ignore = "real-font capture; run alone with JetBrains Mono and REX_TEST_SNAP_DIR"]
fn ligatures_draw_in_the_pane_and_settings() {
    let size = if std::env::var_os("REX_M26_MINIMUM").is_some() {
        (640., 480.)
    } else {
        (1024., 700.)
    };
    let mut camera = Camera::new().expect("REX_TEST_SNAP_DIR");
    let (mut ws, _host) = tabbed_workspace("single");
    let (sender, _sent) = flume::unbounded();
    framed_terminal(
        &mut ws,
        "block:a",
        &sender,
        "->   =>   !=   ===   www   <=>   |\r\n\
         ->   =>   !=   ===   www   <=>   |\r\n\
         \u{1b}[33m-\u{1b}[0m>   =>   !=   ===   www   <=>   |\r\n\
         世界 ── \u{e0b0} ->  =>  !=  ===  <=>  |\u{1b}[2;2H"
            .as_bytes(),
    );
    let fonts = crate::app::fonts::load("JetBrains Mono", &[]);
    assert_eq!(fonts.terminal, Some("JetBrains Mono"));
    ws.fonts.drawn_in(&fonts);
    let mut rt = Runtime::with_text(
        ws,
        view,
        size,
        Env::new(true, 1.),
        rune::text::TextSystem::new(fonts.files, fonts.families),
    );
    rt.poll = Some(crate::app::poll);
    settle(&mut rt);
    let snap = |camera: &mut Camera, rt: &mut Runtime<Workspace>, state| {
        camera.snap(rt, &format!("ligatures-{state}-{}x{}", size.0, size.1))
    };
    let off = snap(&mut camera, &mut rt, "off");
    rt.update(|s, _| s.edit_typography(|f| f.ligatures = true));
    settle(&mut rt);
    let on = snap(&mut camera, &mut rt, "on");
    assert!(on != off, "the actual terminal renderer shapes ligatures");
    rt.update(|s, _| s.edit_typography(|f| f.ligatures = false));
    settle(&mut rt);
    assert!(
        off == snap(&mut camera, &mut rt, "off"),
        "plain pixels return"
    );

    rt.update(|s, tx| {
        s.perform(Intent::Settings, tx);
        s.open_advanced_fonts(tx);
    });
    settle(&mut rt);
    tap(&mut rt, "ligatures");
    assert!(!element(&rt, "ligatures").disabled);
    rt.update(|_, tx| tx.scroll_center("ligatures"));
    settle(&mut rt);
    snap(&mut camera, &mut rt, "settings-available");
    tap(&mut rt, "char-spacing-larger");
    assert!(element(&rt, "ligatures").disabled);
    rt.update(|_, tx| tx.scroll_center("ligatures"));
    settle(&mut rt);
    snap(&mut camera, &mut rt, "settings-unavailable");
}

#[test]
fn a_picker_over_settings_stays_under_the_header_and_opens_below_where_six_rows_fit() {
    // A window where the fallback list's Add… button has little room under it.
    let (mut ws, _host) = tabbed_workspace("single");
    ws.perform(Intent::Settings, &mut rune::Tx::default());
    ws.open_advanced_fonts(&mut rune::Tx::default());
    let mut rt = crate::app::fonts::test_runtime(ws, view, (1024., 700.), Env::new(true, 2.));
    rt.on_key = Some(crate::app::input::on_key);
    rt.poll = Some(crate::app::poll);
    settle(&mut rt);
    tap(&mut rt, "fallback-add");
    let (list, header, add) = (
        element(&rt, "menu-surface").rect,
        element(&rt, "settings-header").rect,
        element(&rt, "fallback-add").rect,
    );
    assert!(
        list[1] >= header[1] + header[3] - 0.5,
        "the picker {list:?} leaves the header {header:?}, its title and Close, in view"
    );
    let close_button = element(&rt, "close-settings").rect;
    assert!(
        list[1] >= close_button[1] + close_button[3]
            || list[0] >= close_button[0] + close_button[2]
            || list[0] + list[2] <= close_button[0],
        "Close {close_button:?} is not under the picker {list:?}"
    );
    assert!(
        list[1] + list[3] <= add[1] || list[1] >= add[1] + add[3],
        "it is against its button, over or under: {list:?} and {add:?}"
    );
    assert!(list[1] + list[3] <= 1400., "and on screen");
    press(&mut rt, Key::Escape);
    settle(&mut rt);
    std::fs::remove_file(&rt.state.settings_path).ok();

    // With room for six rows under the button the picker opens there, as every list does,
    // although there is more room over it.
    let mut rt = settings_on(TERMINAL, |_| {});
    rt.update(|_, tx| tx.scroll_into_view("font-choose"));
    settle(&mut rt);
    tap(&mut rt, "font-choose");
    let (list, button) = (
        element(&rt, "menu-surface").rect,
        element(&rt, "font-choose").rect,
    );
    assert!(
        list[1] >= button[1] + button[3],
        "under its button: {list:?} and {button:?}"
    );
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_terminal_font_that_is_not_installed_says_so_on_its_own_row() {
    // The saved family, which this launch asked for, isn't installed: terminals are drawn
    // in the bundled font.
    let mut rt = settings_on(TERMINAL, |_| {});
    assert!(rt.state.fonts.terminal.is_none());
    let (chip, name, row) = (
        element(&rt, "font-missing"),
        element(&rt, "font-name").rect,
        element(&rt, "font-choose").rect,
    );
    assert_eq!(chip.label.as_deref(), Some("Not installed"));
    let label = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some("Terminal font"))
        .expect("the row's label")
        .rect;
    assert!(
        chip.rect[0] >= label[0] + label[2]
            && chip.rect[1] + chip.rect[3] <= name[1] + 1.
            && (chip.rect[1] + chip.rect[3] / 2. - label[1] - label[3] / 2.).abs() < 3.,
        "in the Terminal font row, beside its label: {:?} and {label:?}",
        chip.rect
    );
    // The name has its own line; helper text stays readable beside Choose….
    let helper = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.text.as_deref() == Some("Every terminal follows at once."))
        .expect("the row's helper")
        .rect;
    assert!(helper[3] < 20., "one line: {helper:?}");
    // The launch note stays right under Typography, including its final disclosure.
    let (note, advanced) = (
        element(&rt, "font-drawn").rect,
        element(&rt, "open-advanced-font").rect,
    );
    assert!(
        advanced[1] > row[1]
            && advanced[1] + advanced[3] <= note[1]
            && note[1] - (advanced[1] + advanced[3]) <= 10.,
        "{note:?} follows the Typography disclosure {advanced:?}"
    );
    // A family that is installed has no warning once it is chosen.
    tap(&mut rt, "font-choose");
    type_text(&mut rt, "hack");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    assert_eq!(rt.state.settings.font_family, "Hack Nerd Font Mono");
    assert!(!has(&rt, "font-missing"));
    // One the installed families do not have, saved in the file, does.
    rt.update(|s, _| s.settings.font_family = "Gone Mono".into());
    settle(&mut rt);
    assert!(has(&rt, "font-missing"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn a_missing_terminal_font_names_the_platform_family_drawn_in_its_place() {
    // Where the platform has a monospaced family of its own (macOS, Windows), the grid uses
    // it, and Settings says which instead of the bundled font.
    let mut rt = settings_on(TERMINAL, |ws| ws.fonts.stand_in = Some("Menlo"));
    assert!(has(&rt, "font-missing"));
    assert_eq!(
        element(&rt, "font-drawn").text.as_deref(),
        Some("JetBrainsMono Nerd Font isn't installed, so terminals use Menlo.")
    );
    let chip = element(&rt, "font-missing");
    let why = chip.help.as_deref().unwrap_or_default();
    assert!(
        why.contains(crate::app::platform::fonts::NOT_FOUND)
            && why.contains(&crate::app::fonts::stand_in_words()),
        "{why}"
    );
    tap(&mut rt, "font-choose");
    type_text(&mut rt, "hack");
    press(&mut rt, Key::Enter);
    settle(&mut rt);
    // An installed family is drawn as soon as it is chosen: no stand-in is left to name.
    assert!(!has(&rt, "font-drawn") && !has(&rt, "font-missing"));
    assert_eq!(rt.state.fonts.drawn(), Some("Hack Nerd Font Mono"));
    std::fs::remove_file(&rt.state.settings_path).ok();
}

#[test]
fn fallback_picker_clamps_an_off_page_anchor_and_protects_the_face_sample() {
    let mut rt = settings_on(Place::AdvancedFont, |_| {});
    rt.set_viewport((640., 480.), 1.);
    settle(&mut rt);
    rt.update(|s, tx| s.open_anchored("fallback-add", Intent::AddFallback, tx));
    settle(&mut rt);
    assert_settings_under(&rt);
    let [_, y, _, h] = rect(&rt, "menu-surface");
    let header = rect(&rt, "settings-header");
    assert!(
        y >= header[1] + header[3] - 0.5 && y + h <= 472.5,
        "{y} + {h}"
    );
    let sample = rect(&rt, "font-sample");
    let rule = rect(&rt, "font-sample-rule");
    let list = rect(&rt, "results-scroll");
    assert_eq!(sample[3], 52.);
    assert_eq!(rule[3], 1.);
    assert!(list[1] + list[3] <= rule[1] && (rule[1] - sample[1]).abs() < 0.5);
    assert!(sample[1] + sample[3] <= y + h && has(&rt, "font-family-sample"));
}
