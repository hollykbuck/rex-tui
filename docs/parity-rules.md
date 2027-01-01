# Parity rules

[PRODUCT.md](../PRODUCT.md) puts parity with the official Rex clients first: when
an official client ships a capability, Rex Rune offers it, or the closest
equivalent that suits a Linux desktop. This ledger records the rules that changed
when that principle was adopted on 2026-12-14, and the rules that did not.

- **Lift** (9 rules): the rule is gone and the capability is ordinary backlog.
  The exception is the one row marked Agreed in principle only, which keeps
  today's rule until its security review lands.
- **Soften** (14 rules): the default stays, and the capability may be offered as
  an option. The three rows marked Agreed in principle only keep today's rule
  until their security reviews land.
- **Keep firm** (13 rules): these protect something and are not open to parity
  arguments.

This is a statement of policy, not a list of features. The "Rex Rune today"
column says what `master` does, and a feature's pull request updates its row,
[PRODUCT.md](../PRODUCT.md), [DESIGN.md](../DESIGN.md) and the README when it
ships. Until then the documents
describe today's behaviour.

## Status words

| Status | Meaning |
| --- | --- |
| Built | Rex Rune has the capability. |
| Not built yet | Nothing rules it out. It is unscheduled unless an issue is named. |
| Agreed in principle only | It ships in its own pull request after a dedicated security review. Until that review lands, today's behaviour remains the rule and the code must not change. |
| Firm | The rule stands. |

## Agreed in principle only

Exactly four changes are agreed in principle only. Each one ships in its own pull
request after a dedicated security review, and none of them is approved to build
by this ledger.

| Change | Today's rule, which stays in force until its review lands |
| --- | --- |
| Opening `file:` links | `file:` links are refused. Only `http`, `https`, `ftp` and `mailto` links open. |
| Open on downloads | The client never opens a downloaded file. A saved row offers **Show in folder** and a copy-only drag. |
| More remote-control verbs | The remote allowed set stays as it is: eight view-only actions, tab mute and opening one `http` or `https` link. The pinned allowed-set test stays pinned. |
| Broader client port forwarding | Only a person in Listening ports may start a managed SSH forward ([#421](https://github.com/shuv1337/rex-rune/issues/421)). No automatic link forwarding, remote requests or arbitrary targets. |

A pull request that touches one of these four without its review is out of
policy, whatever else it does.

## Lift

The rule goes. The capability gets built when it is scheduled. The one row marked
Agreed in principle only (broader client port forwarding) is different: today's rule
stays in force until its security review lands.

| Rule as it was | Official clients | Rex Rune today | Status |
| --- | --- | --- | --- |
| The cursor never blinks. | Mac: "Cursor blink speed can be configured" (11 Sept 2026). iOS: a blink speed, stopped by the system's Prefer Non-Blinking Cursor setting (28 Oct 2026). Windows: Blink speed with System, Fast, Normal, Slow and Custom, plus a Blink interval (5 Dec 2026). | Settings → Terminal → Cursor → **Blink speed**: Off (the default), Slow, Normal, Fast or Custom. It stops under the system's reduced-motion setting, and a program that asks for a steady cursor keeps it unless **Force style** is on. | Built ([#362](https://github.com/shuv1337/rex-rune/issues/362), [#377](https://github.com/shuv1337/rex-rune/issues/377), [#50](https://github.com/shuv1337/rex-rune/issues/50)) |
| Font family and fallback changes need a restart. | Mac: fonts installed or removed while Rex runs "reach open terminals without a relaunch" (29 Oct 2026). Windows: "Changes to fallback fonts now take effect" (7 Dec 2026). | A terminal font or fallback list chosen in Settings is drawn at once in every open terminal of the window, as size, weight and metric changes are. A pane this client sizes is told its new rows and columns. Another open window keeps its fonts until it is reopened, and a font installed or removed while the client runs is not picked up. | Built: font and fallback changes in Settings apply without a relaunch ([#358](https://github.com/shuv1337/rex-rune/issues/358)) |
| Font style offers only Regular, Italic, Bold and Bold Italic. | Mac: Bold face, Italic face and Bold italic face menus (2 Dec 2026). Windows: bold is 300 heavier than the font weight, "like on Mac", and Force bold and italic styles (9 Dec 2026). | **Font weight** lists the weights the terminal font has, with **Italic** as a switch. **Bold weight** is Automatic (300 heavier than ordinary text, at the font's nearest heavier weight, at most 900) or one of the font's weights. **Render bold and italic** is one choice of Both, Bold only, Italic only or Neither. There is no separate choice of italic or bold italic face. | Built: font weights, and a bold weight that is 300 heavier by default or chosen ([#358](https://github.com/shuv1337/rex-rune/issues/358)) |
| No toolbar rail: the toolbar is one row at the top. | Mac: Toolbar layout with Above, Left Side and Right Side (November inventory) and Below (19 Nov 2026). Windows: tabs above, below or at a side. | One toolbar row at the top, with Always show, Show on hover and Hidden. Tabs can move into the sidebar. | Not built yet |
| The client never forwards a port. | Mac: a localhost link in a remote terminal opens through a port forward (16 Nov 2026). iOS: the same (25 Nov 2026), and Close Port Forward lists running forwards (11 Dec 2026). Server: `rex forward` forwards TCP ports through a Rex server, and on 1.0.2-preview.3 `rex open` asks the app to forward a sign-in port (10 Dec 2026). | Open for Unix-socket hosts. For SSH hosts, copy a command or explicitly forward a compatible listener between IPv4 loopback addresses in Listening ports. | [Managed SSH forwards](parity-2026-11/listening-ports.md#managed-ssh-forwards) only. Broader forwarding is agreed in principle only. |
| Move a pane to a new tab is unsupported. | Windows: Move Pane to New Tab and Move Tab to Next or Previous Session, on Rex Server 1.0.2-preview.3 (11 Dec 2026). | A pane can move to an existing tab. [Through API 41 (`1.0.2-preview.3`)](server-api41.md), Rex has no request to move an existing pane to a new tab. | Not built yet ([#44](https://github.com/shuv1337/rex-rune/issues/44)) |
| Undo close lasts a fixed time. | A time limit from Off to 5 minutes: Mac (5 Dec 2026), Windows (11 Dec 2026). | Settings → Interface → Closing → **Undo Close time limit**: Off, 30 seconds, 1 minute (the default), 2 minutes or 5 minutes, on Rex servers at API 33 or later; API 20 to 32 servers hold a close for their own minute unless the limit is Off. A close that skipped its question under **If a program is running** is held for 10 minutes whatever the limit. | Built |
| "Out of scope for now" refused complete Kitty graphics and distribution packages. | Mac: full Kitty graphics, animation included (22 Oct 2026). Rex's `install.sh` installs through dnf, zypper, apk and pacman. | Static Kitty graphics. Animated ones are not implemented. Packages: `.deb`, `.rpm`, pacman and Nix. | Packages: Built, including RPM ([#251](https://github.com/shuv1337/rex-rune/issues/251)). Complete Kitty graphics: Not built yet |
| Shell icon theming is deferred. | Mac: shell icons can use the theme's colours or accent (20 Oct 2026). Windows: Shell icon theme (28 Nov 2026). | Tab icon count and colour settings. No shell icon theme. | Not built yet |

## Soften

The default stays. The capability may be offered as an option that is off by
default, sits behind a confirmation, or is shaped differently. The three rows
marked Agreed in principle only (Open on downloads, `file:` links and more
remote-control verbs) keep today's rule until their security reviews land.

| Rule as it was | Official clients | Rex Rune today | Status |
| --- | --- | --- | --- |
| The client never recolours terminal output. | Mac: Improve text contrast, on by default, and Force theme palette for text (17 Sept 2026). iOS: the same two (30 Oct 2026) and Bold Text Uses Bright Colors (11 Dec 2026). Mac: Content opacity for inactive panes, starting at 70% (2 Dec 2026). Terminals dim while searching (Mac, November inventory) and while reconnecting (iOS, 3 Dec 2026). | Four local display choices exist: the default background drawn in the chrome's ground colour, **Keep program backgrounds**, the **Fade inactive panes** veil and selection colours. Minimum contrast, bright bold and a forced palette do not exist. | Not built yet (new display options) |
| Terminal content never animates. | iOS: Smooth Movement glides the cursor between cells unless Reduce Motion is on, and Cursor Shader (11 Dec 2026). Smooth scrolling: Mac and iOS (27 Oct 2026), on by default on iOS since 2 Dec 2026. Mac: a copy animation (mentioned on 27 Oct 2026). | Cells and pane geometry never tween. The cursor can blink (**Blink speed**, off by default) and does not glide, scrollback moves by lines and a copy shows no flash. | Cursor blink: Built ([#362](https://github.com/shuv1337/rex-rune/issues/362), [#377](https://github.com/shuv1337/rex-rune/issues/377)). Cursor glide, smooth scrolling and a copy flash: Not built yet |
| The terminal is never dimmed while it is searched. | Mac dims the terminal around the match (November inventory). | Not dimmed. Matches are an accent overlay. | Not built yet |
| The client never changes split geometry on its own: no Autobalance. | Autobalance Splits on Mac (5 Oct 2026, on by default since 16 Oct 2026) and Windows, with a notice when it evens out a split that asked for its own ratio (8 Dec 2026). | An explicit balance action (`pane.balance`) and a double-click on a divider. Nothing automatic. | Not built yet |
| Tabs have no close button. | Mac: a close button on tabs (November inventory; the changelog mentions it on 30 Oct 2026). | No close button. A tab closes from its menu or a middle-click. `Ctrl Shift W` normally closes the focused pane of a split, and the tab when it has one pane. A split with no focused pane to close falls back to the whole tab, behind its confirmation. | Not built yet |
| Downloads are never opened. | Mac: ⌘-click on a file link from another host downloads a copy and opens it in its default app (12 Nov 2026). Windows: a `file://` link in a remote terminal downloads the file and opens it, and files that could run code ask first (3 Dec 2026). iOS: a downloaded file opens in Quick Look (25 Nov 2026). | Never opened. **Show in folder** only. | Agreed in principle only: ships in its own pull request after a dedicated security review |
| `file:` links are refused. | Windows: Ctrl+click on a local `file://` link opens it, and files that could run code are shown in File Explorer instead (8 Dec 2026). Remote ones download first, as in the row above. | Refused, in the terminal and for `rex open`. `rex open <file>` is not built yet ([#381](https://github.com/shuv1337/rex-rune/issues/381)) and depends on this review. | Agreed in principle only: ships in its own pull request after a dedicated security review |
| Remote control runs only view changes and tab mute. | Windows: with Remote Control on, `rex do` can mute a tab, mark a tab or pane read or unread, connect or disconnect a host, switch to light or dark mode, import a theme file and check for or install updates (25 Nov 2026), and open a link (3 Dec 2026). | Eight view-only actions, tab mute and opening one `http` or `https` link, per saved host, off by default. | Agreed in principle only: ships in its own pull request after a dedicated security review |
| Bindings and actions come from the focused session's host. | Rex's [Lua reference](https://www.superlogical.com/rex/docs/reference/lua.md): "Rex for Mac and Rex for Windows run every action from its own bundled server's configuration file, on the local client." | While Rex Rune is connected to a Rex server on this computer, that server's config is layered over the keymap of sessions on other hosts: its shortcuts, unbindings and key modes apply there, above the host's own config. It is on by default, with a switch in Settings → Shortcuts, and Rex Rune never starts that server. Its custom actions run there too, on this computer's server with that host named as `server`, their calls relayed over this client's own connection to the host under a short pinned refusal list, and Commands lists them under This computer. Commands offers Reload config and Copy config file path for this computer's server as well as the host's, each naming whose config it acts on. Its Lua function bindings are skipped for those sessions, since Rex's `client.key` reaches only the session's server. | Built ([#379](https://github.com/shuv1337/rex-rune/issues/379)): shortcuts, unbindings, key modes, custom actions, and Reload and Copy config file path for both servers. Lua function bindings are a known limit of Rex's API, not planned work |
| Ligatures are off by default. | On unless turned off with a Ligatures setting: Mac (9 Oct 2026), Windows (23 Nov 2026). | An opt-in **Ligatures** switch since 0.19.0. The default stays off for now and will be looked at again. | Built (as an option) |
| OSC 52 clipboard reads are never answered. | Mac 1.0.1: programs asking to read the clipboard ask first, with a **Clipboard read access** setting under Settings → Terminal → Permissions. | Settings → Terminal → Permissions → **Clipboard read access** (`terminal.clipboard_read`): **Ask** (default, safe-default Deny modal with client-owned attribution, 300 ms Allow guard, 10 s cooldown and 30 s auto-dismiss), **Allow** (per-pane rate-limited) or **Deny**. Live post-snapshot 7-bit queries on the focused, owned pane only, with 1 MiB cap, PRIMARY (`p`) isolation, TOCTOU re-checks and zero remote-control access. | Built ([#488](https://github.com/shuv1337/rex-rune/issues/488)) |
| Tab stepping within a session does not wrap or cross sessions. | Windows: Next Tab, Previous Tab and Go to Tab move between sessions when tabs are in the sidebar (10 Dec 2026). | `Ctrl PageUp` and `Ctrl PageDown` stay in the session and do not wrap. `Ctrl Tab` crosses sessions and hosts. | Not built yet (as an option) |
| One window per process, with no tear-off. | Mac: New Window (by 11 Sept 2026), pulling a tab into its own window (by 15 Oct 2026) and a quick terminal (an experiment on 27 Nov 2026, for everyone on 3 Dec 2026). Windows: tear-off tabs (2 Dec 2026) and a tray icon. | One window per process. | Not built yet |
| Stable releases only. | Mac: an update channel setting (24 Nov 2026), with Stable added as a choice for the app and the server on 3 Dec 2026. Its server can also be a signed Snapshot or Preview build (24 Nov 2026). | One stable channel. | Not built yet. Nothing changes until Rex Rune publishes previews |
| No web client. | Rex servers keep a Web Client Origins allow-list (Mac, 8 Dec 2026). | Native only. | Not built yet ([#354](https://github.com/shuv1337/rex-rune/issues/354)) |

## Keep firm

These rules protect something. Parity does not argue against them, and a change
to one needs the owner's decision, not a feature request.

| # | Rule | What it protects | Official clients | Status |
| --- | --- | --- | --- | --- |
| K1 | Attaching never starts, stops or reconfigures a server, and never creates or destroys a session. Only explicit actions do. **Start personal server…**, **Install Rex on this host…**, **Stop server…**, turning built-in Tailscale off and signing out of it ask for confirmation first. Turning built-in Tailscale on, changing its member access, asking for a sign-in link and **Reload config** are sent as soon as they are chosen. A server that its owner set up for socket activation can start when the client connects to its socket. | Other people's machines and shared servers. Rex Rune bundles no server, so it has none of its own to manage. | Rex for Mac and Rex for Windows bundle their own server. Rex for iOS has none (Rex's Lua reference). That is a different product shape, not a feature gap. | Firm |
| K2 | The server owns terminal content and split geometry. The client never invents layout, and its local display options never change what the server or another client sees. | Several clients on one session. | The same model. | Firm |
| K3 | Failed input is never queued or replayed. A transport failure pauses input. | A delayed keystroke in a shell can do damage. | Not contradicted. | Firm |
| K4 | A window takes size ownership of a pane in two ways only. An ordinary window with focus claims every pane of the tab it is showing, minimized and zoom-hidden ones included, each pane once per focus period; returning to a tab it already claimed in that period claims nothing again. And a key press, mouse press or paste sent to a pane takes that pane. Selecting, copying, scrolling, key releases, pointer motion and wheel turns never claim a pane, and a window without focus does not claim the panes it shows. An experimental workspace slot asks only for its visible panes that have no owner. | Another client's terminal size. | Not contradicted. | Firm |
| K5 | SSH uses strict host-key checking. A changed key is refused. | The connection, against a machine in the middle. | The same. | Firm |
| K6 | Script prompts carry client-owned attribution, never spoof a local dialog and never leak input to a terminal. | A remote script asking for a secret. | Not contradicted. | Firm |
| K7 | Remote control is off by default, consent is per saved host, and every state change is announced. | Another machine driving this one. | One global switch; its default is not verified. Here the set of verbs may widen after its review, and the gate stays. | Firm |
| K8 | A download is never overwritten, never run and never made executable by the client, and another client cannot start one. | Files arriving from remote machines. | They ask before opening files that could run code. | Firm |
| K9 | Only signed releases update the app. Package-managed and source builds never self-update. The root helper takes a version and nothing else. | The update path, including root. | Signed updates. | Firm |
| K10 | The cell grid stays exact: no kerning, ligatures only where they fit the grid, and text rendering never tweens. | Alignment of full-screen programs, and the colour bleed fixed in [#242](https://github.com/shuv1337/rex-rune/issues/242). | No official client has a kerning setting. | Firm |
| K11 | Destructive actions name their target and default to **Keep running**, within the mode chosen under **Ask before closing**. | Running programs. | Similar confirmations. | Firm |
| K12 | Links open on Ctrl+click, never on a plain click, and the tooltip shows the real target. | Selection, and misleading link text. | Windows uses Ctrl+click too. | Firm |
| K13 | The README documents only what is implemented and checked. No illustrative state is shown as real. | Trust in what the project says. | Not applicable. | Firm |

## Where the official column comes from

- Superlogical's public [Rex changelog](https://www.superlogical.com/rex/changelog),
  read on 2026-12-14 with entries through 11 Dec 2026. Dates in the tables are
  that page's dates. A date is the entry that says it, not always the first release
  to have it.
- Rex's public [Lua reference](https://www.superlogical.com/rex/docs/reference/lua.md),
  for the rows that cite it.
- "November inventory" means the inventory of Rex Beta for macOS in
  [parity-2026-11](parity-2026-11/README.md), assembled on 2026-11-11.

Nobody ran the official apps for this ledger, so defaults and details are what
those sources say and may have changed since. A row that turns out to be wrong
gets corrected here.

Rex Rune is not affiliated with, endorsed by or supported by Superlogical or the
Rex authors. Adopting what Superlogical ships does not make this project a
channel to them.

## Changing this ledger

- A feature's pull request changes its row to Built and updates the documents
  that describe behaviour.
- A rule moves out of Keep firm only by the owner's decision.
- A departure from the official clients is written down here with its reason.
- The November gap report keeps its history. Its owner decisions D6, D8 and both
  rows numbered D10 are marked as superseded by this ledger.
