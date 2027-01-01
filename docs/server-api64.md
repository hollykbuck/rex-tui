# Rex Server API 42 through 64 compatibility

Rex Rune offers API **0 through 64**. Each connection uses the revision
chosen in WELCOME, even when `server.version` reports a higher ceiling.
[API 38-41](server-api41.md) covers the previous range.

## Server and catalog

The disposable server reported `1.1.0-preview.2`, commit
`be7e4dfeaaa349aba882553a7f6ea50d7ee983e2`, `linux_amd64`, `dirty: false`,
built Dec 21, 2026 at 20:13:02 UTC, API revision 64.

| File | SHA-256 |
| --- | --- |
| `rex` | `a7d4dc5e981559cbef7ec544705bc9c7fdfde58f20ede385b65b429fcdb3d371` |
| `help.json` | `037642237f8273156fdb2ce72ffa3f15341b0211a5c30e2a23200fc125db30ca` |
| `version.json` | `050668082a938c740806ebaaa64392f51d4f0e58503da80531c34c76f85a1894` |

`vendor/rexrs/codegen/help.json` is `rex api list --json`, byte-identical
to this server's `/api/help`. `version.json` is `rex api call server.version`.
Both came from the private Unix endpoint with `--autostart=false -S <endpoint>`.
Regenerate from those files with `python3 codegen/generate.py` in
`vendor/rexrs`. The catalog grew from 409,725 to 467,468 bytes. Two control
methods were added (`server.plugin_restart`, `session.open_items`) and one
block creator (`com.superlogical.viewer`) joined the five existing creators.

## Wire changes since API 41

The catalog and generated types show these additions through API 64; the
server translates older revisions, so Rex Rune keeps its existing revision gates
and only uses the new behavior where it is available.

| Area | Change | Rex Rune |
| --- | --- | --- |
| Block metadata | `session::Block` and `session::LayerBlock` gain `host`, `availability`, `ui`, `drag` and `drop`. Availability carries `state`, `reason`, optional `message` and `retry_at`. | The SDK decodes them. A view block is rendered as a terminal when `ui` lists `"terminal"`, falling back to the terminal creator when `ui` is empty. The pane explains a block with no supported interface or one that is down. |
| Block creators | Creators gain `plugin` and `availability`; `block_creator.list` gains `generation` and `block_creators_changed`; unavailable creators refuse new blocks with `block_unavailable`. A new `com.superlogical.viewer` creator offers the `file` flavor. | Generated types only. |
| Availability changes | The session event `block_availability_changed` carries `block_id` and the new `availability`, left out once the block is back. | The session's view is read again. See [Availability](#availability). |
| Server status and plugins | `server.status`, `session.status` and `session.bootstrap.server_status` gain plugin process details (`plugins`, `plugins_generation`, `network_plugins`). `server.plugin_restart` restarts a named plugin. Device policy gains `network_plugins` (servers older than API revision 57 omit it; from 57 listeners may also be turned off while running). | Generated types only. |
| Opening items | `session.open_items` opens files, URLs or blocks in a flavor, optionally at an index, with an opener, direction and creation key. `com.superlogical.viewer.file` opens typed items; `com.superlogical.viewer.open` reports `declined` or refuses with `refused`. | Generated types only. The client still opens panes through its existing creation path; items opened from a browser block arrive as ordinary runtime blocks. |
| Drag and drop | File browser and viewer blocks gain drag/drop methods, and `com.superlogical.terminal.drop` accepts dropped items at a cell position. | Generated types only; not wired into the v1 pane UI. |
| Data channel | `data.connect` accepts a `channel_nonce`. | Generated types only; existing channel resume is unchanged. |
| Block calls | `block.method` accepts standard terminal-renderer short names (`resize`, `set_theme`, `reset`, `clear`) on plugin blocks that present the terminal UI, and terminal input accepts ordered paste/key `parts`. | Rex Rune routes those standard methods through `block.method` for plugin blocks and keeps the terminal creator's full method names for its own blocks. |

## Terminal-UI plugin blocks

The live probe created a `com.superlogical.fs.browser` block and several
`com.superlogical.viewer.file` blocks (text, CSV, JSON, binary hex and PNG).
All reported `ui: ["terminal"]`. They received `data.connect` with
`data_ref_id: "terminal"` and were drawn in the same kind of pane as the shell.

The terminal creator's full method names are **not** callable on plugin
blocks: `com.superlogical.terminal.resize` and
`com.superlogical.terminal.set_theme` returned `rpc_status=409` (`conflict`).
The same operations succeeded through `block.method` with the short method
names `resize`, `set_theme`, `reset`, `clear` (and `size` returned the resized
dimensions). Rex Rune's `terminal_request` helper therefore sends the terminal
creator's full name for `com.superlogical.terminal` blocks and `block.method`
for plugin blocks.

Classification is intentionally narrow:

- a non-empty `ui` containing `"terminal"` renders as a terminal;
- a non-empty `ui` without `"terminal"` (including only unknown kinds) is an
  unsupported interface, and the pane says so;
- an empty or absent `ui` falls back to `creator_name == "com.superlogical.terminal"`,
  preserving servers older than API 64;
- everything that belongs to a real terminal asks for the creator
  `com.superlogical.terminal` instead, never for `ui`.

### Limited to Rex's own terminals

These never apply to a plugin block, whatever its `ui` says:

- **OSC 52 clipboard reads.** A plugin's query is dropped under every setting of
  Clipboard read access, Allow included. It is refused where the stream is read,
  again before the app reads the clipboard or asks, and again in the host worker
  before each `com.superlogical.terminal.write`.
- Uploads (dropped or pasted files), Download file, Insert path, Go to directory
  and Program resume. The rows are disabled and the shortcuts say why.
- Local echo, activity, listening ports and terminal titles.
- What the server says about themes. If a plugin refuses `set_theme`, only that
  block goes without; the host's terminals keep theirs.

Copy, Paste, Select all, Clear, Reset, Reconnect, Zoom, Split, Rename, Copy pane
ID and Close work on plugin blocks. Copy copies this client's own selection.
Reconnect is disabled while the block has an `availability`. A new terminal opened
from a plugin block, or from one that is down, starts in the server's default
directory: the source block is not asked for one.

**Known limit.** A copy a plugin makes itself (`clipboard_written` or
`selection_copied` from another creator) does not reach this computer's
clipboard yet. Select the text and copy it here instead.

## Availability

Rex leaves `availability` out while a block is available. Otherwise `state` is
`starting` (Rex holds calls until the block is up) or `unavailable` (calls fail
with `block_unavailable`), and any other word means `unavailable`.

While a block has an `availability`, Rex Rune:

- shows "Starting block" or "Block unavailable" with the server's `message`, or
  its `reason`, on one line of at most 200 characters without control or
  direction characters;
- opens no stream and sends the block no ticket request, claim, size, theme,
  Reset, Clear or input;
- keeps a stream that is already open, with input paused and no Retry, because
  Retry would drop a stream that may still be good.

`starting` holds calls too. The host connection waits for the answer to several
of them, and one that takes eight seconds ends the connection for every pane.

When the view leaves `availability` out again, a pane without a stream connects
at once, and the block's size and theme are sent again, since the program behind
it may be a new one. Input is never replayed.

## TUI

`rex-tui` uses the same classification and connection gates. It draws a terminal-UI plugin
block in an ordinary pane, shows `Starting block…`, `Block unavailable` (with the server's
availability detail) or `Unsupported interface` when a pane has no stream yet, and overlays a
one-line availability banner over an already-open frame. While a block is starting, down or
unsupported, the TUI sends no keyboard, paste or mouse input and claims no pane size; it sends
the size again once the block is available. It never answers OSC 52 clipboard reads.

## Live verification

Fred Reimer ([@freimer](https://github.com/freimer)) checked the original
branch against the disposable preview.2 server (API 64). It:

- rendered a file browser and opened `sample.csv` from it with keyboard
  selection, producing a new viewer block in the same window;
- rendered text, CSV table, JSON tree, binary hex and a 2×2 PNG viewer
  through the terminal stream (Kitty graphics for the image);
- sent controller resize and theme declarations to plugin blocks via
  `block.method` and confirmed the block's `size` changed;
- drove the browser (`r`/`R`, `shift+r`, arrows) and toggled a viewer's hex
  mode (`x`) through ordinary pane input;
- kept the existing shell pane working for input and output.

`rex capture` on a freshly created plugin terminal block is blank until a
resize starts the plugin's renderer, as with any terminal program that has
not drawn yet.

The SDK tests cover the API 64 additions in
`vendor/rexrs/tests/api_64.rs`. `src/connection/block_ui_tests.rs` (mock
servers) and `src/app/block_ui_tests.rs` and `src/app/clipboard_read_tests.rs`
(headless UI) cover classification, routing, the limits above, availability and
recovery.

`scripts/api-compat-private.py` checks each revision on a private server:

```sh
cargo build --locked --no-default-features --example api_compat_probe
python3 scripts/api-compat-private.py --max-revision 64 --rex "$preview" \
  --probe target/debug/examples/api_compat_probe
```

It passed on 1.1.0-preview.2 (`be7e4dfe`, API 64) and on
1.1.0-snapshot.3784 (API 69) at revisions 0, 1, 3, 4, 7, 8, 9 and 24 through 64.
Two answers at older negotiated revisions differ from servers up to API 41: a call
to another creator's block gets `conflict` before the revision is checked, and
`com.superlogical.terminal.input` is accepted below revision 35. The client relies
on neither.
