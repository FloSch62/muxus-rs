# Parity: packaging (the version, the packages, the workflows, what a release carries)

What ships and how it is checked: the version, the Linux packages and what they depend on, the
macOS disk image and the Windows zip, the license files in each, and the workflows that build
them. The desktop entry, the icons and link registration are rows of [desktop.md](desktop.md),
as is the updater that reads the feed written here.

```bash
cargo build --release --locked -p muxus-app --features webview   # the binary the packages carry
packaging/verify-glibc.sh            # the binary loads on the glibc the packages are meant for
packaging/build-deb.sh               # target/release/packages/muxus-<version>-linux-amd64.deb
packaging/build-rpm.sh               # …/muxus-<version>-linux-x86_64.rpm (needs rpmbuild)
packaging/build-appimage.sh          # …/muxus-<version>-linux-x86_64.AppImage
packaging/release-feed.sh            # …/latest-linux.yml, SHA256SUMS-linux.txt
packaging/verify-package.sh target/release/packages/muxus-*.deb   # Debian, Ubuntu (needs docker)
packaging/verify-package.sh target/release/packages/muxus-*.rpm   # Fedora, Rocky Linux, openSUSE
```

`MUXUS_BINARY`, `MUXUS_VERSION` and `MUXUS_PACKAGE_DIR` name another binary, version or
output folder (`packaging/common.sh`).

## Status

Upstream sources are `electron/electron-builder.yml`, `hack/`, `docs/install.*` and
`.github/workflows/` at v0.18.0.

| Feature | Upstream source | Status | Note |
|---|---|---|---|
| Version 0.18.0 | `package.json` | done | The workspace version in `Cargo.toml`, which every crate takes (`version.workspace`), and `Cargo.lock`. About, the bug-report facts and the update check read `CARGO_PKG_VERSION` (the backend's `app_version`, `desktop::updates`); the packages read `Cargo.toml` for their file names (`common.sh`). No test pinned the old number; `version_flag` pins this one. |
| `muxus --version` | none | done (an addition) | Electron has no such flag: Chromium ignores it and the app starts. Here the first argument `--version` or `-V` prints `muxus 0.18.0` and starts nothing: no display, no data folder, no single-instance socket (`features/desktop/version_flag.rs`, called first in `main`). The package check asks an installed package this way. On Windows a release build has no console, so the line reaches a pipe or a file only; not run there. |
| Release notes of the version | `client/src/app-facts.ts` (`releaseNotesUrl`) | done (elsewhere) | About links `https://muxus.app/release-notes/0.18/`, made from the version (`features/settings/texts.rs::release_notes_url`). The app shows no notes of its own, in either build. |
| `.deb` package naming the libraries Muxus does not start without | electron-builder `deb` (`depends`) | done | `build-deb.sh`: `dpkg-deb --root-owner-group`, Electron's layout (`/opt/Muxus/muxus`, `/usr/bin/muxus` through update-alternatives), `Depends` from `dpkg-shlibdeps` plus what the program loads at run time or stops without (below). Installed and started on Debian 13 and Ubuntu 24.04. |
| `.rpm` package, depending on libraries and not on package names (58de6101) | electron-builder `rpm`, `hack/verify-rpm.sh` | done | `build-rpm.sh`: the same tree (`common.sh::install_package_tree`), the Debian maintainer scripts as `%post` and `%postun`, the license files marked `%license`. rpmbuild reads the libraries the binary links from the binary (`AutoReq`); the spec names the rest. An xz payload, so the package is the same whichever system builds it: rpmbuild 4.17 on Ubuntu 22.04 and 6.1 on Fedora 45 wrote the same requirements. Installed and started on Fedora 45, Rocky Linux 10 and openSUSE Tumbleweed. An RPM install counts as a package-manager install for the updater, as a `.deb` does (`updateDisabledReason`: Linux and no AppImage). |
| AppImage | electron-builder `AppImage` | done | `build-appimage.sh`: appimagetool when installed, else `mksquashfs` (zstd) appended to the AppImage type 2 runtime (downloaded once, magic checked, sha256 printed). It brings no dependencies: what the packages depend on has to be on the system. `--appimage-extract-and-run --version` answered in a Debian 13 container; not started with a window. |
| The packages installed on clean systems | `hack/verify-rpm.sh`, the workflows' "Install the RPM" step | done | `verify-package.sh`, for both kinds of package and further than upstream: after installing with the dependencies only it checks the files, the licenses, `ldd` and `muxus --version`, starts Muxus on an Xvfb of a container beside the tested one, waits for a window that is drawn, compares every library the program asked the loader for (`LD_DEBUG=files`) with what the dependencies brought, and removes the package. No graphics driver is installed for it. A package without the font dependency fails it with the program's panic in the output. |
| LICENSE and NOTICE in every distribution (Apache-2.0 section 4(d)) | electron-builder `extraResources` | done | `common.sh::install_licenses`: `/opt/Muxus` in the `.deb` and the `.rpm`, `usr/share/doc/muxus` in the AppImage; `Contents/Resources` in the disk image (`build-dmg.sh`); beside `muxus.exe` in the Windows zip (`packages.yml`). Read back from the `.deb`, the `.rpm` and the AppImage built here; the disk image and the zip are only built by the workflow. |
| Licenses of what the program is built from | electron-builder `LICENSES.chromium.html` | done | `third_party_licenses.py` (987 crates, 1.4 MB), with the texts the crates of the terminal engine leave out: Rio's license and that of the simdutf C++ library (`packaging/licenses`). Every package runs it; `verify-package.sh` looks for both texts in an installed package, and they are in the AppImage. The list of a build without `webview` names the crates of the web page windows too: `cargo metadata` resolves the features of the whole workspace. |
| A binary that loads on the oldest glibc the packages are meant for | `hack/verify-linux-glibc.mjs` | done | `verify-glibc.sh` reads the version tags the binary needs (`readelf`) and fails with the symbols that pull in a newer one. The floor is 2.35, the glibc of Ubuntu 22.04, which the workflow builds on (upstream: 2.39, Ubuntu 24.04). Upstream checks every native module of the app; here there is one binary. |
| Release feed and checksums | electron-builder `publish`, `hack/update-feeds.mjs`, `hack/sign-linux-release.sh` | partial | `release-feed.sh` writes `latest-linux.yml` (AppImage first, then the `.deb` and the `.rpm`) and `SHA256SUMS-linux.txt`, with the asset names of an Electron release (`muxus-<v>-linux-x86_64.AppImage`, `-linux-amd64.deb`, `-linux-x86_64.rpm`). Missing: the signature (`SHA256SUMS-linux.txt.asc`; the release key is not held here), `latest-mac.yml` and `latest.yml` (there is no macOS zip and no Windows installer to list). |
| Install commands (`curl … install.sh \| sh`, `irm … install.ps1 \| iex`) | `docs/install.sh`, `docs/install.ps1`, `hack/install-scripts.test.mjs`, `.github/workflows/install.yml` | n/a (not copied) | They read the newest version from `muxus.app/latest.json`, download that release's asset for the system from GitHub (macOS: the universal zip, checked against `latest-mac.yml` and the developer's signature; Linux: `.deb`, `.rpm` or AppImage by distribution, checked against the signed `SHA256SUMS-linux.txt`, glibc 2.39 or newer; Windows: the NSIS installer, run silently) and install or update it. They fetch the Electron releases. The native build publishes no release and has no feed of its own yet: `release-feed.sh` writes what such a release would carry, and the workflow keeps it as an artifact. |
| Package workflow: an RPM beside the `.deb`, both installed on clean systems, the glibc baseline | `.github/workflows/package.yml`, `release.yml`, `ci.yml` | done (never run) | `packages.yml`, job `linux`: `rpm` and `squashfs-tools` installed, `verify-glibc.sh`, the three packages, the feed and checksums, `verify-package.sh` for the `.deb` and the `.rpm`. Not brought over: publishing a release, signing and notarization, the updater test against localhost, the Store package, and upstream's container suites (`pnpm test:openssh`, `test:tmux`) as workflow steps. No workflow of this repository has run yet. |
| Windows and macOS code checked on a pull request | none | done (never run) | `lint.yml`, job `cross`: `hack/cross-check.sh` with zig 0.15.2 on a Linux runner. On main the clippy jobs run on Windows and macOS themselves. |
| The Visual C++ runtime a Windows program needs | electron-builder `win.extraResources` (`vcruntime140.dll` beside the keyring binding) | partial (never built) | A Rust program built for MSVC asks for `vcruntime140.dll`, and the C++ of the terminal engine (simdutf) adds `msvcp140.dll`; Windows comes with neither. `packages.yml` links the runtime in (`-C target-feature=+crt-static`) and `pe_imports.py` fails the job when `muxus.exe` or `muxus-hidden-cmd.exe` still imports one of them (the reader was tried on programs zig built for Windows). Whether the build links that way, and whether a build without it needs `msvcp140.dll` beside it, cannot be tried on this machine. |
| Windows installer (NSIS, x64 and arm64), code signing | electron-builder `nsis`, `scripts/build-config.ts`, `dist-args.ts` | missing | The workflow zips `muxus.exe`, `muxus-hidden-cmd.exe`, the X server and the license files (x64). `distribution-config.test.ts` is not ported. |
| macOS disk image | electron-builder `dmg` | partial (built by the workflow only) | `build-dmg.sh`: a universal `Muxus.app`, signed ad hoc. Missing: the zip the updater installs from, Developer ID signing and notarization. |
| macOS Local Network usage description | electron-builder `mac.extendInfo` (189005c) | done | `NSLocalNetworkUsageDescription` in the Info.plist `build-dmg.sh` writes. |
| Electron fuses, asar integrity, source maps left out, native modules built from source | electron-builder `electronFuses`, `files`, `buildDependenciesFromSource` | n/a | There is no asar, no Node and no native module: one binary. |
| Nix package and development shell | `nix/`, `flake.nix`, `.github/workflows/nixpkgs.yml` | n/a | They package the Electron app for nixpkgs. No Nix package of the native build. |
| Microsoft Store package and its submission | `appx` in electron-builder, `scripts/appx-manifest.cjs`, `hack/publish-microsoft-store.mjs`, `.github/workflows/windows-store.yml` | n/a | No Store package of the native build (`store-manifest.test.ts` not ported). The Store updater's logic is a row of [desktop.md](desktop.md). |
| WinGet | `docs/install/index.md` (the manifest lives in winget-pkgs) | n/a | It installs the Electron release's installer. |

## What the Linux packages depend on

| Why | `.deb` | `.rpm` |
|---|---|---|
| Linked by the binary: glibc, libgcc, libstdc++ (simdutf), xcb, xkbcommon, xkbcommon-x11, zlib | `dpkg-shlibdeps` on the build machine | rpmbuild's `AutoReq`: `libstdc++.so.6()(64bit)` and the like, with the symbol versions needed |
| Linked when built with `webview`: WebKitGTK 4.1, JavaScriptCore, GTK 3, libsoup 3, GLib, cairo, gdk-pixbuf | the same (`libwebkit2gtk-4.1-0`, …) | the same (`libwebkit2gtk-4.1.so.0()(64bit)`, …). RHEL 10 and its clones have WebKitGTK 4.1 in EPEL only: `dnf install epel-release` first |
| The renderer asks for Vulkan first (`libvulkan.so.1`) and draws with OpenGL ES through EGL (`libEGL.so.1`) where no Vulkan driver answers. EGL brings Mesa and its software renderer along on all five systems, so a window opens without any driver installed | `libegl1`; recommends `libvulkan1` | `libEGL.so.1()(64bit)`; recommends `libvulkan.so.1()(64bit)` |
| Loaded on a Wayland session | `libwayland-client0`, `libwayland-egl1` | `libwayland-client.so.0()(64bit)`, `libwayland-egl.so.1()(64bit)` |
| Recommended, not needed: the program carries its fonts (Inter, JetBrains Mono, the symbols, as upstream ships them) and starts on a system without a single font (`hack/nofonts.sh` runs it on one). CSS `monospace` texts and the signs the bundled fonts lack are drawn with DejaVu where it is installed, as Chromium draws them on a Debian or Fedora desktop; without it the bundled monospace font stands in and such a sign is a missing glyph, as it would be in upstream | `Recommends: fonts-dejavu-core` | `Recommends: (dejavu-sans-mono-fonts or dejavu-fonts)`, `(dejavu-sans-fonts or dejavu-fonts)`: two packages on Fedora and RHEL, one on openSUSE |
| Opens files and links, registers for ssh:// and telnet:// | `xdg-utils` | `xdg-utils` |

Before 0.18 the `.deb` depended on `libvulkan1 | libegl1`, which gave a minimal system the
Vulkan loader, no driver and no window. The keyring (Secret Service over
D-Bus) and serial ports need no library of their own.

## Built and checked on this machine

The binary is `cargo build --release --locked -p muxus-app`, once on this machine (Debian 12)
and once with `--features webview` in a Debian 13 container that has WebKitGTK's development
files. rpmbuild ran in containers (Fedora 45, and Ubuntu 22.04 as the workflow's runner has it).

| Artifact | Without `webview` | With `webview` |
|---|---|---|
| `muxus` | 181,631,240 bytes, needs glibc 2.35 | 184,186,408 bytes, needs glibc 2.39 (built on Debian 13; `verify-glibc.sh` refuses it at the floor of 2.35 and names `pidfd_spawnp`) |
| `muxus-0.18.0-linux-amd64.deb` | 37,940,008 bytes | 38,579,184 bytes |
| `muxus-0.18.0-linux-x86_64.rpm` | 37,960,145 bytes | 38,579,413 bytes |
| `muxus-0.18.0-linux-x86_64.AppImage` | 51,395,064 bytes | 52,226,552 bytes |

`verify-package.sh`, each line a fresh container, for both binaries, with the dependencies
only and again with the recommended packages (`MUXUS_VERIFY_RECOMMENDS=1`):

| System | Package | Result |
|---|---|---|
| Debian 13 | `.deb` | installed, `muxus 0.18.0`, a drawn window, removed |
| Ubuntu 24.04 | `.deb` | the same |
| Fedora 45 | `.rpm` | the same |
| Rocky Linux 10 | `.rpm` | the same; with `webview` after `dnf install epel-release`, without which dnf finds no `libwebkit2gtk-4.1.so.0` |
| openSUSE Tumbleweed | `.rpm` | the same |

At run time the program asked the loader for `libvulkan.so.1`, `libEGL.so.1` and, as a second
name, `libEGL.so`.

Not checked: a Wayland session (the display of the check is an Xvfb), a web page window in an
installed package, an update from one version of a package to the next, arm64, and anything on
Windows or macOS.

## Known differences

- The packages need a renderer of the system; Electron brings Chromium's. They need no font:
  the program starts with its own on a system that has none (the AppImage too), where upstream
  and it draw the same texts with the same bundled faces and neither has the signs outside
  them. Until 0.18.0 the Linux packages depended on DejaVu, because the component layer
  looked for a system font while it started and GPUI panics on a family it cannot find where
  none of its ten fallback families is installed.
- `xdg-utils` and the Vulkan loader: upstream depends on the first too; the second has no
  counterpart there.
- The Linux packages are built with web page windows and therefore need WebKitGTK 4.1, which
  RHEL 10 has in EPEL only. A build without `--features webview` installs there as it is and
  opens saved web pages in the system's browser.
- The workflow builds on Ubuntu 22.04 (glibc 2.35) where upstream builds on 24.04 (2.39).

## Attribution

Nothing was copied. `verify-package.sh` follows upstream's `hack/verify-rpm.sh` (installing
on Fedora, Rocky Linux and openSUSE in parallel, the retries) and `verify-glibc.sh` follows
`hack/verify-linux-glibc.mjs`; both are Muxus' own.
