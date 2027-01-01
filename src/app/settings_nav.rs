//! Settings history and search, recovered from the preserved Wave 2 navigation.
//! Existing sections plus Advanced font settings; no placeholder pages or shortcut action search.
//! The row registry is read from settings_kit's labelled rows, not a second copy of UI text.
use super::{
    matching,
    panel::{PanelKind, SettingsSection},
    theme::*,
    workspace::Workspace,
};
use rex_rune::fuzzy;
use rune::{El, Key, KeyEvent, SpringPair, TextEdit, Transition, Tx, el};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
    time::{Duration, Instant},
};

pub fn header_height(height: f32) -> f32 {
    if height < 540. { 48. } else { 56. }
}
pub const PAGE_INSET: f32 = 20.;
const MARKED_FOR: Duration = Duration::from_millis(2400);
const HITS: usize = 40;
const STOPS: usize = 64;

/// One focused subpage; it participates in the same history and automatic row index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubPage {
    AdvancedFont,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Section(SettingsSection),
    Sub(SubPage),
}
impl From<SettingsSection> for Page {
    fn from(section: SettingsSection) -> Self {
        Self::Section(section)
    }
}
impl PartialEq<SettingsSection> for Page {
    fn eq(&self, section: &SettingsSection) -> bool {
        *self == Self::Section(*section)
    }
}
impl Page {
    fn all() -> impl Iterator<Item = Self> {
        SettingsSection::ALL
            .into_iter()
            .map(Self::Section)
            .chain([Self::Sub(SubPage::AdvancedFont)])
    }
    pub fn section(self) -> SettingsSection {
        match self {
            Self::Section(section) => section,
            Self::Sub(SubPage::AdvancedFont) => SettingsSection::Terminal,
        }
    }
    pub fn title(self) -> &'static str {
        match self {
            Self::Section(section) => section.title(),
            Self::Sub(SubPage::AdvancedFont) => "Advanced font settings",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Section(section) => section.key(),
            Self::Sub(SubPage::AdvancedFont) => "advanced-font",
        }
    }
}

/// Discovery aliases name existing pages, not promises of controls on them.
fn keywords(page: Page, ssh_available: bool) -> &'static str {
    match page {
        Page::Sub(SubPage::AdvancedFont) => "font leading tracking spacing fallback bold italic",
        Page::Section(section) => match section {
            SettingsSection::Interface => {
                "appearance layout window scale zoom sidebar tabs downloads colors colours palette"
            }
            SettingsSection::Server => {
                "active host connection version build process listeners tailscale tailnet sign in sign out members login pair pairing device qr"
            }
            SettingsSection::Terminal => {
                "font shell text padding permissions clipboard read access"
            }
            SettingsSection::Shortcuts => "keys keyboard bindings keymap hotkeys",
            SettingsSection::Integrations => "agents skill hooks claude codex opencode pi",
            SettingsSection::Notifications => "alerts sound bell desktop activity status working",
            SettingsSection::Hosts if ssh_available => {
                "servers ssh agent 1password bitwarden secretive gpg yubikey custom socket identityagent tailscale tailnet endpoint remote control prompts script rex.ui shared host rex hosts sync"
            }
            SettingsSection::Hosts => {
                "servers ssh tailscale tailnet endpoint remote control prompts script rex.ui shared host rex hosts sync"
            }
            SettingsSection::Updates => "upgrade version release",
            SettingsSection::About => "version build license licence credits",
            SettingsSection::Experimental => {
                "preview beta labs split workspace multi server pinned tabs named drag sidebar slots workspaces"
            }
        },
    }
}

fn match_system_control(label: &str, follow: bool) -> bool {
    use super::appearance::ChromeSlot;
    if follow {
        label == ChromeSlot::Manual.label()
    } else {
        [ChromeSlot::Light, ChromeSlot::Dark]
            .into_iter()
            .any(|slot| label == slot.label())
    }
}

/// A page Back can return to, and how far down it was left.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stop {
    page: Page,
    scroll: f32,
}

/// A setting row, as Search Settings knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Indexed {
    page: Page,
    /// The heading of the section the row's card is under; empty for a group with no name.
    heading: String,
    label: String,
    helper: String,
}

/// One result of a search: a page, or a row on one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub page: Page,
    pub label: String,
    /// The bytes of `label` the search matched.
    pub highlights: Vec<Range<usize>>,
    /// The section containing a row; empty for a page result.
    pub place: String,
    /// The hit is a row of `page`, to mark once the page shows.
    pub row: bool,
}

/// The row a search landed on, marked until `until`. Once the mark is off, the row keeps an
/// empty slot in its place until the page changes, so the row's other children keep their
/// element paths and a control being used keeps the keyboard.
#[derive(Clone, Debug)]
struct Found {
    page: Page,
    label: String,
    until: Instant,
    lit: bool,
}

/// Where Settings is, where it has been, and its search.
#[derive(Default)]
pub struct Nav {
    pub(super) sub: Option<SubPage>,
    stops: Vec<Stop>,
    /// The stop that is on screen, once `record` has run for it.
    at: usize,
    /// How far the page on screen is scrolled, as its viewport last told.
    offset: Rc<Cell<f32>>,
    pub(super) rail: super::widgets::ScrollFx,
    /// Follow page changes and resizes, leaving manual rail scrolling alone.
    rail_target: Option<(SettingsSection, f32)>,
    pub search: TextEdit,
    /// Every page's rows, read when a search starts and dropped when it ends.
    index: Option<Vec<Indexed>>,
    hits: Vec<Hit>,
    selected: usize,
    found: Option<Found>,
}

impl Nav {
    /// Settings just opened: no history yet and no search, on the page it was left on.
    pub fn opened(&mut self) {
        self.sub = None;
        self.rail_target = None;
        self.stops.clear();
        self.at = 0;
        self.offset.set(0.);
        self.search = TextEdit::default();
        self.index = None;
        self.hits.clear();
        self.selected = 0;
        self.found = None;
    }

    pub fn query(&self) -> &str {
        self.search.text.trim()
    }

    pub fn hits(&self) -> &[Hit] {
        &self.hits
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Light hit `index`, as the pointer over it does.
    pub fn select(&mut self, index: usize) {
        if index < self.hits.len() {
            self.selected = index;
        }
    }

    /// Move the lit hit down (1) or up (-1), around the ends. Returns the hit now lit.
    pub fn step_selected(&mut self, direction: isize) -> Option<usize> {
        let count = self.hits.len() as isize;
        if count == 0 {
            return None;
        }
        self.selected = (self.selected as isize + direction).rem_euclid(count) as usize;
        Some(self.selected)
    }

    /// The cell the page's viewport reports its scroll offset into.
    pub fn offset(&self) -> Rc<Cell<f32>> {
        self.offset.clone()
    }

    /// Whether `page` is the stop on screen.
    fn current(&self, page: Page) -> bool {
        self.stops
            .get(self.at)
            .is_some_and(|stop| stop.page == page)
    }

    /// Note `page`, the one on screen, and how far down it is, before leaving it. A page that
    /// was shown without a visit (Settings opening on a section) becomes a stop here, after
    /// the one Settings was on, and ends what Forward could reach.
    fn record(&mut self, page: Page) {
        let scroll = self.offset.get();
        if self.current(page) {
            self.stops[self.at].scroll = scroll;
            return;
        }
        if !self.stops.is_empty() {
            self.stops.truncate(self.at + 1);
        }
        self.stops.push(Stop { page, scroll });
        self.at = self.stops.len() - 1;
    }

    /// A visit to `page` from the recorded stop: what was ahead is forgotten.
    fn push(&mut self, page: Page) {
        self.stops.truncate(self.at + 1);
        self.stops.push(Stop { page, scroll: 0. });
        if self.stops.len() > STOPS {
            self.stops.remove(0);
        }
        self.at = self.stops.len() - 1;
        self.offset.set(0.);
    }

    /// Whether Back (-1) or Forward (1) has somewhere to go from `page`, the one on screen.
    fn can_go(&self, page: Page, direction: isize) -> bool {
        if !self.current(page) {
            // Shown without a visit: it would follow the stop Settings was on.
            return direction < 0 && !self.stops.is_empty();
        }
        self.at
            .checked_add_signed(direction)
            .is_some_and(|next| next < self.stops.len())
    }

    fn step(&mut self, direction: isize) -> Option<Stop> {
        let next = self.at.checked_add_signed(direction)?;
        let stop = *self.stops.get(next)?;
        self.at = next;
        self.offset.set(stop.scroll);
        Some(stop)
    }
}

thread_local! {
    /// What the page being built is built for.
    static PASS: RefCell<Pass> = const { RefCell::new(Pass::Draw(None)) };
}

enum Pass {
    /// To be drawn, with the row a search landed on.
    Draw(Option<Landed>),
    /// To be read for the search index: its rows so far, and where the rows under the next
    /// heading start.
    Read(Vec<(String, String, String)>, usize),
}

/// The row a search landed on, as a page is drawn: its label, whether its mark is still on,
/// and whether the row has been drawn yet.
struct Landed {
    label: String,
    lit: bool,
    drawn: bool,
}

/// Whether the next labelled row will be marked. Its helper needs primary ink on the tint.
pub fn will_mark(label: &str) -> bool {
    PASS.with_borrow(|pass| {
        matches!(pass, Pass::Draw(Some(landed)) if landed.lit && !landed.drawn && landed.label == label)
    })
}

/// Every labelled row of a Settings page passes through here as it is built (`setting` and
/// `disclosure` in `settings_kit`): it is noted for the search index, or marked when it is
/// the row a search landed on.
pub fn row(label: &str, helper: &str, frame: El) -> El {
    PASS.with_borrow_mut(|pass| match pass {
        Pass::Read(rows, _) => {
            if !label.is_empty() {
                rows.push((String::new(), label.to_owned(), helper.to_owned()));
            }
            frame
        }
        Pass::Draw(Some(landed)) if !landed.drawn && landed.label == label => {
            landed.drawn = true;
            // The mark and the slot it leaves are the row's first child either way, so the
            // words and the control after them keep their paths when the mark goes.
            frame.child(if landed.lit { mark() } else { slot() })
        }
        Pass::Draw(_) => frame,
    })
}

/// A conditional row is searchable even when its mode is off.
pub fn index_row(label: &str, helper: &str) {
    PASS.with_borrow_mut(|pass| {
        if let Pass::Read(rows, _) = pass {
            rows.push((String::new(), label.to_owned(), helper.to_owned()));
        }
    });
}

/// A section's heading, told once its rows are built: the rows since the last one are under it.
pub fn heading(title: &str) {
    PASS.with_borrow_mut(|pass| {
        if let Pass::Read(rows, open) = pass {
            for row in &mut rows[*open..] {
                row.0 = title.to_owned();
            }
            *open = rows.len();
        }
    });
}

/// The mark on the row a search landed on: `SELECTION`, the tint and its outline, inside the
/// row's edges. It fades in and out and takes no input.
fn mark() -> El {
    let (fill, outline) = selection(false);
    el().key("settings-found")
        .pin(Some(3.), Some(3.), Some(3.), Some(3.))
        .radius(CARD_RADIUS - 3.)
        .continuous_corners()
        .fill(fill)
        .border(1., outline)
        .inert()
        .transition(Transition::opacity().springs(SpringPair::new(SNAPPY, POP)))
}

/// What the mark leaves on its row once its time is up: out of flow, empty and inert.
fn slot() -> El {
    el().pin(Some(3.), Some(3.), Some(3.), Some(3.)).inert()
}

/// `page`'s rows, by building it.
fn read(s: &Workspace, page: Page) -> Vec<Indexed> {
    PASS.set(Pass::Read(Vec::new(), 0));
    // Shortcuts owns its own filter; this search links to the page, never bypasses it. Its
    // one switch is not a shortcut, so it alone is found here.
    if page == Page::Section(SettingsSection::Shortcuts) {
        drop(super::shortcuts_page::config_section(s));
    } else {
        drop(super::settings_view::body(s, page));
    }
    let Pass::Read(rows, _) = PASS.replace(Pass::Draw(None)) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    rows.into_iter()
        // A label a page repeats (one per host) is found once, at its first row.
        .filter(|(_, label, _)| seen.insert(label.clone()))
        .map(|(heading, label, helper)| Indexed {
            page,
            heading,
            label,
            helper,
        })
        .collect()
}

/// `page`, built to be drawn, with the row a search landed on marked.
pub fn draw(s: &Workspace, page: Page) -> El {
    let found = s
        .settings_nav
        .found
        .as_ref()
        .filter(|found| found.page == page)
        .map(|found| Landed {
            label: found.label.clone(),
            lit: found.lit,
            drawn: false,
        });
    PASS.set(Pass::Draw(found));
    let body = super::settings_view::body(s, page);
    PASS.set(Pass::Draw(None));
    body
}

/// How well `query` (lower case; `words` are its parts) finds something named `label` that
/// also carries `more`: lower is better, None is no match. With it, where a fuzzy match sorts
/// among equals, and the bytes of `label` to highlight.
fn rank(
    query: &str,
    words: &[&str],
    label: &str,
    more: &str,
) -> Option<(u8, matching::Key, Vec<Range<usize>>)> {
    let shown = label;
    let label = fuzzy::fold(label);
    let named: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    // Settings' labels are long and many: letters scattered after a skip must each start a
    // word, or a search for one setting lists others.
    let initials = |query: &str| {
        fuzzy::match_crisp(query, shown).filter(|found| found.contiguous || found.word_starts)
    };
    let whole = initials(query);
    // More words than a query has characters to match are not matched one by one.
    let each: Vec<Option<fuzzy::Match>> = if words.len() <= fuzzy::MAX_QUERY_CHARS {
        words.iter().map(|word| initials(word)).collect()
    } else {
        vec![None; words.len()]
    };
    let lit = || match &whole {
        Some(found) => found.ranges(shown),
        None => fuzzy::merge_ranges(
            each.iter()
                .flatten()
                .flat_map(|f| f.ranges(shown))
                .collect(),
        ),
    };
    let plain = (std::cmp::Reverse(0), 0, 0);
    // The label begins with the query, or holds its words whole and in order: `font` finds
    // `Terminal font` as well as it finds `Font size`.
    let tier = if label.starts_with(query)
        || named
            .windows(words.len())
            .any(|run| run.iter().zip(words).all(|(word, typed)| word == typed))
    {
        0
    } else if named.iter().any(|word| word.starts_with(query)) {
        1
    } else if label.contains(query) {
        2
    } else if words.iter().all(|word| label.contains(word)) {
        3
    } else if let Some(found) = &whole {
        // The label's letters in order, as an abbreviation: `fsize` finds Font size.
        let key = fuzzy::rank_key(found, shown.chars().count());
        return Some((4, key, lit()));
    } else if each.iter().all(Option::is_some) {
        let score = each
            .iter()
            .flatten()
            .fold(0i32, |sum, f| sum.saturating_add(f.score));
        let span = each
            .iter()
            .flatten()
            .fold(0usize, |sum, f| sum.saturating_add(f.span));
        let key = (std::cmp::Reverse(score), span, shown.chars().count());
        return Some((4, key, lit()));
    } else {
        // Words the row's helper, section or page hold are not on screen, so they are found
        // as typed.
        let more = fuzzy::fold(more);
        if !words
            .iter()
            .zip(&each)
            .all(|(word, found)| found.is_some() || more.contains(word))
        {
            return None;
        }
        5
    };
    Some((tier, plain, lit()))
}

/// Pages by title and keywords, rows by label, helper and section. Best match first;
/// equal ranks keep the sidebar order and each page's row order.
fn search(index: &[Indexed], query: &str, ssh_available: bool) -> Vec<Hit> {
    let query = fuzzy::fold(query.trim());
    let words: Vec<&str> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for page in Page::all() {
        if let Some((rank, key, highlights)) =
            rank(&query, &words, page.title(), keywords(page, ssh_available))
        {
            hits.push((
                (rank, key),
                Hit {
                    page,
                    label: page.title().into(),
                    highlights,
                    place: String::new(),
                    row: false,
                },
            ));
        }
    }
    for found in index {
        // The disclosure and its destination are one search result.
        if found.page == SettingsSection::Terminal
            && found.label == Page::Sub(SubPage::AdvancedFont).title()
        {
            continue;
        }
        let aliases = if found.page == SettingsSection::Interface && found.heading == "Notices" {
            "notifications toast notice position"
        } else if found.page == Page::Sub(SubPage::AdvancedFont)
            && found.label == "Character spacing"
        {
            "spacing unit points percent"
        } else {
            ""
        };
        let more = format!(
            "{} {} {} {aliases}",
            found.helper,
            found.heading,
            found.page.title()
        );
        if let Some((rank, key, highlights)) = rank(&query, &words, &found.label, &more) {
            hits.push((
                (rank, key),
                Hit {
                    page: found.page,
                    label: found.label.clone(),
                    highlights,
                    place: found.page.title().into(),
                    row: true,
                },
            ));
        }
    }
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().map(|(_, hit)| hit).take(HITS).collect()
}

impl Workspace {
    fn settings_open(&self) -> bool {
        self.panel
            .as_ref()
            .is_some_and(|p| matches!(p.kind, PanelKind::Settings))
    }

    /// The page currently shown beside the sidebar.
    pub fn settings_page(&self) -> Page {
        self.settings_nav
            .sub
            .map_or(Page::Section(self.settings_section), Page::Sub)
    }

    /// Go to `page` as the user does from the sidebar, a row or a search: a new stop in the
    /// history, opened at its top.
    pub fn navigate(&mut self, page: impl Into<Page>) {
        let page = page.into();
        let from = self.settings_page();
        if page == from {
            return;
        }
        self.settings_nav.record(from);
        self.settings_nav.push(page);
        self.settings_nav.found = None;
        self.show_settings_page(page);
    }

    fn show_settings_page(&mut self, page: Page) {
        self.open_section(page.section());
        self.settings_nav.sub = match page {
            Page::Section(_) => None,
            Page::Sub(sub) => Some(sub),
        };
    }

    pub fn open_sub_page(&mut self, sub: SubPage, tx: &mut Tx) {
        self.navigate(Page::Sub(sub));
        tx.scroll_to_y(
            format!("settings-scroll:{}", self.settings_page().key()),
            0.,
        );
        tx.focus("settings-back", tx.focus_visible());
    }

    /// Whether Back (-1) or Forward (1) has a page to show.
    pub fn settings_can_go(&self, direction: isize) -> bool {
        self.settings_nav.can_go(self.settings_page(), direction)
    }

    /// Back (-1) or Forward (1) through the pages visited, each where it was scrolled.
    /// Returns whether Settings is what is open, and so whether the step was Settings' to take.
    pub fn settings_history(&mut self, direction: isize, tx: &mut Tx) -> bool {
        if !self.settings_open() {
            return false;
        }
        let from = self.settings_page();
        if !self.settings_nav.can_go(from, direction) {
            return true;
        }
        self.settings_nav.record(from);
        if let Some(stop) = self.settings_nav.step(direction) {
            self.settings_nav.found = None;
            self.show_settings_page(stop.page);
            tx.scroll_to_y(format!("settings-scroll:{}", stop.page.key()), stop.scroll);
            if matches!(from, Page::Sub(SubPage::AdvancedFont))
                && stop.page == SettingsSection::Terminal
                && !self.settings_nav.search.focused
            {
                tx.focus("open-advanced-font", tx.focus_visible());
            }
        }
        true
    }

    /// The search field's text changed: find again, from the first hit.
    pub fn settings_search_changed(&mut self) {
        if self.settings_nav.query().is_empty() {
            self.settings_nav.index = None;
            self.settings_nav.hits.clear();
            self.settings_nav.selected = 0;
            return;
        }
        if self.settings_nav.index.is_none() {
            self.settings_nav.index = Some(Page::all().flat_map(|page| read(self, page)).collect());
        }
        let ssh_available = self.ssh_agent.available;
        let nav = &mut self.settings_nav;
        nav.hits = search(
            nav.index.as_deref().unwrap_or_default(),
            nav.search.text.trim(),
            ssh_available,
        );
        nav.selected = 0;
    }

    /// End the search: the sidebar lists the sections again.
    pub fn clear_settings_search(&mut self) {
        let focused = self.settings_nav.search.focused;
        self.settings_nav.search = TextEdit::default();
        self.settings_nav.search.focused = focused;
        self.settings_search_changed();
    }

    /// Open hit `index` of the search: its page, and for a row, the row in view and marked.
    pub fn open_settings_hit(&mut self, index: usize, tx: &mut Tx) {
        let Some(hit) = self.settings_nav.hits.get(index).cloned() else {
            return;
        };
        self.settings_nav.selected = index;
        self.navigate(hit.page);
        if hit.row && hit.page == Page::Section(SettingsSection::Shortcuts) {
            // The page's one searchable row is drawn only while its own filter is empty.
            self.shortcut_filter = TextEdit::new("");
        }
        let label = if hit.page == Page::Section(SettingsSection::Interface)
            && match_system_control(&hit.label, self.settings.match_system_appearance)
        {
            "Match system appearance".to_owned()
        } else {
            hit.label
        };
        self.settings_nav.found = hit.row.then(|| Found {
            page: hit.page,
            label,
            until: Instant::now() + MARKED_FOR,
            lit: true,
        });
        if hit.row {
            tx.scroll_center("settings-found");
            tx.wake_after(MARKED_FOR);
        }
    }

    /// Take the mark off the row a search landed on once its time is up. The row keeps the
    /// mark's slot while Settings stays on its page.
    pub fn poll_settings(&mut self, now: Instant, tx: &mut Tx) -> bool {
        let settings = self.settings_open();
        let target = (settings && self.settings_nav.query().is_empty())
            .then(|| (self.settings_section, self.viewport[1] / self.ui_scale()));
        let reveal = target != self.settings_nav.rail_target && target.is_some();
        self.settings_nav.rail_target = target;
        if reveal {
            tx.scroll_into_view(format!("settings-section:{}", self.settings_section.key()));
        }
        let open = settings
            || self
                .panel
                .as_ref()
                .is_some_and(super::settings_kit::has_settings_ancestor);
        let Some(found) = &mut self.settings_nav.found else {
            return reveal;
        };
        if !open {
            self.settings_nav.found = None;
            return true;
        }
        if !found.lit {
            return reveal;
        }
        if now < found.until {
            tx.wake_after(found.until - now);
            return reveal;
        }
        found.lit = false;
        true
    }

    /// Reserved Settings keys stay local, whichever control has focus.
    pub fn settings_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == Key::Escape
            && self.settings_open()
            && !self.settings_nav.search.text.is_empty()
        {
            self.clear_settings_search();
            return true;
        }
        if ev.key == Key::Escape && self.settings_open() && self.settings_nav.sub.is_some() {
            let parent = Page::Section(SettingsSection::Terminal);
            if self
                .settings_nav
                .at
                .checked_sub(1)
                .and_then(|at| self.settings_nav.stops.get(at))
                .is_some_and(|stop| stop.page == parent)
            {
                self.settings_history(-1, tx);
            } else {
                self.navigate(parent);
                tx.scroll_into_view("open-advanced-font");
            }
            tx.focus("open-advanced-font", tx.focus_visible());
            return true;
        }
        if !ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.shift {
            return false;
        }
        let direction = match ev.key {
            Key::Left => -1,
            Key::Right => 1,
            _ => return false,
        };
        self.settings_history(direction, tx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INTERFACE: Page = Page::Section(SettingsSection::Interface);
    const TERMINAL: Page = Page::Section(SettingsSection::Terminal);
    const ABOUT: Page = Page::Section(SettingsSection::About);
    const PANES: Page = Page::Section(SettingsSection::Notifications);

    fn visit(nav: &mut Nav, from: Page, to: Page, scrolled: f32) {
        nav.offset.set(scrolled);
        nav.record(from);
        nav.push(to);
    }

    #[test]
    fn history_branches_and_keeps_each_stops_scroll() {
        let mut nav = Nav::default();
        assert!(!nav.can_go(INTERFACE, -1) && !nav.can_go(INTERFACE, 1));
        visit(&mut nav, INTERFACE, PANES, 120.);
        visit(&mut nav, PANES, TERMINAL, 40.);
        assert!(nav.can_go(TERMINAL, -1) && !nav.can_go(TERMINAL, 1));

        nav.offset.set(300.);
        nav.record(TERMINAL);
        assert_eq!(
            nav.step(-1),
            Some(Stop {
                page: PANES,
                scroll: 40.
            })
        );
        assert_eq!(nav.offset.get(), 40., "the page comes back where it was");
        nav.record(PANES);
        assert_eq!(
            nav.step(-1).map(|s| (s.page, s.scroll)),
            Some((INTERFACE, 120.))
        );
        assert!(nav.step(-1).is_none());
        assert!(nav.can_go(INTERFACE, 1));
        nav.record(INTERFACE);
        assert_eq!(nav.step(1).map(|s| s.page), Some(PANES));
        nav.record(PANES);
        assert_eq!(
            nav.step(1).map(|s| (s.page, s.scroll)),
            Some((TERMINAL, 300.))
        );

        // A visit from the middle forgets what was ahead.
        nav.record(TERMINAL);
        nav.step(-1);
        visit(&mut nav, PANES, ABOUT, 0.);
        assert!(!nav.can_go(ABOUT, 1));
        assert_eq!(
            nav.stops.iter().map(|s| s.page).collect::<Vec<_>>(),
            [INTERFACE, PANES, ABOUT]
        );
    }

    #[test]
    fn a_page_shown_without_a_visit_becomes_a_stop_when_it_is_left() {
        let mut nav = Nav::default();
        // Settings opened on About: nothing to go back to.
        assert!(!nav.can_go(ABOUT, -1));
        visit(&mut nav, ABOUT, TERMINAL, 0.);
        assert_eq!(
            nav.stops.iter().map(|s| s.page).collect::<Vec<_>>(),
            [ABOUT, TERMINAL]
        );
        // Shown again without a visit while there is history: Back returns to where it was.
        assert!(nav.can_go(INTERFACE, -1) && !nav.can_go(INTERFACE, 1));
        nav.record(INTERFACE);
        assert_eq!(nav.step(-1).map(|s| s.page), Some(TERMINAL));

        nav.opened();
        assert!(nav.stops.is_empty() && !nav.can_go(TERMINAL, -1));
    }

    #[test]
    fn history_is_bounded() {
        let mut nav = Nav::default();
        for i in 0..200 {
            let (from, to) = if i % 2 == 0 {
                (INTERFACE, TERMINAL)
            } else {
                (TERMINAL, INTERFACE)
            };
            visit(&mut nav, from, to, 0.);
        }
        assert_eq!(nav.stops.len(), STOPS);
        assert_eq!(nav.at, STOPS - 1);
    }

    #[test]
    fn search_ranks_labels_before_helpers_and_matches_every_word() {
        let index = [
            Indexed {
                page: TERMINAL,
                heading: "Typography".into(),
                label: "Font size".into(),
                helper: "From 8 to 48 pt.".into(),
            },
            Indexed {
                page: TERMINAL,
                heading: "Spacing".into(),
                label: "Pane padding".into(),
                helper: "Space around each terminal.".into(),
            },
            Indexed {
                page: INTERFACE,
                heading: "Appearance".into(),
                label: "Theme".into(),
                helper: "Matching terminal colours.".into(),
            },
        ];
        assert_eq!(search(&index, "  PADDING ", true)[0].label, "Pane padding");
        assert_eq!(
            search(&index, "sound", true)[0].page,
            Page::Section(SettingsSection::Notifications)
        );
        assert!(!search(&index, "sound", true)[0].row);
        assert_eq!(search(&index, "typography", true)[0].label, "Font size");
        assert!(
            search(&index, "terminal padding", true)
                .iter()
                .any(|hit| hit.label == "Pane padding")
        );
        assert!(search(&index, "font zebra", true).is_empty());
        assert!(search(&index, "   ", true).is_empty());
        assert!(
            search(&index, "1password", true)
                .iter()
                .any(|hit| hit.page == SettingsSection::Hosts)
        );
        assert!(
            search(&index, "1password", false).is_empty(),
            "SSH agent aliases must not match when SSH is unavailable"
        );
        assert!(
            search(&index, "identityagent", false).is_empty(),
            "IdentityAgent alias must not match when SSH is unavailable"
        );
    }

    #[test]
    fn search_finds_a_label_by_its_initials_after_the_named_rows() {
        let index = [
            Indexed {
                page: TERMINAL,
                heading: "Typography".into(),
                label: "Font size".into(),
                helper: String::new(),
            },
            Indexed {
                page: TERMINAL,
                heading: "Selection".into(),
                label: "Copy on selection".into(),
                helper: String::new(),
            },
            Indexed {
                page: TERMINAL,
                heading: "Typography".into(),
                label: "Fallback order".into(),
                helper: "Also font size.".into(),
            },
        ];
        let found = search(&index, "fsize", true);
        let labels: Vec<&str> = found.iter().map(|hit| hit.label.as_str()).collect();
        assert_eq!(labels, ["Font size"]);
        let lit: Vec<&str> = found[0]
            .highlights
            .iter()
            .map(|r| &found[0].label[r.clone()])
            .collect();
        assert_eq!(lit, ["F", "size"]);
        // Letters after a skip must start words: osc is not Copy On SeleCtion.
        assert!(search(&index, "osc", true).is_empty());
        // A word the label holds is lit; one only the helper holds is not.
        let found = search(&index, "fallback font", true);
        let row = found
            .iter()
            .find(|hit| hit.label == "Fallback order")
            .expect("the row");
        let lit: Vec<&str> = row
            .highlights
            .iter()
            .map(|r| &row.label[r.clone()])
            .collect();
        assert_eq!(lit, ["Fallback"]);
    }
}
