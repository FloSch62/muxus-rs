# Parity: settings (`muxus-app/src/features/settings`)

The settings window of v0.18.0, its fourteen sections under four headings, the window
themes and the keyboard: `client/src/layout/SettingsWindow.tsx`,
`components/SettingsDialog.tsx` (`SettingsBody` and every section), `SettingsLayout.tsx`,
`ThemePicker.tsx`, the section components and `components/ShortcutsDialog.tsx`, plus the
logic they use (`settings-search.ts`, `keymap/`). Preferences are owned by
`muxus_session::Backend` (`prefs`, `set_prefs`, `client_state_item`).

```bash
hack/cargo-gate.sh test -p muxus-app --lib --tests features::settings   # 190 tests
hack/cargo-gate.sh test -p muxus-app --lib --tests keymap::              # 65 tests
hack/cargo-gate.sh build -p muxus-app --example scenes
hack/shot.sh --size 1000x720 --env MUXUS_WINDOW=fullscreen --env MUXUS_THEME=dark \
  --env MUXUS_SETTINGS_SECTION=terminal out.png -- target/debug/examples/scenes settings
```

The example (`examples/scenes/settings.rs`) starts a sandboxed backend (scratch data folder and HOME),
seeds the docs screenshots' preferences (`hack/capture.mjs` BASE_PREFS plus its highlighting
rules), the demo hosts and tunnels of `hack/demo-env.mjs` and the demo's logging policy, then
opens the window. `MUXUS_SETTINGS_SECTION` (`appearance`, `tabs`, `sidebar`, `keyboard`,
`terminal`, `input`, `highlighting`, `local-shells`, `ssh`, `rex`, `passwords`, `logging`,
`data`, `about`), `MUXUS_SETTINGS_SCROLL`, `MUXUS_SETTINGS_SHORTCUTS=1`, `MUXUS_THEME`
(`light`, `dark`, `os`), `MUXUS_SETTINGS_THEMES=<light>,<dark>`,
`MUXUS_SETTINGS_SCHEMES=theme` and `MUXUS_DATA_DIR` choose what it shows.

## The sections

| Heading | Sections (id) |
|---|---|
| Interface | Appearance (`appearance`), Tabs & panes (`tabs`), Sidebar & files (`sidebar`), Keyboard (`keyboard`) |
| Terminal | Display (`terminal`), Input & clipboard (`input`), Highlighting (`highlighting`), Local shells (`local-shells`) |
| Connections | SSH (`ssh`), Rex & tmux (`rex`), Passwords (`passwords`) |
| Data | History & logging (`logging`), Backup & import (`data`) |
| (none) | About (`about`) |

The sections of 0.16 that are gone: Behavior (its rows are under Tabs & panes, Sidebar & files
and SSH), X11 forwarding (a group of SSH) and Debug (the Troubleshooting group of About).
Their ids (`behavior`, `x11`, `debug`) no longer name a section, as in the client.

## Hook points for the app

| API | What it does |
|---|---|
| `SettingsPrefs::init(backend, prefs, cx)` | Installs the shared preferences entity (a GPUI global). Call once at startup with `backend.prefs()`. Calling it again replaces the state and notifies listeners. |
| `SettingsPrefs::global(cx)` / `.read(cx).prefs()` | The current `PrefsState` for every window. |
| `SettingsPrefs::update(cx, \|prefs\| ...)` | Changes preferences: listeners hear at once, the state is written through `Backend::set_prefs` in the background (one write at a time, always the newest). |
| `cx.subscribe(&prefs_entity, \|_, _, event: &PrefsChanged, cx\| ...)` | Live application. `PrefsChanged { previous, current }` with `changed(\|p\| p.font_family.clone())`. The window theme (`themeMode` with the light and the dark theme chosen, `prefs_model::wanted_theme`), the X11 switches (`put_x11_settings`) and the debug log level (`put_log_settings`) are applied by the entity itself, as `App.tsx` does. `apply_theme(cx)` re-resolves `System` after an OS appearance change. |
| `SettingsPrefs::reload(cx)` | Re-reads `client-state.json` (another process wrote it; a restore with preferences calls it). |
| `open_settings_window(Some(SettingsTarget { section, item }), cx)` | `showSettingsWindow`: focuses the open window and shows the target, or opens it where it was left (`settings-window-state.json`, moved onto the display it overlaps most) or centred on the active window, 1000×720 by default, min 560×420. Returns `(AnyWindowHandle, Entity<SettingsWindow>)`. `item` is a group's title: the page scrolls to the group and outlines it (`groupTarget`), for example `Import from other clients`. |
| `open_shortcuts(cx)` | Opens the settings window at Keyboard, whose page is the shortcut editor. |
| `ShortcutsDialog::new(prefs_entity, window, cx)` + `ShortcutsEvent::Close` | The editor as a sheet any window can mount (the top bar's keyboard button). `ShortcutsDialog::inline` is the same editor drawn in the Keyboard page (`settings_parts`). While either records, `chord_capture_active(cx)` is true and the window's shortcut dispatcher must stand down. |
| `set_settings_hooks(SettingsHooks { .. }, cx)` | What settings ask of the rest of the app: `open_log_viewer` (About → Troubleshooting → View logs), `import_sessions(SessionImportSource::{MobaXterm, SecureCrt})` (Backup & import), `desktop_update` (the in-app updater's state and actions for About), `sr_language_downloads` (the "Downloaded for checking" row of Sidebar & files → Nokia SR configs, drawn by the editor's language server feature). A missing hook shows a toast, or for the last one the client's own "Could not read what is downloaded." |
| Key context `AppShortcuts` (`keymap::dispatch::SEARCH_SHORTCUTS_KEY_CONTEXT`) | A search field that sets it keeps only the chords that edit its text; pane, tab and application shortcuts run from it (`runs pane, tab and app shortcuts from a search field`). |
| `SettingsWindow::pin_x11_status` | Shows a fixed X11 status (previews and tests). |

## Status

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Settings window: own native window, title bar as drag region, client-side frame and controls, Esc closes, unsaved logging edits hold the window (prompt "Discard changes" / "Keep editing") | layout/SettingsWindow.tsx, electron/src/main.ts (`createSettingsWindow`) | done | Frame code duplicates the binary's `ui/window_frame.rs` (`view/frame.rs`) until the frame moves into the library. Wayland ignores window positions, so only the size is restored there. |
| Placement: opens centered over the window it was opened from, kept on that window's display, at the size it was last left (and maximized if it was) | electron/src/window-placement.ts, main.ts (v0.15, 4f18db5) | done | `muxus_store::prefs::window_state::window_bounds(size, owner, work_areas)`; `settings-window-state.json` keeps `{ width, height, maximized }` (positions saved by earlier versions are read and dropped); window-placement.test.ts ported |
| Search settings: field above the section list, ranked results with section › heading, Ctrl/Cmd+F, pick opens the section, scrolls to the setting and outlines it for 2.5 s | settings-search.ts, SettingsSearch.tsx, SettingsDialog.tsx, SettingsLayout.tsx | done | The index of v0.18.0 in `search.rs` (every row and group where it now is, the commands of the shortcut editor and its gesture and editor rows, the rows only one platform shows), with settings-search.test.ts ported, including the check that every row and group of the views is indexed (it reads the Rust views). Where a page leaves a setting out, its group is outlined instead (`group` of `SettingsFocusTarget`). The view is `view/search.rs` on the kit's `Autocomplete` (unfiltered, auto-highlight, no popup button, wider list, clear on pick/Escape). In a narrow window (below 600px) the field sits above the section picker. The index has no entry for Rex & tmux (see below) nor for "GPU renderer (WebGL)". |
| Section navigation under the headings Interface, Terminal, Connections and Data, deep links (`section` + `item`), leave-logging confirmation, unsaved dot with tooltip | SettingsDialog.tsx `SECTION_GROUPS`, `useSettingsNavigation`, `SettingsBody` | done | `section::{SECTION_GROUPS, SettingsNavigation}` (tested). The list is 196px wide and the page at most 760px. Below 600px (MUI's `sm`) the section list gives way to the search field and a full-width section picker above the page, whose side padding drops to 16px. |
| Live cross-window preference sync | zustand persist + desktop bridge | done | one in-process entity; see hook points |
| Settings layout language (page, group, row, row select, status text) | SettingsLayout.tsx | done | `view/kit.rs` |
| Appearance → Window: Light / System / Dark, and the eight window themes as cards with a drawn preview; a card picks its theme and its mode, and under System one light and one dark card are checked | ThemePicker.tsx, AppearanceSection.tsx, appearance.ts | done | `view/theme_picker.rs`: the previews are painted from the theme's own tokens and its terminal scheme on a 164×86 drawing (`PreviewColors`), four cards a row down to two in a narrow page; `pick_theme` and `theme_checked` are tested. The shared preferences install the chosen theme (`prefs_model::wanted_theme`, tested), so every window follows. |
| Appearance: interface scale, layout (sidebar and command bar sides with the live preview), status bar items | AppearanceSection.tsx (`LayoutSettings`), LayoutPreview.tsx | done | The preview shows the rail with its panel as a card; the file browser has no row of its own any more (it is a view of the sidebar). Interface scale is applied by the app (`ui/features.rs`, `muxus_ui::zoom::set_zoom`). |
| Tabs & panes: Tabs (confirm before closing a live terminal, and a desktop or device connection; close the tab when its shell exits; program status; one tab strip for all panes; tab numbers) and Split panes (new splits continue the session, the two indicators, dimming) | TabsSection.tsx | done | `view/tabs.rs`. "Show tab numbers" names the modifier of the platform (`texts::tab_number_options`). |
| Sidebar & files: Hosts (open gesture, find and refresh containers, clusters and VMs), File browser (open gesture), Nokia SR configs (the check switch, what is downloaded), Source control (the switches, refresh, and the hosts whose source control is off, turned on again from their chip) | SidebarSection.tsx, sr-language/SrLanguageDownloads.tsx | done | `view/sidebar.rs`. The hosts without source control are read from the hosts API (`ssh_config`, `saved_hosts`) and turned on by clearing the host's `sourceControl` metadata. "Downloaded for checking" is the `sr_language_downloads` hook. |
| Display: terminal colors (a scheme per mode that follows the window theme until one is picked: "Match Linen", with what it brings in the description; text and background color with "Use scheme color"), custom schemes, terminal font, cursor, buffer | TerminalSection.tsx, TerminalSchemeSelect.tsx (`firstMode`, `matchTheme`) | done | `view/terminal.rs` (`MatchTheme`, tested with the eight themes), `view/scheme.rs::terminal_scheme_groups(custom, SchemeMode)` with terminal-scheme-groups.test.ts ported. The font family is a free-solo `Autocomplete` over the bundled, installed and generic families (`terminal_font_families`); installed fonts drive the warning and the description. The sliders are the kit's `Slider` (small, 180px), stepping by keyboard too. The "Buffer & rendering" group is "Buffer": its "GPU renderer (WebGL)" switch is not shown, since GPUI always paints on the GPU and there is nothing to switch. The `webglRenderer` preference is kept (saved values round-trip through import and export) so settings shared with the TypeScript app do not lose it. |
| Custom color schemes: new from a copy, import one or more files (Windows Terminal, iTerm2, Muxus) reported in one message, export one/all, rename, delete, color editor with preview | CustomTerminalSchemeSettings.tsx, custom-schemes.ts (v0.15 d11e94d) | done | file logic is `muxus-term::custom_schemes`; the multi-file import (a file that cannot be read does not stop the others, schemes whose colors are present are skipped, one summary) is `muxus-term::scheme_import` with its tests ported |
| Color wells | `<input type="color">` | done (replaced) | the browser opens the system dialog; here a popover with a saturation/value square, hue strip and hex field |
| Input & clipboard: Clipboard & mouse (right-click, middle-click, the click that opens terminal links, copy on select, OSC 52, the two paste confirmations) and Paste pacing | TerminalInputSection.tsx | done | `view/input.rs`. Middle-click says what Linux pastes (`texts::middle_click_texts`); the link click offers the modifier of the platform (`link_activation_options`, tested). |
| Local shells: default profile, automatic shell, saved profiles (add, edit, delete, outline when opened for one), WSL distributions on Windows with their state | LocalShellProfilesSection.tsx | done (the WSL rows cannot be run here) | profile helpers and their tests are `muxus-local::profile`; a distribution shows its picture, its state, "Default distribution" and its command (`texts::wsl_state_label`), and "Start" or "Stop…" (`WslStateButton`: hidden until WSL said whether it runs, a spinner in its place while under way, "Stop “name”?" asked first, a failure in a toast). The rows read the list every window shares (`features::wsl::WslFeed`): "Looking for WSL distributions…", "The installed distributions could not be read.", "No WSL distributions are installed.". Headless test `the_settings_start_a_distribution_and_ask_before_stopping_one`; scene `MUXUS_SETTINGS_WSL=1` or `starting` |
| History & logging: Terminal history (restore terminal history), default and local policies, log files, storage and retention, save bars, drafts that follow refetches | SessionLoggingSection.tsx, SessionLoggingPolicyFields.tsx, settings-draft.ts, session-logging-policy.ts | done | `view/logging.rs`, `draft.rs` (tests). The host editor's copy of the policy fields still carries the wording of 0.16 ("normalized transcript", "Rotate part at"): it belongs to the host editor. |
| Highlighting: global rules, reusable profiles (new, built-in add/reset, import, export, rename, delete), rule editor (colors popover, flags, move, delete, JSON editor with Ctrl+Enter) | HighlightProfilesSection.tsx, KeywordHighlightRulesEditor.tsx | done | slow-pattern notifications are not subscribed (the error shows on the next render) |
| SSH: New hosts (where they are saved), Connecting (the summary, keepalive), Staying connected (automatic reconnect), X11 forwarding, Links (the system handler for ssh:// and telnet://) | SshSection.tsx, X11Settings.tsx, LinkHandlerSettings.tsx | done | `view/ssh.rs`, `view/x11.rs` (a group now: its three rows, the status alert, a skeleton while the status loads). The Links group is backed by `muxus_session::links` (`Backend::link_handlers`, `register_link_handler`); see `desktop.md`. |
| Rex & tmux | RexSection.tsx | done | `view/rex.rs`: new terminals, what the close button does on a kept terminal, monitoring every listed host, the question before ending, and what happens to links programs ask to open, with their entries in the search index. The window hands the values to its Rex hub. |
| Keyboard: the page is the shortcut editor (filter, Restore defaults, a group of rows for each kind of command, then the gestures and editor keys that cannot be changed); on a Mac, Terminal input → Option key first | KeyboardSection.tsx, ShortcutEditor.tsx | done | `view/keyboard.rs`, `view/shortcuts.rs::settings_parts` (dense rows: the chords as chips, + and the reset arrow while the pointer is on the row). The notice while recording stands above the groups and does not stick to the top of the page when they scroll. |
| Keyboard shortcuts editor: search, record (add/replace), remove, reset one, restore defaults, conflict warning with the commands a chord is shared with, gestures (following the settings that make them work) and editor keys | ShortcutEditor.tsx, ShortcutsDialog.tsx | done | One entity for the sheet and for the Keyboard page (`ShortcutsDialog::{new, inline}`, `EditorModel`); uses `crate::keymap::keystroke::chord_event`; the chip delete icon is drawn (MUI's `Cancel` glyph is not bundled). Command buttons with a shortcut follow in a section of their own, one chord each, checked with `command_button_shortcut_conflict`. |
| The command table and the chord rules: every command of v0.18.0 with its defaults per platform, chords the shell owns, Alt over a character key on macOS, special keys that run once per press, what a search field and a web page keep | keymap/commands.ts, bindings.ts, chords.ts, command-button-shortcuts.ts, shortcuts.ts | done | `crate::keymap::{commands, bindings, chords, command_buttons, hints, dispatch, run}` with keymap.test.ts and the pure cases of command-button-shortcuts.test.ts ported (the cases on DOM focus and keyup bookkeeping have no counterpart: GPUI delivers a key press once, to one dispatcher). "Toggle always on top" (`app.always-on-top`) is in the table where the window's system can be asked (`keymap::commands::can_stay_on_top()`: Windows, macOS, X11; see `desktop.md`) and left out under Wayland, as the client leaves it out there and in a browser. |
| Confirm pastes with look-alike characters | SettingsDialog.tsx (`pasteWarnLookalikes`) | done | Input & clipboard, under "Confirm multiline pastes" |
| Passwords: vault status and actions, master-password dialog (create, change, repair, unlock, policy), saved passwords (view/edit, forget), secrets (add, view/edit, delete with command-button and login-sequence warnings), remember-by-default | PasswordVaultSection.tsx, VaultSecretDialog.tsx | done | |
| Passwords → Password managers: connected managers with their state, Connect and edit dialog (per-kind fields, Browse, missing program), Unlock dialog, Lock, Check again, Disconnect with confirmation | PasswordManagersGroup.tsx, password-managers/PasswordManagerDialog.tsx, PasswordManagerUnlockForm.tsx | done | `features::password_managers` (`connect`, `unlock`, `logic` with the texts and their tests); the list is shared with the host editor through `store::PasswordManagerList`. In the settings search index |
| Backup & import → Shared hosts: the links with their state, Add link, Refresh now, Edit, Stop following; links travel in a backup | SharedSessionsGroup.tsx, data-transfer.ts | done | `view/shared_sessions.rs` on `features::shared_sessions`; see `shared-sessions.md`. In the settings search index |
| Backup & import: summary, create backup, restore review dialog (categories, conflict strategy, ProxyCommand warning), drop a file, OpenSSH export, Import from other clients ("Import hosts") | DataTransferSection.tsx, data-transfer.ts | done | logic in `data_transfer` (119 tests: the cases of data-transfer.test.ts and of the transfer-hosts, -layout, -library and -preferences tests of v0.18.0; what a backup holds is listed in `core-store.md`). Dates use en-US formatting; the MobaXterm/SecureCRT dialogs are the importer's (hook) |
| About → Troubleshooting: verbose logging, view logs (hook), export logs | TroubleshootingSettings.tsx | done | `view/troubleshooting.rs`, `files.rs` (export name, log lines; tests) |
| About: hero, update check, in-app updater row, installation facts, copy diagnostics, links | AboutSection.tsx, DesktopUpdateControls.tsx, app-facts.ts | done | the row shows when `SettingsHooks::desktop_update` reports a state; `desktop::updates` installs that hook only when `MUXUS_UPDATE_FEED` is set (`desktop.md`), otherwise the row says no updates are published for this build. The documentation and release notes are at `https://muxus.app/` (`DOCS_URL`), and the update manifest at `https://muxus.app/latest.json` |
| macOS app menu: About Muxus opens Settings → About | electron/src/main.ts `buildMenu` (v0.15 7a4be79) | done (not run) | `features::desktop::app_menu`: About, Services, Hide, Hide Others, Show All, Quit (⌘H, ⌥⌘H, ⌘Q), set with `cx.set_menus` on macOS only. Compiled and its structure tested on Linux; never run on a Mac. Electron's other stock menus (File, Edit, View, Window) have no Rust counterpart. |
| Toasts, confirmations | ToastHost.tsx, DialogHost.tsx | done | per window, like the client |
| Vault startup coordination | password-vault-startup.ts | done | `vault_startup.rs` (test ported) |
| Vault secret helpers | vault-secrets.ts | done | find/missing/buttons using/filter/`secretTerminalIds`/`quotedList` + tests (`settings/vault_secrets.rs`); sending a secret (`typeSecretIntoTab`, `runCommandButton`, `sendSecretToTab`) is the command buttons' `send_secret` hook: `command_buttons::run::{run_command_button, send_secret_to_terminals}` and `features/vault/send.rs`, to the tab's terminal and the panes mirroring it (`AppShell::secret_terminal_ids`) |
| Keyboard focus order (Tab between controls) | MUI | done | Tab and Shift+Tab walk inputs, buttons, switches, checkboxes, sliders, toggle groups and selects in paint order (the window's component root); keyboard focus shows MUI's focus ripple (a 2px primary outline on selects); Enter or Space presses the focused control; the window's dialogs trap the focus |

## Screenshots

References are fresh captures of the v0.18.0 client's settings window (headless Chrome,
1000×720 at 2×, the window page opened through its `#launch=` fragment, the demo sandbox),
because the docs' `settings*.png` / `shortcuts*.png` show the settings over the main window
(1420×880) and cannot be compared with the window. The Rust window runs fullscreen on a
1000×720 virtual monitor in the same capture harness (`hack/regress.py` lists the scenes:
`settings-<section>`, `settings-x11`, `settings-shortcuts`). Share of device pixels differing
by more than 24/255:

| Screen | Light | Dark |
|---|---|---|
| Appearance (terminal colors following the theme) | 2.57% | 2.61% |
| Appearance under System, Linen and Nord chosen | 2.92% | not taken |
| Tabs & panes | 4.79% | 4.84% |
| Sidebar & files | 5.11% | 5.35% |
| Keyboard | 2.07% | 2.02% |
| Display | 2.37% | 2.42% |
| Input & clipboard | 3.88% | 3.86% |
| Highlighting | 2.80% | 2.82% |
| Local shells | 2.09% | 2.26% |
| SSH | 4.22% | 4.76% |
| SSH, scrolled to X11 forwarding | 4.42% | 4.40% |
| Rex & tmux (measured before the page had its rows) | 3.75% | 4.86% |
| Passwords | 2.71% | 2.86% |
| History & logging | 2.89% | 2.80% |
| Backup & import | 3.99% | 4.43% |
| About | 3.29% | 3.56% |
| Shortcut sheet | 3.01% | 2.93% |

What remains:
- Glyph rasterization (swash vs FreeType), as in the main window.
- Row heights: Chrome accumulates fractional heights (61.30px rows, 16.71px description
  lines); GPUI rounds text line boxes up to device pixels, so line heights are held to the
  half-pixel grid (`kit::snap`). A page of many rows with two-line descriptions (Tabs & panes,
  Sidebar & files, SSH) is 2px shorter at its end, which is most of what those pages differ by.
- The search field of the section list: the kit's `Autocomplete` sets its icon 8px further
  in than MUI's, which pads an autocomplete's field by 6px.
- The content scrollbar: headless Chrome hides scrollbars; the window draws the themed thumb.
- Browser-only content in the references: About shows "Web app in your browser" and Server rows
  (the desktop app shows "Desktop app"); the font hint is the browser's.
- A description wraps one word earlier where its last word fits Chrome's line by a pixel
  (Local shells' default profile, Backup & import's restore row).
- The sheet's reference is over the main window and the Rust sheet over the settings window:
  only the sheet itself compares.
- System with the device in dark was not taken: the virtual display reports a light device.

## Known differences

- Desktop app behaviour is the reference where the browser differs (font list, installation facts).
- "Toggle always on top" is offered everywhere but under Wayland (unbound by default, as in the
  client), the "GPU renderer (WebGL)" switch is not shown.
- The WSL distributions are read when the page is first drawn, every 30 s and when the main
  window comes to the front; the client reads them again when the settings come to the front.
- The Keyboard page's notice while a shortcut is recorded scrolls with the page.
- The bundled X server is detected on Windows only (`muxus-ssh`), while the TypeScript demo server
  reports it on Linux too; the example pins that status to match the reference.

## Attribution

No third-party code was adapted. Everything here is ported from Muxus itself (MIT).

## Integration pass

- The settings window is opened from the main window (top bar, `app.settings`, the sidebar's
  local shell settings), its hooks are registered at startup (log viewer, session import;
  desktop updates only with `MUXUS_UPDATE_FEED`), and the main window stands down while the
  shortcuts editor records a chord.
- With 0.18 the main window's `app.shortcuts` and its keyboard button still mount the sheet
  (`ShortcutsDialog::new`), while `view::open_shortcuts(cx)` opens Settings → Keyboard. The
  chosen window theme is installed by the shared preferences, and by the main window for
  itself (`AppShell::apply_theme`).
- Its frame is `muxus_ui::widgets::window_frame` (the local `view/frame.rs` copy is gone).
- `view/fields.rs` is now a builder over the kit's one outlined field, `FormField` (label in
  the notch, helper/error, adornments, a monospace face, multi-line text areas). End
  adornments sit 8px after the input, as MUI's `InputAdornment` does.
- Content colors (scheme fallbacks, the color picker's square) are in `settings/palette.rs`;
  a new keyword rule's colors are `KeywordHighlightRule::DEFAULT_*` (shared with the host
  editor); the session logging drafts are the shared `model::session_logging`.
