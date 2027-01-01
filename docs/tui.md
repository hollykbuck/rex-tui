# Rex TUI usage

Rex TUI attaches to an existing Rex server and draws its sessions, tabs, panes
and terminal output inside the current terminal. It never starts, stops or
reconfigures a server unless you explicitly use a server control action.

## Starting

```sh
rex-tui
rex-tui --endpoint ssh://me@host.example
rex-tui --host work --session work
rex-tui --new work
rex-tui --list
```

The active endpoint is chosen in this order: `--endpoint`, `REX_SERVER`, the
last active saved host, then the local Rex socket.

`--host` selects a saved host; `--session` and `--block` preselect a session or
terminal block; `--new` creates a persistent session with the given label.
`--list` and `ls` print sessions and exit (`--json` for JSON).

## Prefix and keybindings

The default prefix is `Ctrl+B`. Press the prefix twice to pass the prefix key to
the focused pane. The prefix can be changed with `--prefix`, `REX_TUI_PREFIX` or
the in-app Settings modal.

### Prefix actions

| Chord | Action |
| --- | --- |
| `%` / `"` | Split pane horizontally / vertically |
| `h` `j` `k` `l` / arrows | Focus neighbour pane |
| `o` / `q` | Cycle panes / display pane numbers (`0..9`) |
| `z` | Toggle pane zoom |
| `x` / `&` | Close pane / close tab (with confirmation) |
| `c` / `t` | New tab |
| `n` / `p` / `1..9` | Next tab / previous tab / jump to tab |
| `[` | Enter Vim copy mode |
| `/` | Search scrollback |
| `PgUp` / `PgDn` | Scroll terminal output |
| `s` / `w` | Tree picker (sessions or tabs with live preview) |
| `C` | New session |
| `H` | Host switcher |
| `I` | Server info, Tailscale controls and device pairing |
| `f` / `F` | Forward panel for current session / all sessions |
| `b` / `e` | Toggle sidebar / focus sidebar |
| `,` | Settings |
| `?` | Help |
| `d` | Detach and quit |

### Sidebar and sidebar focus

Prefix `b` toggles the sidebar; prefix `e` moves keyboard focus to it. With the
sidebar focused, Up/Down (or `k`/`j`) move the selection, Right/Left (or
`l`/`h`) expand/collapse or switch between session and tab levels, `Enter`
activates the selected row, and `Esc` returns focus to the terminal.

### Copy mode and search

Prefix `[` enters Vim-style copy mode. It supports `v`/`V`/`Ctrl+V`
selections, movement keys, `/` search, `n`/`N` matches and `y` to copy to the
local clipboard. Prefix `/` searches scrollback directly; `n` and `N` step
through matches and `Esc` closes search.

### Tree picker

Prefix `s` opens the session tree picker and prefix `w` opens the tab/pane tree
picker. Use arrows or `j`/`k` to move, `Enter` to activate and `Esc`/`q` to
close. Panes show a live terminal preview.

### Forward panel

Prefix `f` lists forward blocks in the current session; prefix `F` lists all
sessions. The panel shows role (`-L`, `-R`, ssh-agent), state, owner, listen
address and target.

| Key | Action |
| --- | --- |
| `/` | Start editing the filter; while editing, characters (including `/`) are appended |
| `Enter` (editing) | Apply the filter |
| `Esc` (editing) | Clear the filter |
| `Enter` (list) | Copy the listen address |
| `n` | Create a new forward (local dial, remote listen or TCP/Unix endpoints) |
| `s` | Create an ssh-agent forward |
| `f`, `c`, `Delete` | Close the selected forward |
| `t` | Take over an orphaned forward |
| `a` | Toggle current-session / all-sessions scope |
| `r` | Refresh |
| `Esc` | Clear an active filter, else close the panel |
| `q` | Close the panel |
| `Up`/`Down`, `j`/`k` | Move selection |

Filters are case-insensitive and split on whitespace; every token must appear
in the role, state, label, session, block, owner, target/listen address or error
text. List actions operate only on the filtered rows.

### Hosts and server panels

- Prefix `H` opens the host switcher: saved, shared and `tui.json` hosts, with
  actions to add, edit, delete, reconnect, switch and inspect shared host sync.
- Prefix `I` opens server information, Tailscale controls and device pairing.
- Prefix `C` creates a new session.

### Settings and help

Prefix `,` opens the Settings overlay. It edits TUI options in `tui.json` and
shared client options in `workspace.json`, including prefix, mouse capture,
scroll step, status bar, sidebar, themes, cursor behavior, host sync, generated
titles, notifications and sounds.

Prefix `?` opens the keybindings help overlay. Overlays capture keyboard input;
`Esc` or `q` closes most of them.

## SSH hosts

SSH endpoints use `ssh://user@host[:port]` and attach through a local loopback
forward created with `ssh -L`. Rex TUI does not start or modify SSH servers.
If the host is not reachable or authentication fails, retries are paused as
described by the host's retry setting.

## Terminals

Terminal content, colors and split geometry are owned by the Rex server. The
TUI only changes how terminal output is drawn through local display options
(such as theme, cursor and scroll settings) and never invents server layout.
Inverse-video cells are rendered with readable contrast, including on light
themes.

## Notifications and sounds

Activity updates can be shown as in-terminal toasts, terminal notifications, or
both, depending on `toast_delivery` in `tui.json`. `sound_mode` controls the
terminal bell behavior. Notification and sound preferences can also be edited
in Settings.
