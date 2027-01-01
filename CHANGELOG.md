# Changelog

## 1.0.0 - 2027-01-01

### Project cleanup

- Refactored the repository into a pure `rex-tui` project: removed the desktop
  GUI binary, Rune dependencies, desktop resources and upstream GUI tooling.
- Renamed the package and crate to `rex-tui` / `rex_tui`; configuration
  directories moved directly to `rex-tui` with no legacy migration.
- Replaced upstream documentation with TUI usage, configuration and development
  docs; retained protocol API compatibility records.
- Simplified CI and packaging to the Linux x86_64 TUI binary and GitHub Releases.

### TUI

- Added `/` filtering to the Forward panel with case-insensitive token matching,
  filtered actions and selection preservation.
- Added native Rex `rex forward` tunnel support (`-L`, `-R`, ssh-agent, list,
  close, takeover and refresh).
- Added tab drag reordering, sidebar polish, agent emoji tags, sidebar session
  navigation, top tab bar above panes, and inverse-video contrast fixes.
