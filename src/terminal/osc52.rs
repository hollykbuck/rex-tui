//! Bounded, streaming 7-bit VT scanner for OSC 52 clipboard read queries
//! (`ESC ] 52 ; <sel> ; ? (BEL | ESC \\)`) and pure reply formatter.
//!
//! Only runs on live post-snapshot terminal output inside `TerminalStream::feed`.
//! Snapshot restoration resets the scanner so replayed scrollback or restored state
//! can never trigger a clipboard read.
use base64::{Engine as _, engine::general_purpose::STANDARD};

/// Maximum OSC body length inspected before aborting the sequence as too long.
const MAX_OSC_HEADER_BYTES: usize = 64;

/// Strictly allowlisted OSC 52 clipboard target selectors.
/// Cut-buffers (`0`-`7`), `q`, and multi-letter targets (`cp`) are never accepted,
/// and raw untrusted selector bytes are never echoed back.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Osc52Selector {
    /// System clipboard (`""` or `"c"`).
    Clipboard,
    /// Selection target (`"s"`), mapped to the system clipboard.
    Selection,
    /// Desktop PRIMARY selection (`"p"`), isolated from the system clipboard.
    Primary,
}

impl Osc52Selector {
    /// Parses a strictly allowlisted selector token.
    pub fn parse(raw: &[u8]) -> Option<Self> {
        match raw {
            b"" | b"c" => Some(Self::Clipboard),
            b"s" => Some(Self::Selection),
            b"p" => Some(Self::Primary),
            _ => None,
        }
    }

    /// Canonical wire selector letter emitted in an OSC 52 reply.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Clipboard => "c",
            Self::Selection => "s",
            Self::Primary => "p",
        }
    }
}

/// Exact 7-bit string terminator observed on the incoming OSC 52 query.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Osc52Terminator {
    /// `BEL` (`0x07`).
    Bel,
    /// 7-bit `ST` (`ESC \\`).
    St,
}

impl Osc52Terminator {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bel => "\x07",
            Self::St => "\x1b\\",
        }
    }
}

/// A validated 7-bit OSC 52 clipboard read query (`ESC ] 52 ; <sel> ; ? (BEL | ST)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Osc52Query {
    pub selector: Osc52Selector,
    pub terminator: Osc52Terminator,
}

/// Formats an OSC 52 reply using RFC 4648 standard base64 with no line breaks.
/// Because the selector comes from [`Osc52Selector::wire`] and base64 output is strictly
/// printable ASCII (`A-Za-z0-9+/=`), untrusted clipboard contents cannot inject escape
/// sequences or control characters into the PTY reply.
pub fn format_reply(selector: Osc52Selector, text: &str, terminator: Osc52Terminator) -> String {
    let encoded = STANDARD.encode(text.as_bytes());
    let mut reply = String::with_capacity(8 + encoded.len() + terminator.as_str().len());
    reply.push_str("\x1b]52;");
    reply.push_str(selector.wire());
    reply.push(';');
    reply.push_str(&encoded);
    reply.push_str(terminator.as_str());
    reply
}

#[derive(Default)]
enum State {
    #[default]
    Ground,
    /// Saw `ESC` (`0x1b`) outside any string.
    Esc,
    /// Saw `ESC` followed by one or more intermediate bytes (`0x20..=0x2f`).
    EscIntermediate,
    /// Inside a DCS (`ESC P`), APC (`ESC _`), PM (`ESC ^`), or SOS (`ESC X`) string.
    /// Terminated only by 7-bit `ST` (`ESC \\`) or cancelled by `CAN`/`SUB`.
    SkipString { saw_esc: bool },
    /// Inside a 7-bit OSC (`ESC ] ...`). Accumulates at most `MAX_OSC_HEADER_BYTES` bytes.
    Osc {
        buf: [u8; MAX_OSC_HEADER_BYTES],
        len: u8,
        overflow: bool,
        saw_esc: bool,
    },
}

/// Streaming, fixed-memory 7-bit VT scanner for OSC 52 clipboard read queries.
/// Keeps only the newest query if multiple arrive before consumption.
#[derive(Default)]
pub struct Osc52QueryScanner {
    state: State,
    pending: Option<Osc52Query>,
}

impl Osc52QueryScanner {
    /// Resets parser state and clears any queued query (e.g. on snapshot restore).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Takes the most recently observed query, if any.
    pub fn take(&mut self) -> Option<Osc52Query> {
        self.pending.take()
    }

    /// Feeds live terminal output bytes into the scanner.
    pub fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.step(byte);
        }
    }

    fn step(&mut self, byte: u8) {
        match &mut self.state {
            State::Ground => {
                if byte == 0x1b {
                    self.state = State::Esc;
                }
            }
            State::Esc => match byte {
                0x1b => {}
                0x18 | 0x1a => self.state = State::Ground,
                b']' => {
                    self.state = State::Osc {
                        buf: [0; MAX_OSC_HEADER_BYTES],
                        len: 0,
                        overflow: false,
                        saw_esc: false,
                    };
                }
                b'P' | b'_' | b'^' | b'X' => {
                    self.state = State::SkipString { saw_esc: false };
                }
                0x20..=0x2f => self.state = State::EscIntermediate,
                _ => self.state = State::Ground,
            },
            State::EscIntermediate => match byte {
                0x1b => self.state = State::Esc,
                0x18 | 0x1a => self.state = State::Ground,
                0x20..=0x2f => {}
                0x30..=0x7e => self.state = State::Ground,
                _ => {}
            },
            State::SkipString { saw_esc } => {
                if *saw_esc {
                    match byte {
                        b'\\' | 0x18 | 0x1a => self.state = State::Ground,
                        0x1b => *saw_esc = true,
                        _ => *saw_esc = false,
                    }
                } else {
                    match byte {
                        0x1b => *saw_esc = true,
                        0x18 | 0x1a => self.state = State::Ground,
                        _ => {}
                    }
                }
            }
            State::Osc {
                buf,
                len,
                overflow,
                saw_esc,
            } => {
                if *saw_esc {
                    match byte {
                        b'\\' => {
                            if !*overflow
                                && let Some(query) =
                                    parse_query(&buf[..usize::from(*len)], Osc52Terminator::St)
                            {
                                self.pending = Some(query);
                            }
                            self.state = State::Ground;
                        }
                        0x18 | 0x1a => self.state = State::Ground,
                        0x1b => self.state = State::Esc,
                        b']' => {
                            *len = 0;
                            *overflow = false;
                            *saw_esc = false;
                        }
                        b'P' | b'_' | b'^' | b'X' => {
                            self.state = State::SkipString { saw_esc: false };
                        }
                        0x20..=0x2f => self.state = State::EscIntermediate,
                        _ => self.state = State::Ground,
                    }
                    return;
                }
                match byte {
                    0x07 => {
                        if !*overflow
                            && let Some(query) =
                                parse_query(&buf[..usize::from(*len)], Osc52Terminator::Bel)
                        {
                            self.pending = Some(query);
                        }
                        self.state = State::Ground;
                    }
                    0x1b => *saw_esc = true,
                    0x18 | 0x1a => self.state = State::Ground,
                    _ => {
                        if !*overflow {
                            let idx = usize::from(*len);
                            if idx < MAX_OSC_HEADER_BYTES {
                                buf[idx] = byte;
                                *len += 1;
                            } else {
                                *overflow = true;
                            }
                        }
                    }
                }
            }
        }
    }
}

fn parse_query(body: &[u8], terminator: Osc52Terminator) -> Option<Osc52Query> {
    let rest = body.strip_prefix(b"52;")?;
    let raw_selector = rest.strip_suffix(b";?")?;
    let selector = Osc52Selector::parse(raw_selector)?;
    Some(Osc52Query {
        selector,
        terminator,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::TerminalStream;
    use ghostty_vt::Terminal;

    #[test]
    fn matches_bel_and_st_and_preserves_terminator() {
        let mut scanner = Osc52QueryScanner::default();

        scanner.feed(b"\x1b]52;c;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::Bel,
            })
        );
        assert_eq!(scanner.take(), None);

        scanner.feed(b"\x1b]52;c;?\x1b\\");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::St,
            })
        );

        scanner.feed(b"\x1b]52;;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::Bel,
            })
        );

        scanner.feed(b"\x1b]52;s;?\x1b\\");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Selection,
                terminator: Osc52Terminator::St,
            })
        );

        scanner.feed(b"\x1b]52;p;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Primary,
                terminator: Osc52Terminator::Bel,
            })
        );
    }

    #[test]
    fn handles_arbitrary_byte_by_byte_chunk_splits() {
        let seq = b"prefix\x1b]52;p;?\x1b\\suffix";
        for split in 0..=seq.len() {
            let mut scanner = Osc52QueryScanner::default();
            scanner.feed(&seq[..split]);
            scanner.feed(&seq[split..]);
            assert_eq!(
                scanner.take(),
                Some(Osc52Query {
                    selector: Osc52Selector::Primary,
                    terminator: Osc52Terminator::St,
                }),
                "split at {split}"
            );
        }

        let mut byte_by_byte = Osc52QueryScanner::default();
        for &b in b"\x1b]52;c;?\x1b\\" {
            byte_by_byte.feed(&[b]);
        }
        assert_eq!(
            byte_by_byte.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::St,
            })
        );
    }

    #[test]
    fn enforces_strict_selector_allowlist_and_drops_writes_and_malformed() {
        let rejected: &[&[u8]] = &[
            // Cut buffers 0-7
            b"\x1b]52;0;?\x07",
            b"\x1b]52;1;?\x07",
            b"\x1b]52;7;?\x07",
            // Secondary selection q
            b"\x1b]52;q;?\x07",
            // Multi-letter targets
            b"\x1b]52;cp;?\x07",
            b"\x1b]52;pc;?\x07",
            b"\x1b]52;cc;?\x07",
            // Uppercase / whitespace / injection attempts
            b"\x1b]52;C;?\x07",
            b"\x1b]52; c;?\x07",
            b"\x1b]52;c ;?\x07",
            b"\x1b]52;c;?\n\x07",
            b"\x1b]52;c;?extra\x07",
            // OSC 52 writes (not queries)
            b"\x1b]52;c;aGVsbG8=\x07",
            b"\x1b]52;c;\x07",
            // Leading zero or other OSC numbers
            b"\x1b]052;c;?\x07",
            b"\x1b]53;c;?\x07",
            // Esc intermediate before `]` is not an OSC
            b"\x1b(]52;c;?\x07",
        ];
        for seq in rejected {
            let mut scanner = Osc52QueryScanner::default();
            scanner.feed(seq);
            assert_eq!(scanner.take(), None, "must reject {seq:?}");
        }
    }

    #[test]
    fn skips_inside_dcs_apc_pm_and_sos_strings_and_aborts_on_can_sub_or_overflow() {
        let mut scanner = Osc52QueryScanner::default();
        // DCS (including tmux passthrough style)
        scanner.feed(b"\x1bPtmux;\x1b\x1b]52;c;?\x07\x1b\\");
        assert_eq!(scanner.take(), None);
        // APC (e.g. Kitty graphics)
        scanner.feed(b"\x1b_Ga=T;\x1b]52;c;?\x07\x1b\\");
        assert_eq!(scanner.take(), None);
        // PM
        scanner.feed(b"\x1b^private\x1b]52;c;?\x1b\\\x1b\\");
        assert_eq!(scanner.take(), None);
        // SOS
        scanner.feed(b"\x1bXstart\x1b]52;c;?\x07\x1b\\");
        assert_eq!(scanner.take(), None);

        // After ST ends a skipped string, a real OSC 52 query matches normally.
        scanner.feed(b"\x1b_payload\x1b\\\x1b]52;c;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::Bel,
            })
        );

        // CAN (0x18) and SUB (0x1a) abort an in-progress OSC.
        scanner.feed(b"\x1b]52;c\x18;?\x07");
        assert_eq!(scanner.take(), None);
        scanner.feed(b"\x1b]52;c;\x1a?\x07");
        assert_eq!(scanner.take(), None);
        // CAN/SUB also abort a skipped string so subsequent valid OSC 52 works.
        scanner.feed(b"\x1bPdcs\x18\x1b]52;s;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Selection,
                terminator: Osc52Terminator::Bel,
            })
        );

        // Header > 64 bytes overflows and is dropped, but subsequent valid OSC 52 works.
        let mut huge = Vec::from(&b"\x1b]52;"[..]);
        huge.extend_from_slice(&[b'x'; 80]);
        huge.extend_from_slice(b";?\x07");
        scanner.feed(&huge);
        assert_eq!(scanner.take(), None);

        scanner.feed(b"\x1b]52;c;?\x07");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::Bel,
            })
        );
    }

    #[test]
    fn rejects_8bit_c1_and_keeps_utf8_with_0x9d_0x9c_safe() {
        let mut scanner = Osc52QueryScanner::default();
        // 8-bit C1 OSC (0x9d) and ST (0x9c) must NEVER match.
        scanner.feed(b"\x9d52;c;?\x07");
        assert_eq!(scanner.take(), None);
        scanner.feed(b"\x9d52;c;?\x9c");
        assert_eq!(scanner.take(), None);
        scanner.feed(b"\x1b]52;c;?\x9c");
        assert_eq!(scanner.take(), None);
        // Reset scanner after unterminated 7-bit OSC above (which did not end on 0x9c).
        scanner.reset();

        // UTF-8 right/left double quotation marks contain 0x9d (U+201D) and 0x9c (U+201C).
        let utf8 = "quoted \u{201c}52;c;?\u{201d} text";
        assert!(utf8.as_bytes().contains(&0x9d));
        assert!(utf8.as_bytes().contains(&0x9c));
        scanner.feed(utf8.as_bytes());
        assert_eq!(scanner.take(), None);

        // 0x9c inside a DCS string must not terminate the DCS string early.
        scanner.feed(b"\x1bPfoo\x9c\x1b]52;c;?\x07\x1b\\");
        assert_eq!(scanner.take(), None);
    }

    #[test]
    fn format_reply_produces_printable_ascii_standard_base64_with_exact_terminator() {
        assert_eq!(
            format_reply(Osc52Selector::Clipboard, "hello", Osc52Terminator::Bel),
            "\x1b]52;c;aGVsbG8=\x07"
        );
        assert_eq!(
            format_reply(Osc52Selector::Primary, "hello", Osc52Terminator::St),
            "\x1b]52;p;aGVsbG8=\x1b\\"
        );
        assert_eq!(
            format_reply(Osc52Selector::Selection, "", Osc52Terminator::Bel),
            "\x1b]52;s;\x07"
        );
        // Control chars, escape sequences, newlines and UTF-8 are safely base64-encoded.
        let hostile = "\x1b]0;pwn\x07\r\nrm -rf /\n🦀";
        let reply = format_reply(Osc52Selector::Clipboard, hostile, Osc52Terminator::St);
        assert!(reply.starts_with("\x1b]52;c;"));
        assert!(reply.ends_with("\x1b\\"));
        let b64 = &reply["\x1b]52;c;".len()..reply.len() - 2];
        assert!(
            b64.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')),
            "base64 body must be strictly printable ASCII without newlines: {b64:?}"
        );
        assert_eq!(STANDARD.decode(b64).unwrap(), hostile.as_bytes());
    }

    #[test]
    fn real_ghostsnp_snapshot_replay_never_triggers_osc52_but_live_output_does() {
        // Build a real terminal whose screen/scrollback saw an OSC 52 query before snapshot.
        let mut terminal = Terminal::new(ghostty_vt::TerminalOptions {
            cols: 40,
            rows: 10,
            ..Default::default()
        })
        .unwrap();
        terminal.vt_write(b"before\x1b]52;c;?\x07after\r\n");
        // Also write literal text resembling OSC 52 into the screen buffer.
        terminal.vt_write(b"52;c;?\r\n");
        let snapshot = ghostty_vt::snapshot::encode(&terminal).unwrap();
        assert!(snapshot.starts_with(b"GHOSTSNP"));

        let mut stream = TerminalStream::new(42);
        stream.feed(&snapshot).unwrap();
        assert_eq!(
            stream.take_osc52_query(),
            None,
            "restoring a real GHOSTSNP snapshot must never emit an OSC 52 query"
        );

        // Live post-snapshot output does trigger the scanner.
        stream.feed(b"\x1b]52;c;?\x1b\\").unwrap();
        assert_eq!(
            stream.take_osc52_query(),
            Some(Osc52Query {
                selector: Osc52Selector::Clipboard,
                terminator: Osc52Terminator::St,
            })
        );
        assert_eq!(stream.take_osc52_query(), None);
    }

    #[test]
    fn latest_query_overwrites_earlier_unconsumed_query() {
        let mut scanner = Osc52QueryScanner::default();
        scanner.feed(b"\x1b]52;c;?\x07\x1b]52;p;?\x1b\\");
        assert_eq!(
            scanner.take(),
            Some(Osc52Query {
                selector: Osc52Selector::Primary,
                terminator: Osc52Terminator::St,
            })
        );
    }
}
