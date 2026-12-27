# Parity: quick launcher, workspaces, session history, command buttons

`muxus-app/src/features/{launcher,workspaces,history,command_buttons}`: the quick launcher and
quick connect (`QuickLauncherDialog.tsx`, `quick-launcher.ts`, `HostPickerPopover.tsx`,
`session-launch-guard.ts`, `host-sessions.ts`), workspaces (`WorkspaceDialog.tsx`,
`workspace-list.ts`, `workspace-sync.ts`, `state/workspaces.ts`), session history
(`SessionHistoryDialog.tsx`, `session-history-matches.ts`) and command buttons with
multi-execution (`CommandButtonsDialog.tsx`, `CommandButtonMenu.tsx`, `ActionBar.tsx`,
`command-button-groups.ts`, `MultiExecControl.tsx`, `state/multi-exec.ts`). Every read and
write goes through `muxus_session::Backend`; the command button list logic itself is
`muxus_store::prefs::command_buttons` (its 21 ports of `command-buttons.test.ts` live in
`crates/muxus-store/tests/it/prefs_command_buttons.rs`).

```bash
cargo test -p muxus-app --lib -- features::launcher \
  features::workspaces features::history features::command_buttons          # 105 tests
cargo test -p muxus-app --test it -- workspace_persistence ui_command_buttons   # 5 tests
cargo build -p muxus-app --example scenes
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env TZ=UTC --env MUXUS_THEME=dark \
  --env MUXUS_COMMAND_SCENE=dialog out.png -- target/debug/examples/scenes command_buttons
```

The examples run on the documentation's demo sandbox (`features::launcher::demo`, which
seeds `hack/demo-env.mjs` through `host_editor::demo` into a scratch data folder and HOME)
with the screenshot preferences of `hack/capture.mjs`, recorded demo sessions and saved
workspaces. Every example takes `MUXUS_THEME=light|dark`, `MUXUS_WINDOW=fullscreen` and
`MUXUS_DATA_DIR`; and:

| Example | Scenes |
|---|---|
| `launcher` | `MUXUS_LAUNCHER_QUERY` (default `web`; empty shows the suggestions over seeded workspaces, use `--wait 12`), `MUXUS_LAUNCHER_SCENE=picker` (the empty pane's host picker) |
| `workspaces` | `MUXUS_WORKSPACES_SCENE=catalog` (default: an unsaved window and the three workspaces of the picture), `active`, `menu` (a row's actions), `save-as` (the name field) |
| `history` | `MUXUS_HISTORY_QUERY` (search with highlighted hits); the sessions of the capture run of 0.18 |
| `command_buttons` | `MUXUS_COMMAND_SCENE=bar` (default), `group-menu`, `menu` (Ctrl+Space at the caret), `dialog`, `multi-exec`, `multi-exec-off` |

## Hook points for the app

| API | What it does |
|---|---|
| `launcher::open_quick_launcher(backend, LauncherContext { tabs, active_id, shown_command_group, wsl_shell_profiles, workspaces }, window, cx)` | The Ctrl+K launcher as an overlay entity. `LauncherContext` also carries `recent_tab_ids` (the tabs in the order they were used: the one in front before comes first), `editing_host` (a host editor is open: its commands are not offered), `always_on_top` (the window's switch, for the mark on "Toggle always on top") and `environments` (the containers and VMs read on the hosts). `set_context` refreshes the tabs while open, `set_query` pre-fills it. It emits `LauncherEvent::{Close, ActivateTab { tab_id, reconnect }, ActivateEditor, ConnectHost(ManagedHost), ConnectTarget(String), OpenLocalShell(profile), OpenHistory { query, selected_id }, Action(LauncherAction), RunKeyCommand(id), StartTunnel(record), OpenEnvironment(launch)}`; workspaces open through the passed `Workspaces` entity, command buttons run through `CommandHooks`, tunnels stop through the backend. |
| `launcher::open_host_picker(backend, position, replace_tab_id, window, cx)` | The "Saved host" popover of the empty pane before 0.18; `HostPickerEvent::{Close, Connect { host, replace_tab_id }, AddHost}`. The window of 0.18 does not open it: its new tab page lists the hosts itself (`ui-shell.md`). |
| `launcher::sessions::{host_session_tabs, open_local_shell_profile, open_default_local_terminal, local_shell_launch}` | Which tabs belong to a host, and opening local shells into `TabsState` (ports of host-sessions / session-launch-guard; the guard itself is core's `LaunchGuard`). |
| `workspaces::Workspaces::new(backend, &WorkspaceBus, Rc<dyn WorkspaceLayoutHost>, initial)` then `start(cx)` | One per window (`useWorkspacesStore` + `workspace-persistence.ts`). The window calls `layout_changed(cx)` after every layout change (350 ms debounced autosave, retry, locked/404 handling), `window_focused()`, `flush_on_unload(cx)` and `stop(cx)` on close. `save_as / save / rename / open / set_startup / set_locked / delete / refresh_catalog / focus_open_workspace / request_presence` return tasks. `preload_startup(cx)` reads what the window restores while it still opens (`start` takes it once), `drop_preloaded()` when the restore has to wait for the user. `save_split_as(name, split, cx)` saves `layout::split_snapshot(&tabs, &multi_exec_state, tab_id)` as a workspace of its own and leaves the window on the one it shows: the tab menu's "Save split as workspace…" calls it (the window package), and shows the snapshot's error when the split is gone. |
| `WorkspaceLayoutHost` (the window implements it) | `snapshot` (use `workspaces::layout::window_snapshot(&tabs, &multi_exec_state)`), `is_blank`, `restore(layout, groups, connect_remote, cx)` (restore synchronously, including `MultiExec::set_groups`), `active_workspace_changed`, `focus_window`, `connect_remote_on_restore`. `layout::{layout_to_core, layout_from_core}` convert layouts. |
| `workspaces::WorkspaceBus` | The in-process stand-in for `BroadcastChannel` that keeps windows' catalogs, presence and focus in sync: one per process, shared by every window's `Workspaces`. |
| `workspaces::open_workspaces(workspaces, WorkspaceDialogContext { tabs }, window, cx)` | The dialog; `WorkspaceDialogEvent::{Close, NewWindow { name }, OpenInNewWindow { id, name }, Reconnect(ids), ReconnectAll, ForceReconnectAll}`. |
| `history::open_history(backend, initial_query, initial_selected_id, window, cx)` | The session history dialog; `HistoryEvent::Close`. Exports use `crate::export` and the file save prompt. |
| `command_buttons::CommandButtons::new(backend, cx)` + `set_tabs(&tabs, cx)` | One per window: active tab, the window-local per-tab group choice (#210), host groups, vault state. `edit_button(id)` before `open_command_buttons` opens the dialog at that saved command (Edit “label”… in a button's menu does it). |
| `command_buttons::action_bar(model, cx)` | The bar; `ActionBar::visible(cx)` / `ActionBar::position(cx)` say whether and where (top or bottom) the window mounts it; `ActionBarEvent::ManageCommands`. |
| `command_buttons::open_command_menu(model, window, cx)` | The Ctrl+Space menu at the caret (`CommandHooks::cursor_anchor`, else the window centre); `CommandMenuEvent::{Close, ManageCommands}`. |
| `command_buttons::open_command_buttons(model, window, cx)` | The editor dialog; `CommandButtonsEvent::{Close, OpenPasswordSettings}`. |
| `command_buttons::set_command_hooks(CommandHooks { send_input, focus_terminal, send_secret, cursor_anchor }, cx)` | How a command reaches a terminal. `run::send_secret_to_terminals` is the shared secret path (the vault feature uses it). |
| `command_buttons::MultiExec::new()` + `set_tabs(&tabs, cx)`, `toggle(&tabs, cx)`, `broadcast_input / broadcast_paste` (with a `MirrorTargets` implementation), `pane_ids(cx)` | Multi-execution state (`state/multi-exec.ts`). `toggle` returns its toast text through the toast hook. |
| `command_buttons::multi_exec_control(model, window, cx)` | The top bar button with its popover (`open`, `is_open`, `set_tabs`). Focus mode keeps the button while mirroring is on or the list is open (`data-focus-mode-control`): the top bar decides with `MultiExec`'s state and `is_open()`. |
| `launcher::kit::set_toast_hook(fn, cx)` | Where these screens' toasts go (stderr until set). |
| `launcher::kit::AskDialog` | The confirm/prompt dialog the screens use (`AskRequest`, `PromptField`, `AskAnswer`). |

## Status

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Quick launcher: catalog (tabs, editors, hosts, ad-hoc `user@host`, workspaces, local shells and WSL, commands of the shown group, tunnels, actions, shortcuts), ranking and the 40-result limit, suggestions when empty, history hits (≥2 chars, 250 ms), keyboard (search ↔ list, Enter, Esc), busy states, unsaved-workspace alert | QuickLauncherDialog.tsx, quick-launcher.ts | done | `search.rs`, `catalog.rs`, `view.rs` |
| Host picker of an empty pane | HostPickerPopover.tsx | done | the popover itself; nothing in the window opens it since the new tab page of 0.18 |
| Launch guard, host sessions, local shell launch | session-launch-guard.ts, host-sessions.ts | done | |
| Workspaces dialog: current workspace actions, new / save / save as / lock / rename / restore, startup, delete (confirm), search, sort, open, open in new window, other-window presence, reconnect list | WorkspaceDialog.tsx | done | discarding open remote editors on open (`confirmDiscardRemoteEditors`) is not asked yet |
| Workspace persistence: autosave, catalog, presence and focus across windows | state/workspaces.ts, workspace-persistence.ts, workspace-sync.ts | done | the model is unit tested; the GPUI entity is exercised by the examples only |
| Session history: filters (search, host, connection, dates), paging, detail with transcript and highlighted hits, exports (HTML replay, clean log, raw log), copy, compare with…, pin, rename, delete | SessionHistoryDialog.tsx, session-history-matches.ts | done | dates are en-US |
| Compare two texts: from session history, the terminal's context menu (selection or whole buffer) and the file browser's row menu, against a terminal's output or selection, a history record, a local file or a file on a connected session; swap, side by side / inline, ignore whitespace, ignore leading timestamps, "No differences", export a unified diff | CompareDialog.tsx, compare-sources.ts, text-compare.ts (v0.15 d2450d2, 74aab72) | done | `features::compare`: `text` (prepare, unified diff, `texts_match`; text-compare.test.ts ported), `sources` (compare-sources.test.ts ported; the request URLs are `Backend` calls), `rows` and `monaco_diff` (the view's diff, Monaco's own computation, off the UI thread with Monaco's limit of 5 s: the changed lines and letters, the rows the sides are level at, folded unchanged stretches that unfold on click, inline below 700px), `diff_editor::DiffEditor` with `DiffLook::COMPARE` in `view::CompareDialog`: the two read-only code editors the Git comparison uses (`source-control.md` has what they do, the pictures against Monaco and what differs), here with Monaco's `wordWrap: 'on'`, 12.5 px letters in rows of 19 px, the diff's overview ruler at the right edge, and `ignoreTrimWhitespace` as the switch says; `open_compare` drops a side that lands after a newer one and each new side starts the dialog over (`ui/compare.rs`). |
| Command bar: buttons with accents, missing-secret state, group picker (counts, "Opens with", per-host group), context menu (move bar, manage) | ActionBar.tsx, command-button-groups.ts | done | |
| Ctrl+Space menu: search, sections, keyboard, secrets | CommandButtonMenu.tsx | done | |
| Command buttons dialog: bar switch and position, groups (add, rename, move, delete with confirm), cards (label and color, command or secret, run immediately, group, move, duplicate, delete, shortcut), new secret | CommandButtonsDialog.tsx | done | the Command field is multi-line and grows from one row to three, then scrolls (`multiline maxRows={3}`). The shortcut chip (or keyboard icon) sits by the move and delete icons; recording refuses chords the shell owns or that are taken, and stops when the card leaves the view |
| Command button shortcuts: keymap commands, dispatch after the app's commands only while a terminal has focus, held chord runs once, conflict names, chord hints on the bar and in the Ctrl+Space menu | `keymap/command-buttons.ts`, `shortcuts.ts`, `ActionBar.tsx`, `CommandButtonMenu.tsx` | done | `keymap::command_buttons`; `ui/shortcuts.rs` dispatches. The keyup a TypeScript button press swallows has no equivalent: GPUI's terminal acts on key down only |
| Command buttons typed at the host's paste pace, behind a running paste, and mirrored | `command-buttons.ts`, `typed-input.ts`, `state/multi-exec.ts` (`broadcastTerminalTyping`) | done | `AppShell::type_text` / `mirror_typing` (ui/terminal_typing.rs) |
| Multi-execution: control, popover (this split / visible / all live, targets, groups save/activate/delete, clear), mirroring | MultiExecControl.tsx, state/multi-exec.ts | done | at v0.18.0 "This split" is every terminal the tab view in focus shows (`state::tab_canvas::split_tab_ids`), and a target says where it is: its running folder, "· current split", or "Current split" / "Live session" without one (`target_detail`) |
| Quick launcher at v0.18.0: the results and their order (the tab in front before, the hosts used last that are not open, the other workspaces; a typed word's matches before the offer to connect to it; what Enter would run at once, what cannot be used now and the session history below the rest), a running terminal's folder, "last used" on a host until something is typed, the views of Muxus as tabs to go back to, the commands of the keymap of 0.18 with what the tab in front can take, containers and VMs, "Follow shared hosts…" (found by its old words, `typedPriority` -40), "Open workloads", "Toggle always on top" with "On for this window", a resting pointer that chooses no result | quick-launcher-results.ts, quick-launcher.ts, QuickLauncherDialog.tsx, QuickLauncherLabels.tsx | done, two open ends | `catalog.rs` (the results), `search.rs` (the ranking), `view.rs`. A shell that enters a WSL distribution shows the distribution's picture (`LocalShellIcon`; `features::wsl::local_shell_picture`, scene `MUXUS_LAUNCHER_WSL=1`). Open: the Rex and tmux sessions a host remembers (`rememberedRexLaunchItems`) are not among the results (Rex's package); "Open source control" has no view to switch to yet (`app.md`) |
| Workspaces at v0.18.0: a split saved as a workspace of its own, the startup workspace read at once and ahead of the restore, the dialog's words | workspace-persistence.ts (`saveSplitAs`, `preloadStartupWorkspace`), WorkspaceDialog.tsx | done | `Workspaces::{save_split_as, preload_startup, drop_preloaded}`, `layout::split_snapshot`. What the dialog and the top bar's menu share (`workspace-actions.ts`: the name question, the switch that asks first) is the window package's `workspaces::actions`; the dialog and the launcher say the same words. |
| Command buttons at v0.18.0: a saved command is edited from its button (Edit “label”… in its menu opens the dialog at its card) | ActionBar.tsx, CommandButtonsDialog.tsx | done | `CommandButtons::edit_button`, `tests/it/ui_command_buttons.rs` |
| Session history at v0.18.0: the chip beside the title counts the sessions listed ("50+ sessions" while more can be read), times as the app writes them, and in a narrow window the list stands above the transcript | SessionHistoryDialog.tsx | done | `history::{format, view}` |

## Tests

| TypeScript test | Cases | Rust |
|---|---|---|
| quick-launcher.test.ts | 5 | `launcher::search` (6) |
| quick-launcher-results.test.ts | 22 | `launcher::catalog` (32) |
| always-on-top.test.ts (client) | 2 | `keymap::commands` (`a_window_can_stay_on_top_everywhere_but_on_wayland`), `launcher::catalog` (the command where it can run, and its mark) |
| session-launch-guard.test.ts, host-sessions.test.ts | 10 + 3 | `launcher::sessions` (14) |
| workspace-list.test.ts | 3 | `workspaces::list` (5) |
| workspace-sync.test.ts | 5 | `workspaces::sync` (6) |
| workspace-persistence.test.ts (the cases of 0.18: a split saved alone, read ahead of the restore) | 4 | `tests/it/workspace_persistence.rs` (4) |
| workspace-actions.test.ts | 5 | the window package (`workspaces::actions`, on its branch) |
| workspace-layout.test.ts | 20 | the window model (`state::workspace_layout`, `state::workspace_snapshot`) |
| session-history-matches.test.ts | 5 | `history::matches` (7) |
| multi-exec.test.ts | 14 | `command_buttons::multi_exec` (14); `multi_exec_control` (2: what a target says, and which tabs "This split" takes) |
| command-buttons.test.ts | 24 | muxus-store (21); here `command_buttons::{groups, run, dialog}` (5), `tests/it/ui_command_buttons.rs` (1) |

Plus `launcher::time_format` (4), `history::format` (5), `history::view` (1),
`workspaces::{layout, model}` (4).

## Measured against the reference

References are fresh captures of the TypeScript app (Chromium, 1420×880 at 2×, `TZ=UTC`) by
`hack/capture.mjs` plus six extra shots in the same style (empty launcher, host picker,
command dialog, command menu, group menu, multi-exec off). `hack/compare.py --crop` on the
screen's region, light / dark:

| Screen | Reference | Crop (CSS px) | Light | Dark |
|---|---|---|---|---|
| Quick launcher (`web`) | v0.18.0 `quick-launcher` | 409,88,600,681 | 2.26% | 2.32% |
| Workspaces | v0.18.0 `workspaces` | 260,210,900,459 | 2.21% | 2.08% |
| Session history | v0.18.0 `history` | 110,44,1200,792 | 2.11% | 2.16% |
| Command bar | v0.18.0 `command-buttons` | 0,53,1420,35 | 3.72% | 3.69% |
| Multi-execution | v0.18.0 `multi-exec` | 922,45,360,364 | 4.41% | 4.10% |
| Quick launcher (empty) | extra shot, before 0.18 | 409,88,600,530 | 2.26% | 2.11% |
| Host picker | extra shot, before 0.18 | 740,360,365,520 | 2.40% | 2.17% |
| Group picker | extra shot, before 0.18 | 10,80,310,200 | 3.39% | 3.17% |
| Ctrl+Space menu | extra shot, before 0.18 | 405,160,310,365 | 2.22% | 2.51% |
| Command buttons dialog | extra shot, before 0.18 | 260,80,900,720 | 3.18% | 3.08% |
| Multi-execution (off) | extra shot, before 0.18 | 676,40,370,215 | 4.61% | 4.16% |

The first five are the pictures of v0.18.0 (`docs/assets/screenshots` of the client, light and
`-dark`) against the scenes as they are now; the six extra shots were taken of the client before
0.18 and have no picture at 0.18 to be measured against again. `launch-group` is the host
editor's dialog (`host-editor.md`; 2.24% / 2.23% at 487,331,445,218 here), and `quick-connect`
is the search field of the hosts panel (`hosts.md`).

What remains is glyph rasterization (GPUI rounds glyph advances, so long labels end up to
1px wider: the bar buttons drift by a pixel each), timestamps (the examples seed at run
time: the workspaces say "Updated" with the day of the capture), the reference pointer
resting on "All live" in the multi-execution shot (hover tint), half a pixel in the height of
that list's buttons and rows, and the backgrounds behind popovers (the examples have no
terminal). The command
dialog's caption lines under "Run immediately" sit 1.5px lower than Chrome's (muxus-ui
`inline_caption`).

## Added to muxus-ui

- `widgets/list.rs` (new): `ListItemButton` (theme margins and corners, collapsed row
  margins, dividers, selection), `list_item_icon`, `list_item_text`, `pitch_correction`,
  `ListSubheader` (`compact`, `caps`).
- `dialog.rs`: `modal_at_top`, `dialog_title`, `dialog_actions`. `display.rs`:
  `Alert::square`. `progress.rs`: `linear_progress_indeterminate`. `text_field.rs`:
  `strong_placeholder`. `select.rs`: the label sits inside an empty, closed field.
- `button.rs`: `ButtonTint`, `Button::{tint, end_icon, padding_x, padding_y,
  start_icon_style, dashed, max_width}`, `IconButton::background`. `controls.rs`:
  `Checkbox::checked_color`. `tabs.rs`: `Tab::{content, font_size}`, `LINE_HEIGHT`.
- `menu.rs`: `popover_paper`, `MenuItem::{prefix, focused}`; `popup` now keeps MUI's 16px
  margin on the sides it opens from, and takes back the frame's client inset in a
  maximized or fullscreen window (GPUI adds it to the snap margin although no shadow is
  drawn there, so menus stopped 20px short of the bottom and right edges).
- `theme.rs`: typography `chord`, `chord_small`, `search_input`, `tag`, `code`;
  `fonts::SYSTEM_MONO`. `typography.rs`: `baseline(variant)`.

Two things for other screens: `tooltip::bounds_probe` in a parent that is not a flex box
records the bounds *below* the control (its static position follows the control), and a
popup placed from bounds of the window's first frames stays there unless something
re-renders (`launcher::kit::follow_anchor` asks for one more frame when the anchor moved).

## Attribution

No third-party code was adapted. `unicode-normalization` (MIT/Apache-2.0) is a dependency
for the history search's accent folding.

## Integration pass

The launcher, workspaces, history and command buttons are wired into the window
(`app.md`). `launcher::kit::follow_anchor` moved into `muxus_ui::widgets::tooltip` (re-exported
for compatibility), and `bounds_probe` now pins itself to its parent's top-left corner, which
fixes the bounds recorded inside a parent that is not a flex container.
