# Contributor and agent guide

Rex TUI is a pure terminal user interface client for Rex terminal servers,
written in Rust. It uses libghostty-vt for terminal emulation and the vendored
`rexrs` control SDK. The desktop GUI client is not part of this repository.

## Build and test

```sh
cargo build --locked --release --bin rex-tui
cargo test --locked --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

The default feature is `tui`. Protocol-only probes build without it:

```sh
cargo build --locked --no-default-features --bin rex-probe
cargo build --locked --no-default-features --bin rex-workspace-probe
cargo test --manifest-path vendor/rexrs/Cargo.toml --all-features
```

CI pins Rust 1.99.1 and Zig 0.17.1 through `mise.toml`. `Cargo.lock` is
committed and must stay valid with `--locked`. GitHub Actions runs formatting,
clippy, tests on Linux/Windows, and `release-tui.yml` publishes GitHub Releases
for tags `v*` (Linux x86_64, Windows x86_64, macOS arm64). There is no Gitea
release workflow.

## Code layout

- `src/lib.rs` and modules under `src/` (`connection/`, `terminal/`,
  `transport/`, `settings/`, `keymap/`, `platform/`, `ssh/`, `tailnet.rs`,
  `layers.rs`, `layout.rs`, `download.rs`, `upload.rs`, `ports.rs`,
  `program_resume.rs`, `session_link.rs`, `notify_coord.rs`, `qr.rs`, etc.):
  pure protocol and terminal library with no terminal-UI dependency.
- `src/bin/tui/`: the only user-facing application.
  - `main.rs`: entry point, terminal guard, event loop and host synchronization.
  - `state.rs`: CLI args (`Args`), `TuiConfig` (`tui.json`), runtime state and
    modal state.
  - `snapshot.rs`: projection of host/model state and layout calculation.
  - `input.rs`: keyboard/mouse/paste routing, prefix/modal handlers.
  - `render.rs`: terminal drawing and TUI rendering tests.
  - `modals.rs`: overlays (session/tree picker, hosts, server panel, settings,
    forward panel, help, tab menu, confirmations).
  - `theme.rs`, `ui.rs`, `notifications.rs`: theme resolution, widgets and
    toast/notification helpers.
- `src/bin/`: protocol probes (`rex-probe`, `rex-workspace-probe`,
  `rex-download-probe`, `rex-install-probe`).
- `examples/`: live protocol probes used for manual/private-server checks.
- `scripts/`: only Ghostty prefetch helpers used by CI/release.
- `docs/`: TUI docs and historical Rex server API compatibility records.
- `vendor/`: minimal patched snapshots of `rexrs` and `ghostty-vt`, wired in
  through `[patch]` in `Cargo.toml`.

## Conventions

- Match the surrounding Rust style; run `cargo fmt` and keep clippy clean with
  `-D warnings`.
- Terminal content, colors and split geometry are server-owned. Local display
  options may change drawing (theme, cursor, scroll) but never invent server
  layout or recolor output outside explicit options.
- Ordinary attachment never starts, stops or reconfigures a server and never
  creates or destroys a session. Creation is only an explicit user action.
- Failed input is never replayed automatically.
- Put OS-specific `cfg` code in `src/platform/`, not at call sites. A platform
  that cannot do something should say so through that interface instead of
  failing quietly.
- Tests own the files/folders they create under `TMPDIR` and remove them on
  drop, including on failure; never use fixed or shared paths.
- Remote availability is decided exhaustively and defaults to deny; replies stay
  on their connection epoch.
- Keep vendored patches minimal, documented and free of unrelated edits; do not
  edit vendored code by hand where an upstream-compatible patch document exists.
- Project identity is `rex-tui` only: package/crate name, config directory
  `rex-tui`, no compatibility migration from `rex-rune` or `rex-linux`.
- Release channel is GitHub Releases only.
