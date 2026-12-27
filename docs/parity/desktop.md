# Parity: desktop shell (`features/desktop`, `muxus_session::{updater, links}`, `packaging/`)

What `electron/src/main.ts` and its helpers did around the windows: one running instance and
the launches later processes hand over, ssh:// and telnet:// link registration, the in-app
updater (and its Microsoft Store variant), the shell's log file, windows that stay on top, the
question about unsaved files before the app quits or restarts to update, and the Linux packages.
Windows, tabs, detaching and window placement belong to the app integration.

```bash
cargo test -p muxus-session --lib -- updater links    # 71 tests
cargo test -p muxus-app --lib features::desktop        # 50 tests
cargo test -p muxus-app --test it desktop_windows::    # 5 tests
cargo test -p muxus-os                                 # 26 tests
hack/cross-check.sh       # clippy for x86_64-pc-windows-gnu and x86_64-apple-darwin
CARGO_TARGET_DIR=target-release cargo build --release -p muxus-app
MUXUS_BINARY=target-release/release/muxus packaging/build-deb.sh
MUXUS_BINARY=target-release/release/muxus packaging/build-appimage.sh
MUXUS_BINARY=target-release/release/muxus packaging/release-feed.sh
```

Nothing in the tests reaches the network, changes a real default application or installs
anything: the updater runs against a fake HTTP layer and a loopback server with a recording
installer, link registration against a fake xdg-mime in scratch folders, the single-instance
tests in scratch runtime folders, the window level against an Xvfb display of the test's own
(the test takes the window manager's place; without Xvfb it says "not run" and passes).

## Status

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| Single instance per data folder, second launch hands over and exits | `main.ts` (`requestSingleInstanceLock`, `second-instance`) | done (Linux), partial (Windows) | `single_instance::acquire`: exclusive `File::try_lock` on `<runtime>/muxus-rs-<hash>.lock`, a 0600 Unix socket next to it, one JSON line per launch (`argv` + the launch the sender parsed), validated again by the receiver. Keyed by the data folder, so `MUXUS_DATA_DIR` sandboxes and development builds never hand over to the installed app. Stale sockets are replaced. Windows uses a named pipe (`\\.\pipe\muxus-rs-<hash>-<user>`, remote clients rejected); that code is clippy-clean for `x86_64-pc-windows-gnu` (`hack/cross-check.sh` compiles `single_instance.rs` on its own) but has never run. |
| Command line and links of later launches | `command-line.ts`, `main.ts` (`deliverCommandLineLaunch`, `open-url`) | done | `events::DesktopEvent::{Launch, Focus}`; `from_open_url` for macOS `open-url`; `initial_launch(argv)`. Parsing itself is `muxus_import::launch` (golden-tested there). |
| `--new-window`: another, empty window from a running Muxus; at startup the usual window | `command-line.ts`, `main.ts` `deliverCommandLineLaunch`, `CommandLineLaunchHandler.tsx` (7d8f2d6) | done | Parsed (`muxus_import::launch`, the new `command-line.test.ts` cases ported; a value starting with `--` is taken after `=`, as generated IDs may), forwarded through the single instance, and opened by `ui/desktop.rs` as `MainWindowLaunch::Blank` (a blank workspace, as the TypeScript window gets). `initial_launch` drops it, so starting up shows the startup workspace. |
| Taskbar jump list (Windows) and Dock menu (macOS): New window, recent hosts and workspaces | `launch-menu.ts`, `main.ts` `refreshLaunchMenu`, `startLaunchMenu`, `hasJumpList` (7d8f2d6, d4bc9a2) | partial (implemented, never run on Windows or macOS) | Content ported with `launch-menu.test.ts` (`features/desktop/launch_menu.rs`: recent hosts and workspaces, Windows argument quoting, jump list categories with removed entries, Dock entries). Wiring (`launch_menu_os.rs`, started by `ui::run` once the backend runs): every 15 s the backend's ssh_config hosts, saved hosts and workspaces (a failed read logs "could not update the jump list or Dock menu"); the menu is set again only when it changed. **Windows**: not for Store packages; the AppUserModelID `io.github.flosch62.muxus` (`.development` for a development data folder) through GPUI's `set_app_identity` before the first window; removed entries read and kept until restart (`getJumpListSettings`), the list set through `muxus_os::jump_list` (`ICustomDestinationList` with `SetAppID`, custom categories and user tasks of shell links to this executable with title, tooltip and icon, as Electron's `jump_list.cc`; GPUI's own `update_jump_list` only builds Zed's "Recent Folders" and `--dock-action` tasks), kept only once Windows took it, a failure logged once per result ("the jump list was only partly set (customCategoryAccessDeniedError)"). An entry starts `muxus.exe --host=…`, which hands over through the single instance. **macOS**: GPUI's `set_dock_menu` with `DockMenuLaunch` actions delivered like a later launch (`ui/desktop.rs` `deliver`) and headings as disabled `DockMenuHeading` items (no handler, so the menu validates them off). Linux-tested: the refresh state (unchanged menus, retries, warn-once, removed entries), the Dock items, the AppUserModelID, which platform gets which menu. `muxus-os` is clippy-clean for both targets, the app code compiles everywhere (the platform calls are runtime branches); GPUI's macOS Dock menu and the COM calls have never run. GPUI keeps every Dock action it was given (`menu_actions` is never cleared), so a long run with many changes grows that list slowly. The stale-entry message of d4bc9a2 is done: a host or workspace launched by a name that no longer resolves says "This host is no longer in Muxus. It may have been renamed or deleted." |
| Launch planning against the catalogs | `CommandLineLaunchHandler.tsx` | done | `launch::plan_launch(backend, request)` → owned `PlannedLaunch` (action + toast). Performing it (opening tabs, focusing a workspace window, the request queue) is the app integration's. |
| Relaunch after an update waits for the old process | electron-updater relaunch | done | `RELAUNCH_AFTER_PID_VAR`; `acquire` waits up to 60 s for that pid before taking the lock. |
| Link handlers, Linux (xdg-mime, generated hidden desktop file, alias link for paths xdg-utils cannot quote, installed `muxus.desktop`) | `link-handlers.ts` | done | `muxus_session::links::LinuxLinkHandlers`; every `link-handlers.test.ts` Linux case ported. The Desktop Entry helpers it needs (`parseKeyFileGroup`, `splitExec`, `unescapeDesktopString`, `dataDirectories`) are small copies, because the SFTP feature's `linux_apps.rs` lives in the app layer. |
| Link handlers, macOS and Windows | `link-handlers.ts` (`SystemLinkHandlers`) | partial | Decision logic ported with all its tests (`ProtocolClientApi` fake). The real APIs are command based (no platform `cfg`, so they compile on Linux) and have not run on those systems: Windows through `reg.exe` (the keys `setAsDefaultProtocolClient` writes; resolution through `UserChoice` → `shell\open\command`), macOS through `osascript` (JavaScript for Automation calling `LSSetDefaultHandlerForURLScheme` and `NSWorkspace`). Electron's source-checkout registration (Electron plus app path) has no Rust counterpart. |
| Backend for Settings → Behavior → Links | `main.ts` (`muxus:link-handlers:get/register`) | done | `Backend::link_handlers()` (`None` where unsupported) and `Backend::register_link_handler(scheme)`, logging like `mainLog`. Tested end to end in a sandbox with a scripted xdg-mime. |
| Links group in Settings → Behavior | `LinkHandlerSettings.tsx` | done | `links_view::LinkHandlerSettings`, embedded by one line in `settings/view/behavior.rs`; status texts, disabled rules and toasts are unit tested; refreshes when the settings window is focused. Built from the settings layout (`group`, `row`, `status_text`) and the muxus-ui `Button`; no raw styling. No screenshot reference: the browser capture the settings use has no desktop bridge, so the TypeScript renders no Links group there. |
| Muxus link scheme | — | n/a | Muxus registers only ssh:// and telnet://; there is no own scheme. |
| Updater state machine (single check/download in flight, download waits for a running check, explicit install, recovery after a failed installer, progress in whole percents) | `updater.ts` (`DesktopUpdater`) | done | `muxus_session::updater::DesktopUpdater`; all `updater.test.ts` cases ported except one assertion that cannot occur natively (progress after the download finished). |
| Background schedule (15 s after start, every 4 h, only while "Notify me" is on, never once an update waits) | `updater.ts` (`UpdateSchedule`) | done | tokio timers; tested with the paused clock. The app follows `notifyOnNewVersion` through `SettingsPrefs`. |
| Disabled reasons (development, Store, Linux package installs) | `updater.ts` (`updateDisabledReason`) | done | A `.deb` install stays `disabled: package-manager`, so About keeps the manifest check that links to the release (the "deb hint"), as in Electron. |
| Release feed (electron-builder `latest*.yml`, GitHub `/releases/latest` then the release's feed, generic mirror) | electron-updater `GitHubProvider`, `GenericProvider`, `findFile` | done | `updater::feed` (YAML subset + JSON) and `updater::transport::FeedTransport`. The feed constant is `RELEASE_OWNER`/`RELEASE_REPO` (`FloSch62/muxus`); `MUXUS_UPDATE_FEED=<folder URL>` points the app at a mirror. Plain http only to loopback. Staging percentages and differential (blockmap) downloads are not implemented. |
| Download with verification | electron-updater `DownloadedUpdateHelper` | done | Into `<cache>/muxus-rs-updater/pending/<name>.part`, size and base64 SHA-512 checked, then renamed; a verified earlier download is reused; older files are cleared. |
| Install handoff, Linux AppImage | electron-updater `AppImageUpdater.doInstall` | done | Same destination rules (keep a renamed file's name, follow versioned names); staged next to the target and renamed over it instead of unlinking first; started detached with `APPIMAGE_SILENT_INSTALL` and the relaunch pid. Tested with a recording launcher. Feeds without an AppImage are refused rather than installing another kind of file. |
| Install handoff, Windows (NSIS `--updated --force-run`) and macOS (zip → swap the `.app`, `open -n`) | `NsisUpdater`, `MacUpdater` | partial | Implemented and clippy-clean for both targets (`hack/cross-check.sh` compiles `updater/install.rs`), never run: there are no Windows or macOS packages of the Rust build yet, and no code-signature checks (electron-updater verified the Windows publisher; Squirrel.Mac the signature). |
| Microsoft Store updater (`check`/`install` through the Store helper, progress, cancel, errors) | `store-updater.ts`, `store-bridge.ts` | done (logic), n/a (Linux) | `updater::store::StoreUpdater` with every `store-updater.test.ts` case; `HelperStoreBridge` tested against a scripted helper. Only Windows Store packages build one (`MUXUS_UPDATE_MODE=store` at build time); elsewhere it never exists. |
| Store routing of the plain update check | `store-updates.ts` | done | `check_store_update`, `store_page_url` with all `store-updates.test.ts` cases. Not wired into `Backend::update_check` (session routes are not this area's); only relevant to Store packages. |
| App wiring: update entity, settings hooks, notice, restart confirmation, quit then install | `main.ts` (`createDesktopUpdater`, `before-quit`), `DesktopUpdateControls.tsx` | done (off by default) | `ui::run` calls `init_desktop_updates` only when `MUXUS_UPDATE_FEED` is set: the feed constant still names the Electron releases. Without it About shows "No updates are published for this build." (the backend's manifest check is off too, see `session.md`). Single instance, main log, crash capture and launch planning are wired in `ui::run` / `ui/desktop.rs` (`app.md`). |
| Main log (`<data>/logs/main.log`, 1 MiB rotation to `main.old.log`, mirrored into the log viewer, panic capture) | `main-log.ts` | done | `main_log::{init_main_log, main_log, install_crash_capture}`. Shares `logs/main.log` with the Electron build when both use the installed data folder (timestamped lines). |
| Linux desktop entry, icons, MIME registration | electron-builder `linux` config, `after-install.tpl` | done | `packaging/linux/muxus.desktop` (`MimeType=x-scheme-handler/ssh;x-scheme-handler/telnet;`, `StartupWMClass=muxus`, the **New Window** action running `--new-window`, 7d8f2d6), hicolor icons 16–1024 from the Electron build, postinst/postrm (update-alternatives `/usr/bin/muxus`, desktop database, icon cache). Windows must use app id `muxus` (`desktop::APP_ID`). |
| Toggle always on top (v0.18.0): the command `app.always-on-top`, the Window menu's **Always on Top** on macOS, only app windows have a switch, the other windows follow, a new window starts on top when the one used last is, not under Wayland | `always-on-top.ts`, `main.ts` (`alwaysOnTop`), `preload.ts`, `keymap/commands.ts` (`ALWAYS_ON_TOP_COMMAND`), `platform.ts` (`CAN_STAY_ON_TOP`) | done (Linux/X11), partial (Windows, macOS: compiled, never run) | GPUI has no call for a window's level, so the window's own system is asked through its raw handle (`muxus_os::window_level::set_always_on_top`): X11 `_NET_WM_STATE_ABOVE` (a client message to the root window over a connection of its own, and the property itself for a window that is not shown yet), Windows `SetWindowPos(HWND_TOPMOST / HWND_NOTOPMOST)`, macOS `-[NSWindow setLevel:]` (floating / normal). `features/desktop/always_on_top.rs` is `AlwaysOnTop` over GPUI's windows with every case of `always-on-top.test.ts` (both files) ported; `keymap::commands::can_stay_on_top()` puts the command in the table on Windows, macOS and under X11 and leaves it out under Wayland and without a display, so the launcher and Settings → Keyboard follow. The command says "This window now stays on top." / "This window no longer stays on top." and the launcher shows "Application · On for this window". Run for real on Xvfb: the launcher finds the command, the toast shows and the root window gets the message. A window the system would not raise is not counted as on top. |
| Asking about unsaved files before the app quits or restarts to update (v0.18.0); one question per window, one window after the other, the first to stay keeps them all | `unsaved-files.ts`, `main.ts` (`before-quit`, `quitWithoutAsking`), `update-ipc.ts` (`mayLeave`), `DesktopUpdateControls.tsx` | done | `features/desktop/unsaved_files.rs`: `UnsavedFiles` with all seven cases of `unsaved-files.test.ts` (clock of the test's own for the 3 s rule), and its use over the main windows: `quit(cx)` (the app menu's Quit), `may_leave_all(cx)` before `request_install` of "Restart to update" and of the Store's "Update now" (no toast when a file was kept), `quit_without_asking` once agreed. The question is the editors' own (`confirm_discard_all_remote_editors`), asked in the window it is about, which comes forward. Both confirm texts dropped "Save open remote files first." as upstream did. A window's own close asks through its shell (`AppShell::close_when_settled`, the window package). |
| A closed stdout or stderr raises no error (0.16.3) | `console-output.ts` | done | `println!` and `eprintln!` panic when the write fails; what the app says on its console goes through `muxus_os::console` (`console_error!`, `console_output!`), which drops a failed write (`console-output.test.ts` ported with a closed socket pair). Every `eprintln!` outside tests was replaced (`ui/mod.rs`, `ui/features.rs`, the launcher's toast fallback, the preferences writer; muxus-ui, which has no workspace dependency, writes with `writeln!` and drops the result). |
| Link handlers and what else looks for programs wait for the login shell's PATH | `link-ipc.ts` (`environmentReady`) | done (link handlers) | `Backend::link_handlers` and `register_link_handler` read the environment inside their task (`local_environment_when_read`), so the window that asks does not stand still while the login shell is read, and the handlers get the PATH that lasts ("has links registered with the PATH that lasts" ported). The web browser cases of `link-ipc.test.ts` are the web pages package's. |
| Window launch requests, sender checks, the preload bridge | `window-launch.ts`, `managed-windows.ts`, `preload.ts`, `client-state-ipc.ts`, `update-ipc.ts` | n/a | One process and typed values: a further window is opened with a `MainWindowLaunch` (`ui/mod.rs`), preferences are the backend's `PrefsStore`, the updater is called directly. There is no message from a page to validate (`window-launch.test.ts` has nothing to test natively). |
| Folder styles for the development copy of a host database | `client-state.ts` (`withInstalledFolderStyles`) | n/a | The development folder takes the installed `client-state.json` whole on every start (`data_dir::seed_client_state`), folder colours and icons included. |
| Chords the system would claim before the page (Cmd+W, Ctrl+Tab, Cmd+Shift+[ ]) | `window-keys.ts` | n/a here | GPUI hands every key to the window first; the chords are rows of the command table (`keymap`). |
| File choosers (private key, password manager file, certificate, host list, log file) | `desktop-dialogs.ts` | done (elsewhere) | Each feature opens the system's dialog itself (`util::file_dialog`, `cx.prompt_for_paths`); GPUI's dialog takes the button's words only ("Use key", "Use list", …), no title and no filters, so "Choose host list" and "Host lists" have no place to show. |
| Local copies of remote files, downloads | `file-ipc.ts`, `download-file.ts`, `local-open.ts` | done (elsewhere) | The files package (`features/sftp/{local_open, download_file}`). The desktop shell's part: unfinished downloads are removed when the app quits (`download_file::Partials::shared().remove_all()` in `desktop::install`, as `will-quit` does). |
| Clipboard reads for paste | `clipboard-ipc.ts` | done (elsewhere) | The terminal reads GPUI's clipboard (`ui/terminal.rs`, `ui/terminal_actions.rs`). |
| Web pages and browsers | `web-pages.ts`, `web-browser.ts`, `web-url.ts` | n/a here | The web pages package. |
| Window buttons dimmed under a modal backdrop on Windows and Linux (ed59060c) | `titlebar-overlay.ts`, `BackdropFade.tsx`, `main.ts` (`setTitleBarOverlay`) | n/a | Electron's buttons are a native overlay above the page, which no backdrop reaches, so their colours follow the fade by hand. Here the buttons are elements of the window's own bar (`muxus_ui::widgets::window_frame::window_controls`) and a backdrop is drawn over the whole window, the bar included: they dim in the same frame (seen in a capture with the launcher open). |
| Tab names from the far end for a session started from the command line or a link | `command-line-launch.ts` (`addressTitle`) | done | The title a launch gives its tab is the address (`link_title`, unchanged); whether the program's own title then replaces it is the tab's rule (`auto_title`, the window package). |
| App menu on macOS: About, Hide, Quit; Window: Minimize, Zoom, Always on Top, Bring All to Front | `main.ts` (`buildMenu`) | partial (set through GPUI, never run on macOS) | `app_menu::{app_menu, window_menu}`; the item's tick and whether it can be chosen follow the app window used last (the menu bar is set anew when they change). Quit asks about unsaved files first. GPUI has no "bring all to front": the item activates the app. |
| Login shell environment | `login-shell-environment.ts` | n/a here | `muxus-local::login_env`. |
| Linux "Open with" applications | `linux-applications.ts` | n/a here | SFTP feature (`features/sftp/linux_apps.rs`). |
| `.deb` package | electron-builder `deb` | done | `packaging/build-deb.sh`: `dpkg-deb --root-owner-group`, Electron's layout (`/opt/Muxus/muxus`), Depends from `dpkg-shlibdeps` plus the libraries loaded at run time (Wayland, Vulkan or EGL), Recommends xdg-utils. |
| AppImage | electron-builder `AppImage` | done | `packaging/build-appimage.sh`: appimagetool when installed (it is not on this machine), else `mksquashfs` (zstd) appended to the AppImage type 2 runtime (downloaded once, magic checked, sha256 printed). |
| Release feed for the packages | electron-builder publish, `hack/update-feeds.mjs` | done | `packaging/release-feed.sh` writes `latest-linux.yml` (AppImage first). The Windows feed merge (`merge_windows_feeds`, `to_yaml`) is ported with `update-feeds.test.mjs` in `updater::feed`. |
| Third-party licenses in the packages | electron-builder `LICENSES.chromium.html` | done | `packaging/third_party_licenses.py`: every crate linked into the binary (cargo metadata, normal dependencies, this target), its declared license and shipped license files, identical texts once (839 crates, 1.3 MB). |
| macOS Local Network usage description | electron-builder `mac.extendInfo` (189005c) | done | `NSLocalNetworkUsageDescription` in the Info.plist `packaging/build-dmg.sh` writes. |
| Distribution build config, signing, Store manifest | `scripts/build-config.ts`, `dist-args.ts`, appx | missing | No Windows/macOS packaging for the Rust build yet (`distribution-config.test.ts`, `store-manifest.test.ts` not ported). |
| `.rpm` package (58de6101) | electron-builder `rpm` | missing | Only `.deb` and AppImage are built for the Rust build; the `rpm` cases of `distribution-config.test.ts` go with the row above. An install from an RPM would have to count as a package-manager install for the updater (`updateDisabledReason`), as the `.deb` does. |

## Packages built from the current release binary

`target-release/release/muxus` (103,345,896 bytes, built 2026-10-12 19:56), version 0.11.1:

| Artifact | Size | Checked with |
|---|---|---|
| `target-release/release/packages/muxus-0.11.1-linux-amd64.deb` | 20,168,092 bytes (19.2 MiB) | `dpkg-deb --info` (control above), `dpkg-deb --contents` (binary, desktop file, 9 icon sizes, licenses, copyright; root-owned, 0755 directories) |
| `target-release/release/packages/muxus-0.11.1-linux-x86_64.AppImage` | 27,949,560 bytes (26.7 MiB) | `unsquashfs -o <runtime size>`: `AppRun`, `muxus.desktop`, `muxus.png`, `.DirIcon`, `usr/bin/muxus` byte-identical to the release binary, icons, licenses |
| `target-release/release/packages/latest-linux.yml` | 537 bytes | read by `updater::feed` |

Not installed on this machine. The binary needs glibc 2.39 (`libc6 (>= 2.39)`), because it
is built on this system; an AppImage for older distributions needs an older build host.

## Screenshots

Settings → Behavior scrolled to the Links group, from `examples/scenes/settings.rs` in the capture
harness (1000×720 at 2×, `MUXUS_SETTINGS_SECTION=behavior MUXUS_SETTINGS_SCROLL=2000`), light
and dark. The sandboxed backend asks the real xdg-mime with the sandbox's HOME, which reads
the system defaults (here KTelnetService for both schemes). There is no reference: the docs
screenshots have no Behavior page, and the browser build shows no Links group, so no pixel
difference is reported.

## Tests

- `muxus-session` (71; the updater's lists below were counted at 45 and are 48 now): `updater::tests` (`updater.test.ts` 9, `store-updater.test.ts` 6, the
  feed transport against a fake web and a loopback server 6, cache folder and process wiring 2),
  `updater::feed` (9, including `update-feeds.test.mjs`), `updater::http` (2), `updater::install` (5),
  `updater::store` (7, including `store-updates.test.ts`), `links::tests` (23,
  `link-handlers.test.ts` plus the Desktop Entry helpers, the registry parser, a backend
  round trip with a scripted xdg-mime, and the question asked while the login shell is still
  being read, from `link-ipc.test.ts`).
- `muxus-app` (50 + 5): `features::desktop` always on top (7, `always-on-top.test.ts` of the
  shell and the words of the client's), unsaved files (7, `unsaved-files.test.ts`), app menu (2), updates (1), events (3), launch planning against a
  sandboxed backend (1), launch menu content (13, `launch-menu.test.ts`), launch menu wiring (7:
  refresh state, Dock items, AppUserModelID, platform choice), Links view logic (2), main log (2),
  single instance (5: hand-over over a real socket, focus, other data folders, stale socket,
  garbage, waiting for a replaced process). `tests/it/desktop_windows.rs` (5) runs both models
  over GPUI's test windows: the command, the windows that follow, a new window, the menu item, a
  window that closes, a system that refuses; quitting with edited files in two of three windows,
  asking twice, staying, and a restart that waits for a window.
- `keymap`: where a window can stay on top, and the command's place in the table (2 of its 66);
  `launcher::catalog`: the command is left out where it cannot run, and marked when on (2).
- `muxus-os` (26): jump list result codes and their precedence (5), machine readings (12: CPU
  time sums, Mach tick and NT time conversions, Windows version name and kernel, drive space,
  the Windows sample), window level (5: where it can be done, the message, a window without a
  handle, a Wayland window, and the exchange with an Xvfb display whose window manager the test
  is), console lines (3, `console-output.test.ts`).
- `features::settings` still passes its 117 tests with the Links group embedded.

## Risks

- The feed constant still names the Electron releases (`FloSch62/muxus`), so the app keeps the
  updater off unless `MUXUS_UPDATE_FEED` names a feed. Point `RELEASE_OWNER`/`RELEASE_REPO` at
  the Rust build's releases before turning it on by default.

## Hook points for the app integration

| API | What it does |
|---|---|
| `desktop::single_instance::acquire(data_dir, &argv)` | First thing in `main`. `Secondary { .. }` → exit. Keep `PrimaryInstance`. |
| `PrimaryInstance::events()` → `DesktopEvents::recv().await` | `DesktopEvent::Launch(request)` / `DesktopEvent::Focus` from later launches. Subscribe once. |
| `PrimaryInstance::sender()` + `DesktopEvent::from_open_url(url)` | macOS `open-url` (GPUI `on_open_urls`). |
| `desktop::events::initial_launch(&argv)` | The launch this process started with. |
| `desktop::launch::plan_launch(&backend, &request).await` | `PlannedAction` (connect target, open profile, connect host, launch folder, open workspace, fail) and the toast. |
| `desktop::updates::init_desktop_updates(&backend, DesktopUpdateInit { before_store_install }, cx)` | After `SettingsPrefs::init`. Installs `SettingsHooks::desktop_update` (merges into existing hooks); `DesktopUpdates::global(cx)` is the observable state. Needs `sftp::local_open::install_dialog_host` for the restart confirmation and the launcher `ToastHook` for toasts. |
| `desktop::main_log::{init_main_log, install_crash_capture, main_log}` | Start of `main`; `main_log` for shell milestones ("starting", "the backend failed to start" with its path in the error box). |
| `desktop::links_view::links_group` | Already embedded in Settings → Behavior. |
| `Backend::link_handlers()`, `Backend::register_link_handler(scheme)` | The Links backend. |
| `muxus_session::updater::AppUpdater` | The updater itself, for anything beyond the hooks. |
| `desktop::APP_ID` | `muxus`: the Wayland app id / X11 class windows must use. |
| `desktop::launch_menu_os::{launch_menu_kind, app_user_model_id, set_app_user_model_id, start_launch_menu}` | The jump list or Dock menu; wired in `ui::run`. |
| `desktop::install(cx)` (called by `ui/desktop.rs::install`, which `ui::run` calls before the first window) | Starts following the windows: which stay on top, which hold unsaved files; forgets a window that closed; removes unfinished downloads when the app quits. |
| `desktop::always_on_top::{watch, used, closed, settle_now}` | A main window opened (it starts on top when the one used last is), got the focus, closed; a window without a switch of its own opened. `ui/desktop.rs` calls them from `observe_new::<AppShell>` and the window's activation. |
| `desktop::always_on_top::{toggle, is_on_top, toggled_message, can_stay_on_top}` | The command (`ui/shortcuts.rs`), the launcher's mark (`ui/launcher.rs`), the toast's words, and whether the system can do it at all. |
| `desktop::always_on_top::{menu_item, menu_click}`, `app_menu::refresh` | The Window menu's item on macOS. |
| `desktop::unsaved_files::set_window_questions(WindowQuestions { app_windows, focus, ask }, cx)` | How the main windows are asked (`ui/desktop.rs` registers it: the shells' windows, `focus_shell_window`, the editors' question through the window's `closing_context`). |
| `desktop::unsaved_files::{quit, may_leave_all, quit_without_asking, quit_agreed, any_window_holds, forget}` | Quit after asking; ask every window (a restart to update); quit when it was agreed; a window that closed. |
| `muxus_os::window_level::{set_always_on_top, can_stay_on_top}`, `muxus_os::console::{error_line, output_line}` (`console_error!`, `console_output!`) | The platform calls. |

## Known differences

- Single instance: Electron's lock is per `userData`; this one is per data folder too, but
  the Rust and Electron builds never hand launches to each other.
- The updater refuses a feed without an installer of this platform's kind instead of
  downloading whatever electron-updater's `findFile` falls back to.
- The AppImage is replaced atomically (staged, then renamed) instead of unlink-then-move.
- A relaunched update waits for the old process to exit before taking the instance lock.
- Always on top: Electron asks Chromium, which asks the window manager; here the window manager
  is asked directly, and whether it agreed is not read back (a manager that ignores
  `_NET_WM_STATE_ABOVE` leaves the window where it is while the app shows it as on top). A
  Linux process without a display has no such command at all.
- Unsaved files: the window's page answers in the same process, so the rule for a page that
  hangs (let go on the second try after 3 s) is kept in the model and never needed. Quitting
  from the app menu asks; closing the last window quits after that window's own question.
- Captures on this machine run on Xvfb (`hack/xshot.sh`), so the scenes list "Toggle always on
  top" where captures under Wayland do not.
- `hack/cross-check.sh` stops in `muxus-import`, whose test dependencies build SQLite and zstd
  with a C compiler for the target; `muxus-os` alone is clean for both targets
  (`cargo clippy -p muxus-os --all-targets --target x86_64-pc-windows-gnu` and
  `--target x86_64-apple-darwin`, `-D warnings`).

## Attribution

No third-party code was adapted. Everything here is ported from Muxus itself (MIT); the jump
list follows Electron's `jump_list.cc` (MIT) without copying it (`ATTRIBUTION.md`). The
AppImage runtime appended by `build-appimage.sh` (AppImage/type2-runtime, MIT) is downloaded at
build time and not stored in the repository. Dependencies added: `futures-util`, `sha2`
(muxus-session, MIT/Apache-2.0); tokio `net` on Windows (muxus-app); `windows` 0.62 and
`windows-sys` 0.101 on Windows, `libc` on macOS (muxus-os, MIT/Apache-2.0; versions the tree
already builds: `windows` stays on the release of gpui, wry and tao so that crate is compiled
once); `raw-window-handle` 0.6 and, on Linux and FreeBSD, `x11rb` 0.13 (muxus-os, MIT/Apache-2.0;
both already in the tree through gpui).
