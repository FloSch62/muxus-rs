# Parity: app (`muxus-app`: the window, its sessions and the feature screens in it)

The main window with live sessions: the startup sequence, the data folder, a
`muxus_term_view::TerminalView` per terminal tab and pane, remote desktop and
management views for the other tabs, how a session ends, reconnects and is
diagnosed, the prompts sessions raise, the status bar, and how every feature
screen (`features/*`) is mounted, opened and answered. The window itself as
Muxus v0.18.0 has it (the sidebar's rail and its panel, the top bar and the
status bar, the rows of tabs, the pane canvas with its tab views and tool
panes, the new tab page, the menus of tabs and what is dragged and dropped)
is tracked row by row in `ui-shell.md`, with its scenes, what was checked by
hand against the client, what is open and where each package plugs in; each
feature's own screens are in its parity file.

```bash
cargo run -p muxus-app                        # the app (debug: development data folder)
MUXUS_SCENE=overview cargo run -p muxus-app   # docs demo catalog, no backend
hack/app-shots.sh --binary target/debug/muxus --out shots   # the eight reference scenes, light and dark, compared
hack/regress.py capture <dir> --bin <examples> --app <muxus>   # every scene of every feature, light and dark
hack/regress.py compare <before> <after>              # share of differing pixels per scene
hack/perf.sh --binary target-release/release/muxus    # throughput, frame pacing, UI blocking, memory
hack/e2e/run.py all --binary target-release/release/muxus   # the real app against real servers (below)
```

## Running on the connections of an installed Muxus

The Rust build reads the Electron build's data: its database
(`$XDG_CONFIG_HOME/Muxus/muxus.sqlite3`), its preferences
(`client-state.json`), `~/.ssh/config` and `known_hosts`, and the vault key
in the OS keyring (service `io.github.flosch62.muxus.password-vault`, the
same entries `@napi-rs/keyring` writes; both use the keyring-core Secret
Service store). To try it without touching the installed data, run it on the
**development data folder**, `$XDG_CONFIG_HOME/Muxus-rs-development`:

```bash
cd muxus-rs
CARGO_TARGET_DIR=target-release cargo build --release -p muxus-app
MUXUS_DEV=1 target-release/release/muxus          # release build on the development folder
# or simply the debug build, which always uses the development folder:
cargo run -p muxus-app
```

On every start the development folder is refreshed from the installed one,
the way the Electron development build refreshes `Muxus-development`
(`electron/src/development-database.ts`):

- the database is copied with SQLite's online backup API from a read-only
  connection, so committed transactions still in the installed app's WAL are
  included and a running Electron Muxus is never disturbed; the copy is made
  in a temporary folder and renamed into place;
- session history storage is pointed back into the development folder, the
  vault gets a `development:<sha256>` id, and an automatic ("never prompt")
  vault's key is copied in the keyring under that id (a master-password vault
  just asks for its password, "Unlock password vault" at startup);
- `client-state.json` (folder order, colors, collapsed folders, every
  preference) is copied as a whole file and renamed into place.

Changes made in the Rust build stay in the development folder and are
replaced by the installed data on the next start, as with the Electron
development build. A release build *without* `MUXUS_DEV=1` uses the
installed folder itself, shared with the Electron build. `MUXUS_DATA_DIR=<dir>`
puts the data anywhere and never seeds (tests and sandboxes).

Checked with `examples/scenes/installed_fixture.rs` (an installed folder with the
documentation's demo hosts, a vault and preferences under a scratch HOME,
written by the backend) and the app started headless on it: the sidebar lists
the hosts with their folders and colors, the vault asks for its password.
`muxus-session/tests/it/development_seed.rs` seeds while the installed backend
keeps running (WAL included, automatic vault key copied, preferences copied).

## Startup (`ui::run`, `electron/src/main.ts`)

1. The data folder is chosen (`DataLocation::from_process`) and created
   (0700); the shell's log starts in `<data>/logs/main.log` with panic
   capture. One tracing subscriber
   (`muxus_session::logging::subscriber::install_app_subscriber`) feeds the
   file and the log viewer: Muxus records at the configured level, other
   crates' errors only. The first line names the version and platform;
   connects, session ends, tunnel starts and failures, SFTP failures and
   remote desktop sessions are logged.
2. One instance per data folder (`single_instance::acquire`): a second
   launch hands its command line to the running one and exits before it
   could seed or open the database. Later launches arrive as desktop events:
   the window comes forward and `launch::plan_launch` resolves the request
   (connect target, link, host, folder, workspace) against the backend's
   catalogs. The launch this process started with runs once the window is up
   (a workspace launch becomes the window's initial workspace).
3. The backend starts (seeding the development folder first, see above).
4. `SettingsPrefs::init`: one preferences entity for every window; each
   window subscribes to `PrefsChanged` and applies theme, fonts, terminal
   schemes, sidebar and status bar changes live. The window's own changes go
   through it (one writer, newest state wins).
5. App-wide feature services: toasts, SFTP services and its question host,
   remote desktop key bindings, settings hooks (log viewer, session import),
   the vault's "New secret…" dialog, command hooks.
6. **Desktop updates are off.** The release feed still names the Electron
   releases, so a Rust build must neither offer nor install them: the in-app
   updater starts only when `MUXUS_UPDATE_FEED=<folder URL>` is set, and the
   plain update check then reads `<folder>/latest.json`. Without the variable
   About says "No updates are published for this build." and the update
   notice never shows.
7. The main window opens (app id `muxus`) with one shared strip of tabs
   unless `groupTabs` is off (`AppShell::sync_tab_grouping`); further windows
   (a host or tab in a new window, a workspace in a new window) open on the
   same backend (`ui/desktop.rs::start_window_launch`).

## Status

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Startup sequence, single instance, launch hand-over | `electron/src/main.ts`, `CommandLineLaunchHandler.tsx` | done | see above; `ui/desktop.rs` performs `PlannedAction`s |
| A window that stays on top; unsaved files asked about before the app quits or restarts to update | `electron/src/always-on-top.ts`, `unsaved-files.ts`, `main.ts` | done | `ui/desktop.rs::install` (called by `ui::run` before the first window): every `AppShell` window gets its switch as it opens and is the one "used last" while it is active; the command `app.always-on-top` runs in its window (`ui/shortcuts.rs`) and the launcher marks it. Quit and "Restart to update" ask each window through `AppShell::ask_about_unsaved_files`; a window's own close asks through the window package. See `desktop.md`. |
| Development data folder seeded from the installed app | `development-database.ts` | done | database by backup API, `client-state.json`, vault id remap and key copy |
| Updater off by default | `updater.ts` | done | only with `MUXUS_UPDATE_FEED`; neutral "no updates" otherwise |
| Data source | `api/*.ts` | done | `data_source::DataSource`: `BackendSource`, `DemoSource`, `LocalSource` |
| Terminal per tab and pane | `components/TerminalViewImpl.tsx` | done | `ui/terminal.rs::sync_terminals` keeps a terminal for every tab with a session; `ui/canvas.rs::render_terminal_session` shows it in its pane, under the tab's open files |
| Session link and output pump | `ws/terminal-socket.ts`, xterm.js write queue | done | streaming output is gathered over an event-loop turn or two, so a `seq` flood is ~1 k updates/s instead of ~35 k; 16 KiB pieces (shorter while the scrollback of a tab still grows: a piece then ends after the line feeds its terminal names, see `terminal-perf.md`, "The first rows of a scrollback"), the UI thread yields every 12 ms (a 1 ms timer; on Windows the task goes to the back of GPUI's queue instead, whose loop paints and takes input after 10 ms of tasks, since a timer there sleeps to the next 15.6 ms tick: `yield_to_event_loop`) |
| Remote desktop tabs | `RemoteDesktopView.tsx` | done | `ui/session_views.rs`: one `RemoteDesktopView` per tab; status, prompts, toasts, reconnects, titles, focus |
| Management tabs (gNMI, NETCONF) | `ManagementView.tsx` | done | same, `ManagementView` |
| Shared auth, host-key and certificate dialogs | `AuthPromptDialog`, `HostKeyDialog`, `DesktopCertificateDialog`, `auth-prompt-text.ts` (6fcf3b7) | done | one queue per window for terminals, desktops, management sessions and tunnel dials; a jump host is named with where the connection is going (`jump_host_text`); the questions of a dial that belongs to no tab are answered as cancelled when what asked closes (`close_prompts_of`, `close_prompts_under`; `ui-shell.md` says where that is wired). A multi-line prompt (Duo's menu) labels its field with the last line and shows the lines before it above the field (`ui/prompts.rs::prompt_text`, auth-prompt-text.test.ts ported) |
| Session end, reconnect, auto-reconnect, tmux/screen reattach | `connection-recovery.ts` | done | |
| Connection diagnostics (D) | `terminal/connection-diagnostics.ts` | done | `session::diagnostics` (the two copies merged) |
| Status bar host statistics | `StatusBar.tsx`, `api/host-stats.ts` | done | `ui/status_bar.rs::poll_host_stats`: every 3 s while the window has the focus, every 15 s while it has not, not at all while no frame of the window is shown |
| What a system OpenSSH tab cannot do (Send BREAK, SFTP menu items, file browser reason, Follow terminal folder, status bar, launcher, saved tunnels, tunnel editor, host menu on Windows) | `system-openssh.ts`, `TabStrip.tsx`, `QuickLauncherDialog.tsx`, `ForwardingPanel.tsx`, `TunnelEditorDialog.tsx`, `HostContextMenu.tsx`, `StatusBar.tsx` | done | `hosts::system_openssh`; tabs keep `system_open_ssh` from `ready`. The containers menu is greyed as the environments port does (`environments.md`); script greying belongs to the scripts work |
| Host editor, bulk edit, organize, folder dialog, launch group | `HostEditorDialog.tsx`, `SessionSidebar.tsx` | done | `ui/host_actions.rs`: every sidebar menu item; deletes behind the client's questions; order writes; Add host card and button; "Save & connect" |
| Shared sessions in the window: the + menu, a followed folder's icon, tooltip, failure mark and menu entries, the dialogs, the checks while the app runs | `SessionSidebar.tsx`, `sidebar/AddMenu.tsx`, `SharedSessionsWindowDialog.tsx`, `SharedSessionsSync.tsx` | done | `ui/shared_sessions.rs`, `ui/sidebar_menus.rs`; see `shared-sessions.md` |
| Sidebar drag and drop | `useTreeDnd.ts` | done | `ui/sidebar_dnd.rs` on `sidebar::tree_dnd`; hosts into folders and between siblings, folders into and beside folders, selections together, the root target, folders opened while hovered; tested headless (`ui/sidebar_tests.rs`, see `ui-shell.md`) |
| Host sessions menu | `HostSessionsMenu.tsx` | done | anchored at the row's edge (sidebar side aware); status dot, "Current tab"/"Tab N", details, the last two lines of output, "New session" with the middle-click hint |
| Terminal scrollback kept across restarts | `TerminalViewImpl.tsx` (`persistSnapshot`) | done | output marks the tab dirty, a snapshot is stored after 1.5 s of quiet and every 10 s; closing the window flushes; a restored tab replays it before it connects |
| "New secret…" in host fields | `VaultSecretField.tsx` | done | opens the vault's secret dialog; the field takes the new secret |
| Settings window, shortcuts editor | `SettingsWindow.tsx`, `ShortcutsDialog.tsx` | done | the rail's two buttons, `app.settings`, `app.shortcuts`, local shell settings; the dispatcher stands down while a chord is recorded |
| Quick launcher, host picker, quick connect | `QuickLauncherDialog.tsx`, `quick-launcher-results.ts`, `HostPickerPopover.tsx` | done | every result kind and action of v0.18.0 (`dialogs-a.md`); `launcher_context` hands over the tabs in the order they were used, whether a host is being edited and whether the window stays on top; tunnels start with the shared prompts (`forwarding::start::start`), and a sign-in that was cancelled is no error. "Open source control" shows the sidebar's Source control view (`show_source_control` in `ui/launcher.rs`), "Open workloads" its Workloads view; a host, a local terminal and a saved shell open as what new terminals are set to be (`connect_host`, `open_local` and `open_shell_profile`, over the rule of `ui/rex.rs::new_terminals`) |
| Workspaces (restore, autosave, dialog, new windows) | `workspace-persistence.ts`, `WorkspaceDialog.tsx` | done (0.18) | the window implements `WorkspaceLayoutHost` through a layout mirror (the runtime never reads the shell mid-update); one `WorkspaceBus`; restore waits for the vault's startup unlock; groups restored with `MultiExec::set_groups`. The layout of 0.18 is stored whole and as the client writes it (tiling, tab views, the hosts and monitor tabs, tool panes, pages: `features::workspaces::layout::window_snapshot` over `state::workspace_snapshot::window_layout`), and the workspace hears of every change to the tabs, the tab in front and a tab's place in its row included. The top bar's workspace menu names, renames, copies and switches (`ui/top_bar.rs::workspace_menu`, `switch_workspace`); a split is saved as a workspace from the menus of tabs (`ui/tab_placement.rs::save_split`). Opening or restoring a workspace asks first when sessions would end and when files are unsaved, from the menu and from the dialog; a workspace opened over tabs of its own ids ends their sessions and connects its tabs. Checked step by step against the client (`ui-shell.md`, "Checked by hand against the client") |
| Command buttons, action bar, command menu, multi-execution | `ActionBar.tsx`, `CommandButtonMenu.tsx`, `MultiExecControl.tsx` | done | command hooks route typing, focus, secrets and the caret to the window the command ran in; buttons are typed at the host's paste pace and mirrored at each host's; typed keys reach mirrored terminals with each host's own Backspace and Enter, pastes are pasted by each mirrored terminal; the count on the multi-execution button is bare until input is mirrored and smaller on the bar of focus mode (`MultiExecControl::set_compact`) |
| Paste paths: host Enter key, prompt waiting, the stop note, look-alike preview, paste progress and cancel | `TerminalViewImpl.tsx` (`pasteText`, `pasteIntoSession`, `paste-progress`, `onContextMenu`), `state/paste-progress.ts` (`PasteProgress`, `pasteProgressLabel`, `pasteProgressPercent`, `markPasteStopNoted`, `pasteStoppedNotice`, `cancelPaste`), `PasteProgress.tsx` (`TabPasteProgress`, `PasteProgressOverlay`), `PasteConfirmDialog.tsx` | done | `ui/terminal.rs`, `ui/terminal_typing.rs`, `ui/paste_dialog.rs`, `ui/paste_progress.rs`, `state/paste_progress.rs`. A running paced paste shows on its tab (a 13px warning ring after the pin, "Pasting line n of m. Click to cancel.") and over its terminal (the Paper at the bottom right: paste icon, the line caption over a determinate warning `LinearProgress`, Cancel); both cancel it in every mirrored terminal (`paste-cancel`). The progress goes when the paste is done, cancelled or stopped, and when the session's channel closes (a window it returns to is sent it again). The view's own right-click paste (and its paste action) goes through the app's paste command, previewed and paced like it (`TerminalView::set_app_pastes`, `TerminalViewEvent::PasteRequested`). Shell test `a_paced_paste_shows_its_progress_until_it_is_cancelled`, view test `a_right_click_paste_goes_to_the_app_when_it_paces_pastes`. |
| Send text file | `terminal/send-text-file.ts`, `TabStrip.tsx`, `TopBar.tsx`, `keymap/commands.ts`, `QuickLauncherDialog.tsx` | done | `terminal.send-text-file` (unbound), the tab menu and the terminal menu; the launcher lists it only for serial, Telnet and SSH tabs; the file is read off the UI thread |
| Vault: startup unlock, send secret | `PasswordVaultStartupUnlock`, `SendSecretMenu` | done | the unlock keeps the keyboard while it asks |
| SFTP: the sidebar's File browser view, the files tool of a pane, SFTP window, editors, drop to upload | `AppShell.tsx`, `Sidebar.tsx`, `ToolPane.tsx`, `file-browser.ts` | done | `ui/sftp.rs` (the sidebar's view, which can fill the window, and the open files above a terminal or a tool), `ui/tool_pane.rs` (the files tool with a connection of its own); file links in terminals open in the editor; a file that is only looked at opens in the temporary tab; unsaved files are asked about before tabs close; a tab that shows files has the keyboard in their list when it comes to the front, and its filter gets it back (`ui/tool_pane.rs::focus_files_pane`) |
| Session history, log viewer, session import, forwarding panel, update notice | `SessionHistoryDialog`, `LogViewerDialog`, import dialogs, `ForwardingPanel`, `UpdateNotification` | done | the rail (session history; Port forwarding is a view of the sidebar and the Ports tool of a pane), launcher, settings hooks |
| Tab menu, rename, overflow | `TabStrip.tsx`, `TabContextMenu.tsx`, `TabPlacement.tsx`, `useTabViewport.ts` | done (0.18) | the rows of a tab's menu are data (`state::tab_menu::tab_menu`) for every kind of tab: placing and splitting, "Pane layout", tab views and windows, "Session actions" (reconnect + tmux/screen, force reconnect, logging), "Send special key", flags, multi-execution, the rows that close and "End terminal…" for a terminal a server keeps; `ui/tab_menu.rs` draws them and carries them out. The flags and the drawings of the layout menu are walked and chosen with the keyboard; the menus of a tab and of a terminal fade in over 120 ms, and those of a terminal fade out. A full row scrolls under arrows and with the wheel, wherever on the row it turns, and lists its tabs. See `ui-shell.md` |
| Rows of tabs, pane canvas, tab views, tool panes | `TabStrip.tsx`, `GroupControls.tsx`, `layout/PaneCanvas.tsx`, `ToolPane.tsx` | done (0.18) | one shared strip with tab groups and up to four tab views, or a strip on every pane (`groupTabs`); panes as sheets with headings, dividers, zoom and focus mode; the tools of a pane (File browser, Ports, Source control, Workloads, a host's statistics), the hosts tab, the host monitor and saved web pages as tabs. `ui/strip.rs`, `ui/group_controls.rs`, `ui/canvas.rs`, `ui/pane_heading.rs`, `ui/tool_pane.rs` over `state::tab_strip` and `state::pane_canvas`. The outline of a pane and the line of a divider change over 120 ms; the rail's colors, its connector and the corner of the card take the client's times, and a panel that fills the window grows out of the sidebar over 200 ms; nothing of it moves where the system asks for less motion (read at start-up and when the window becomes the active one). Rows, tests and pictures in `ui-shell.md` |
| New tab page and the pane that asks what to show | `EmptyPane.tsx` | done (0.18) | `ui/new_tab.rs` over `state::new_pane`: the field, the cards, "Sessions" (what hosts keep running in Rex and in tmux, from the window's Rex hub) and "Hosts", an address typed in the tab's place |
| Drops on rows of tabs and on the canvas (tabs, headings, hosts, sessions, the rail's tools) | `useTabDrop.ts`, `canvas-drop.ts`, `layout/PaneCanvas.tsx` | partial (0.18): the hosts tab's session rows | `ui/tab_drag.rs`, `ui/canvas_drop.rs` over `state::canvas_drop`: over an aim the pointer says what letting go does (`aim_cursor`), the aim stays put where less motion is asked for, the line under a row that would take a drop fades in and out, and the copy a dragged tab leaves in its row has the client's colors; missing: drags of the hosts tab's session rows (`ui-shell.md`, "Open") |
| Terminals a server keeps: closing, ending, one more of a session, reading hosts | `rex-actions.ts`, `rex-sessions.ts`, `rex-tabs.ts` | done (0.18) | one hub per window for a Rex server and a host's tmux alike (`features::rex::hub::RexHub`), joined to the window in `ui/rex.rs`; see `rex.md`, `tmux.md` and `ui-shell.md` |
| Questions before sessions end: closing tabs, panes and the window, replacing tabs, forced reconnects | `DialogHost.tsx`, `session-actions.ts` | done (0.18) | `ui/closing.rs` asks the model's `Question` values (`request_close_tabs`, `request_close_pane`, `request_force_reconnect`) with "Don't ask again"; unsaved remote files are asked about first (`after_unsaved_files`); a tab whose terminal a server keeps asks whether to detach or to end (`request_close_tab_terminal`) |
| Session logging controls | `TopBar.tsx`, `session-actions.ts` | done | start/stop, log to file (save dialog with the backend's suggestion), show, pause, input capture |
| Open/move a tab in a new window, drag a tab out | `tab-transfer.ts`, `tab-drag.ts`, `electron/src/tab-detach.ts` | done (0.18) | "Open in new window" starts the tab's session once more, under the name Muxus gave the tab; a move hands the tab itself over, whatever it shows (the hosts tab and the host monitor too), with its live session, its pin and its identity (`ui/tab_actions.rs::open_tab_in_new_window`, `MainWindowLaunch::Tab`; checked end to end for a session); a session that arrives is ready at once and keeps the name its program gave the tab; a tab let go outside its window goes to the Muxus window under the pointer (where window positions are known: not on Wayland) or into a window of its own (`ui/tab_drag.rs`) |
| Interface zoom | `applyInterfaceZoom` | done | Settings → Appearance "Interface scale" (80–150%), applied live to every window. `muxus_ui::zoom`: `px` scales CSS sizes, the rem follows, `layout_px`/`unzoom` convert values already in layout space, `window_px` keeps window geometry unscaled. Like Electron there is no chord for it; Ctrl+Shift+=/−/0 zoom the terminal font |
| Secondary windows (settings, SFTP) | `BrowserWindow` frame | done | client decorations with the window controls on every window (`app_window_options`); the close button runs the window's close hooks (`on_close_request`) |
| Keyboard shortcuts | `keymap/*` | done | every command id of the client is handled (`ui/shortcuts.rs`); the window hears them in an empty window and when what had the keyboard is no longer shown; tooltips and menu rows name the chord the user has bound (`AppShell::chord_tooltip`) |

## Performance

`hack/perf.sh`, release build, headless GNOME Shell with lavapipe (software
rendering, so frame times are pessimistic), one plain bash tab. The current
run is under "Final verification"; `terminal-perf.md` has the history.

- **Opening tabs.** The 300–400 ms "stall" reported before was a frame gap:
  after the tabs open nothing needs painting for a while (the hidden tabs
  dial 250 ms later). The harness now measures how long the UI thread is
  busy in one go (a 4 ms heartbeat's lateness, for two seconds after the
  tabs open). That was 59–70 ms: nine local shells dialled in one turn, each
  fork of the 200 MB process holding the UI thread up for 5–8 ms. Hidden
  tabs opened together now dial 20 ms apart: 35 ms.
- **Output updates.** A `seq` flood arrived as ~300-byte events and each
  became its own UI update (~35 k/s). Streaming output is now gathered over
  one or two event-loop turns (no timer: waiting backs the session up and
  slowed `seq` to 1.5 s in a trial): ~1 k updates/s.
- **Idle.** Rows are cached by the engine's content generation, so a blink
  rebuilds the cursor only. The status bar stops polling while the window is
  hidden.

## Final verification

- **`cargo xtask ci`** (fmt, clippy with `-D warnings`, tests, layering,
  style): green. Workspace tests: 2526 passed, 0 failed, 6 ignored.
- **Screenshots.** `hack/regress.py` captured all 160 scenes before and
  after the consolidation (TextField/Select on FormField, the shared Monaco
  theme, grey tokens, the merged helpers). 129 are pixel-identical; 28 stay
  under 0.25%: the command buttons dialog (0.20%, its floating labels and
  select value now sit where FormField puts them, about one device pixel
  higher), workspaces (0.15%), launcher-empty (0.10%), history, log viewer
  and management scenes (0.01–0.09%, clocks and timestamps). Three changed
  for the better: the dark management review dialog (its baseline caught an
  empty desktop) and the raw JSON editor, light and dark (see
  `management-ui.md`). That run was before the window was rebuilt for 0.18. For the window
  of 0.18 `hack/app-shots.sh` compares eight scenes with the reference
  pictures of v0.18.0, light and dark: the numbers are in `ui-shell.md`
  under "Scenes" (overview 1.25% / 1.22%, panes 2.48% / 2.29%).
- **Performance** (`hack/perf.sh`, release, two runs): `seq 1 2000000`
  1.04–1.05 s, `cat` of 50 MB 1.24–1.34 s; worst p95 frame gap 20.6–26.8 ms;
  opening nine tabs blocks the UI thread for 15.5–24.9 ms at most; RSS
  193 MiB with one tab, 195 MiB with ten; CPU idle 0.0%, right after `seq`
  0.0%, ten idle tabs 0.0%.
  After the end-to-end pass (zoom, scrollback snapshots): `seq` 1.06–1.07 s,
  `cat` 1.41–1.74 s, worst p95 frame gap 20.6–26.5 ms, nine tabs block the
  UI thread for 27.1 ms at most, RSS 195/197 MiB; see `terminal-perf.md`.

## End-to-end pass (`hack/e2e`)

The real app, driven through a headless GNOME Shell, against servers in
Docker. Nothing touches the real data: the app runs with a scratch HOME (its
`~/.ssh/config` names the containers) and `MUXUS_DATA_DIR` in the work folder.

```bash
hack/e2e/run.py all --binary target-release/release/muxus   # up, every scenario, down
hack/e2e/run.py all --only tunnels_carry_traffic_and_show_state --keep
hack/e2e/run.py up --binary B --work DIR     # servers, desktop and app; stays up
hack/e2e/run.py ctl --work DIR shot out.png  # one desktop request: click X Y, key ctrl+t, type TEXT, windows, ...
hack/e2e/run.py test --work DIR [--only A,B] # scenarios against a running `up`
hack/e2e/run.py down --work DIR [--images]   # containers, scope, scratch folders
```

- `containers.sh`: images `muxusrs-e2e-{sshd,telnet,vnc,rdp}` on network
  `muxusrs-e2e-net`, ports on 127.0.0.1 only: ssh 22201 (key, password,
  keyboard-interactive and a user without forwarding; an HTTP server on its
  8080), a jump host on 22202 and an inner host reachable only through it,
  22203 left out of `known_hosts` for the host-key prompt, telnet 22323, VNC
  25900, RDP (xrdp) 23389.
- `desktop.py`: gnome-shell `--headless --wayland` in a
  `systemd-run --user --scope -p MemoryMax=6G -p MemorySwapMax=0`, input
  through Mutter's RemoteDesktop (keysyms), screenshots, window lists through
  `org.gnome.Shell.Introspect`, file choosers through the GTK portal. An
  `ibus-daemon` stub keeps the real one (which grew to gigabytes) out.
- A serial line: a socat pty pair with `serial_echo.py` as the far end.
- `scenarios.py`: logging records connections; the SFTP browser follows the
  terminal's folder; the SFTP window closes; password, key,
  keyboard-interactive, jump host and host-key sign-ins; telnet, serial and
  local terminals; VNC and RDP; SFTP upload, download, new folder, rename,
  delete and the editor; local, remote and SOCKS tunnels carrying HTTP with
  the forwarding badge following them; a denied forward and a port in use
  showing their errors; tunnels from `~/.ssh/config`. All nine passed on the
  release build before the window was rebuilt for 0.18; the tunnel scenario still looks for
  the badge in the top bar, and the badge is on the sidebar's rail now.

What the pass found and fixed: the SFTP list cancelled by every render's
folder sync; the tunnel badge only polled from the launcher and "Save &
start" lost (Close before Saved); the SFTP window without decorations on
GNOME; `main.log` without a subscriber; menus, selects and autocompletes in
dialogs drawn under them yet catching clicks; toasts under dialogs; tooltips
left over dialogs; an empty keyboard-interactive dialog after a PAM
password; silent file choosers without a portal (now a fallback path and a
toast); the editor taking the keyboard back on every render; scrollback not
kept across restarts; overlay actions lost when Close came first.

Known open: in debug builds the remote editor can drop keys typed very fast
(release is fine); a tooltip can stay when the toolbar shifts under a still
pointer; a tooltip at the window's right edge is clipped.

## Needs from other crates

- `muxus-term-view`: `TerminalView::cursor_anchor` (added here) places the
  command and send-secret menus at the caret; the search box takes its
  colors from the muxus-ui theme.
- `muxus-session`: the update check is off without `MUXUS_UPDATE_FEED`
  (`UPDATE_FEED_VAR`, `process_update_manifest_url`); the development folder
  seeds `client-state.json` too.
