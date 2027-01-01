# Rex Rune

Rex Rune is an unofficial, independent native client for [Rex](https://www.superlogical.com/rex),
the terminal multiplexer from Superlogical. It attaches to an existing Rex
server. Closing the app detaches without stopping the server or its sessions.
A [personal server started over SSH](docs/hosts.md#ssh-setup) runs until it is
stopped or the host restarts. On Linux with systemd, logging out of the host
also ends the server and its sessions unless lingering is enabled for that login.
It is written in Rust on [Rune](https://github.com/anomalyco/rune) with
libghostty-vt for terminal emulation and the
[`rexrs`](https://github.com/a10y/rexrs) control SDK. Published binaries are
Linux-only; macOS and Windows build from source. Rex Rune is not affiliated
with, endorsed by or supported by Superlogical or the Rex authors.

![Rex Rune in the default Midnight theme, with three tabs, the sessions sidebar and a three-pane split showing a fictional project's file tree, source code and checks](docs/screenshot.png)

## Install

Rex Rune is a desktop client, not a Rex server: every method installs only the
client, launcher and icons, never the `rex` server.

- **Linux.** Arch and Omarchy: `sudo pacman -Syu rex-rune-bin` after the one-time
  [repository and key setup](docs/install.md#arch-linux-and-omarchy-pacman).
  Fedora, Enterprise Linux 10 and openSUSE can use the [signed RPM repository](docs/install.md#signed-rpm-repository)
  once the first RPM release is published. After setup, run `sudo dnf install rex-rune`
  or `sudo zypper install rex-rune`.
  Other glibc 2.39+ systems use the signed installer:
  `curl --proto '=https' --tlsv1.2 -fsSL https://github.com/shuv1337/rex-rune/releases/latest/download/install.sh | sh`.
  Releases after 0.21.0 add x86_64 and aarch64 [AppImages](docs/install.md#appimage)
  for immutable desktops such as Bazzite and Fedora Kinoite (no root or `rpm-ostree`
  layering; Gear Lever adds them to the menu). Starting with the release after 0.22.0
  they are built on Ubuntu 22.04 and need only glibc 2.35. The installer needs no root
  there either.
  `.deb`, tarball, Nix, signatures and uninstall are in
  [Installing Rex Rune](docs/install.md).
- **macOS: source build only.** Build with the Xcode command-line tools and Zig;
  an optional local ad-hoc `Rex Rune.app` wrapper enables notifications. See
  [macOS](docs/building.md#macos).
- **Windows: MSVC source build only.** CI builds and tests it; native UI and
  server attachment are untested. See [Windows](docs/building.md#windows).

## Capabilities

- **Hosts and discovery.** Saved hosts over Unix sockets, HTTPS/WSS and SSH;
  tailnet discovery lists machines and, on API 12, each listener's endpoint,
  transport and admission rules.
- **Sessions and tabs.** A host contains sessions; each session's Rex windows
  become tabs. Searchable switcher (`Ctrl K`), optional sidebar, Back/Forward
  history, server-side focus history (API 19+, across panes, tabs and sessions),
  `rex://session` links to a session or tab, and a `<tab> - <session> · <host>`
  window title.
- **Tab management.** Close, rename, mute, reorder in server order, close other
  tabs or fill the toolbar; optional generated program and directory titles, and
  optional tab numbers (each tab's position, the index **Go to tab** takes).
  On API 22+, Commands can move the current tab to the previous or next
  session on this host. You stay in the source session.
  Close confirmation defaults to **Always**. Choose **Never** under Settings →
  Interface → Closing to close captured panes, tabs, sessions and floating
  layers without asking, or **If a program is running** to skip the question
  only when every pane that would close shows an idle shell (a best-effort
  check on API 33+ servers, backed by up to 10 minutes of **Undo close**). An
  **Undo Close time limit** (Off, 30 seconds, 1 minute by default, 2 or 5
  minutes) says how long Rex keeps other closed programs running for undo.
- **Panes.** Splits right, left, down, up or best fit; resize, balance, move to a
  tab, zoom, swap, rename, copy the pane ID, close and focus by direction.
  Headers show the pane's own program icon before its name, its activity word
  and buttons, with configurable placement.
- **Attachment only.** Attaching, reconnecting and prefetching never start, stop
  or change a server or create or destroy a session; a missing SSH server offers
  one confirmed start. Failed input pauses and is never replayed.
- **Terminal emulation.** Ghostty decoding, snapshot restore, physical-layout
  keys, dead keys and IME, bracketed paste, mouse reporting, scrollback,
  cursor/underline/overline styles, an optional cursor blink (off by default),
  device-pixel box drawing, static Kitty graphics and synchronized output.
- **Search, prompts and links.** `Ctrl Shift F` searches screen and scrollback;
  `Ctrl Shift Up/Down` moves between shell prompt marks without sending input.
  Ctrl+click (⌘-click) opens http, https, ftp and mailto links with a target
  tooltip, where the platform can.
- **Selection and clipboard.** Word and line selection, drag autoscroll, Shift
  selection over mouse-reporting programs, copy on selection, opt-in PRIMARY
  ownership, focused-pane OSC 52 copies and opt-in OSC 52 clipboard reads
  (**Ask** by default under Settings → Terminal → Permissions).
- **Paths and uploads.** **Insert path…** and **Go to directory…** browse the
  terminal's machine and paste a quoted path, or `cd <path>`, without Enter;
  drop or paste files to upload them (API 11+).
- **Downloads.** **Download file…** saves from the terminal's machine (API 13+),
  with progress and partial cleanup, and never overwrites, opens or runs the
  file.
- **Listening ports.** **Show listening ports…** in Commands lists TCP listeners
  in this session (API 15+); the pane menu puts that pane first. Enter copies the
  bind address. Ctrl+Enter (Cmd+Enter on macOS) opens supported ports on Unix-socket
  hosts or copies an `ssh -L` command for SSH hosts. On SSH hosts, choose
  **Forward** or press Ctrl+Shift+Enter (Cmd+Shift+Enter on macOS) for a
  `127.0.0.1` or `0.0.0.0` listener. Once the local address appears, Ctrl+Enter
  opens it in your browser. **Stop** ends the forward. If the listener disappears
  or Rex disconnects, look under **Managed forwards** on that host.
  [Scope and limits](docs/parity-2026-11/listening-ports.md#slice-2-ui).
- **Program resume.** **Show program resume…** in Commands lists resume
  records by pane (API 24+), including the detected source on API 27;
  the pane menu puts that pane first. On Rex snapshot
  2670 with restore enabled, the server resumes trusted chosen programs after
  restart. Rex Rune shows metadata and trust reasons, never launch arguments.
  [Scope and limits](docs/parity-2026-11/program-resume.md).
- **Fonts and themes.** 50 built-in chrome palettes, custom TOML, JSON, Ghostty
  and `.itermcolors` themes, and optional **Match system appearance** with
  separate light and dark choices. A new install matches the system appearance
  from its first launch; on Linux a desktop that states no light or dark
  preference gets the light theme. Optional terminal themes are declared to the server.
  Installed fonts have a picker and ordered fallbacks, alongside
  bundled IBM Plex Mono and Symbols Nerd Font, font size and live metrics.
  **Font weight** lists the weights the terminal font has, **Italic** is a
  switch in Advanced font settings, and **Bold weight** sets how heavy bold
  text is: Automatic (300
  heavier than ordinary text, at the nearest heavier weight the font has) or
  a weight you choose. A font, fallback, weight or size change is drawn at
  once in every open terminal of the window, with no relaunch.
  Advanced font settings offer opt-in **Ligatures** for compatible terminal
  fonts while Character spacing is zero.
- **Layout and interface.** Zoom, independent padding, density, pane outline,
  header fading, inactive pane fading, focus follows mouse, tab icon count and
  colour, tab fill, toolbar visibility, optional hiding of toolbar buttons, full
  screen, and a Linux borderless window whose Close, Minimize and Maximize
  buttons follow the desktop's button layout and whose corners can be rounded; on macOS the toolbar is the title row
  and Option can act as Alt, compose, or differ by side.
- **Activity.** OSC 7501 reports program status; terminal BEL separately marks
  unseen bells. OSC 9;4 draws progress; program icons mark tabs and headers.
  Activity groups by priority or session with filters, ages, a chip and
  unopened-session coverage. Sidebar and switcher rows show session activity
  words. See [Activity](docs/configuration.md#activity).
- **Notifications and sounds.** Desktop notifications on Linux/BSD and macOS,
  including program-sent OSC 9 and OSC 777. Optional default-off activity
  sounds, per-kind switches, tab mute, service check and test. Windows sharing
  a runtime directory coordinate alerts and keep tabs in the focused window
  quiet, including tabs shown side by side in a workspace.
- **Shortcuts.** Layered keymaps from defaults, `init.lua`, `shortcuts.json` and
  recording, with host-defined modes, the innermost active one named in a chip,
  and multi-key sequences. The shortcuts, modes and [custom
  actions](docs/shortcuts.md#this-computers-rex-config-in-every-session) of this
  computer's own Rex config also apply to sessions on other hosts while its server
  is running, and Commands can [reload either server's
  config](docs/shortcuts.md#reload-and-copy-for-both-servers) or copy its path, naming
  which. Commands lists actions and finds them by name or by
  abbreviation (`splr` for Split right), lighting the matched letters; the
  switcher, theme, font, host, move-pane and Add host lists and Settings search
  do the same. Rex action compatibility is a focused subset, not yet full Mac
  parity.
- **Remote control and script prompts.** Remote control is off by default for every host. When enabled, clients on that host can change the view and mute tabs. Hosts that already have Remote control on can now open web links. On Linux, BSD, and macOS, `rex open URL` opens HTTP and HTTPS links in the default browser. See [Remote control](docs/shortcuts.md#remote-control) for the supported actions and limits. On API 17+ hosts, Lua scripts and actions can ask `rex.ui.input` and `rex.ui.pick` questions in an anti-spoofing modal (or waiting toolbar chip) controlled per host by **Allow script prompts** in Settings -> Remote Hosts.
- **Settings and maintenance.** Server facts, duration, confirmed **Stop
  server…** and a local **Pair device…** QR dialog that sends no server request;
  Interface, Terminal, Shortcuts, Integrations, Notifications, Remote Hosts,
  Updates and About, with Settings search and history. Copy version or debug
  info omits host names, addresses, sessions, ids and credentials.
- **Integrations and updates.** Rex's skill and hooks for Claude Code, Codex,
  OpenCode, Pi and OMP; signed update checks, channel guidance and **Update now**
  for eligible install.sh and pacman installs.

Rex Rune does not yet do everything the official Rex clients do. Parity with
them is the aim, and [the parity ledger](docs/parity-rules.md) lists what is
built, what is not built yet and the rules that stay firm. Ordinary attachment
never creates or destroys sessions or invents server layout.

## Platform support

Published binaries are Linux-only. "CI" means automated build and tests, not
hands-on acceptance on every desktop.

| Area | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Published builds | Stable x86_64 and aarch64 binaries, [latest release](https://github.com/shuv1337/rex-rune/releases/latest); pacman, `.deb`, `.rpm`, tarball, `install.sh`, Nix | Source only; no release, installer or notarization | Source only for MSVC; no release or installer |
| Native UI and input | Exercised with private X11 and Wayland fixtures, not every desktop, compositor or input method | Title row and window checked by hand on macOS 27 Apple silicon; physical Option, dead keys and Finder-started acceptance not checked | Full unit/headless suite in CI (993 passed, 4 ignored); native window, physical input, clipboard, IME, HiDPI and server attachment untested |
| Server attachment | Unix socket, HTTPS/WSS and SSH hosts | Local socket, HTTPS/WSS and SSH hosts checked from source builds | Network endpoints compile through the unchanged TCP/Rustls path; untested. Unix sockets and SSH hosts are refused; no named pipes |
| Links and folders | `xdg-open` and the file manager | `open` and Finder | **Not available**: opening a link or Show in folder fails with the system's "program not found" |
| Notifications | freedesktop service over D-Bus | Notification centre only from a bundled, signed, registered `Rex Rune.app`; permission is requested once. Posting, replacement, seen-close, click and foreground banners after permission are unverified by hand | Not available; Settings reports no service |
| Sounds | Optional activity sounds through an installed freedesktop player | `afplay` and the system alert sounds; implementation and fake-player tests only, with no native playback or audio-receipt check | Not available |
| Downloads and uploads | API 13 downloads and API 11 uploads | Downloads and uploads as on Linux, subject to the macOS `~/Downloads` privacy prompt | Downloads refused before creating a file; uploads compile but are untested end to end |
| SSH hosts | Unix-socket forwarding with `ssh -L`, plus opt-in personal-server setup | As on Linux, with Rex found inside its app when not on `PATH` | Refused before starting SSH; no loopback forwarding |
| Updates | pacman guidance and **Update now** where the helper is installed; signed installer updates for user installs | Settings reports a source build; nothing is installed | Source builds only; no installer or restart after an update |
| Accessibility | AT-SPI tree on Linux; inspected with a client script, never with a screen reader | Not checked | Not checked |

Linux input fixtures are not a claim about every environment. The macOS app
bundle is a local convenience, not a release. Synthetic events, private servers
and CI never replace a manual check. See [Building and
development](docs/building.md) for exact platform steps and
[Accessibility](docs/accessibility.md) for known AT-SPI gaps.

## Usage

```sh
# Create a persistent session on the active host (local on first run).
rex-rune --new work

# Attach to an existing session by exact label or ID.
rex-rune --session work

# Attach to a remote server (for example one exposed over Tailscale).
rex-rune --endpoint https://my-host.example.ts.net --session work

# Attach to the Rex server on another machine through its SSH login.
rex-rune --endpoint ssh://me@my-host.example.ts.net --session work

# Run a command in a new session, starting in a folder; keep it open after it exits.
rex-rune --title Logs --dir ~/app --hold -e tail -f log/dev.log

# Open a session, or one of its tabs, from a link copied in Rex Rune.
rex-rune 'rex://session?host=ssh://me%40my-host.example.ts.net&session=session:01234567-89ab-cdef-0123-456789abcde1'
```

`--endpoint` overrides a nonblank `REX_SERVER`, which overrides the last active
saved host. With neither override, a plain launch also restores that host's saved
session. Missing or ambiguous session names never pick an arbitrary session.
`--check-update` verifies the signed manifest and exits without starting the UI.
The full option table is in [Configuration and settings](docs/configuration.md#command-line-options).

`-e`/`--exec` must come last: everything after it is the command, as given, so
it cannot be combined with Rune's own flags (after `--`). `--exec`, `--dir` and
`--title` each create one new session, like `--new`, and open it instead of
the saved session; unlike `--new`, that session is not the one the next plain
launch reopens. `--dir` names a folder on the server's machine (a relative one
is taken from the current folder; Rex starts in home if it is missing). Without
`--hold`, Rex closes the command's terminal and tab when it exits, unless it
failed within about a quarter of a second, which Rex keeps open so the error
can be read; the session stays on the server, empty, and the Rex Rune window
stays open. `--app-id` sets the window's app id or X11 class on Linux and the
BSDs; macOS and Windows ignore it. Checked against Rex 1.0.2-snapshot.3043 (API
37) and an older snapshot that negotiates API 21.

### Use as the default terminal (xdg-terminal-exec)

The desktop entry declares the [xdg-terminal-exec](https://gitlab.freedesktop.org/terminal-wg/specifications/-/merge_requests/3)
arguments (`X-TerminalArgExec=-e`, `--app-id=`, `--title=`, `--dir=` and
`--hold`), so launchers that use `xdg-terminal-exec` can open terminal apps in
Rex Rune. Make it the default by putting `dev.shuv.rex-rune.desktop` on the
first line of `~/.config/xdg-terminals.list` (create the file if needed).

A launch that runs a program opens a new Rex Rune window with its own new
session on the active host; it does not reuse an open window. When the program
exits, its terminal closes (or stays, with `--hold`, or after a quick failure),
and the empty session and the window stay until you close them. Opening the
terminal with no program runs plain `rex-rune`, which opens the saved workspace
as usual.

### Session and tab links

Right-click a session for **Copy session link**, or a tab for **Copy tab link**,
to copy a `rex://session` link. Opening the link (clicking it, `xdg-open`, or
`rex-rune <link>`) switches to that session or tab in a Rex Rune window already
open on the same display, or opens one. A link only opens hosts you have saved:
it never adds or connects to another. Copied links never contain a password,
token or user name from a web endpoint. The desktop entry registers
`x-scheme-handler/rex`, so the `.deb`, `.rpm`, pacman package, AppImage and
`install.sh` launchers all accept links. See [Session links](docs/session-links.md).

### Work with several servers in one window

Turn on **Settings → Experimental → Multi-server workspaces** to open sessions
side by side. Each slot has its own tabs, even when you also show tabs in the
sidebar. Click the host and session to switch what a slot shows. Right-click a
tab for its menu, double-click to rename it or drag it to reorder. Pinned tabs
stay in the toolbar across workspaces. The **⋯** menu has pane and workspace
split actions. Closing a slot leaves its terminals running.

## Configuration

Preferences live in `$XDG_CONFIG_HOME/rex-rune/workspace.json` (on macOS,
`~/Library/Application Support/rex-rune/workspace.json`); shortcut overrides live
in `shortcuts.json` beside it. Use `--config <path>` for a separate workspace.
Put custom palettes in `themes/` beside the settings file, such as
`~/.config/rex-rune/themes/` on Linux. The Chrome picker also finds installed
Ghostty themes without copying them. See [theme formats and an example](docs/configuration.md#themes).
Paths, keys and per-page behaviour are in [Configuration and
settings](docs/configuration.md) and [Shortcuts](docs/shortcuts.md).

## Development

```sh
cargo build --locked --release --bin rex-rune
cargo test --locked --all-features
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
```

Rust 1.99+, Zig 0.17.x and the platform libraries are required. Mise and Nix
recipes, macOS and Windows builds, private-server acceptance scripts and vendored
patches are in [Building and development](docs/building.md). The code layout,
conventions and platform boundary rules are in [AGENTS.md](AGENTS.md). Release
signing and verification are in [Publishing a binary release](docs/releases.md).

The Rune toolkit is pinned to `b6370e54e9d383dc86559bfcff6ac5f9dedf7acf`.
The [vendoring notes](vendor/rune/README.md) cover the presentation override,
system appearance, GSettings bus handling, native titlebar drag threshold and
the IME purpose read-back used by tests.

## Documentation

- [Docs index](docs/README.md) with every document and verification record.
- [Installing](docs/install.md), [building and development](docs/building.md), [configuration](docs/configuration.md) and [shortcuts](docs/shortcuts.md).
- [Hosts and connections](docs/hosts.md), [terminal and clipboard](docs/terminal.md) and [downloading files](docs/downloads.md).
- [Accessibility](docs/accessibility.md), [renamed from Rex Linux](docs/legacy-rex-linux.md), [Nix](docs/nix.md), [self-updates](docs/self-updates.md) and [server compatibility](docs/README.md#server-compatibility).

## Contributing

This repository does not accept pull requests from outside contributors. If you
hit a bug, have a feature idea, or have a change on a fork branch or commit you
want considered, open an issue and link to it. Maintainers harvest changes from
forks, cherry-pick or rewrite what fits, and credit the author with a
`Co-authored-by:` trailer and in [CHANGELOG.md](CHANGELOG.md). See
[AGENTS.md](AGENTS.md) for conventions, [DESIGN.md](DESIGN.md) /
[PRODUCT.md](PRODUCT.md) for design and product intent, and the
[parity ledger](docs/parity-rules.md) for which rules are firm. The [fork harvest
record](docs/fork-harvest-2026-11.md) describes the approach.

## License and credits

MIT. See [LICENSE](LICENSE). Vendored code keeps its own licenses in
[`vendor/`](vendor/).

Rex Rune uses [anomalyco/rune](https://github.com/anomalyco/rune) (MIT; UI
toolkit, `rune-kit` and `rune-theme-opencode` from git), [a10y/rexrs](https://github.com/a10y/rexrs)
(MIT OR Apache-2.0; vendored control SDK), [Ghostty](https://github.com/ghostty-org/ghostty)
(MIT; terminal core and snapshot format) through the pinned
[`ghostty-vt`](https://crates.io/crates/ghostty-vt) bindings (Apache-2.0,
vendored), Inter and IBM Plex Mono (SIL Open Font License 1.1, via
`rune-theme-opencode`), and the [Symbols Nerd Font](https://github.com/ryanoasis/nerd-fonts)
3.5.1 (MIT; each icon set keeps its own license, listed in
[resources/fonts/README.md](resources/fonts/README.md)). Superlogical's Rex app
and program icons are their artwork and trademarks, not covered by this
repository's license; see [resources/icons/README.md](resources/icons/README.md)
and [resources/program-icons/NOTICE.md](resources/program-icons/NOTICE.md).
Other crates keep their own licenses in `Cargo.lock`, and vendored patch
details are in [Building and
development](docs/building.md#vendored-dependencies).

Thanks to [Superlogical Rex](https://www.superlogical.com/rex) for the server
and protocol this client follows (API revision 41, with revisions 0-40 also
supported), and to [m4nik1/rex-linux-client](https://github.com/m4nik1/rex-linux-client)
and [noahdunnagan/rmx](https://github.com/noahdunnagan/rmx) for protocol work
that served as references.

See [the API compatibility record](docs/server-api41.md) for the tested Rex
builds and their wire behavior.
