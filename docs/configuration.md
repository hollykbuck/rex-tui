# Configuration and settings

## Command-line options

```sh
rex-rune --new work
rex-rune --session work
rex-rune --endpoint https://my-host.example.ts.net --session work
rex-rune --endpoint ssh://me@my-host.example.ts.net --session work
rex-rune --session work --font 'JetBrainsMono Nerd Font' --font-size 15
rex-rune 'rex://session?host=ssh://me%40my-host.example.ts.net&session=session:01234567-89ab-cdef-0123-456789abcde1&tab=window:3'
```

| Option | Meaning |
| --- | --- |
| `--endpoint <URL>` | Override the active host with `unix:///absolute/path.sock`, `https://…`, `http://…`, `wss://…`, `ws://…` or `ssh://[user@]host[:port][/socket]` (see [Hosts](hosts.md)). This flag takes precedence over `REX_SERVER`. Without either override, Rex Rune uses the last active saved host, even with `--session` or `--new`. |
| `--session <LABEL\|ID>` | Select a session by exact label or ID. Missing or ambiguous names never pick an arbitrary session. |
| `--new <LABEL>` | Explicitly create a persistent session (conflicts with `--session`). Ordinary attachment never creates or destroys sessions. |
| `--block <ID>` | Initially focus this terminal block. |
| `-e, --exec <COMMAND> [ARGS]…` | Create a session on the active host whose terminal runs `COMMAND` with `ARGS` instead of an interactive shell, in the login environment of the host's shell. `-eCOMMAND`, `-e=COMMAND` and `--exec=COMMAND` work too. It must come last: every argument after it, `--` and words starting with `-` included, belongs to the command, so `--exec` cannot be combined with Rune's own flags (after `--`). The arguments must be valid UTF-8. Without `--hold`, Rex closes the terminal and its tab when the command exits, except a command that fails within about 250 ms, which Rex keeps open so its error can be read; the session stays on the server, empty, and the Rex Rune window stays open. Checked against Rex 1.0.2-snapshot.3043 (API 37) and an older snapshot that negotiates API 21. |
| `--dir <DIR>` | Create a session whose terminal starts in `DIR`. `DIR` names a folder on the server's machine; a relative `DIR` is taken from the folder Rex Rune was started in, and Rex starts in the home folder when `DIR` does not exist there. |
| `--title <TITLE>` | Create a session labelled `TITLE`, with `TITLE` as its first tab's name. With `--new`, `--new` names the session and `--title` the tab. Control characters become spaces and a title longer than 128 characters is cut short. Without `--title` the tab is named Shell, so it shows its program's terminal title. |
| `--hold` | With `--exec`, keep the terminal open after the command exits. Without `--exec` it does nothing, since a shell stays open anyway. |
| `--app-id <APP>` | The app id (Wayland) or window class (X11) the window carries, instead of `dev.shuv.rex-rune`. One that is empty, has control characters or is longer than 255 bytes is ignored with a warning on stderr. macOS and Windows ignore it. |
| `--font <FAMILY>` | Override the saved terminal family for this launch. Fonts are resolved through the system's font list (fontconfig on Linux, Core Text on macOS, DirectWrite on Windows); an unavailable primary family uses the platform's monospaced font (SF Mono, else Menlo, on macOS; Cascadia Mono, else Consolas, on Windows) or else bundled IBM Plex Mono, and reports it on stderr. |
| `--font-fallback <FAMILY>` | Override the saved fallback list for this launch. Repeat for an ordered list. System script/symbol fallbacks remain available. |
| `--font-size <PT>` | Override the saved terminal size (8–48 pt; default 11 pt off macOS, 15 pt on macOS, about 15 logical px either way). |
| `--background-opacity <0.0..=1.0>` | Override the saved background opacity for this launch on Linux (0.0 fully transparent, 1.0 opaque; values outside the range are clamped). Changing Background opacity in Settings ends the override. |
| `--config <PATH>` | Use a separate workspace preferences file. |
| `--window-size <WxH>` | Override the saved startup size (default: the last non-maximized size, else `1440x900`); tiling compositors may override it. |
| `--check-update` | Verify the latest signed release manifest, print channel-specific upgrade guidance, and exit without starting the UI. |
| `URL` | Open a `rex://session` link: a session, or one of its tabs, on a saved host (see [Session links](session-links.md)). On Linux a Rex Rune window already open for the same settings file on the same display takes it; otherwise a new window opens. Conflicts with `--endpoint`, `--session`, `--block`, `--new`, `--exec`, `--dir`, `--title`, `--hold` and `--check-update`. A link Rex Rune cannot read exits with status 2 and says why, without repeating the link. |

On first run, the default host uses a nonblank `REX_SERVER` if set, otherwise
`unix://$XDG_RUNTIME_DIR/rex/server.sock` (or `unix:///run/user/<uid>/rex/server.sock`
when `XDG_RUNTIME_DIR` is unset). On macOS the socket is at
`unix://$HOME/Library/Application Support/rex/server.sock`. On Windows, set
`REX_SERVER` or pass a network endpoint; the local placeholder reports that Unix
sockets are unavailable and can be removed once another host is saved.

`--exec`, `--dir`, `--title` and `--hold` conflict with `--session` and `--block`.
Any of `--new`, `--exec`, `--dir` or `--title` creates exactly one session on
first connect, never again on a reconnect or a restart after an update, and
opens it instead of the saved session or multi-server workspace. A session made
by `--exec`, `--dir` or `--title` without `--new` is not remembered as the
host's session, so the next plain launch, and other windows, keep reopening the
one they would have.

Without an endpoint override, a plain launch also restores the active host's
saved session. If there is no saved session, it selects the first listed session.
Rune's own developer flags go after `--` (for example `-- --snap out.png`).
`REX_FRAME_STATS=1` prints per-frame CPU percentiles.

## Files and preferences

Preferences are stored as JSON in `$XDG_CONFIG_HOME/rex-rune/workspace.json`
(default `~/.config/rex-rune/workspace.json`; on macOS
`~/Library/Application Support/rex-rune/workspace.json`). The file holds:

<<<<<<< HEAD
- saved hosts (label, endpoint, collapsed state, optional default shell), the last
  host and session per host, whether the sidebar is open and its width, and the
  last non-maximized window size in points (`window_size`, saved after resizing
  settles for one second);
=======
- saved hosts (label, endpoint, optional default shell and their other choices).
  `pause_retries` is `true` on an `ssh://` host that connects only when you press
  Retry, for hardware keys that need a touch, and is omitted otherwise; see
  [Pause automatic retries](hosts.md#pause-automatic-retries);
>>>>>>> 14042a3c (Hosts: pause automatic retries for SSH hosts (#508))
- tab position (`vertical_tabs` and `tabs_by_state`), pane density (`pane_density`: `"compact"` or
  `"comfortable"`, the default), pane headers (`pane_header`: `"auto"`, the
  default, `"always"`, `"on_hover"` or `"hidden"`; an unknown value is Auto),
  horizontal pane padding (`pane_padding`: 0–32 pt, default 8 pt) and optional
  vertical padding (`interface.pane_padding_vertical`; absent follows the legacy
  horizontal value on all four sides);
- terminal font family (`font_family`), ordered fallback families
  (`font_fallbacks`), font size (`font_size`, in points; `font_size_unit` is
  `"pt"` once it is, and a size without it, saved off macOS by an older
  version in logical pixels, is converted once at launch by 72/96 to the
  nearest half point), the manual chrome palette (`chrome_theme`:
  a [built-in, custom or Ghostty palette ID](#themes), with `"midnight"` as the
  default and fallback), and the optional system appearance switch
  (`match_system_appearance`) and `light_chrome_theme` and `dark_chrome_theme`
  slots. The terminal theme
  (`terminal_theme`: `"follow_server"`,
  `"builtin_default"` for Rex's own colours, `"follow_chrome"`, or
  `"named:rex/<id>"` for a paired terminal theme, or `"named:<name>"` for a
  Ghostty theme's file name), whether you have picked a
  terminal theme yourself (`terminal_theme_chosen`) and whether this client has
  ever declared one (`terminal_theme_declared`);
- interface zoom (`ui_scale`), the background opacity
  (`interface.background_opacity`, 0.0 to 1.0, omitted at the default 1.0, and
  `interface.background_opacity_cells`, written as `true` only when on; see
  below), the corner notices appear in (`notice_position`),
  and the prompt cool-down (`prompt_cancel_cooldown`, on by default and omitted
  when on). Set it to `false` or turn off **Prompt cool-down** in Settings →
  Interface → Prompts to skip the 10-second per-host wait after cancelling a
  script prompt;
- whether this computer's Rex config also applies to sessions on other hosts
  (`local_rex_config`, on by default and omitted when on; see
  [Shortcuts](shortcuts.md#this-computers-rex-config-in-every-session));
- the activity and notification choices (`notifications`), the Activity popup's
  last view (`activity_view`: `"session"` or `"priority"`, the default, omitted
  when saved), the tabs muted on this client (`muted_tabs`), automatic update
  checks (`updates.check`, default `true`), automatic installation for eligible
  install.sh installs (`updates.install_automatically`, default `false`), the
  optional SSH agent socket (`ssh.agent`, omitted when System default), and
  whether agents may name sessions (`agent_session_naming`).

Update check state and dismissed versions are stored in
`$XDG_STATE_HOME/rex-rune/update.json` (on macOS,
`~/Library/Application Support/rex-rune/update.json`). Use `--config <path>` to
keep a separate workspace. Shortcut overrides live in `shortcuts.json` and are
described in [Configuring shortcuts](shortcuts.md#configuring-shortcuts).

## Settings

Settings (the gear button in the toolbar, `Ctrl ,`, or Settings… in Commands) has
these pages:

- **Server**: facts last reported by the active host, running duration while
  connected, confirmed **Stop server…**, credential-free address copy and **Pair**
  beside an available Tailscale HTTPS address; [scope and
  evidence](parity-2026-11/M3.3-server-settings.md).
- **Interface**: chrome theme, zoom, rounded window corners, background
  opacity, toolbar visibility, pane density, pane headers, active-pane outline, header fading, sidebar, tab position, tab icon
  count, tab fill, close confirmation, download folder and notice corner.
- **Terminal**: font picker, style, size, Advanced font settings and ordered
  fallbacks, pane padding, theme, cursor, selection, sequence hints, each host's
  default shell, generated titles and clipboard read permissions.
- **Shortcuts**, **Integrations** (Rex's skill and hooks for coding agents on this
  machine), **Notifications** (activity in tabs, desktop notifications, optional
  sounds and which program changes notify), **Remote Hosts** (saved hosts,
  shared host list, SSH agent picker on Linux/macOS and client label),
  **Updates**, **About** and **Experimental** (multi-server workspaces).

Search Settings lists matching pages and individual controls. Select a control
to scroll to it. A picker or confirmation leaves the page visible underneath.
Escape returns to Settings without accepting the change. In **Remote Hosts**,
**Add host…** is beside the Hosts heading, above the first saved host.

A host's name, endpoint and default shell can also be edited from its sidebar
header's right-click menu, from Edit host… in Commands, or from an offline
session's menu. Removing a host only stops this client connecting to it; its
sessions keep running on the server. A changed endpoint connects to that server as
a new host. How hosts are added is described in [Hosts and connections](hosts.md).

**About** shows the app icon, version, installation method, build commit and date,
and the selectable settings file path. For a connected host it also shows the
Rex server's version, the negotiated API revision and the range of revisions
the server supports. The server's version comes from one read-only
`server.version` request on each connection (its status arrives with the
session list). Nothing is attached,
created or changed, and a server that doesn't answer is shown as not reported
rather than guessed. **Copy version info** copies the client version, commit,
build date, build channel (`official`, `nix` or `source`), OS and architecture,
and the server version and API revisions. **Copy debug info** adds the install
channel, display server, desktop, interface theme and zoom, terminal font, and for
each saved host its kind (Unix socket, HTTPS, SSH), connection state, API revision
and server version. Both are in Commands too, and neither contains a host name,
address, session name, client id or credential. Open the repository, this
version’s release notes, the MIT license or the issue tracker from the same page.
Source archives without Git show `unknown` for build metadata.

**Stop server…** in Settings → Server and Commands (`host.stop_server`, unbound
and local-only) is offered only over `unix://` or `ssh://`. **Stop server ends
every program in the server’s sessions**, disconnects other clients, and Rex Rune
will not start it again. The confirmation names the host and the last reported
session count, with **Cancel** as the default. It sends one `server.stop` without
`if_idle`; failures are shown and never retried, and ordinary reconnect only
attaches. **Running for** uses the reported start time and this client’s clock
(`now`, whole `m`, `h`, `d`), refreshes locally once a minute on this page only,
and disappears while disconnected or when the time is unusable. [Checks and
limits](parity-2026-11/M3.3-server-controls.md).

**Pair device…** in Commands (unbound by default) opens the same local-only dialog
as Server → Pair. It shows a black-on-white QR code and, under it, exactly what the
code holds: the sanitized, last-reported HTTPS address (a bare origin without its
trailing slash, as Rex for macOS's code is), only while that host is connected and
reports HTTPS available. The other device must be able to reach that address, for
example on the same Tailscale network; this is not a reachability check, token
exchange or server setting. Addresses over 213 bytes remain visible as text
without a code. The encoder and 1×/2× headless dialog captures are checked with
independent tools, not an actual phone or Rex accepting a host on another device.
[Verification and limits](parity-2026-11/M3.3-pair-device.md).

**Search Settings** finds pages and labelled settings by name, helper or section
(for example `padding` or `download folder`). Up/Down selects a result; Enter or a
click opens it, scrolling to and briefly marking a matching row. Typing on the
section list starts a search too. Back/Forward, `Alt Left/Right` and mouse
Back/Forward revisit Settings pages at their previous scroll positions; they do
not navigate the workspace behind the dialog. `Alt Left/Right` are fixed Settings
navigation keys while the dialog has focus, not remappable workspace actions.
Escape clears the active search before closing. The separate Shortcuts filter
still searches actions and key chords; Search Settings links to that page rather
than filtering its actions. Search and history start fresh each time Settings
opens.

**Prefer generated titles** (Settings → Terminal → Titles, local
`generated_titles`, default off including files written before the setting
existed) shows the foreground program and directory (`vim - ~/rex`) on unnamed
tabs and panes instead of shell-set titles. A program-set title still wins, and
user renames always win. It changes display only: no label, title, output,
ownership or layout change, and no server request. See [generated
titles](parity-2026-11/generated-titles.md).

## Interface

**Ask before closing** in Interface → Closing (`interface.close_confirm`) applies
to panes, tabs, sessions and floating layers, including Close other panes/tabs.
**Always** is the default: it keeps the existing confirmations and still closes
a verified-empty session without asking. **Never** (`"never"`) closes the
captured target without asking. **If a program is running** (`"if_program"`) is
a best-effort check: a pane, tab or session closes without asking only when the
host is connected on API 33 or later and every pane the close ends is known from
the session's opened view, shows its own shell in the foreground, has had its
program status read and reports nothing working or waiting for you. Anything else,
a floating layer included, asks as **Always** does. Rex reports what runs in a pane
after the fact and has no close-only-if-idle request, so a program started just
before the close can still end with it; a close that skipped its question asks Rex
to hold it for 600 seconds (`undoable_for_secs`, the server's maximum) instead of
60, so **Undo close** in Commands brings it back for up to 10 minutes (leaving the
session frees held closes sooner). It is also bound to the connection it was checked
on, and asks for a session this connection has not attached. Uncached tabs and
close actions returned by a server still require confirmation when offered. Closes without undo are
permanent. Closing the app leaves server programs running. The default is
omitted from the settings file, and unknown values fall back to **Always**.

**Undo Close time limit**, in the same card (`interface.undo_close`), says how
long Rex keeps a closed pane, tab or session, with its programs still running,
for **Undo close** in Commands: **Off** (`"off"`), **30 seconds** (`"30s"`),
**1 minute** (the default, left out of the settings file), **2 minutes** (`"2m"`)
or **5 minutes** (`"5m"`). An unknown value reads as 1 minute. With **Off**,
closed programs end right away and Undo close is unavailable unless Rex may
still hold an earlier close. Choosing the time needs Rex Server API 33 or later
(Rex 1.0.2-preview.1 or newer), which is sent `undoable_for_secs`; an API 20 to
32 server holds a close for its own minute unless the limit is **Off**, when
nothing asks it to hold the close. A close that skipped its question under **If
a program is running** is held for 10 minutes whatever this limit, because Undo
close is what makes skipping the question safe.

**Toolbar visibility** in Interface settings (`interface.toolbar`) offers **Always
show** (`"always"`, the default and fallback for unknown values), **Show on
hover** (`"on_hover"`) and **Hidden** (`"hidden"`). The latter two give the
toolbar's 52 pt row to the terminal area. Show on hover floats it after resting on
the top 8 pt for 80 ms and hides it 320 ms after leaving; floating never moves or
resizes terminal content. **Reveal toolbar** (`Ctrl Alt Shift T`,
`client.toolbar.toggle`, also in Commands and searchable Shortcuts) pins it over
the terminals until run again, without saving or changing server layout. It cannot
be invoked remotely. Downloads and pending-sequence chips float when the toolbar
is absent, with the same narrow-window priority as before. Settings (`Ctrl ,`) and
Commands (`Ctrl Shift P`, including Close app) remain keyboard recovery paths;
close a panel with Escape first. Your window manager's configured Move and Close
keys still work with no titlebar visible. Bindings remain removable/rebindable.
[M2.7 scope and checks](plans/m2.7-toolbar-visibility.md).

**Hide toolbar buttons** in Interface → Toolbar removes the sidebar toggle,
session selector, Commands, New tab and Settings buttons. Tabs, their scroll
arrows, status chips, drag space and the window's own buttons stay available.
The experimental workspace menu keeps its own button when available. Use
Commands or your shortcuts to run the same actions. This applies whenever the
toolbar is visible, including on hover and in the macOS title row. The switch
is off by default and is saved locally as `interface.hide_toolbar_buttons: true`
only when on.

On Linux, **Settings → Interface → Appearance → Rounded window corners**
uses a continuous 12 pt curve on all four corners of a floating window, so
the window agrees with the rounded panes inside it. The corners stay square
when the window is maximized, full screen or reported as tiled by the window
manager, as sway reports its tiles. A tiling compositor that does not report
tiling gets rounded tiles. The desktop has to show what is
behind the corners: every Wayland compositor does. On X11 the corners are
rounded only while a compositing manager runs (Rex asks again each time the
window comes forward) and only with a graphics driver that offers a
transparent X11 surface; otherwise the window stays square in its own colour.
The switch is off by default and is not offered on macOS or Windows, which
shape their own windows. Rex saves `interface.rounded_window_corners: true`
locally only when you turn it on.

On Linux, **Settings → Interface → Appearance → Background opacity** lets the
desktop show through the window's background, as Ghostty's
`background-opacity` does: 100% (opaque, the default) down to 0% in 5% steps,
and any value from 0.0 to 1.0 in `interface.background_opacity`. The toolbar's
empty space, the sidebar and each pane's background take it; text, the cursor,
selections, buttons, popups, dialogs and floating layers stay opaque. Cells a
program gives a background colour stay opaque too unless **Background opacity
for coloured cells** is on (Ghostty's `background-opacity-cells`, saved as
`interface.background_opacity_cells: true`); inverse video always stays opaque.
It needs the same transparent window as rounded corners: on X11 without a
compositing manager, or with a driver that offers no transparent surface, the
background is drawn opaque and the saved value is kept. Nothing about it is
sent to the server, and the terminal theme this client declares is unchanged.
`--background-opacity` overrides the saved value for one launch.

**Window buttons** on Linux follow the desktop's button layout; there is no setting
in Rex. The toolbar ends in Close alone by default. Where the desktop's Settings
portal answers GNOME's `org.gnome.desktop.wm.preferences` `button-layout` (GNOME
Tweaks' Titlebar Buttons, or `gsettings set org.gnome.desktop.wm.preferences
button-layout 'appmenu:minimize,maximize,close'`), the toolbar draws the buttons it
names at the end it names, on X11 and Wayland, and follows a change without a
restart. A button the window system rules out is left out, so a tiling compositor
keeps Close alone. KDE Plasma's own layout is not read. The buttons belong to the
toolbar: with the toolbar hidden they are hidden too, and Close app stays in
Commands. A double click on the toolbar's empty space maximizes or restores the
window. [Decision, checks and limits](window-buttons.md).

In Interface settings, **Pane density → Compact** removes borders, shadows,
rounded corners, gaps and outer margins from tiled panes and hides headers
unless Pane headers says otherwise. Floating panes keep a rim and shadow.
Drag a separator to resize a split or double-click it to request equal halves.
Reconnect controls float over a
pane that has no header. Pane actions remain on right-click or `Ctrl Shift Space`;
per-pane activity words and progress bars sit in the header, so they show only
where there is one, and tab activity remains. **Comfortable** is the default and
keeps pane cards. A single, unzoomed pane stays edge to edge in either mode, unless
Pane headers is Always; in Comfortable it has its header row across the top (8 pt
down while the toolbar is hidden or shown on hover, clear of the edge that reveals
it).

**Active pane outline** in Interface offers Auto (the existing density-following
default), On and Off. Auto outlines Comfortable cards and keeps an outline on
floating panes in both densities. On also outlines the focused Compact pane
in a split. A single edge-to-edge tiled pane has no outline. This changes only chrome, never terminal colours or opacity. Saved as
`interface.highlight_active_pane`: absent/null for Auto, `true` for On, `false`
for Off. Padding controls in Terminal edit one axis without changing the other;
their first use pins vertical padding so subsequent horizontal edits are
independent. Old files keep their uniform-padding semantics until then. Only
already-owned panes report changed sizes; preferences never claim ownership or
change the server's splits. See [partial M2.7 scope and
evidence](parity-2026-11/M2.7-panes.md).

**Fade inactive pane headers** and **Fade headers in inactive windows** in
Interface → Panes are both off by default. The first fades names and available
buttons on panes without the keyboard; the second fades them on every pane while
the native window is unfocused. They combine without extra dimming and apply only
where a header is already visible. Losing window focus always quiets the
buttons and removes the focus outline. With fading off, the name and program
icon keep their usual colours. Hover restores the name and available icons.
Disabled icons keep their existing cue. Activity words, progress, exceptions, the
Zoomed chip and terminal content are unchanged. Saved as
`interface.fade_inactive_pane_headers` and
`interface.fade_pane_headers_in_inactive_window`; no server request is sent by
either preference. Native focus-in still has the existing visible-pane ownership
behavior. See [header-fading checks and
limits](parity-2026-11/M2.7-header-fading.md).

**Fade inactive panes** and **Focus follows mouse**, in the same card, are off by
default too. Fade inactive panes dims the terminal of every pane except the
focused pane of the tab on screen, with a veil of the terminal's own background
colour (40% on a dark background, 8% on a light one), and fades that pane's
header name and available buttons the way header fading does. It is drawn over
the terminal, never into it: no colour the terminal draws changes, nothing is
resized, and the veil appears and leaves at once. Activity words, progress and
exceptions stay at full strength. A tab's only pane and a pane zoomed over the
whole tab never fade. Focus follows mouse focuses a pane once the pointer has
moved into it and stayed there for 120 ms, with the same request as a click on
it. It does nothing while a mouse button is held, while a popup, dialog or
script prompt is open, in copy mode, while the find bar is open, in a window
without focus, for touch, or for a pane that only appeared under a resting
pointer (after a tab switch, a split or a close): keyboard focus moves stay
where they were put until the pointer crosses into another pane. Saved as
`interface.fade_inactive_panes` and `interface.focus_follows_mouse`, each
written only when on. See [pane fading and focus follows mouse decisions and
limits](parity-2026-11/M2.7-pane-fade-focus.md).

A pane header shows its program icon, name and activity. Click **Zoomed** to
restore the other panes. The focused pane shows Split right, Split down,
Zoom or Restore, and Close. Hover another header to show its buttons without
moving the name or terminal. Below 200 pt the header keeps Zoom and Close.
Split actions remain in the pane menu. Zoom is dimmed when there is only one
pane, as is Close in a dedicated header on the last pane of a session.
The pane menu and Commands still offer Close. The usual **Ask before closing**
preference applies.

**Pane headers** (`pane_header`) has four choices.

- **Auto** (`"auto"`, default) shows headers in Comfortable density and omits
  them in Compact. A lone tiled pane in a connected workspace slot at least
  480 pt wide shares the slot header. Its split buttons, activity, progress
  and Retry remain available. **Close pane** ends the pane, while **Close slot**
  leaves the server's panes running. Narrower slots keep the separate row.
- **Always** (`"always"`) gives each pane a header in either density.
- **On hover** (`"on_hover"`) floats a header over the top edge without
  moving the grid. A tap near the top reaches the terminal first, then
  reveals the headers. Tap a visible header's name to hide them. Dragging to
  select text does not reveal a header.
- **Hidden** (`"hidden"`) hides headers.

**Reveal pane headers** in Commands (`client.pane_headers.toggle`) temporarily
shows all the buttons and floats any missing headers. Run it again to undo it.
On hover and Hidden also offer this in the pane menu. A narrow pane keeps
Zoom and Close in place by moving Retry below the header while input is paused.
During copy mode, the header also shows **Copy** when space allows. A narrow toolbar uses **Copy V**, **Copy L**
and **Copy B** for character, line and block selections.

The program icon uses the same mapping and cached metadata as the tab. It
appears before the name at 13 pt in a 15 pt slot with an 8 pt gap. It follows
Show tab icons (`interface.tab_icon_count`, where 0 hides it) and Use colour for
tab icons, and fades with the name where header fading is on, coming back under
the pointer. A header too narrow to hold it beside its name and the buttons, the
activity word, the `Zoomed` chip and the reconnecting strip it draws keeps its name
and buttons instead, so the glyph never pushes Close out of its pane or Retry over
the buttons. Header rows are 26 pt on workspace tiles and 28 pt on single-server
and floating panes. Showing or hiding the icon leaves the grid unchanged. See [checks and captures](parity-2026-11/pane-header-icon.md).

In Interface settings, **Tab position → Sidebar** lists each session's tabs under
it in the sidebar, with their program icon, label and activity word, and takes the
tab strip out of the toolbar while the sidebar is open; closing the sidebar brings
the strip back without changing the setting. Choosing Sidebar opens the sidebar.
Clicking a tab selects its session and window, and Commands and the keyboard
shortcuts then act on it as usual. To list the tabs of sessions this client hasn't
attached, it reads their layouts with read-only `session.view` requests, one at a
time, for expanded hosts while the sidebar shows tabs; it never attaches them or
opens their terminals, and a failed read is retried after 1, 5 and then every 30
seconds. **Top** keeps tabs in the toolbar.

**Tab position → By state** opens the sidebar and groups tabs across connected
machines. Each tab appears once, even with several panes. Look under **Needs you**
for questions, errors or a bell you missed. **Idle**, **Running**, **Paused** and
**Done** follow. The newest known state comes first in each group. Running shows
three rows plus the current tab if it falls outside those three. **Show all** lasts
for this window. A brief gap between jobs keeps a tab in Running for two seconds.
Muting a tab or switching off Activity in tabs puts it in Idle without its report.

The host filter applies to the list and to **Machines** below it. The current
machine always stays visible. **Find a terminal** searches all connected machines,
including hidden ones. It matches a tab's name, machine or displayed message,
never the terminal's contents. The list fills in as the usual activity sweep
reads layouts. A tab without a chosen name or cached title keeps its session
name and tab number. When available, the focused pane's chosen label or the
app reporting the visible activity comes first, as in **DB checks · Atlas tab 4**.
Finding these names takes no extra requests.

Closing the sidebar brings back the toolbar tabs and session search. Commands
offers **List tabs by state** and **List tabs by session** to switch between the
two sidebar layouts. By state saves `vertical_tabs: true` and `tabs_by_state: true`,
so older clients show Sidebar. The second key is absent for Top and Sidebar.
See [behavior and checks](parity-2026-11/terminals-by-state.md).

**Number tabs** in Interface → Sidebar and tabs is off by default
(`interface.tab_numbers`; the key is written only while it is `true`). When on,
each tab shows its position before its icons, in the toolbar and in sidebar tab
rows. It is the number `client.tab.goto` takes, counting from 1 in the session's
tab order, so a tab that moves takes the number of its new place. Sidebar rows
keep one column for the session's widest number, so icons and names stay in line
past nine tabs; with **Tabs fill available space** a pill's floor includes the
number. Local chrome only: no terminal is resized and nothing is sent.

**Show tab icons** in Interface → Sidebar and tabs saves a count from 0 to 5
(`interface.tab_icon_count`, default 1), with a small live preview. Zero removes
icons and their spacing; additional icons show distinct existing program glyphs
from cached pane metadata, focused pane first, then server pane order. Toolbar and
sidebar tabs share the choice, and a pane header draws its own pane's one glyph
while the count is above zero. **Use colour for tab icons** chooses Always, Active
pane (only its first representative glyph in the tab on screen), Active tab, or
Never. The local `interface.tab_icon_color` defaults to `"never"`, including
absent and unknown values; other stored values are `"always"`, `"active_pane"` and
`"active_tab"`. Only existing glyphs are tinted; labels, status and terminal
output stay unchanged. Always tints every header's glyph; Active pane and Active
tab tint it only while its pane has the keyboard. The inert active/inactive
preview uses the same renderer. Shell-theme styling is not built yet. See [count
checks](parity-2026-11/M2.8-tab-icons.md) and [colour checks and
limits](parity-2026-11/M2.8-tab-icon-colours.md).

**Tabs fill available space** in Interface → Sidebar and tabs is off by default
(`interface.tabs_fill_available_space`). When enabled, toolbar tabs share the
available track width, retaining overflow scrolling and at least 48 pt of window
drag space. Sidebar rows keep their layout; the saved choice applies whenever tabs
return to the toolbar. See [partial M2.8 checks and
limits](parity-2026-11/M2.8-tab-fill.md).

## Themes

Settings → Interface → Appearance offers **35 dark and 15 light** built-in chrome palettes:
**S2Code Dark** (`s2-dark`), the four classics (Midnight, Rosé Pine, Rosé Pine Moon
and Gruvbox Dark), all four Catppuccin flavours and 41 Rex macOS palettes. Search
by name, ID, appearance (`dark` or `light`), or source (`custom` or `ghostty`).
The swatches show the canvas and accent. The
[built-in catalogue](../src/chrome_theme/catalog.rs) lists each chrome ID,
terminal ID and display name in that order. Midnight is the default.
Choosing a palette applies it immediately. Each built-in pairs with a terminal
theme whose background is the chrome's ground. Until you pick a terminal theme yourself,
choosing a palette for the active appearance moves the terminal theme from Follow server to **Follow
chrome**, which declares the palette's paired theme to the server as below; a
terminal theme you picked is left alone.

**Match system appearance** is off by default. Turn it on to choose separate
**Light theme** and **Dark theme** palettes. The first time, your current theme
is copied into the matching slot; the defaults are Merino Light and Midnight.
The app switches to the corresponding slot when the operating system changes
appearance, including the paired terminal colours if you use **Follow chrome**.
Turning the switch off returns to your manual **Theme** without forgetting either slot.

**Custom themes.** Put files in `themes/` beside your `workspace.json`, usually
`~/.config/rex-rune/themes/` on Linux. `REX_CONFIG_DIR` changes the default
configuration folder; `--config <path>` uses the `themes/` folder beside that
specific settings file. Reopen the picker after adding or editing files. It
shows custom files first and installed Ghostty themes last. Ghostty files
listed in the **Ghostty** group do not need to be copied to the custom folder.

For example, save `after-hours.toml`:

```toml
name = "After Hours"
appearance = "dark"
ground = "#161d28"
ink = "#e6ebf2"
accent = "#97baff"

[terminal]
cursor = "#97baff"
palette.4 = "#97baff"
```

- `.toml` supports quoted strings, `#` comments, and optional `[terminal]`
  colours. Set `ansi = ["#000000", "#ff8080"]` (which can span several lines)
  or use indexed `palette.0 = "#000000"` entries.
- `.json` uses the same chrome keys and an optional `"terminal"` object. That
  object can contain `"ansi": ["#000000", "#ff8080"]` or
  `"palette": {"4": "#97baff"}`. Indexed entries take precedence over the array.
- Ghostty `key = value` files, including extensionless files, `.ghostty` and
  `.conf`, derive chrome from their existing terminal colours.
- `.itermcolors` reads iTerm2 XML plists with RGB background, foreground, cursor,
  selection and ANSI colours.

The chrome keys are optional. `appearance` is `light` or `dark`; without it,
the background determines the appearance. In addition to `ground`, `ink` and
`accent`, you can set `card`, `sidebar`, `popover`, `muted`, `accent2`, `live`,
`warning`, `danger`, `on_accent`, `terminal_selection`, `border_subtle`,
`border_strong` and `surface_raised`. Unset colours are derived in OKLab,
and chrome colours are adjusted as needed for contrast. The optional terminal
keys are `background`, `foreground`, `cursor`, `cursor_text`,
`selection_background`, `selection_foreground`, `ansi` and `palette`. The
paired terminal keeps its supplied colours; a custom file without terminal
background or foreground uses the derived `ground` and `ink`.

A custom file is saved as `custom:<filename-stem>` (for example,
`custom:after-hours`) and uses `name` as its label if supplied. If two readable
themes have the same stem, the first filename in sort order wins. Invalid
files and files over 256 KiB are skipped; symlinks to readable regular files
are allowed. A direct Ghostty choice is saved as `ghostty:<filename>`.
Missing imports fall back to Midnight without erasing the saved ID.

Terminal themes (Settings → Terminal → Theme). **Follow server**, the default,
declares nothing and shows whatever colours the server has, as long as this client
has never declared a theme. **Rex default colours**, **Follow chrome** (the chrome
palette's paired theme), any of the 50 built-ins, or a Ghostty theme file can
be declared. To pin a built-in independently of the chrome, use `named:rex/<id>`,
for example `named:rex/catppuccin_latte` or `named:rex/merino-light`. The ID is
the chrome ID except for `rose_pine`, `rose_pine_moon` and `gruvbox_dark`, whose
terminal IDs use hyphens instead of underscores. Themes are sent to the server
with Rex's `set_theme`, which the server applies to panes this client owns or
nobody owns; while another client owns a pane, the server keeps that client's
colours and applies ours when this client takes the pane. New tabs and splits are
created with the theme. Both pickers read Ghostty themes from
`$XDG_CONFIG_HOME/ghostty/themes` (default `~/.config/ghostty/themes`), then
`$GHOSTTY_RESOURCES_DIR/themes`, then `ghostty/themes` under each
`$XDG_DATA_DIRS` entry, and on macOS also from `/Applications/Ghostty.app`.
The first readable theme with a name wins. Selection and cursor-text
colours from a theme are drawn by this client. Rex keeps this client's last theme
for each pane across launches and applies it whenever this client owns the pane,
so once this client has declared any theme (remembered as
`terminal_theme_declared`, never cleared automatically), Follow server sends one
empty `set_theme`, Rex's own colours, to each pane this client owns or nobody owns:
once per pane per connection, when its stream starts, when this client takes it,
and again after a reconnect. A server without `set_theme` is reported once and the
choice is kept for other hosts. Under the same **Colours** card, **Keep program
backgrounds** (`terminal.keep_program_background`, off by default) keeps a
pane's own OSC 11 default background instead of substituting the chrome or
declared theme's background.

## Terminal display, selection and fonts

Headed cards include steady typography, cursor and selection previews. Cursor
style chooses Block, Bar or Underline as the local default; explicit program
requests win unless **Force style** is on. **Blink speed** is Off by default;
Slow, Normal and Fast blink the cursor of the pane with the keyboard once every
1.6, 1.2 or 0.8 seconds (half on, half off), and Custom adds a **Blink cycle**
field of 400 to 10,000 ms. The cursor is drawn at once when you type, when it
moves and when its row changes. A program that asks for a steady cursor
(DECSCUSR 2, 4 or 6) keeps it unless **Force style** is on. Hollow cursors, copy
mode's cursor and hidden cursors never blink, and nothing blinks in an unfocused
or covered window or while the system asks for reduced motion. Rex saves `terminal.cursor_blink`
(`slow`, `normal`, `fast` or `custom`) only when it is not Off, and
`terminal.cursor_blink_ms` only when it is not 1200. **Copy on selection** and **Primary
selection** work as described in [Terminal, search, selection and
clipboard](terminal.md#selection-and-local-history); both default off.
**Clipboard read access** (Settings → Terminal → Permissions,
`terminal.clipboard_read`, default `"ask"` and omitted from `workspace.json` at
the default; other values `"allow"` and `"deny"`, with unknown values falling
back to `"ask"`) controls whether live programs in the focused, owned terminal
pane may read the clipboard over OSC 52 ([Clipboard
(OSC 52)](terminal.md#clipboard-osc-52)). Selection
foreground/background each offer Theme, Cell foreground and Cell background; equal
cell-derived colours use the cell's other colour for legibility. Rounded corners
are opt-in, preserving existing square selections. **Show key sequence hints**
controls both toolbar and floating chips without changing key dispatch. On macOS,
**Option key** chooses whether Option, or only the left or right one, acts as Alt
or types characters ([Shortcuts on
macOS](shortcuts.md#shortcuts-on-macos)). These preferences are saved under
`terminal`; existing top-level font keys and the default-off `generated_titles`
preference are unchanged.
Nothing changes ordinary output colours, server layout or ownership. The
settings-file path is in About. See [M2.5 evidence and
limits](parity-2026-11/M2.5.md).

**Fonts:** in Terminal settings, **Terminal font → Choose…** opens an anchored
searchable picker, with **Monospaced | All fonts**, a current check and a sample of
the highlighted requested face (missing glyphs can fall back). List rows keep the
UI font; the selected-family sample requests that family's face, so opening the
picker does not load every installed font. The catalog of installed families
(fontconfig's on Linux, Core Text's on macOS) is read once per launch, on a thread
of its own; without fontconfig on Linux the bundled families remain available.
Monospaced excludes proportional and mixed-spacing families; installed dual-width
CJK families count as fixed-pitch. **Font weight** lists the weights the family
terminals are drawn in has (every hundred where the platform does not list
them). **Advanced font settings** has line height (−20% to +100%), character
spacing (−3 to +12 points, or −30% to +100%), **Italic** for ordinary text,
**Bold weight**, program bold/italic rendering, and an ordered fallback list with
Add, Move up/down and Remove. Bold weight is Automatic or one of the family's
weights: Automatic draws text a program marks bold 300 heavier than ordinary
text, at the family's nearest heavier weight (the heavier of two equally near),
and asks for the 300 more itself where the family has nothing heavier. Fallback
fonts use the same weights where they have them. Switch between **pt**
and **%** beside the spacing value. Tab switches between monospaced and all
families while the picker is open. The subpage participates in Settings search
and Back/Forward history. A family, fallback, size, weight, line height or
spacing change is drawn at once in every terminal of the window, without
reopening the client; another open window keeps its fonts until it is reopened.
The initial family is `JetBrainsMono Nerd Font`. An unavailable family uses SF
Mono, else Menlo, on macOS; Cascadia Mono, else Consolas, on Windows; and bundled
IBM Plex Mono on Linux, keeping the saved choice for when it is installed. Missing glyphs come from the named fallbacks in order,
then bundled IBM Plex Mono, then the bundled Symbols Nerd Font, then automatic
system fallbacks for other scripts and symbols; an empty fallback list uses only
the latter three. The symbols font draws Powerline and Nerd Font icons in a prompt
when the terminal font has none; its wide icons (a folder, say) extend into the
next cell, as in a Nerd Font, so prompts leave a space after them, and Powerline
separators are a little shorter than the row. The launch font stack resolves only
the families you name. Font files are memory-mapped rather than
copied. Linux discovery of the automatic fallbacks includes fontconfig's fonts,
including fonts installed through Nix. Fallback faces supply missing glyphs
without changing the primary font's grid metrics; install a suitable CJK font,
such as Noto Sans CJK, for Chinese, Japanese and Korean. `--font` and
`--font-fallback` take precedence over saved family choices at launch without
replacing them, until a family is chosen or the fallback list is changed in
Settings, which is then what the window draws; remove those flags from launchers
when you want Settings to control the family from the start. Help under the card
names a launch override and the stand-in for a family that isn't installed.
Family, style and metric preferences apply live to the grid, previews, sprites,
cursor, selection, find and mouse coordinates; only owned panes send new sizes,
with no ownership claim or split-layout change. Defaults preserve the existing
metrics and output. New values live under `terminal.font`; `font_family`,
`font_size` and `font_fallbacks` stay top-level. `terminal.font.style` still holds
`regular`, `italic`, `bold` or `bold_italic` and means what it did; a weight other
than Regular (400) or Bold (700) is saved beside it as `terminal.font.weight`, and
a chosen bold weight as `terminal.font.bold_weight`. Both keys are written only
when set, and an older client reading the file keeps the style. See [M2.6 checks and
limits](parity-2026-11/M2.6.md) and [font weights and live font
changes](parity-2026-11/font-weights.md).

A host's default shell (empty means the server user's login shell) is used for
every new session, tab and split this client creates on that host. New tabs and
splits start in the source pane's shell directory on that server: a new tab or
split uses the focused pane; a pane-menu split uses the pane it names. The client
asks the server for the shell's process directory, so no OSC 7 or local path
lookup is needed; a foreground editor's directory is not used. If the read is
unavailable or takes over one second, creation uses the server's default
directory. Rex falls back to its home directory if the inherited directory no
longer exists. New sessions keep their existing default.

## Integrations, notifications and sounds

Settings → Integrations installs, updates or removes Rex's skill and session hooks
for Claude Code, Codex, OpenCode, Pi and OMP on this machine with the local `rex
skill` command. OMP reads the shared `~/.agents/skills/rex` skill used by Codex,
OpenCode and Pi; it does not have a Rex session hook. `rex skill` has no OMP agent
yet, so until it does, OMP's row changes Pi's skill: installing or removing it for
one does the same for the other. Each agent's row shows its state as a chip
(Installed, Update available, Not installed, Not found, Conflict or Unreadable)
beside the actions that state allows, and a skill several agents share is noted
once under the list. **Check again** refreshes the list. Every change is
previewed with a dry run first, showing the operations, paths and agents
affected by that shared skill. "Let agents name sessions" is passed to
every setup explicitly.

Settings → Notifications holds the activity-in-tabs switch, per-kind desktop
notification switches, the mute rules and optional sounds. If the sound check
fails, **Unavailable** appears and **Play** is disabled. The sounds switch stays
usable. Reopen Notifications to check again. The desktop-service section checks
the platform's notification service on page open and offers **Send test
notification**. See [notification quality](parity-2026-11/M3.4-notification-quality.md).
On macOS it reports the bundle and permission state in macOS's own words; see
[the M11 record](parity-2026-11/M11-macos-notifications.md). Optional sounds are
described in [sounds](parity-2026-11/M3.4-sounds.md).

## Activity

Open **Show activity…** from Commands or click the toolbar's activity chip when
it is visible. Choose **Show activity by priority…** or **Show activity by
session…**, or press Tab while filtering the list, to switch views without
losing the filter or selected tab. The plain command and chip use the remembered
view. Filter by tab, session, host or state, then choose a row to show that tab.
Opening the list does not mark tabs seen; muted tabs are omitted.

An age such as `4m` measures a state this client watched begin. **`reported 4m`**
means the baseline report arrived four minutes ago, not that the state began
then. The state may be older. Unknown ages are omitted; only the open list
refreshes its elapsed labels, and those ages pause while the computer sleeps.
See [elapsed-time meaning](parity-2026-11/M3.2-elapsed-time.md).

The chip counts known, unmuted, out-of-sight tabs that need you or have errors.
**An absent chip is not an all-clear:** muted or hidden activity and events this
client never received remain unknown or undisplayed. Read failures and coverage
in progress appear in the list. Sidebar and switcher session rows show their
most pressing activity word. See [view ordering](parity-2026-11/M3.2-activity-by-session.md),
[chip display rules](parity-2026-11/M3.2-activity-chip.md),
[background coverage](parity-2026-11/M3.2-status-sweep.md) and
[session words](parity-2026-11/M3.2-session-words.md).
