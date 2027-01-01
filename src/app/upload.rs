//! Files dropped on a pane, or pasted, go to its terminal's machine through Rex, which types
//! their paths into it.
use super::workspace::{HostId, Workspace};
use rex_rune::{
    connection::{Command, HostCommand},
    upload::File,
};
use rune::Tx;
use std::path::PathBuf;

impl Workspace {
    /// Text into a captured pane as a paste, the event clipboard text is sent as: for Insert
    /// path and Go to directory. Sent once, with no key after it; a pane that is gone or
    /// not live is told so. Returns whether the existing input path accepted the paste,
    /// not a receipt from the remote terminal.
    pub fn paste_text(&mut self, target: &super::panel::PaneTarget, text: String) -> bool {
        if !self.target_exists(target) {
            self.inform("That pane is no longer available.");
            return false;
        }
        let key = (self.hosts[target.host].id, target.block.clone());
        if !self.hosts[target.host].model.connected
            || !self.terminals.get(&key).is_some_and(|t| t.status().live)
        {
            self.inform("Nothing was typed: the terminal is not live.");
            return false;
        }
        let accepted = self
            .terminals
            .get_mut(&key)
            .unwrap()
            .try_send(Command::Paste(text));
        if accepted {
            self.typed_into_terminal();
        }
        accepted
    }

    /// Upload `files` to `block` of the active session. The block is fixed now; later focus
    /// changes don't move where the paths are typed.
    pub fn upload(&mut self, block: &str, files: Vec<File>) {
        let Some(session) = self.model().selected.clone() else {
            return;
        };
        if !self.model().is_terminal_creator(&session, block) {
            self.inform("Files can be uploaded only to a terminal pane.");
            return;
        }
        let live = self
            .terminals
            .get(&self.term_key(block))
            .is_some_and(|t| t.status().live);
        if !live {
            self.inform("Files can be uploaded only to a live terminal.");
            return;
        }
        self.send(
            self.active,
            HostCommand::Upload {
                session,
                block: block.to_owned(),
                files,
            },
        );
    }

    pub fn drop_files(&mut self, block: &str, paths: &[PathBuf]) {
        if self.panel.is_some() || self.in_copy_mode() || paths.is_empty() {
            return;
        }
        self.clear_focus_history_walk();
        if self.focused_block().as_deref() != Some(block) {
            let key = self.term_key(block);
            self.focus_terminal(&key);
        }
        self.upload(block, paths.iter().cloned().map(File::path).collect());
    }

    /// Ctrl+Shift+V: copied files upload, else text pastes, else an image uploads. The read
    /// answers later and goes only to the pane that asked, if it is still focused by then.
    pub fn paste_clipboard(&mut self, tx: &mut Tx) {
        if let Some(block) = self.focused_block() {
            self.paste_into(&block, true, tx);
        }
    }

    /// Paste into `block` of the session on screen. A keyboard paste follows the focus
    /// (`while_focused`); a pane menu's names its pane, focused or not, and reaches it as long
    /// as it is still a pane of that session. Either way nothing is pasted under a dialog.
    pub fn paste_into(&mut self, block: &str, while_focused: bool, tx: &mut Tx) {
        if self.in_copy_mode() {
            return;
        }
        let asked = self.term_key(block);
        if !self.terminals.get(&asked).is_some_and(|t| t.status().live) {
            return;
        }
        let session = self.model().selected.clone();
        tx.read_clipboard(move |s: &mut Workspace, content, tx| {
            if !s.paste_still_wanted(&asked, while_focused, &session) {
                return;
            }
            if !content.files().is_empty() {
                let files = content.files().iter().cloned().map(File::path).collect();
                s.upload(&asked.1, files);
            } else if !content.text().is_empty() {
                if let Some(term) = s.terminals.get_mut(&asked) {
                    let live = term.status().live;
                    if term.try_send(Command::Paste(content.text().to_owned())) && live {
                        s.typed_into_terminal();
                    }
                }
            } else if let Some(image) = content.image() {
                s.upload(&asked.1, vec![File::bytes("clipboard.png", image.png())]);
            } else if let Some((mime, filename)) = preferred_image_mime(content.offered_types()) {
                // Rune decodes only an exact `image/png` (with header and dimension checks)
                // into `image()`; any other offered raster image (including MIME aliases and
                // native macOS/Windows format names) is read as raw bytes. Exact `image/png`
                // is intentionally excluded here so a malformed PNG Rune rejected never
                // bypasses validation or shadows a valid secondary format.
                tx.read_clipboard_format(mime.to_owned(), move |s: &mut Workspace, bytes, _| {
                    if !s.paste_still_wanted(&asked, while_focused, &session) {
                        return;
                    }
                    if let Some(bytes) =
                        bytes.filter(|b| !b.is_empty() && valid_raw_image(filename, b))
                    {
                        s.upload(&asked.1, vec![File::bytes(filename, bytes)]);
                    }
                });
            }
        });
    }

    /// Whether a clipboard read `paste_into` asked for may still land on `asked`: host and
    /// session still match what was captured at paste time, for a keyboard paste the pane is
    /// still focused, for a pane menu's it is still a pane of that session; and no dialog is
    /// open and copy mode is off.
    fn paste_still_wanted(
        &self,
        asked: &(HostId, String),
        while_focused: bool,
        session: &Option<String>,
    ) -> bool {
        let still = self.hosts[self.active].id == asked.0
            && &self.model().selected == session
            && if while_focused {
                self.focused_block()
                    .map(|block| self.term_key(&block))
                    .as_ref()
                    == Some(asked)
            } else {
                self.target(&asked.1)
                    .is_some_and(|t| self.target_exists(&t))
            };
        still && self.panel.is_none() && !self.in_copy_mode()
    }
}

/// Validates PNG bytes for raw PNG fallback reads using Rune's own `ClipboardImage::from_png`
/// (signature, IHDR, nonzero size, 64-megapixel ceiling, and `MAX_IMAGE_BYTES`).
fn valid_raw_image(filename: &str, bytes: &[u8]) -> bool {
    filename != "clipboard.png" || rune::clipboard::ClipboardImage::from_png(bytes).is_some()
}

/// Raster image formats that the raw-format fallback uploads when `content.image()` returned
/// `None`, most preferred first. Includes standard MIME types, legacy aliases, macOS pasteboard
/// UTIs, and Windows registered format names. Exact literal `image/png` is skipped in
/// `preferred_image_mime` because Rune already attempted and validated it in `content.image()`;
/// non-literal PNG spellings (`IMAGE/PNG`, parameterized `image/png; ...`, `image/x-png`,
/// `public.png`, `PNG`) still run through `ClipboardImage::from_png`.
const PASTED_IMAGES: &[(&[&str], &str)] = &[
    (
        &["image/png", "image/x-png", "public.png", "png"],
        "clipboard.png",
    ),
    (
        &["image/webp", "org.webmproject.webp", "webp"],
        "clipboard.webp",
    ),
    (
        &[
            "image/jpeg",
            "image/jpg",
            "public.jpeg",
            "jfif",
            "jpeg",
            "jpg",
        ],
        "clipboard.jpg",
    ),
    (&["image/gif", "com.compuserve.gif", "gif"], "clipboard.gif"),
    (
        &["image/bmp", "image/x-ms-bmp", "com.microsoft.bmp", "bmp"],
        "clipboard.bmp",
    ),
    (&["image/tiff", "public.tiff", "tiff"], "clipboard.tiff"),
    (&["image/avif", "public.avif", "avif"], "clipboard.avif"),
];

/// The most preferred raster image among the clipboard's `offered` MIME types, as the offered
/// string itself (to read it back exactly) and the file name to upload it under. Types match
/// without regard to case or `;` parameters, except literal `"image/png"` which Rune already
/// checked in `ClipboardContent::image()`.
fn preferred_image_mime(offered: &[String]) -> Option<(&str, &'static str)> {
    let essence = |mime: &str| {
        mime.split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    };
    PASTED_IMAGES.iter().find_map(|(names, filename)| {
        offered
            .iter()
            .find(|mime| mime.as_str() != "image/png" && names.contains(&essence(mime).as_str()))
            .map(|mime| (mime.as_str(), *filename))
    })
}

#[cfg(test)]
mod tests {
    use super::preferred_image_mime;
    use crate::app::{copy_mode, scratch, term::Term, view, workspace::Workspace};
    use clap::Parser;
    use rex_rune::{
        connection::{Command, Connection, HostCommand, HostConnection, Options, TerminalSender},
        settings::{Host, Settings},
        upload::Source,
    };
    use rune::{AppSpec, ClipboardContent, Env, Runtime, clipboard::MemoryClipboard};

    fn offered(types: &[&str]) -> Vec<String> {
        types.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn preferred_image_mime_follows_the_preference_order() {
        let order = [
            ("image/x-png", "clipboard.png"),
            ("image/webp", "clipboard.webp"),
            ("image/jpeg", "clipboard.jpg"),
            ("image/gif", "clipboard.gif"),
            ("image/bmp", "clipboard.bmp"),
            ("image/tiff", "clipboard.tiff"),
            ("image/avif", "clipboard.avif"),
        ];
        // Each type wins over every type after it, whatever order the clipboard lists them in.
        // Exact `image/png` is excluded so a malformed PNG Rune rejected cannot shadow a JPEG.
        for (i, (mime, name)) in order.iter().enumerate() {
            let mut types: Vec<&str> = order[i..].iter().map(|(m, _)| *m).collect();
            types.reverse();
            types.insert(0, "text/plain");
            types.insert(1, "image/png");
            assert_eq!(
                preferred_image_mime(&offered(&types)),
                Some((*mime, *name)),
                "{mime} is preferred over {types:?}"
            );
        }
        assert_eq!(preferred_image_mime(&offered(&["image/png"])), None);
    }

    #[test]
    fn preferred_image_mime_knows_the_aliases() {
        for (mime, name) in [
            ("image/x-png", "clipboard.png"),
            ("image/jpg", "clipboard.jpg"),
            ("image/x-ms-bmp", "clipboard.bmp"),
            ("public.jpeg", "clipboard.jpg"),
            ("JFIF", "clipboard.jpg"),
            ("com.compuserve.gif", "clipboard.gif"),
            ("com.microsoft.bmp", "clipboard.bmp"),
            ("org.webmproject.webp", "clipboard.webp"),
        ] {
            assert_eq!(preferred_image_mime(&offered(&[mime])), Some((mime, name)));
        }
        assert_eq!(
            preferred_image_mime(&offered(&["image/webp", "image/x-png"])),
            Some(("image/x-png", "clipboard.png")),
            "an alias ranks with its standard name"
        );
    }

    #[test]
    fn preferred_image_mime_ignores_case_and_parameters_and_keeps_the_offered_string() {
        assert_eq!(
            preferred_image_mime(&offered(&["IMAGE/PNG"])),
            Some(("IMAGE/PNG", "clipboard.png"))
        );
        assert_eq!(
            preferred_image_mime(&offered(&["image/png; charset=binary"])),
            Some(("image/png; charset=binary", "clipboard.png"))
        );
        assert_eq!(
            preferred_image_mime(&offered(&["IMAGE/JPEG"])),
            Some(("IMAGE/JPEG", "clipboard.jpg"))
        );
        assert_eq!(
            preferred_image_mime(&offered(&["text/plain", "image/jpeg;charset=binary"])),
            Some(("image/jpeg;charset=binary", "clipboard.jpg"))
        );
        assert_eq!(
            preferred_image_mime(&offered(&["Image/WebP ; q=1"])),
            Some(("Image/WebP ; q=1", "clipboard.webp"))
        );
    }

    #[test]
    fn preferred_image_mime_ignores_non_images_and_unsupported_images() {
        assert_eq!(preferred_image_mime(&[]), None);
        assert_eq!(
            preferred_image_mime(&offered(&[
                "text/plain",
                "text/plain;charset=utf-8",
                "text/html",
                "image/svg+xml",
                "image/heic",
                "application/octet-stream",
                "image/jpegx",
                "ximage/jpeg",
            ])),
            None
        );
        assert_eq!(
            preferred_image_mime(&offered(&["image/svg+xml", "image/gif"])),
            Some(("image/gif", "clipboard.gif"))
        );
    }

    /// The split tab of session "s" on a connected host, with `focused` focused.
    fn session_view(focused: &str) -> rexrs::api::session::ViewResponse {
        serde_json::from_value(serde_json::json!({
            "revision": 1,
            "session_id": "s",
            "active_window_id": "split",
            "windows": [
                {"window_id": "split", "label": "dev", "focused_block_id": focused,
                 "layers": [{"kind": "tiled", "layout": {"split": {"direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "block:b"}, "after": {"block_id": "block:c"}}},
                    "blocks": [{"block_id": "block:b", "creator_name": "com.superlogical.terminal"},
                        {"block_id": "block:c", "creator_name": "com.superlogical.terminal"}]}]}
            ]
        }))
        .expect("a view")
    }

    struct Rig {
        rt: Runtime<Workspace>,
        clipboard: MemoryClipboard,
        /// What the host worker is sent: uploads go here.
        host: flume::Receiver<HostCommand>,
        /// What the panes' terminals are sent: pastes go here.
        terminals: flume::Receiver<HostCommand>,
    }

    /// A headless window on a connected host showing session "s" split into live panes
    /// `block:b` (focused) and `block:c`, reading an in-memory clipboard.
    fn rig() -> Rig {
        let endpoint = "unix:///nonexistent/rex-upload-test.sock";
        let options = Options::parse_from(["rex-rune", "--endpoint", endpoint]);
        let settings = Settings {
            hosts: vec![Host {
                label: "test-0".into(),
                endpoint: endpoint.into(),
                remote_control: false,
                prompts: true,
                pause_retries: false,
                collapsed: false,
                shell: None,
                shared: None,
            }],
            ..Settings::default()
        };
        let handle = rune::App::new(AppSpec::new(
            "Rex",
            (1024., 700.),
            crate::app::placeholder,
            view,
        ))
        .handle();
        let folder = scratch::Folder::new("upload");
        let path = folder.join("workspace.json");
        let mut ws = Workspace::new(options, settings, path, handle, None);
        ws.window_focused = true;
        ws.test_folder = Some(folder);

        let (commands, host) = flume::unbounded();
        ws.hosts[0].connection = HostConnection {
            model: Default::default(),
            commands,
            wake: flume::unbounded().1,
        };
        let model = &mut ws.hosts[0].model;
        model.connected = true;
        model.sessions = vec![rexrs::api::session::Session {
            session_id: "s".into(),
            label: "s-label".into(),
        }];
        model.selected = Some("s".into());
        model.views.insert("s".into(), session_view("block:b"));

        let (sender, terminals) = flume::unbounded();
        for block in ["block:b", "block:c"] {
            let connection = Connection {
                model: Default::default(),
                commands: TerminalSender::new(sender.clone(), "s".into(), block.into()),
                wake: flume::unbounded().1,
            };
            {
                let mut m = connection.model.lock().unwrap();
                m.connected = true;
                m.control_connected = true;
            }
            let key = ws.term_key(block);
            ws.terminals.insert(key, Term::new(connection));
        }

        let mut rt = crate::app::fonts::test_runtime(ws, view, (1024., 700.), Env::new(true, 1.));
        let clipboard = rune::clipboard::memory();
        rt.use_clipboard(&clipboard);
        for _ in 0..4 {
            rt.frame(1. / 60.);
        }
        host.try_iter().for_each(drop);
        terminals.try_iter().for_each(drop);
        Rig {
            rt,
            clipboard,
            host,
            terminals,
        }
    }

    type RecordedUpload = (String, String, Vec<(String, Vec<u8>)>);

    impl Rig {
        fn uploads(&self) -> Vec<RecordedUpload> {
            self.host
                .try_iter()
                .filter_map(|c| match c {
                    HostCommand::Upload {
                        session,
                        block,
                        files,
                    } => Some((
                        session,
                        block,
                        files
                            .into_iter()
                            .map(|f| match f.source {
                                Source::Bytes(bytes) => (f.name, bytes.to_vec()),
                                Source::Path(path) => panic!("{} uploaded from {path:?}", f.name),
                            })
                            .collect(),
                    )),
                    _ => None,
                })
                .collect()
        }

        fn pastes(&self) -> Vec<(String, String)> {
            self.terminals
                .try_iter()
                .filter_map(|c| match c {
                    HostCommand::Terminal {
                        block,
                        command: Command::Paste(text),
                        ..
                    } => Some((block, text)),
                    _ => None,
                })
                .collect()
        }

        /// Ctrl+Shift+V's handler, then frames enough for both clipboard reads to answer.
        fn paste(&mut self) {
            self.rt.update(|s, tx| s.paste_clipboard(tx));
            for _ in 0..4 {
                self.rt.frame(1. / 60.);
            }
        }
    }

    const JPEG: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0xff, 0xd9,
    ];
    const WEBP: &[u8] = b"RIFF\x0c\x00\x00\x00WEBPVP8 ";

    #[test]
    fn a_jpeg_only_clipboard_uploads_its_bytes_as_clipboard_jpg() {
        let mut rig = rig();
        rig.clipboard
            .set_content(ClipboardContent::new("").with_type("image/jpeg", JPEG));
        rig.paste();
        assert_eq!(
            rig.uploads(),
            [(
                "s".to_owned(),
                "block:b".to_owned(),
                vec![("clipboard.jpg".to_owned(), JPEG.to_vec())]
            )]
        );
        assert!(rig.pastes().is_empty(), "nothing is typed as text");
    }

    #[test]
    fn a_webp_only_clipboard_uploads_as_clipboard_webp() {
        let mut rig = rig();
        rig.clipboard
            .set_content(ClipboardContent::new("").with_type("image/webp", WEBP));
        rig.paste();
        assert_eq!(
            rig.uploads(),
            [(
                "s".to_owned(),
                "block:b".to_owned(),
                vec![("clipboard.webp".to_owned(), WEBP.to_vec())]
            )]
        );
    }

    #[test]
    fn webp_is_preferred_over_jpeg_when_both_are_offered() {
        let mut rig = rig();
        rig.clipboard.set_content(
            ClipboardContent::new("")
                .with_type("image/jpeg", JPEG)
                .with_type("image/webp", WEBP),
        );
        rig.paste();
        let uploads = rig.uploads();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].2, [("clipboard.webp".to_owned(), WEBP.to_vec())]);
    }

    #[test]
    fn an_empty_jpeg_uploads_nothing() {
        let mut rig = rig();
        rig.clipboard
            .set_content(ClipboardContent::new("").with_type("image/jpeg", Vec::<u8>::new()));
        assert_eq!(
            rig.clipboard.available_formats(),
            ["image/jpeg"],
            "the empty image is still offered"
        );
        rig.paste();
        assert!(rig.uploads().is_empty());
        assert!(rig.pastes().is_empty());
    }

    #[test]
    fn text_beside_a_jpeg_still_pastes_as_text() {
        let mut rig = rig();
        rig.clipboard
            .set_content(ClipboardContent::new("hello").with_type("image/jpeg", JPEG));
        rig.paste();
        assert_eq!(rig.pastes(), [("block:b".to_owned(), "hello".to_owned())]);
        assert!(rig.uploads().is_empty(), "text wins over an image");
    }

    /// Ctrl+Shift+V on a JPEG-only clipboard, with `interrupt` run after the first read has
    /// answered and asked for the image's bytes, and before those bytes arrive.
    fn paste_jpeg_interrupted(interrupt: impl FnOnce(&mut Workspace)) -> Rig {
        let mut rig = rig();
        rig.clipboard
            .set_content(ClipboardContent::new("").with_type("image/jpeg", JPEG));
        rig.rt.update(|s, tx| s.paste_clipboard(tx));
        rig.rt.frame(1. / 60.);
        assert!(
            rig.uploads().is_empty(),
            "the bytes are read on a later frame than the clipboard's types"
        );
        // Text now beside the JPEG: had the first read not answered yet, it would paste the
        // text, so the control below proves `interrupt` runs between the two reads.
        rig.clipboard
            .set_content(ClipboardContent::new("late").with_type("image/jpeg", JPEG));
        interrupt(&mut rig.rt.state);
        for _ in 0..4 {
            rig.rt.frame(1. / 60.);
        }
        rig
    }

    #[test]
    fn the_jpeg_lands_when_nothing_changes_while_its_bytes_are_read() {
        // The control for the three tests below: the same frames, with nothing changed.
        let rig = paste_jpeg_interrupted(|_| {});
        assert_eq!(
            rig.pastes(),
            [],
            "the first read had answered before the interruption point"
        );
        assert_eq!(rig.uploads().len(), 1);
    }

    #[test]
    fn a_focus_change_while_the_jpeg_is_read_uploads_nothing() {
        let rig = paste_jpeg_interrupted(|s| {
            s.hosts[0]
                .model
                .views
                .insert("s".into(), session_view("block:c"));
            assert_eq!(s.focused_block().as_deref(), Some("block:c"));
        });
        assert!(rig.uploads().is_empty(), "the pane that asked lost focus");
    }

    #[test]
    fn a_dialog_opened_while_the_jpeg_is_read_uploads_nothing() {
        let rig = paste_jpeg_interrupted(|s| {
            s.picker(true);
            assert!(s.panel.is_some());
        });
        assert!(rig.uploads().is_empty(), "nothing is pasted under a dialog");
    }

    #[test]
    fn copy_mode_entered_while_the_jpeg_is_read_uploads_nothing() {
        let rig = paste_jpeg_interrupted(|s| {
            s.copy_mode = Some(copy_mode::Session {
                key: s.term_key("block:b"),
                session: "s".into(),
                window: "split".into(),
                generation: 0,
                epoch: 0,
                unit: None,
                count: None,
                prefix: None,
                opened_search: false,
                search_direction: copy_mode::SearchDirection::Forward,
            });
        });
        assert!(rig.uploads().is_empty(), "nothing is pasted in copy mode");
    }

    #[test]
    fn a_session_transfer_while_the_jpeg_is_read_uploads_nothing_for_keyboard_paste() {
        let rig = paste_jpeg_interrupted(|s| {
            let model = &mut s.hosts[0].model;
            model.sessions.push(rexrs::api::session::Session {
                session_id: "other".into(),
                label: "other-label".into(),
            });
            model.views.insert("other".into(), session_view("block:b"));
            model.selected = Some("other".into());
            assert_eq!(s.focused_block().as_deref(), Some("block:b"));
        });
        assert!(
            rig.uploads().is_empty(),
            "keyboard paste must recheck the captured session even when the same block ID is focused"
        );
    }

    #[test]
    fn a_malformed_png_falls_through_to_a_valid_jpeg_and_corrupt_or_oversized_png_alias_uploads_nothing()
     {
        let mut rig_fallthrough = rig();
        rig_fallthrough.clipboard.set_content(
            ClipboardContent::new("")
                .with_type("image/png", b"not a valid png".to_vec())
                .with_type("image/jpeg", JPEG),
        );
        rig_fallthrough.paste();
        let uploads = rig_fallthrough.uploads();
        assert_eq!(uploads.len(), 1);
        assert_eq!(uploads[0].2.len(), 1);
        assert_eq!(uploads[0].2[0].0, "clipboard.jpg");

        let mut rig_bad_xpng = rig();
        rig_bad_xpng.clipboard.set_content(
            ClipboardContent::new("").with_type("image/x-png", b"not a valid png".to_vec()),
        );
        rig_bad_xpng.paste();
        assert!(rig_bad_xpng.uploads().is_empty());

        // Valid PNG signature + IHDR whose 10000x10000 dimensions exceed Rune's 64 MP cap.
        let mut oversized_png = Vec::with_capacity(24);
        oversized_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        oversized_png.extend_from_slice(&13u32.to_be_bytes());
        oversized_png.extend_from_slice(b"IHDR");
        oversized_png.extend_from_slice(&10_000u32.to_be_bytes());
        oversized_png.extend_from_slice(&10_000u32.to_be_bytes());
        let mut rig_huge_xpng = rig();
        rig_huge_xpng
            .clipboard
            .set_content(ClipboardContent::new("").with_type("image/x-png", oversized_png));
        rig_huge_xpng.paste();
        assert!(
            rig_huge_xpng.uploads().is_empty(),
            "raw PNG aliases must enforce Rune's 64 MP ceiling"
        );

        // Non-literal PNG spellings Rune's exact `image/png` check skips still upload via `from_png`.
        let mut tiny_png = Vec::with_capacity(24);
        tiny_png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        tiny_png.extend_from_slice(&13u32.to_be_bytes());
        tiny_png.extend_from_slice(b"IHDR");
        tiny_png.extend_from_slice(&1u32.to_be_bytes());
        tiny_png.extend_from_slice(&1u32.to_be_bytes());
        for png_spelling in ["IMAGE/PNG", "image/png;charset=binary"] {
            let mut rig_png = rig();
            rig_png
                .clipboard
                .set_content(ClipboardContent::new("").with_type(png_spelling, tiny_png.clone()));
            rig_png.paste();
            let uploads = rig_png.uploads();
            assert_eq!(uploads.len(), 1, "{png_spelling} should upload");
            assert_eq!(uploads[0].2[0].0, "clipboard.png");
        }

        for native_format in ["public.jpeg", "JFIF"] {
            let mut rig_native = rig();
            rig_native
                .clipboard
                .set_content(ClipboardContent::new("").with_type(native_format, JPEG));
            rig_native.paste();
            let uploads = rig_native.uploads();
            assert_eq!(uploads.len(), 1, "{native_format} should upload");
            assert_eq!(uploads[0].2[0].0, "clipboard.jpg");
        }
    }
}
