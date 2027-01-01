# Rex TUI development

## Requirements

- Rust 1.99 or newer (`mise.toml` pins 1.99.1)
- Zig 0.17.1 for building the pinned `ghostty-vt` crate
- Platform terminal/C libraries as required by `crossterm` and `ghostty-vt`

## Build and test

```sh
cargo build --locked --release --bin rex-tui
cargo test --locked --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

The default feature is `tui`, so plain `cargo build` builds `rex-tui` plus the
protocol probe binaries. To build only the protocol probes without terminal
dependencies:

```sh
cargo build --locked --no-default-features --bin rex-probe --bin rex-workspace-probe
```

Ghostty source and Zig packages can be pre-fetched with:

```sh
python3 scripts/prefetch-ghostty.py
```

## Code layout

```text
src/lib.rs               shared protocol and terminal library
src/connection/          host connection, control loop, blocks, tunnels, prompts
src/terminal/            Ghostty terminal decoding, search and copy mode
src/transport/           Unix/HTTPS WSS transport, tickets and tailnet dialing
src/settings/            persisted settings schema and load/merge rules
src/keymap/              default keymap and layered shortcut handling
src/hosts.rs             host list parsing and shared-host reconciliation
src/ssh/                 SSH endpoints, agent discovery, host keys and setup
src/tailnet.rs           tailnet discovery and listener checks
src/platform/            OS-specific dirs, processes, files, sockets and tools
src/layers.rs, layout.rs floating layers and pane geometry
src/download.rs, upload.rs, ports.rs, program_resume.rs, session_link.rs
src/bin/tui/main.rs      TUI entry point and event loop
src/bin/tui/state.rs     TUI state, CLI args, config and modal state
src/bin/tui/snapshot.rs  state projection and layout calculation
src/bin/tui/input.rs     keyboard, mouse, paste and modal input dispatch
src/bin/tui/render.rs    terminal rendering
src/bin/tui/modals.rs    overlays: picker, hosts, forward panel, settings, help
src/bin/tui/theme.rs     TUI chrome and terminal theme resolution
src/bin/tui/ui.rs        shared TUI widgets and formatting helpers
src/bin/tui/notifications.rs  toast rendering and notification helpers
```

The library has no terminal-UI dependency; `src/bin/tui` owns all terminal
input/output and depends on the library's public API. Probes in `src/bin/` and
`examples/` exercise the protocol layer without the TUI.

## Release workflow

`.github/workflows/release-tui.yml` runs on `v*` tags (and manually) and builds
`rex-tui-linux-x86_64.tar.gz`, publishing it with `SHA256SUMS.txt` to GitHub
Releases. Other platforms can be built from source. `.github/workflows/ci.yml`
runs formatting, clippy, library/TUI tests and checks on Linux.

## Vendored dependencies

- `vendor/rexrs/`: patched Rex SDK types and negotiated API revision range.
- `vendor/ghostty-vt/`: pinned Ghostty terminal engine bindings.

Keep vendored changes minimal and documented in each vendor directory's
`REX-RUNE.md`/README. Do not mix unrelated edits into vendored code.

## Conventions

- Terminal content, colors and split geometry are server-owned; local display
  settings may change drawing but never invent server layout.
- Ordinary attachment never starts, stops or reconfigures a server, and never
  creates or destroys a session. Creation only happens after an explicit user
  action.
- Failed input is never replayed automatically.
- Put OS-specific `cfg` code in `src/platform/`, not at call sites.
- Tests own any temporary folder they create under `TMPDIR` and remove it on
  drop; never use fixed paths.
- Run `cargo fmt` and keep clippy clean with `-D warnings`.
