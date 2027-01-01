//! Verify Ghostty's actual default/explicit distinction before using it for local policy.
use ghostty_vt::{Terminal, TerminalOptions, terminal::CursorStyle};
use rex_tui::terminal::{CursorShape, Renderer};

#[test]
fn ghostty_preserves_default_vs_explicit_cursor_in_snapshots() {
    for explicit in [false, true] {
        let mut server = Terminal::new(TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        if explicit {
            server.vt_write(b"\x1b[2 q");
        }
        let bytes = ghostty_vt::snapshot::encode(&server).unwrap();
        let mut stream = rex_tui::terminal::TerminalStream::new(42);
        stream.feed(&bytes).unwrap();
        let mut local = stream.terminal.take().unwrap();
        local
            .set_default_cursor_style(Some(CursorStyle::Bar))
            .unwrap();
        let mut renderer = Renderer::new().unwrap();
        assert_eq!(
            renderer.frame(&local).unwrap().cursor_shape,
            if explicit {
                CursorShape::Block
            } else {
                CursorShape::Bar
            }
        );
        local.vt_write(b"\x1b[2 q");
        local
            .set_default_cursor_style(Some(CursorStyle::Underline))
            .unwrap();
        assert_eq!(
            renderer.frame(&local).unwrap().cursor_shape,
            CursorShape::Block
        );
        local.vt_write(b"\x1b[0 q");
        assert_eq!(
            renderer.frame(&local).unwrap().cursor_shape,
            CursorShape::Underline
        );
        assert_eq!(
            renderer.frame(&server).unwrap().cursor_shape,
            CursorShape::Block
        );
    }
}

/// What `read_steady_requests` relies on: with blinking as the local copy's default, a
/// program's steady DECSCUSR shape reads as steady, through a snapshot and on the live
/// stream, and no request, a blinking shape or a reset does not.
#[test]
fn a_steady_cursor_request_is_told_from_no_request_through_a_snapshot() {
    for (asked, steady) in [
        ("", false),
        ("\x1b[1 q", false),
        ("\x1b[2 q", true),
        ("\x1b[3 q", false),
        ("\x1b[4 q", true),
        ("\x1b[5 q", false),
        ("\x1b[6 q", true),
        ("\x1b[6 q\x1b[0 q", false),
        ("\x1b[2 q\x1bc", false),
    ] {
        let mut server = Terminal::new(TerminalOptions {
            cols: 12,
            rows: 2,
            ..Default::default()
        })
        .unwrap();
        server.vt_write(asked.as_bytes());
        let bytes = ghostty_vt::snapshot::encode(&server).unwrap();
        let mut stream = rex_tui::terminal::TerminalStream::new(42);
        stream.feed(&bytes).unwrap();
        let mut renderer = Renderer::new().unwrap();
        let mut steady_now = |stream: &rex_tui::terminal::TerminalStream| {
            renderer
                .frame(stream.terminal.as_ref().unwrap())
                .unwrap()
                .cursor_steady
        };
        assert_eq!(steady_now(&stream), steady, "restored after {asked:?}");
        // The same requests arriving on the live stream, and mode 12 there.
        for (live, steady) in [
            ("\x1b[2 q", true),
            ("\x1b[0 q", false),
            ("\x1b[?12l", true),
            ("\x1b[?12h", false),
            ("\x1b[4 q", true),
            ("\x1b[5 q", false),
        ] {
            stream.terminal.as_mut().unwrap().vt_write(live.as_bytes());
            assert_eq!(steady_now(&stream), steady, "{live:?} after {asked:?}");
        }
    }
}
