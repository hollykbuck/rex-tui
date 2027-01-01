# Installing Rex Rune

Rex Rune is a desktop client, not a Rex server. Every install method here installs
only the `rex-rune` client binary, its `.desktop` launcher and icons. It never
installs, replaces or shadows the `rex` server.

Stable binary releases are Linux-only, for **x86_64** (amd64) and **aarch64**
(arm64). The current release is **0.22.2**. macOS and Windows are source builds:
see [Building and development](building.md#macos) and
[Building and development](building.md#windows).

On distributions where `/bin` is a symlink to `/usr/bin` (`usrmerge`),
`which -a rex` can list both `/usr/bin/rex` and `/bin/rex`; that is one file, not
a second server.

## Arch Linux and Omarchy (pacman)

The package is signed; trust the key and add the repository before installing.

1. Download the archive key and check its primary fingerprint against the value
   committed in [`packaging/keys/README.md`](../packaging/keys/README.md):

   ```sh
   curl --proto '=https' --tlsv1.2 -fsSLo rex-linux-archive-key.asc https://pkg.shuv.dev/rex-linux-archive-key.asc
   gpg --show-keys --with-colons rex-linux-archive-key.asc | awk -F: '/^fpr:/ {print $10; exit}'
   ```

   The command must print
   `4BC4B85F4AF37FA0D834B0B52B192F3817340BAB`. A different value means the
   download is not the repository key; stop and do not trust it.

2. Add the key to pacman's keyring and verify the full fingerprint again:

   ```sh
   sudo pacman-key --init
   sudo pacman-key --add rex-linux-archive-key.asc
   sudo pacman-key --finger 4BC4B85F4AF37FA0D834B0B52B192F3817340BAB
   ```

3. Locally sign that key. Signing the full primary fingerprint, not a short ID,
   is what makes pacman trust the repository's packages and database:

   ```sh
   sudo pacman-key --lsign-key 4BC4B85F4AF37FA0D834B0B52B192F3817340BAB
   ```

4. Add the repository once to `/etc/pacman.conf`. Keep the literal `$arch`:

   ```ini
   [rex-linux]
   SigLevel = Required DatabaseRequired
   Server = https://pkg.shuv.dev/arch/$arch
   ```

   The section is still named `[rex-linux]` so existing `pacman.conf` files keep
   working.

5. Refresh the databases and install:

   ```sh
   sudo pacman -Syu rex-rune-bin
   ```

Package and database signatures are mandatory: keep `SigLevel = Required`. Future
upgrades use `sudo pacman -Syu` without an AUR helper; on Omarchy, `omarchy
update` updates Rex Rune with the rest of the system. After installing,
`command -v rex-rune` should print `/usr/bin/rex-rune`, `pacman -Qi rex-rune-bin`
should say `Validated By : Signature`, and `/usr/share/rex-rune/channel` should
contain `channel=pacman`.

A `rex-linux-bin` install needs no change to `pacman.conf`: its next
`sudo pacman -Syu` asks to replace it with `rex-rune-bin`. See
[Renamed from Rex Linux](legacy-rex-linux.md).

## Signed RPM repository

Use dnf on Fedora or Enterprise Linux 10, or zypper on openSUSE Tumbleweed
or Leap 16. The [package site](https://pkg.shuv.dev/) lists both repository
files once the first release with RPMs is deployed. If the links are missing,
wait for publication before setting up the repository.

The packages require **glibc 2.39 or newer**. RHEL 9, AlmaLinux 9, Rocky
Linux 9 and Leap 15.6 can verify the signatures but have older glibc. On RHEL 10 you
need the full desktop library repositories. The Red Hat UBI 10 repositories
alone lack `xdg-utils` and `libxkbcommon-x11`.

First download the archive certificate and compare its primary fingerprint
with [the committed key record](../packaging/keys/README.md).

```sh
curl -fsSLo rex-linux-archive-key.asc https://pkg.shuv.dev/rex-linux-archive-key.asc
gpg --show-keys --with-colons rex-linux-archive-key.asc | awk -F: '/^fpr:/ {print $10; exit}'
```

Continue only if it prints `4BC4B85F4AF37FA0D834B0B52B192F3817340BAB`.
The key retains the project's former name. Importing it trusts the key for
RPM packages system-wide. dnf may ask separately about the metadata key.
Check the fingerprint again before accepting. Some versions display the
signing subkey, `55B8D5A1BB0A48B766F0323FB588FF9861CADE75`.

```sh
sudo rpm --import rex-linux-archive-key.asc
```

**Fedora, RHEL 10, AlmaLinux 10 and Rocky Linux 10**

```sh
curl -fsSLo rex-rune.repo https://pkg.shuv.dev/rpm/dnf/rex-rune.repo
sudo install -m 0644 rex-rune.repo /etc/yum.repos.d/rex-rune.repo
sudo dnf install rex-rune
rex-rune --version
```

**openSUSE Tumbleweed and Leap 16**

```sh
curl -fsSLo rex-rune.repo https://pkg.shuv.dev/rpm/zypper/rex-rune.repo
sudo zypper ar "$PWD/rex-rune.repo"
sudo zypper refresh rex-rune
sudo zypper install rex-rune
rex-rune --version
```

Keep package and metadata checks enabled. Refuse a signature failure. The
`--allow-unsigned-rpm` flag in [Manual download](#manual-download) applies
only to verified local GitHub downloads. Get updates with
`sudo dnf upgrade rex-rune` or `sudo zypper update rex-rune`. To stop using
the repository, remove `/etc/yum.repos.d/rex-rune.repo` on dnf systems or
run `sudo zypper rr rex-rune` on openSUSE.

## AppImage

Releases after 0.21.0 include an AppImage for each architecture:
`rex-rune-X.Y.Z-x86_64.AppImage` for Intel/AMD and
`rex-rune-X.Y.Z-aarch64.AppImage` for ARM64. It is one file that runs without
root, without installing a package and without changing the system, which suits
immutable or atomic desktops such as **Bazzite**, **Fedora Kinoite**, Fedora
Silverblue and other `rpm-ostree` or image-based systems where layering packages
is discouraged.

The AppImage holds the client built from the same commit as the other formats,
but on Ubuntu 22.04, so it requires **glibc 2.35 or newer** (the other formats
need 2.39), with its launcher and icons. It uses the system's own C library,
graphics drivers (OpenGL/EGL or Vulkan), fontconfig and Wayland or X11
libraries, which every desktop already has; none of those is bundled, so it
always uses your GPU's driver. The only libraries inside are a fallback copy of
libxkbcommon, libxkbcommon-x11, libxcb-xkb and libXcursor from Ubuntu 22.04,
which minimal X11 systems may lack. The AppImage adds their folder to the end of
`LD_LIBRARY_PATH`, so a directory you already list there comes first. The
system's dynamic linker reads `LD_LIBRARY_PATH` before its library cache
(`ld.so.cache`), so Rex Rune uses these four bundled copies even when your
system has its own, and programs Rex Rune starts (a browser for a link, for
example) inherit the setting too. Its static runtime mounts the image with FUSE 3 (or FUSE 2)
through the system's `fusermount3` (or `fusermount`) and needs no libfuse
package; without FUSE, use `--appimage-extract-and-run` below.

[Verify the download](#verify-a-download) first, then:

```sh
chmod +x rex-rune-X.Y.Z-x86_64.AppImage
./rex-rune-X.Y.Z-x86_64.AppImage
```

**Bazzite, Fedora Kinoite and other Flatpak-first desktops.** To add Rex Rune to
the application menu, open the AppImage with
[Gear Lever](https://flathub.org/apps/details/it.mijorus.gearlever) (install it
from Flathub if it is not there:
`flatpak install flathub it.mijorus.gearlever`). Gear Lever moves the file to its
AppImage folder, installs the launcher and icon, and can replace it with a newer
release; removing it there removes the launcher too. Other AppImage managers work
the same way.

**Without FUSE**, in a container or a locked-down session, run it extracted to a
temporary folder:

```sh
./rex-rune-X.Y.Z-x86_64.AppImage --appimage-extract-and-run
```

`--appimage-extract` unpacks it into `squashfs-root/` instead.

**Updates.** Official AppImages check the signed release manifest like every
other install. An AppImage cannot replace itself while it runs, so Settings →
Updates has no **Update now** for it: it names the new AppImage to download from
[Releases](https://github.com/shuv1337/rex-rune/releases), or update it in Gear
Lever. Settings stay in `~/.config/rex-rune` and carry over to the new file. To
uninstall, delete the file (or remove it in Gear Lever); preferences are kept.

**The zero-root installer works on immutable distributions too.** The
[one-command user install](#one-command-user-install-or-upgrade) writes only to
your home folder (`~/.local/bin`, `~/.local/share`), so it needs no
`rpm-ostree` layering either, and it adds in-app **Update now**. Check that
`desktop-file-install` and either `minisign` or OpenSSL 3 are present first (see
its requirements below). Use one method or the other, not both: an install.sh
binary earlier on `PATH` is the one your terminal starts.

## One-command user install or upgrade

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://github.com/shuv1337/rex-rune/releases/latest/download/install.sh | sh
# Explicit upgrade, check, pin (including deliberate downgrade), or uninstall:
# ... | sh -s -- --upgrade
# ... | sh -s -- --check
# ... | sh -s -- --version X.Y.Z
# ... | sh -s -- --uninstall
```

The signed, immutable release asset detects x86_64/aarch64 Linux and requires
**glibc 2.39+**, `curl`, `tar`, coreutils, `bash`, `desktop-file-utils`, and
either **minisign or OpenSSL 3+**. It verifies the signed checksums with embedded
CI and backup keys, verifies the tarball, then installs `~/.local/bin/rex-rune`
with a launcher and icons. `XDG_BIN_HOME`, `XDG_DATA_HOME` and `XDG_CACHE_HOME`
are respected. No root, server changes or automatic downgrade. Uninstall keeps
preferences.

NixOS users should use [Nix](nix.md); prebuilt Linux Nix binaries (`x86_64-linux`
and `aarch64-linux`) are available from the opt-in `rex-rune` Cachix cache (see
[Binary cache](nix.md#binary-cache-cachix)). musl is unsupported.

**Pipe-to-shell is trust on first use:** HTTPS and GitHub deliver the script you
execute. Its detached `install.sh.minisig` can be verified with a separately
trusted key before running a saved copy; retain that reviewed copy for upgrades.
The script's body runs only after the complete function has downloaded. Package
verification is mandatory; there is no unsigned mode. A saved script with old
keys fails closed after rotation. **Only** explicit `--trust-repo-keys` expands
trust to keys at the requested release's protected tag (never `master`), printing
the key ID and fingerprint. Prefer fetching and reviewing the current script.

`/usr/bin/rex-rune` (or `/usr/bin/rex-linux`) or a mismatching install receipt
blocks replacement; `--force` deliberately overrides those guards, **not
signature checks or downgrade protection**. A receipt requires Python 3 to
validate; pre-receipt installs such as 0.5.1 upgrade without it. An install made
as `rex-linux` is checked the same way and replaced: its launcher and icons are
removed, and `~/.local/bin/rex-linux` becomes a link to `rex-rune`. Avoid mixing
user installs and package managers.

## Manual download

Download a package and `SHA256SUMS` from
[Releases](https://github.com/shuv1337/rex-rune/releases). Choose **x86_64 /
amd64** for Intel/AMD or **aarch64 / arm64** for ARM64. For signed releases,
[verify the signature](#verify-a-download) before installing.

```sh
sha256sum --ignore-missing -c SHA256SUMS

# Debian/Ubuntu: install the one .deb matching your architecture.
sudo apt install ./rex-rune_X.Y.Z_amd64.deb

# Fedora: keep only the one .rpm matching your architecture in this directory.
sudo dnf install ./rex-rune-*.rpm

# openSUSE: use the one verified .rpm matching your architecture.
sudo zypper install --allow-unsigned-rpm ./rex-rune-*.rpm

# Or extract the matching rex-rune tarball and install for your user (no root).
tar -xzf rex-rune-X.Y.Z-x86_64-linux-gnu.tar.gz
cd rex-rune-X.Y.Z-x86_64-linux-gnu
bash install.sh
```

The tarball installs into `~/.local/bin` with a desktop launcher and icons,
independently of any source checkout. It needs `desktop-file-utils`; uninstall
with `bash scripts/install-desktop.sh --uninstall`. Uninstall a `.deb` with
`sudo apt remove rex-rune` or an RPM with `sudo dnf remove rex-rune` on Fedora
and `sudo zypper remove rex-rune` on openSUSE. Removal preserves preferences and
leaves Rex servers running. Avoid mixing installation methods: a user installation can shadow
`/usr/bin/rex-rune`.

GitHub releases after v0.20.1 include RPMs. These downloads have no embedded RPM
signature. Verify the signed `SHA256SUMS` first; GitHub build provenance is
also available for each RPM. On openSUSE, use Zypper with `--allow-unsigned-rpm`
for the verified local file.

Prebuilt packages are built on Ubuntu 24.04 and require **glibc 2.39+**; the
[AppImage](#appimage) is built on Ubuntu 22.04 and requires **glibc 2.35+**. All
are dynamically linked. Install your distribution's
graphics drivers, fontconfig (including `fc-match`), xkbcommon, Wayland/X11,
EGL/OpenGL/Vulkan libraries, CA certificates and `xdg-utils`. The `.deb` and `.rpm`
declare the runtime library dependencies. Rust and Zig are **not** needed to run a
binary. A running Rex server that supports an API revision from 0 through 64 is required.

## Verify a download

Releases from 0.5.0 include `SHA256SUMS.minisig`, `latest.json`, and
`latest.json.minisig`; from 0.5.2, `install.sh` and `install.sh.minisig` too.
Both release keys are configured; v0.4.2 and earlier remain unsigned. The CI
public key is committed as
[`packaging/keys/release.pub`](../packaging/keys/release.pub):

- Minisign key ID: `A1FD78C27652816E`.
- SHA-256 fingerprint (decoded 42-byte minisign public-key record):
  `9e779605311a46a5287d6c9b25eb2083fb17447454239c7d66f1ecebe336d0c6`.

The offline recovery public key is committed as
[`packaging/keys/release-backup.pub`](../packaging/keys/release-backup.pub):

- Minisign key ID: `368EA1A12E2721F3`.
- SHA-256 fingerprint (decoded 42-byte minisign public-key record):
  `d9fe424ca8b20725e11d6039c39445d38a33023a8d366c69e0612a1c3528de76`.

See the [public-key registry](../packaging/keys/README.md). Both public trust
roots are embedded in the client for signed release metadata checks
(`latest.json`); tag publication still fails closed on missing secrets or invalid
signatures. In-app installer updates use those same trust roots and the signed
manifest's tarball hash and size; other channels never self-update.

For a signed release, obtain and retain a trusted copy of those public keys
separately from the downloaded assets. With `minisign` installed, and the
package, `SHA256SUMS` and `SHA256SUMS.minisig` from the **same release** in your
directory:

```sh
# Stop if verification fails. For a recovery release, use release-backup.pub instead.
minisign -Vm SHA256SUMS -p /path/to/trusted/release.pub &&
  sha256sum --ignore-missing -c SHA256SUMS
```

Require both commands to succeed before installing. A checksum alone detects
corruption, not a replaced download. First obtaining the public keys still
relies on trusting the repository; retain them for later verification. The
signed manifest is at
`https://github.com/shuv1337/rex-rune/releases/latest/download/latest.json`
with its `.minisig` beside it. Verify its exact bytes before parsing it; it has
no expiry.

Release builds also produce GitHub provenance attestations for every package
format, the AppImages included:

```sh
gh attestation verify <downloaded-package> --repo shuv1337/rex-rune
```

For an AppImage, with the three files from the same release in one folder:

```sh
minisign -Vm SHA256SUMS -p /path/to/trusted/release.pub &&
  sha256sum --ignore-missing -c SHA256SUMS &&
  gh attestation verify rex-rune-X.Y.Z-x86_64.AppImage --repo shuv1337/rex-rune
```

Attestations identify the build workflow; they do not replace minisign
verification. Older releases do not gain signatures or attestations
retroactively.

## Desktop launcher from a checkout

```sh
bash scripts/install-desktop.sh [--copy] [path/to/rex-rune]
bash scripts/install-desktop.sh --uninstall
```

This installs `dev.shuv.rex-rune.desktop` under `$XDG_DATA_HOME/applications`
(normally `~/.local/share/applications`) pointing at the release binary of this
checkout (or the binary you pass), and the app icon at 32, 128 and 256 px into
the user's `hicolor` theme. Without `--copy`, re-run it if you move the
checkout. With `--copy`, the binary is copied to `$XDG_BIN_HOME` (normally
`~/.local/bin`) and the launcher points there, so it no longer depends on the
checkout. `--uninstall` removes the launcher, the icons and the copied binary.
It needs `desktop-file-install`, `desktop-file-validate` and
`update-desktop-database`; no root access. See
[icon provenance](../resources/icons/README.md).

With mise, `mise run install` builds the release binary and runs the script with
`--copy`, and `mise run uninstall` runs it with `--uninstall`.

## Updates and uninstalling

Official and Nix builds check the signed release manifest (`latest.json` and
`latest.json.minisig`) about 30 seconds after launch and at most once every 24
hours; source builds never check automatically. A verified newer release offers
**What's new**, **Updates…** and **Dismiss for this version**, with guidance for
the detected channel: pacman (including **Update now** where the package carries
the helper), user-writable install.sh/tarball installs (**Update now** with
**Copy command**), `.deb`, `.rpm`, AppImage (download the next AppImage or
update it in Gear Lever) and Nix. Turn checks off in Settings → Updates
(`updates.check`) or with `REX_RUNE_NO_UPDATE_CHECK=1`, or check on demand with
**Check now** or `rex-rune --check-update`; background failures are silent.
Installer updates verify the signed tarball, replace files with rollback and
offer **Restart to finish**; **Install updates automatically** is a separate
default-off preference. See [self-updates](self-updates.md) for eligibility,
rollback and pacman details.

Uninstalling does not remove preferences or change any Rex server:

- `install.sh --uninstall` removes the user install and keeps preferences.
- `sudo apt remove rex-rune` removes the `.deb`.
- `sudo dnf remove rex-rune` (Fedora) or `sudo zypper remove rex-rune` (openSUSE) removes the RPM.
- `sudo pacman -R rex-rune-bin` removes the package.
- Deleting the AppImage (or removing it in Gear Lever) removes it.

## Releases, package builds and signatures

[docs/releases.md](releases.md) documents the release workflow, its twelve
packages, attestations, signing keys, manual/offline signing and recovery.
The [install-script review](install-script-review.md) records the independent
supply-chain review and the findings applied to the installer.

Packaging includes the Nix flake, Linux tarballs, Debian/Ubuntu packages, the
pacman package and AppImages. RPM packages are provided for Fedora, Enterprise
Linux 10 and openSUSE. Flatpak and AUR packages are not provided.
