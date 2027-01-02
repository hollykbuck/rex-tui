# Rex TUI

Rex TUI is an unofficial terminal user interface client for
[Rex](https://www.superlogical.com/rex) terminal servers. It connects to an
existing Rex server over a local Unix socket, SSH, HTTPS/WSS or a tailnet, and
draws sessions, tabs, panes and terminals entirely inside your terminal.

It is not affiliated with, endorsed by, or supported by Superlogical or the Rex
authors. Rex TUI is written in Rust and uses libghostty-vt for terminal
emulation and `rexrs` for the Rex control protocol.

## Demos

Basic navigation: split panes, tab switching, the session tree picker and sidebar navigation.

![Rex TUI basic demo](docs/demos/basic.gif)

Forward panel: filtering forwards with `/` and opening the new-forward form.

![Rex TUI forward panel demo](docs/demos/forwards.gif)

## Features

- **Hosts**: local socket, SSH and HTTPS/WSS endpoints; saved hosts, shared host
  list synchronization, host switcher, host editing and Tailscale discovery.
- **Sessions and tabs**: session picker, collapsible sidebar, top tab bar,
  session creation, tab switching and drag-to-reorder tabs.
- **Panes**: horizontal and vertical splits, pane focus by direction, zoom,
  cycle panes and display-pane numbers.
- **Terminal**: Ghostty terminal decoding, scrollback search, Vim copy mode,
  mouse selection, clipboard forwarding and terminal themes.
- **Program tags**: agent/program emoji markers in tabs and panes.
- **Server tools**: server info, Tailscale controls, device pairing QR and
  `rex forward` tunnel blocks.
- **Forward panel**: list active/orphaned forwards, create `-L`/`-R`/ssh-agent
  forwards, close, take over, copy listen addresses and filter with `/`.
- **Settings**: in-app settings overlay for prefix key, mouse capture, scroll
  step, status bar, sidebar, themes, notifications, sounds and host behavior.
- **Notifications**: terminal toasts, bell sound mode and activity indicators.

## Build

Requirements:

- Rust 1.99 or newer
- Zig 0.17.1 (used by the pinned `ghostty-vt` build)
- Linux, macOS or Windows

```sh
cargo build --locked --release --bin rex-tui
```

The resulting binary is `target/release/rex-tui` (`.exe` on Windows).

If the Ghostty source archive needs to be pre-fetched (for example in an
offline or CI build):

```sh
python3 scripts/prefetch-ghostty.py
```

## Usage

```sh
# Connect to the default local Rex server.
rex-tui

# Connect to a specific endpoint.
rex-tui --endpoint ssh://me@my-host.example.ts.net

# Connect to a saved host by label or endpoint.
rex-tui --host work

# Attach to a session and focus a block.
rex-tui --session work --block block-id

# Create a new persistent session on connect.
rex-tui --new work

# List sessions and exit.
rex-tui --list
rex-tui ls --json
```

### Command-line options

| Option | Description |
| --- | --- |
| `--endpoint ENDPOINT` | Rex server endpoint (`unix://`, `wss://`, `https://`, `ssh://`, `npipe://`) |
| `--host HOST` | Saved host label or endpoint |
| `--session ID_OR_LABEL` | Initial session to select |
| `--block ID` | Initial terminal block to focus |
| `--new LABEL` | Create a new session with this label on connect |
| `-l`, `--list` | List sessions on the target server and exit |
| `ls` | Subcommand alias for listing sessions |
| `--json` | JSON output for `--list`/`ls` |
| `--prefix KEY` | Prefix key (for example `ctrl+b`, `ctrl+a`, `alt+a`, `ctrl+space`) |

`--endpoint` overrides `REX_SERVER`, which overrides the last active saved host.
The default prefix is `ctrl+b`.

## Keybindings

The default prefix is `Ctrl+B`. Press the prefix twice to send the prefix key
itself to the focused pane. Every prefix chord is configurable in settings;
the table below lists the default actions.

| Prefix chord | Action |
| --- | --- |
| `%` / `"` | Split pane horizontally / vertically |
| `h` `j` `k` `l` or arrows | Focus neighbouring pane |
| `o` / `q` | Cycle panes / display pane numbers (`0..9`) |
| `z` | Toggle pane zoom |
| `x` / `&` | Close pane / close tab (with confirmation) |
| `c` / `t` | New tab |
| `n` / `p` / `1..9` | Next / previous / jump to tab |
| `[` | Enter Vim copy mode (`v`/`V`/`Ctrl+V`, `y`, `/`, `n`/`N`) |
| `/` | Search scrollback |
| `PgUp` / `PgDn` | Scroll up / down |
| `s` / `w` | Tree picker (sessions / tabs and live preview) |
| `C` | New session |
| `H` | Host switcher |
| `I` | Server info, Tailscale and device pairing |
| `f` / `F` | Forward panel (current session / all sessions) |
| `b` / `e` | Toggle sidebar / focus sidebar |
| `,` | Settings (`tui.json` and `workspace.json`) |
| `?` | Help |
| `d` | Detach and quit |

### Forward panel

Open with prefix `f` (current session) or `F` (all sessions).

| Key | Action |
| --- | --- |
| `/` | Edit the case-insensitive filter (space-separated tokens) |
| `Enter` | Copy the selected forward's listen address |
| `n` | Create a new forward |
| `s` | Create an ssh-agent forward |
| `f`, `c`, `Delete` | Close the selected forward |
| `t` | Take over an orphaned forward |
| `a` | Toggle current-session / all-sessions scope |
| `r` | Refresh |
| `Esc` | Clear filter, then close panel |

While filtering, `Enter` applies the filter, `Esc` clears it and characters
including `/` are typed into the filter. List actions operate only on the
filtered rows.

## Configuration

Configuration lives under the platform config folder:

- Linux: `$XDG_CONFIG_HOME/rex-tui/` (default `~/.config/rex-tui/`)
- macOS: `~/Library/Application Support/rex-tui/`
- Windows: `%APPDATA%\rex-tui\`

Files:

- `workspace.json`: saved hosts, sessions, UI/terminal settings and themes.
- `tui.json`: TUI-specific options such as prefix, mouse capture, scroll step,
  sidebar width, status bar, toasts, sounds and custom hosts.
- `themes/`: optional Ghostty/custom theme files.

Environment variables:

- `REX_SERVER`: default Rex endpoint.
- `REX_TUI_PREFIX`: default prefix key (overridden by `--prefix`).
- `REX_CONFIG_DIR`: override the configuration directory.

See [docs/tui-configuration.md](docs/tui-configuration.md) for details.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-targets --all-features
cargo build --locked --release --bin rex-tui
```

Protocol-only probes can be built without the TUI feature:

```sh
cargo build --locked --no-default-features --bin rex-probe
cargo build --locked --no-default-features --bin rex-workspace-probe
```

See [docs/tui-development.md](docs/tui-development.md) for the code layout,
vendored dependencies and release artifacts.

## Releases

GitHub Releases currently publish a prebuilt `rex-tui` archive for Linux
x86_64: `rex-tui-linux-x86_64.tar.gz`. Other platforms can build from source.

## Documents

- [TUI usage and keybindings](docs/tui.md)
- [TUI configuration](docs/tui-configuration.md)
- [TUI development](docs/tui-development.md)
- [Documentation index](docs/README.md)
- [Rex server API compatibility records](docs/README.md#server-api-compatibility)

## License and credits

MIT. See [LICENSE](LICENSE).

Rex TUI uses [a10y/rexrs](https://github.com/a10y/rexrs) (MIT OR Apache-2.0)
and [Ghostty](https://github.com/ghostty-org/ghostty) via the pinned
`ghostty-vt` crate. Thanks to Superlogical Rex for the server and protocol this
client follows.

This project is forked from [shuv1337/rex-rune](https://github.com/shuv1337/rex-rune), 
which is a third-party, cross-platform GUI client implementation of rex.

TUI design heavily inspired by [Herdr](https://github.com/herdrdev/herdr). 
Herdr offers an excellent user experience.
