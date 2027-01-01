#!/usr/bin/env python3
"""Package an already-built native release.

Run from any directory:
    python3 scripts/package-release.py [--deb] [--rpm] [--appimage [--appimage-runtime PATH]]
    python3 scripts/package-release.py --appimage-only [--appimage-lib-dir DIR] [--max-glibc 2.35]
Requires cargo, dpkg-dev for --deb, nFPM and readelf for --rpm, and squashfs-tools, the
pinned AppImage runtime (scripts/appimage_runtime.py) and the fallback libraries in
APPIMAGE_LIBRARIES (plus readelf for --max-glibc) for --appimage.
No server connections or changes to the user's installation.
"""

import argparse
import gzip
import importlib.util
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


_appimage_runtime = None
_elf_floor = None


def load_script(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).resolve().parent / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def appimage_tools():
    """scripts/appimage_runtime.py, loaded only when an AppImage is made."""
    global _appimage_runtime
    if _appimage_runtime is None:
        _appimage_runtime = load_script("appimage_runtime")
    return _appimage_runtime


def elf_floor():
    """scripts/elf_floor.py, loaded only when a glibc floor is checked."""
    global _elf_floor
    if _elf_floor is None:
        _elf_floor = load_script("elf_floor")
    return _elf_floor


PACKAGE_DETAIL = "Unofficial Rune-based client. Requires Rex Server API revision 0 through 64."


def run(*args, **kwargs):
    return subprocess.check_output(args, text=True, **kwargs).strip()


def bridge(temp, stage, binary, version, arch):
    """The same release laid out as the 0.7.x updater expects it, for that updater alone.

    Before the rename the client was rex-linux, and its updater installs only a tarball
    whose root is rex-linux-<version>-<target>, holding bin/rex-linux (which must print
    "rex-linux <version>"), resources/dev.shuv.rex-linux.desktop and the three icons under
    that name. It takes nothing else. The binary is this release's; started as rex-linux it
    reports that name, and at its first start it moves the installation to the rex-rune
    names (update::installer::migrate_legacy_install). Nothing but that updater should
    install from this archive. A copy of the 0.7.x install.sh that someone kept would pick
    it by name and run its install.sh, so that script only says where to go instead.
    """
    tree = temp / f"rex-linux-{version}-{arch}-linux-gnu"
    (tree / "bin").mkdir(parents=True)
    shutil.copy2(binary, tree / "bin/rex-linux")
    actual = run(str(tree / "bin/rex-linux"), "--version")
    if actual != f"rex-linux {version}":
        raise SystemExit(f"The 0.7.x updater needs 'rex-linux {version}' from bin/rex-linux, got {actual!r}")
    resources = tree / "resources"
    resources.mkdir()
    launcher = (stage / "resources/dev.shuv.rex-rune.desktop").read_text().splitlines(keepends=True)
    # Until the first start replaces it: the old command and the icons that updater installs.
    (resources / "dev.shuv.rex-linux.desktop").write_text("".join(
        line.replace("rex-rune", "rex-linux") if line.startswith(("Exec=", "TryExec=", "Icon=")) else line
        for line in launcher
    ))
    for size in (32, 128, 256):
        icons = resources / f"icons/{size}x{size}/apps"
        icons.mkdir(parents=True)
        shutil.copy2(stage / f"resources/icons/{size}x{size}/apps/dev.shuv.rex-rune.png", icons / "dev.shuv.rex-linux.png")
    for filename in ("LICENSE", "BUILD-INFO"):
        shutil.copy2(stage / filename, tree / filename)
    shutil.copytree(stage / "licenses", tree / "licenses")
    (tree / "install.sh").write_text(
        "#!/bin/sh\n"
        "# Run by an install.sh kept from Rex Linux 0.7.x, which picks this archive by its name.\n"
        "cat >&2 <<'EOF'\n"
        "Rex Linux is now Rex Rune, and this archive is only for the updater inside Rex Linux 0.7.x.\n"
        "Nothing was installed. Use the current installer instead:\n"
        "  curl --proto '=https' --tlsv1.2 -fsSL https://github.com/shuv1337/rex-rune/releases/latest/download/install.sh | sh\n"
        "It replaces a rex-linux install, keeps your settings and leaves rex-linux as a link to rex-rune.\n"
        "EOF\n"
        "exit 1\n"
    )
    (tree / "install.sh").chmod(0o755)
    (tree / "README").write_text(
        f"Rex Rune {version}, packaged for the updater built into Rex Linux 0.7.x.\n\n"
        "Rex Linux was renamed Rex Rune. This archive keeps the old layout only so that\n"
        "updater can install this release; the client then moves itself to the new names.\n"
        f"To install by hand, use rex-rune-{version}-{arch}-linux-gnu.tar.gz or install.sh.\n"
    )
    return tree


def package_payload(tree, stage):
    """Stage the files shared by the Debian and RPM packages."""
    (tree / "usr/bin").mkdir(parents=True)
    shutil.copy2(stage / "bin/rex-rune", tree / "usr/bin")
    (tree / "usr/bin/rex-linux").symlink_to("rex-rune")
    (tree / "usr/share/rex-rune").mkdir(parents=True)
    (tree / "usr/share/applications").mkdir(parents=True)
    shutil.copy2(stage / "resources/dev.shuv.rex-rune.desktop", tree / "usr/share/applications")
    for size in (32, 128, 256):
        icons = tree / f"usr/share/icons/hicolor/{size}x{size}/apps"
        icons.mkdir(parents=True)
        shutil.copy2(stage / f"resources/icons/{size}x{size}/apps/dev.shuv.rex-rune.png", icons)
    doc = tree / "usr/share/doc/rex-rune"
    shutil.copytree(stage / "licenses", doc / "licenses")
    for filename in ("LICENSE", "README.md", "CHANGELOG.md", "BUILD-INFO"):
        shutil.copy2(stage / filename, doc / filename)


def package_rpm(tree, dist, version, arch, epoch):
    """Use library capabilities so both Fedora and openSUSE can resolve them."""
    (tree / "usr/share/rex-rune/channel").write_text("channel=rpm\n")
    linked = re.findall(r"\(NEEDED\).*?\[([^]]+)\]", run("readelf", "-Wd", str(tree / "usr/bin/rex-rune")))
    if not linked:
        raise SystemExit("Did not find the release binary's linked libraries")
    # Match the dynamic libraries listed explicitly in the .deb, including those loaded at runtime.
    runtime = """
        libfontconfig.so.1 libwayland-client.so.0 libwayland-cursor.so.0 libwayland-egl.so.1
        libX11.so.6 libX11-xcb.so.1 libxcb.so.1 libxcb-render.so.0 libxcb-shape.so.0 libxcb-xfixes.so.0
        libxkbcommon.so.0 libxkbcommon-x11.so.0 libEGL.so.1 libGL.so.1 libvulkan.so.1
    """.split()
    # Package-owned directories and their files; leave shared system directories to the distro.
    contents = []
    for path in sorted((tree / "usr").rglob("*")):
        dest = "/" + path.relative_to(tree).as_posix()
        if path.is_symlink():
            contents.append({
                "src": os.readlink(path), "dst": dest, "type": "symlink",
                "file_info": {"mode": 0o777},
            })
        elif path.is_dir():
            if dest.startswith(("/usr/share/doc/rex-rune", "/usr/share/rex-rune")):
                contents.append({"dst": dest, "type": "dir"})
        else:
            mode = 0o755 if dest == "/usr/bin/rex-rune" else 0o644
            entry = {"src": str(path), "dst": dest, "file_info": {"mode": mode}}
            if dest == "/usr/share/doc/rex-rune/LICENSE" or dest.startswith("/usr/share/doc/rex-rune/licenses/"):
                entry["type"] = "license"
            elif dest.startswith("/usr/share/doc/rex-rune/"):
                entry["type"] = "doc"
            contents.append(entry)
    config = tree.parent / "nfpm.json"
    config.write_text(json.dumps({
        "name": "rex-rune",
        "version": version,
        "release": "1",
        "arch": arch,
        "maintainer": "shuv1337 <shuv@shuv.dev>",
        "homepage": "https://github.com/shuv1337/rex-rune",
        "license": "MIT",
        "description": f"Native Linux client for existing Rex terminal servers\n{PACKAGE_DETAIL}",
        "depends": ["glibc >= 2.39", "fontconfig", "ca-certificates", "xdg-utils", "hicolor-icon-theme"]
                   + [f"{lib}()(64bit)" for lib in sorted(set(linked + runtime))],
        "contents": contents,
    }))
    package = dist / f"rex-rune-{version}-1.{arch}.rpm"
    run("nfpm", "pkg", "--config", str(config), "--packager", "rpm", "--target", str(package),
        env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)})
    print(package)


APPRUN = """#!/bin/sh
# Rex Rune's AppImage entry point. The client uses the host's C library and loads the host's
# graphics, windowing, font and keyboard libraries itself. usr/lib holds only a copy of the
# xkbcommon and Xcursor libraries that minimal X11 systems lack. It goes after any directory
# LD_LIBRARY_PATH already names, but the dynamic linker reads LD_LIBRARY_PATH before the
# system's library cache, so these four copies are used even where the host has its own, and
# processes the client starts inherit the variable. The AppDir is found from this script,
# never from an inherited APPDIR.
here=$(dirname -- "$(readlink -f -- "$0")")
export LD_LIBRARY_PATH="${LD_LIBRARY_PATH:+$LD_LIBRARY_PATH:}$here/usr/lib"
exec "$here/usr/bin/rex-rune" "$@"
"""

# The only libraries an AppImage carries, by soname, each with its copyright file from
# packaging/appimage (the build system's Debian copyright file for that library). The client
# loads them with dlopen, and none is on AppImage's excludelist, so a minimal X11 system may
# not have them: libxkbcommon-x11 (and the libxkbcommon and libxcb-xkb it needs) for the
# keyboard and libXcursor for xlib. glibc, Mesa, GL, EGL, Vulkan, libX11, libxcb, Wayland
# and fontconfig always stay the host's.
APPIMAGE_LIBRARIES = {
    "libxkbcommon.so.0": "LICENSE-libxkbcommon",
    "libxkbcommon-x11.so.0": "LICENSE-libxkbcommon",
    "libxcb-xkb.so.1": "LICENSE-libxcb",
    "libXcursor.so.1": "LICENSE-libXcursor",
}


def bundle_appimage_libraries(appdir, root, library_dir, epoch):
    """Copy each allowed library from `library_dir` into usr/lib as a plain file.

    A soname is usually a link to the versioned file; the copy takes the file's bytes under
    the soname, with fixed permissions and time, so the image does not depend on the layout.
    """
    lib = appdir / "usr/lib"
    lib.mkdir(mode=0o755)
    for name in sorted(APPIMAGE_LIBRARIES):
        try:
            source = (library_dir / name).resolve(strict=True)
        except FileNotFoundError:
            raise SystemExit(f"{name} is not in {library_dir}: install it (Debian and Ubuntu: libxkbcommon-x11-0, "
                             "libxcb-xkb1, libxcursor1) or pass --appimage-lib-dir") from None
        shutil.copyfile(source, lib / name)
        (lib / name).chmod(0o644)
        os.utime(lib / name, (epoch, epoch))
    licenses = appdir / "usr/share/doc/rex-rune/licenses"
    for license_file in sorted(set(APPIMAGE_LIBRARIES.values())):
        shutil.copy2(root / "packaging/appimage" / license_file,
                     licenses / f"{license_file.removeprefix('LICENSE-')}-copyright")


def check_appimage_libraries(appdir):
    """Refuse any shared library in the AppDir but the allowed ones, as plain files in usr/lib."""
    found = sorted(path.relative_to(appdir).as_posix() for path in appdir.rglob("*.so*")
                   if path.is_file() or path.is_symlink())
    expected = sorted(f"usr/lib/{name}" for name in APPIMAGE_LIBRARIES)
    if found != expected:
        raise SystemExit(f"The AppImage must bundle exactly {expected}, found {found}")
    links = [name for name in found if (appdir / name).is_symlink()]
    if links:
        raise SystemExit(f"The AppImage's libraries must be files, not links: {links}")


def package_appimage(root, stage, dist, temp, version, arch, epoch, runtime, library_dir, max_glibc):
    """dist/rex-rune-<version>-<arch>.AppImage: the release binary and its fallback libraries.

    The same payload as the packages, plus the AppDir's own launcher, desktop file and icon
    at its root, and the libraries in APPIMAGE_LIBRARIES under usr/lib. Its channel marker
    makes Settings → Updates point at new AppImages instead of offering to replace a file
    that is mounted read-only.
    """
    appdir = temp / "AppDir"
    package_payload(appdir, stage)
    appdir.chmod(0o755)
    (appdir / "usr/share/rex-rune/channel").write_text("channel=appimage\n")
    # The runtime at the front of the file is AppImage/type2-runtime's (MIT).
    shutil.copy2(root / "packaging/appimage/LICENSE-type2-runtime",
                 appdir / "usr/share/doc/rex-rune/licenses/AppImage-type2-runtime-LICENSE")
    bundle_appimage_libraries(appdir, root, library_dir, epoch)
    launcher = appdir / "usr/share/applications/dev.shuv.rex-rune.desktop"
    # An AppImage manager rewrites Exec to the AppImage's path; a TryExec naming a command
    # that is not on PATH would hide the launcher it installs.
    lines = [line for line in launcher.read_text().splitlines() if not line.startswith("TryExec=")]
    lines.insert(lines.index("[Desktop Entry]") + 1, f"X-AppImage-Version={version}")
    launcher.write_text("\n".join(lines) + "\n")
    # Copies, not links: some managers extract only these two files from the image.
    shutil.copy2(launcher, appdir / "dev.shuv.rex-rune.desktop")
    shutil.copy2(appdir / "usr/share/icons/hicolor/256x256/apps/dev.shuv.rex-rune.png", appdir / "dev.shuv.rex-rune.png")
    (appdir / ".DirIcon").symlink_to("dev.shuv.rex-rune.png")
    (appdir / "AppRun").write_text(APPRUN)
    (appdir / "AppRun").chmod(0o755)
    check_appimage_libraries(appdir)
    if max_glibc:
        found = elf_floor().check([appdir / "usr/bin/rex-rune", *sorted((appdir / "usr/lib").iterdir())], max_glibc)
        if found:
            raise SystemExit("\n".join(found))
    run("desktop-file-validate", str(launcher))
    appimage = dist / f"rex-rune-{version}-{arch}.AppImage"
    appimage_tools().build(appdir, runtime, arch, appimage, epoch)
    print(appimage)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--deb", action="store_true")
    parser.add_argument("--rpm", action="store_true")
    parser.add_argument("--appimage", action="store_true")
    parser.add_argument("--appimage-only", action="store_true",
                        help="make only the AppImage, without the tarballs (release.yml builds it on an older system)")
    parser.add_argument("--appimage-runtime", type=Path,
                        help="the pinned type 2 runtime for this architecture (default: $REX_APPIMAGE_RUNTIME)")
    parser.add_argument("--appimage-lib-dir", type=Path,
                        help="where the AppImage's fallback libraries are found "
                             "(default: $REX_APPIMAGE_LIB_DIR, else /usr/lib/<arch>-linux-gnu)")
    parser.add_argument("--max-glibc",
                        help="refuse an AppImage whose binary or libraries need a newer glibc than MAJOR.MINOR, or libstdc++")
    args = parser.parse_args()
    if args.appimage_only and (args.deb or args.rpm):
        parser.error("--appimage-only makes no other format")
    args.appimage = args.appimage or args.appimage_only
    runtime = args.appimage_runtime or (Path(os.environ["REX_APPIMAGE_RUNTIME"]) if os.environ.get("REX_APPIMAGE_RUNTIME") else None)
    if args.appimage and runtime is None:
        parser.error("--appimage needs --appimage-runtime or REX_APPIMAGE_RUNTIME (scripts/appimage_runtime.py fetches it)")
    if args.max_glibc and not args.appimage:
        parser.error("--max-glibc checks an AppImage: add --appimage or --appimage-only")
    root = Path(__file__).resolve().parent.parent
    version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
    arch, deb_arch = {"x86_64": ("x86_64", "amd64"), "aarch64": ("aarch64", "arm64")}[platform.machine()]
    library_dir = args.appimage_lib_dir or Path(os.environ.get("REX_APPIMAGE_LIB_DIR") or f"/usr/lib/{arch}-linux-gnu")
    binary = root / "target/release/rex-rune"
    actual = run(str(binary), "--version")
    if actual != f"rex-rune {version}":
        raise SystemExit(f"Rebuild before packaging: {actual!r}, expected rex-rune {version}")
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    name = f"rex-rune-{version}-{arch}-linux-gnu"
    epoch = int(os.environ.get("SOURCE_DATE_EPOCH", run("git", "show", "-s", "--format=%ct", cwd=root)))
    metadata = json.loads(run("cargo", "metadata", "--locked", "--format-version=1", cwd=root))
    with tempfile.TemporaryDirectory(prefix="rex-package-", dir=dist) as temp:
        stage = Path(temp) / name
        (stage / "bin").mkdir(parents=True)
        shutil.copy2(binary, stage / "bin/rex-rune")
        # The binary embeds the symbols font; its license and provenance go under licenses/.
        shutil.copytree(root / "resources", stage / "resources", ignore=shutil.ignore_patterns("*.ttf"))
        # The pacman package's update helper checks packages against this certificate.
        shutil.copy2(root / "packaging/keys/rex-linux-archive-key.asc", stage / "resources/pacman/archive-key.asc")
        (stage / "scripts").mkdir()
        shutil.copy2(root / "scripts/install-desktop.sh", stage / "scripts/install-desktop.sh")
        for filename in ("LICENSE", "README.md", "CHANGELOG.md"):
            shutil.copy2(root / filename, stage / filename)
        (stage / "install.sh").write_text(
            '#!/usr/bin/env bash\nset -euo pipefail\n'
            'root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"\n'
            f'exec bash "$root/scripts/install-desktop.sh" --copy --receipt-version {version} "$root/bin/rex-rune"\n'
        )
        (stage / "install.sh").chmod(0o755)
        licenses = stage / "licenses"
        licenses.mkdir()
        index = []
        for package in sorted(metadata["packages"], key=lambda p: p["id"]):
            source = Path(package["manifest_path"]).parent
            dest = licenses / f'{package["name"]}-{package["version"]}'
            dest.mkdir(exist_ok=True)
            candidates = set()
            for pattern in ("LICENSE*", "LICENCE*", "COPYING*", "NOTICE*", "*LICENSE*", "licenses/*"):
                candidates.update(source.glob(pattern))
            if package.get("license_file"):
                candidates.add(source / package["license_file"])
            for path in sorted(candidates):
                if path.is_file():
                    shutil.copy2(path, dest / path.name)
            index.append({"name": package["name"], "version": package["version"], "license": package["license"], "source": package["source"]})
        shutil.copytree(root / "vendor/rune/crates/rune/assets", licenses / "rune-assets", ignore=shutil.ignore_patterns("*.ttf", "*.otf", "*.png", "*.svg"))
        shutil.copy2(root / "vendor/rune/LICENSE", licenses / "Rune-LICENSE")
        shutil.copytree(root / "resources/fonts", licenses / "symbols-nerd-font", ignore=shutil.ignore_patterns("*.ttf"))
        # Ghostty is fetched by the build script, rather than appearing in Cargo metadata.
        shutil.copy2(root / "resources/icons/README.md", licenses / "ICON-PROVENANCE.md")
        (licenses / "dependencies.json").write_text(json.dumps(index, indent=2) + "\n")
        shutil.copy2(root / "vendor/ghostty-vt/LICENSE-GHOSTTY", licenses / "Ghostty-LICENSE")
        (stage / "BUILD-INFO").write_text(
            f"version={version}\ncommit={run('git', 'rev-parse', 'HEAD', cwd=root)}\n"
            f"architecture={arch}\n{run('rustc', '--version')}\nzig={run('zig', 'version')}\n"
        )

        def normalize(info):
            info.uid = info.gid = 0
            info.uname = info.gname = "root"
            info.mtime = epoch
            return info

        def write_archive(tree, name):
            archive = dist / f"{name}.tar.gz"
            # gzip's timestamp is fixed too; do not encode a temporary filename.
            with archive.open("wb") as output:
                with gzip.GzipFile(filename="", mode="wb", fileobj=output, mtime=epoch) as compressed:
                    with tarfile.open(fileobj=compressed, mode="w") as tar:
                        tar.add(tree, arcname=name, filter=normalize)
            print(archive)

        if not args.appimage_only:
            write_archive(stage, name)
            write_archive(bridge(Path(temp), stage, binary, version, arch), f"rex-linux-{version}-{arch}-linux-gnu")
        if args.appimage:
            package_appimage(root, stage, dist, Path(temp), version, arch, epoch, runtime, library_dir, args.max_glibc)
        if args.rpm or args.deb:
            tree = Path(temp) / "package"
            package_payload(tree, stage)
        if args.rpm:
            package_rpm(tree, dist, version, arch, epoch)
        if args.deb:
            deb = tree
            (deb / "usr/share/rex-rune/channel").write_text("channel=deb\nhint=Install the latest .deb from GitHub Releases\n")
            (deb / "DEBIAN").mkdir()
            (deb / "debian").mkdir()
            (deb / "debian/control").write_text("Source: rex-rune\n\nPackage: rex-rune\nArchitecture: any\nDescription: Rex client\n")
            # Resolve linked-library minimum versions on the actual build distro.
            shlibs = run("dpkg-shlibdeps", "--ignore-missing-info", "-O", f"-e{binary}", cwd=deb)
            shutil.rmtree(deb / "debian")
            depends = shlibs.removeprefix("shlibs:Depends=")
            depends += ", libfontconfig1, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcb1, libxcb-render0, libxcb-shape0, libxcb-xfixes0, libxkbcommon0, libxkbcommon-x11-0, libegl1, libgl1, libvulkan1, fontconfig, ca-certificates, xdg-utils"
            (deb / "DEBIAN/control").write_text(
                f"Package: rex-rune\nVersion: {version}\nArchitecture: {deb_arch}\n"
                "Maintainer: shuv1337 <shuv@shuv.dev>\nSection: utils\nPriority: optional\n"
                f"Installed-Size: {sum(p.stat().st_size for p in (deb / 'usr').rglob('*') if p.is_file() and not p.is_symlink()) // 1024}\n"
                f"Depends: {depends}\n"
                # Takes over from the package this was before the rename, in one transaction.
                "Replaces: rex-linux\nConflicts: rex-linux\nProvides: rex-linux\n"
                "Homepage: https://github.com/shuv1337/rex-rune\n"
                "Description: Native Linux client for existing Rex terminal servers\n"
                f" {PACKAGE_DETAIL}\n"
            )
            package = dist / f"rex-rune_{version}_{deb_arch}.deb"
            run("dpkg-deb", "--root-owner-group", "--build", str(deb), str(package), env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)})
            print(package)


if __name__ == "__main__":
    main()
