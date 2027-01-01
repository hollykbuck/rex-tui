# Docs

What is in this folder, one line per document or subfolder.

## Using Rex Rune

- [install.md](install.md): Linux packages, the signed installer, signature verification, desktop launcher and uninstall.
- [building.md](building.md): requirements, Linux/macOS/Windows builds, development commands, scripts and vendored patches.
- [configuration.md](configuration.md): command-line options, preference files, Settings pages, themes, fonts and notifications.
- [shortcuts.md](shortcuts.md): default keys, macOS keys, shortcut-file layers, Rex action compatibility and remote control.
- [session-links.md](session-links.md): `rex://session` links to a session or tab, Copy session link and Copy tab link, and how a link reaches an open window.
- [hosts.md](hosts.md): tailnet discovery, manual endpoints, SSH forwarding and the opt-in personal-server setup.
- [terminal.md](terminal.md): terminal rendering, search, selection, links, OSC 52 clipboard behaviour and uploads.
- [downloads.md](downloads.md): API 13 file downloads, destinations, limits, cleanup and known limits.
- [accessibility.md](accessibility.md): the AT-SPI tree, what it exposes and its known gaps.
- [window-buttons.md](window-buttons.md): the Linux window buttons that follow the desktop's button layout, why Rex keeps its own frame, and how it was checked.
- [legacy-rex-linux.md](legacy-rex-linux.md): the Rex Linux rename, update routes, moved settings and retained names.

## Installing and updating

- [nix.md](nix.md): the Linux Nix flake, its package, development shell and checks for `x86_64-linux` and `aarch64-linux`.
- [self-updates.md](self-updates.md): how Settings → Updates installs an update, for install.sh/tarball installs and, separately, pacman installs.
- [install-script-review.md](install-script-review.md): the independent supply-chain review of the installer from 2026-11-10 (PST) and the findings applied from it.

## Publishing releases

- [releases.md](releases.md): how `.github/workflows/release.yml` builds, checks and signs a binary release, and the release sequence to follow.
- [auto-update-operator-walkthrough.md](auto-update-operator-walkthrough.md): the order of work for whoever runs Rex Rune releases and update channels, with `releases.md` as the reference for signing.

## Server compatibility

- [server-preview14.md](server-preview14.md): compatibility with Rex server preview.14, verified on 2026-11-09 (PST) for 0.4.1, which advertises API revisions 10–12.
- [server-api13.md](server-api13.md): compatibility with Rex API 13, verified on 2026-11-10 (PST), from which the client advertises API revisions 10–13.
- [server-api41.md](server-api41.md): API 38-41, Program Resume paths, device policy, audio and the pane move check on `1.0.2-preview.3`.
- [server-api64.md](server-api64.md): API 42-64, terminal-UI plugin blocks (file browser and viewer), block availability and plugin metadata on `1.1.0-preview.2`.
- [server-api37.md](server-api37.md): API revisions 0-37, Undo Close durations, terminal input, block event details, layer IDs, and partial format on `1.0.2-preview.1`.
- [server-api28.md](server-api28.md): API revisions 0-31 and the tunnel, pairing, and Program Resume changes on `0.1.0-snapshot.2870`.
- [server-api27.md](server-api27.md): API revisions 0-27, creation keys, and Program Resume additions on `0.1.0-snapshot.2714`.
- [server-api24.md](server-api24.md): API 0-9 compatibility and the original Program Resume contract on `0.1.0-snapshot.2670`.
- [server-api21.md](server-api21.md): historical API 21 compatibility, dual zoom, the initial `rex.ui` prompt refusal, `event_dropped` recovery and ID-reuse cleanup.

## Verification records

- [0.4.2-verification.md](0.4.2-verification.md): how the 0.4.2 changes, listener discovery (#13) and opt-in SSH setup (#11), were verified.
- [0.5.2-verification.md](0.5.2-verification.md): verification of the `v0.5.2` release candidate on 2026-11-10 (PST), with the changes and reviews behind it.
- [readme-captures.md](readme-captures.md): where the README images came from (native X11 captures with real fonts of 0.7.4) and what each one shows.

## Plans and design

- [plans/](plans/): plans and design notes for particular pieces of work (the roadmap from 0.5.2, Remote control, Update now for pacman installs, the cross-platform study and the M2.7 toolbar visibility slice), each stating its own status.
- [design/](design/): the proposed, unimplemented design for consent and the host boundary in the cross-server relay (`client_call_requested`, issue #20).

## Parity analysis

- [parity-rules.md](parity-rules.md): the ledger behind the parity principle in `PRODUCT.md`: the rules lifted or softened on 2026-12-14, the 13 that stay firm, what official clients ship, what Rex Rune does today, and the four changes that wait for a security review.
- [parity-2026-11/](parity-2026-11/): the November 2026 comparison of Rex Linux 0.6.0 with Rex Beta 0.1.0 for macOS, starting from its gap report, with the implementation records that followed it.

## Process

- [fork-harvest-2026-11.md](fork-harvest-2026-11.md): the November 2026 survey of every fork and branch of the repository and the verdict on each change found there.

Images: screenshots live in `docs/images/`, `docs/screenshots/` and `docs/parity-2026-11/images/`, and `screenshot.png`, `ssh-setup.png` and `ssh-setup-error.png` sit in this folder; `docs/images/readme-captures.json` records the README captures' source, sizes and hashes.
