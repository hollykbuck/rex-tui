# Revision-11 keymap contract

Captured through `src/bin/probe.rs` from Rex
`0.0.1793910724-g2e71f8` (API 11). `response.json` is the full,
unmodified `client.keymap` result, including the throwaway config path and
process ID. No daily socket or tailnet host was used.

The fixture was captured against a private foreground Rex server with its own
Unix socket, config and state directory and restore disabled. Each capture
changes the config path and instance ID; the config hash and keymap contents
stay stable.

## Observations used by Phase 6

- Standard modifier order is `ctrl+alt+shift+cmd`; `WIN` canonicalizes to
  `cmd`, not `super`. `super`, `meta` and `command` also become `cmd`;
  `opt` becomes `alt` (`option` is an alias too). Named keys are lowercase.
- Physical codes retain W3C case: `ctrl+[KeyT]`.
- `ctrl++` survives verbatim. So does an unknown spelling
  (`ctrl+FutureKey`); preserving a spelling does not imply it is parseable.
- Try order is reverse binding order within each layer, then descending
  layer precedence. Same-key bindings are retained, not overwritten.
- Lua functions become `client.key.forward`, including sequences. Their
  returned `keys` must be used verbatim as `client.key.prefix`.
- File removal and client removal both remove exact keys from lower layers.
- An unavailable Mac-only action remains in the result and has a diagnostic.
  It is not a server action.
- A sequence hiding a default produces a diagnostic about the losing default;
  it does not remove it. A key hiding a sequence reports `cannot start` and
  names the winning action. Diagnostic source is essential to notice policy.
- `nivox-defaults.json` is the complete 29-entry default list from Andrea Zito
  (nivox), `8037d78`, retained as an import regression fixture.

This fixture supports the implementation informed by Andrea Zito (nivox)'s
`8037d78` shortcut work; it records Rex's protocol rather than the fork's
client-local resolution.
