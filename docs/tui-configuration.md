# Rex TUI configuration

## Configuration locations

Rex TUI uses the platform config directory for all client files:

| Platform | Config directory |
| --- | --- |
| Linux/BSD | `$XDG_CONFIG_HOME/rex-tui/`, default `~/.config/rex-tui/` |
| macOS | `~/Library/Application Support/rex-tui/` |
| Windows | `%APPDATA%\rex-tui\` |

Set `REX_CONFIG_DIR` to use a different directory. It overrides the default for
both TUI and shared client files.

Each platform also has state and runtime folders named `rex-tui` under the
platform state/runtime bases (`$XDG_STATE_HOME/rex-tui`,
`$XDG_RUNTIME_DIR/rex-tui` on Unix where available).

### Files

- `workspace.json`: shared client settings and saved workspace state. It holds
  saved hosts, the last active host and session, sidebar open state, terminal and
  interface preferences, theme choices, notification settings and cached
  workspace metadata.
- `tui.json`: TUI-specific preferences. See below.
- `themes/`: optional custom theme files. Built-in themes are always available
  in the Settings overlay and theme picker.

Both files are written atomically with locking; invalid JSON falls back to
defaults for that file. Rex TUI does not read or migrate old `rex-rune` or
`rex-linux` folders.

## Command-line options

| Option | Description |
| --- | --- |
| `--endpoint ENDPOINT` | Server endpoint (`unix://`, `wss://`, `https://`, `ssh://`, `npipe://`) |
| `--host HOST` | Saved host label or endpoint |
| `--session ID_OR_LABEL` | Initially select a session |
| `--block ID` | Initially focus a terminal block |
| `--new LABEL` | Create a persistent session with this label on connect |
| `-l`, `--list` | List sessions and exit |
| `ls` | Subcommand form of `--list` |
| `--json` | JSON output for `--list`/`ls` |
| `--prefix KEY` | Prefix key, for example `ctrl+b`, `ctrl+a`, `alt+a`, `ctrl+space` |

Endpoint selection precedence:

1. `--endpoint`
2. `REX_SERVER` (when non-empty)
3. last active saved host
4. local Rex socket

Prefix selection precedence:

1. `--prefix`
2. `REX_TUI_PREFIX` (when non-empty)
3. `prefix` in `tui.json`
4. `ctrl+b`

## Environment variables

| Variable | Meaning |
| --- | --- |
| `REX_SERVER` | Default Rex endpoint |
| `REX_TUI_PREFIX` | Default prefix key |
| `REX_CONFIG_DIR` | Override the configuration directory |

## `tui.json`

All fields are optional; omitted fields use defaults.

| Field | Default | Description |
| --- | --- | --- |
| `prefix` | `null` | Prefix key spec; `null` falls back to `ctrl+b` |
| `mouse_capture` | `true` | Enable mouse reporting and selection in the terminal |
| `scroll_step` | `12` | Lines scrolled per page/scroll action |
| `show_status_bar` | `true` | Show the bottom status/prefix bar |
| `sidebar_width` | `26` | Sidebar width in terminal columns |
| `toast_delivery` | `"tui"` | `"off"`, `"tui"`, `"terminal"` or `"both"` |
| `toast_position` | `"top_right"` | `"top_right"` or `"bottom_right"` |
| `toast_seconds` | `4` | Toast lifetime, clamped to 1–30 seconds |
| `sound_mode` | `"bel"` | `"bel"` or `"off"` |
| `hosts` | `[]` | Additional TUI-only hosts: list of `{"label": "...", "endpoint": "..."}` |

Example:

```json
{
  "prefix": "ctrl+a",
  "mouse_capture": true,
  "scroll_step": 12,
  "show_status_bar": true,
  "sidebar_width": 28,
  "toast_delivery": "tui",
  "toast_position": "top_right",
  "toast_seconds": 4,
  "sound_mode": "bel",
  "hosts": [
    { "label": "work", "endpoint": "ssh://me@work.example" }
  ]
}
```

Changes made in the in-app Settings overlay are saved back to the appropriate
file; manual edits take effect on the next launch.

## Themes

The Settings overlay and prefix theme picker select built-in chrome and terminal
themes. Custom theme files can be placed under the config directory's `themes/`
folder. Terminal theme changes are local display choices; Rex TUI does not
change server layout or terminal content.
