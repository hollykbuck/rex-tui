//! Which blocks this client can draw in a terminal pane.
//!
//! Rex API 64 adds `ui` to view and list blocks: the kinds of user interface a block
//! presents, in its preferred order, where `"terminal"` means the block serves the
//! terminal data stream and the terminal renderer's methods and events. Servers that
//! predate the field send an empty list; for those, only blocks made by the terminal
//! creator are terminals, as before.
//!
//! Classification is deliberately separate from the terminal creator's own features
//! (activity, ports, Program Resume, clipboard copies and titles): those methods and
//! events are still the terminal creator's alone, while any terminal-UI block gets the
//! same renderer and data stream.
use super::{activity, perform::sanitize_text};
use rexrs::api::session;

/// The user-interface kind this client renders: a Ghostty terminal grid and data stream.
pub const TERMINAL_UI: &str = "terminal";

/// What this client can do with a block's user interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockUi {
    /// The block presents the terminal interface and is drawn in a pane.
    Terminal,
    /// The block presents no interface this client knows, or none at all.
    Unsupported,
}

impl BlockUi {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal)
    }
}

/// Classify a block from its `ui` kinds and creator name.
///
/// A non-empty `ui` lists the block's interfaces in preference order: skip kinds this
/// client does not know and use `terminal` when present. An empty or absent `ui` comes
/// from a server older than API 64, or from a block that presents no interface; in that
/// case only the terminal creator is a terminal. Unknown values and a list of only
/// unknown kinds are unsupported, never guessed at.
pub fn classify(ui: &[String], creator_name: Option<&str>) -> BlockUi {
    let terminal = ui.iter().any(|kind| kind == TERMINAL_UI)
        || (ui.is_empty() && creator_name == Some(activity::TERMINAL));
    if terminal {
        BlockUi::Terminal
    } else {
        BlockUi::Unsupported
    }
}

/// The state of a block that is on its way up: Rex holds calls to it until it has started.
const STARTING: &str = "starting";

/// Whether a block in this state refuses calls and input. Rex names `starting` and
/// `unavailable`, and says to treat any other word as `unavailable`.
pub fn is_unavailable(availability: &session::Availability) -> bool {
    availability.state != STARTING
}

/// A block's availability for people: the server's sentence, else its stable reason, on one
/// line without control or direction characters. None when the server gave neither.
pub fn availability_detail(availability: &session::Availability) -> Option<String> {
    [
        availability.message.as_deref(),
        Some(availability.reason.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(|text| sanitize_text(text, 200))
    .find(|text| !text.is_empty())
}

/// The block metadata fields that decide its interface, for view and list block types.
pub trait BlockUiExt {
    fn ui_kinds(&self) -> &[String];
    fn creator(&self) -> Option<&str>;
    /// Left out by the server while the block is available, and by servers before API 64.
    fn block_availability(&self) -> Option<&session::Availability>;

    fn block_ui(&self) -> BlockUi {
        classify(self.ui_kinds(), self.creator())
    }

    fn is_terminal_ui(&self) -> bool {
        self.block_ui().is_terminal()
    }

    /// The block refuses calls and input for now, for example because its plugin crashed.
    fn is_unavailable(&self) -> bool {
        self.block_availability().is_some_and(is_unavailable)
    }

    /// The block takes calls and input now. A `starting` block does not count: Rex holds a
    /// call to it until it has started, and the host worker waits on several of those calls
    /// (tickets, claims, sizes), so a slow start would stall or drop the whole host. The
    /// view changes once the block is up, and everything is sent then.
    fn takes_calls(&self) -> bool {
        self.block_availability().is_none()
    }

    /// Whether a pane may hold this block's terminal: it has a terminal interface, or it is
    /// down and lists no interface until it is back. Only keeps what already exists.
    fn may_be_terminal_ui(&self) -> bool {
        self.is_terminal_ui() || (!self.takes_calls() && self.ui_kinds().is_empty())
    }

    /// Whether the block was made by the terminal creator itself.
    fn is_terminal_creator(&self) -> bool {
        self.creator() == Some(activity::TERMINAL)
    }
}

/// Build the request for one of the terminal renderer's standard methods (`resize`,
/// `set_theme`, `reset`, `clear`).
///
/// A block made by the terminal creator answers the terminal creator's full method name.
/// A plugin block that presents the terminal UI provides the same methods itself, so the
/// request goes through `block.method` with the short name: a full method name belongs to
/// the block's creator, and the terminal creator's methods are refused with `conflict` on
/// another creator's block.
pub fn terminal_request(
    session: &str,
    block: &str,
    method: &str,
    args: serde_json::Value,
    terminal_creator: bool,
) -> (String, serde_json::Value) {
    if terminal_creator {
        (
            format!("{}.{method}", activity::TERMINAL),
            serde_json::json!({"session_id": session, "block_id": block, "args": args}),
        )
    } else {
        (
            "block.method".into(),
            serde_json::json!({
                "session_id": session,
                "block_id": block,
                "method": method,
                "args": args,
            }),
        )
    }
}

impl BlockUiExt for session::LayerBlock {
    fn ui_kinds(&self) -> &[String] {
        &self.ui
    }

    fn creator(&self) -> Option<&str> {
        self.creator_name.as_deref()
    }

    fn block_availability(&self) -> Option<&session::Availability> {
        self.availability.as_ref()
    }
}

impl BlockUiExt for session::Block {
    fn ui_kinds(&self) -> &[String] {
        &self.ui
    }

    fn creator(&self) -> Option<&str> {
        self.creator_name.as_deref()
    }

    fn block_availability(&self) -> Option<&session::Availability> {
        self.availability.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(kinds: &[&str]) -> Vec<String> {
        kinds.iter().map(|kind| (*kind).to_owned()).collect()
    }

    #[test]
    fn terminal_present_is_renderable_for_any_creator() {
        assert_eq!(
            classify(&kinds(&["terminal"]), Some("com.superlogical.fs")),
            BlockUi::Terminal
        );
        assert_eq!(
            classify(&kinds(&["terminal"]), Some("com.superlogical.viewer")),
            BlockUi::Terminal
        );
        assert_eq!(classify(&kinds(&["terminal"]), None), BlockUi::Terminal);
    }

    #[test]
    fn terminal_among_multiple_kinds_is_renderable_in_preference_order() {
        assert_eq!(
            classify(
                &kinds(&["graphics", "terminal", "web"]),
                Some("com.example.plugin")
            ),
            BlockUi::Terminal
        );
    }

    #[test]
    fn only_unknown_kinds_are_unsupported() {
        assert_eq!(
            classify(&kinds(&["graphics", "web"]), Some("com.example.plugin")),
            BlockUi::Unsupported
        );
        assert_eq!(
            classify(&kinds(&["terminal-ish"]), Some(activity::TERMINAL)),
            BlockUi::Unsupported
        );
    }

    #[test]
    fn non_terminal_ui_list_is_unsupported_even_for_terminal_creator() {
        assert_eq!(
            classify(&kinds(&["graphics"]), Some(activity::TERMINAL)),
            BlockUi::Unsupported
        );
    }

    #[test]
    fn empty_or_absent_ui_falls_back_to_creator() {
        assert_eq!(classify(&[], Some(activity::TERMINAL)), BlockUi::Terminal);
        assert_eq!(
            classify(&[], Some("com.superlogical.fs")),
            BlockUi::Unsupported
        );
        assert_eq!(classify(&[], None), BlockUi::Unsupported);
    }

    #[test]
    fn list_blocks_use_the_same_classification() {
        let block = session::Block {
            creator_name: Some("com.example.plugin".into()),
            ui: kinds(&["terminal"]),
            ..Default::default()
        };
        assert!(block.is_terminal_ui());

        let layer = session::LayerBlock {
            creator_name: Some(activity::TERMINAL.into()),
            ..Default::default()
        };
        assert!(layer.is_terminal_ui());

        let unsupported = session::LayerBlock {
            creator_name: Some("com.example.plugin".into()),
            ui: kinds(&["graphics"]),
            ..Default::default()
        };
        assert_eq!(unsupported.block_ui(), BlockUi::Unsupported);
    }

    #[test]
    fn standard_terminal_requests_use_full_name_or_block_method() {
        let args = serde_json::json!({"columns": 80, "rows": 24});
        let (method, payload) = terminal_request("session:s", "block:b", "resize", args, true);
        assert_eq!(method, "com.superlogical.terminal.resize");
        assert_eq!(
            payload,
            serde_json::json!({
                "session_id": "session:s",
                "block_id": "block:b",
                "args": {"columns": 80, "rows": 24}
            })
        );

        let (method, payload) = terminal_request(
            "session:s",
            "block:b",
            "set_theme",
            serde_json::json!({"foreground": "#fff"}),
            false,
        );
        assert_eq!(method, "block.method");
        assert_eq!(
            payload,
            serde_json::json!({
                "session_id": "session:s",
                "block_id": "block:b",
                "method": "set_theme",
                "args": {"foreground": "#fff"}
            })
        );
    }

    #[test]
    fn terminal_creator_blocks_are_distinguished_from_plugins() {
        let terminal = session::LayerBlock {
            creator_name: Some(activity::TERMINAL.into()),
            ui: kinds(&["terminal"]),
            ..Default::default()
        };
        assert!(terminal.is_terminal_ui());
        assert!(terminal.is_terminal_creator());

        let plugin = session::LayerBlock {
            creator_name: Some("com.superlogical.fs".into()),
            ui: kinds(&["terminal"]),
            ..Default::default()
        };
        assert!(plugin.is_terminal_ui());
        assert!(!plugin.is_terminal_creator());
    }

    #[test]
    fn unknown_availability_states_are_unavailable_and_none_takes_calls() {
        let block = |state: Option<&str>, ui: &[&str]| session::LayerBlock {
            creator_name: Some("com.superlogical.fs".into()),
            ui: kinds(ui),
            availability: state.map(|state| session::Availability {
                state: state.into(),
                reason: "plugin_crashed".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        for (state, unavailable, takes_calls) in [
            (None, false, true),
            (Some("starting"), false, false),
            (Some("unavailable"), true, false),
            (Some("a_later_state"), true, false),
            (Some(""), true, false),
        ] {
            let block = block(state, &["terminal"]);
            assert_eq!(block.is_unavailable(), unavailable, "{state:?}");
            assert_eq!(block.takes_calls(), takes_calls, "{state:?}");
        }
        // A plugin that is down may list no interface: its pane is kept, never opened.
        let down = block(Some("unavailable"), &[]);
        assert!(!down.is_terminal_ui() && down.may_be_terminal_ui());
        assert!(!block(None, &[]).may_be_terminal_ui());
        assert!(!block(Some("unavailable"), &["graphics"]).may_be_terminal_ui());
    }

    #[test]
    fn availability_details_are_one_clean_bounded_line() {
        let detail = |message: Option<&str>, reason: &str| {
            availability_detail(&session::Availability {
                state: "unavailable".into(),
                reason: reason.into(),
                message: message.map(Into::into),
                retry_at: None,
            })
        };
        assert_eq!(
            detail(Some("the plugin\u{1b}[31m\n\u{202e}crashed"), "x").as_deref(),
            Some("the plugin[31m crashed")
        );
        assert_eq!(
            detail(Some(" \u{7}\n"), "plugin_crashed").as_deref(),
            Some("plugin_crashed"),
            "a message with nothing to show falls back to the reason"
        );
        assert_eq!(detail(None, ""), None);
        assert!(detail(Some(&"x".repeat(5000)), "").unwrap().chars().count() <= 201);
    }
}
