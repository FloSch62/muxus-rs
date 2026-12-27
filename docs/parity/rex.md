# Parity: Rex sessions

Upstream 0.17 (Rex sessions), 0.17.1 (the Rex app for macOS), 0.17.2 and 0.18 (remembered sessions, monitoring by
choice, links a program asks for). Muxus is a client of a Rex server: it lists what the server of a host, or of this
computer, keeps running, shows a session's terminals as tabs in splits with their screen and scrollback, detaches,
ends, renames, follows what programs report, and opens links a program asks for.

- Protocol: `crates/muxus-rex` (L2, depends on muxus-core only): `protocol.rs`, `control.rs`, `data_stream.rs`,
  `snapshot.rs`, `stream_filter.rs`, `names.rs`, `program_status.rs`, `terminal_attach.rs`, `terminal.rs`,
  `server.rs`, `hosts.rs`; a fake server for tests in `testing.rs` (feature `testing`).
- Shared types: `muxus_core::rex` (sessions, windows, terminals, layouts, actions), `muxus_core::environments`
  (`KeptTerminal`, `SessionServer`, `EnvironmentTarget::Rex`, `HostEnvironment::Rex`), `muxus_core::protocol`
  (`ready.kept`, `kept-session`, `rex-open`, `rex-open-result`, `colors`).
- Backend: `crates/muxus-session/src/rex` (`RexService`, the runner and dials, `Backend::rex_sessions`,
  `Backend::rex_action`) and `crates/muxus-session/src/terminal/run/rex.rs` (a tab attached to a kept terminal).
- SSH: `ManagedConnection::open_unix` (a `direct-streamlocal@openssh.com` channel).
- App: `crates/muxus-app/src/features/rex`.

```bash
hack/cargo-gate.sh test -p muxus-rex -p muxus-session --lib --tests              # protocol, fake server, backend
hack/cargo-gate.sh test -p muxus-rex -p muxus-session --lib --tests -- --ignored rex_real   # against the rex binary, scratch HOME
hack/cargo-gate.sh test -p muxus-core --lib --tests -- rex                       # shared types
hack/cargo-gate.sh test -p muxus-app --lib --tests -- features::rex              # app logic
```

## Protocol and backend

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Control connection (hello, requests by id, events, client requests and replies, close) | server/src/rex/control.ts, protocol.ts | done | `RexControl`; tokio-tungstenite over a stream that is already open (Unix socket, SSH channel); API revision 37; tests ported |
| Data stream (ticket, welcome, reject reasons, snapshot stepped over, messages inside the stream) | server/src/rex/data-stream.ts, snapshot.ts, stream-filter.ts | done | `RexDataStream`, `SnapshotSkipper`, `RexStreamFilter`; tests ported |
| A terminal: find or start the session, first screen, output, input in order, resize, colors, program status, links, rename notices, reopening after a broken stream, endings | server/src/rex/terminal.ts, terminal-attach.ts, names.ts, program-status.ts | done | `RexTerminal` over `TransportChannels`; 64 cases ported; BREAK is declined with upstream's words |
| A host's server: status command, socket path (also the macOS app's, URL-escaped), start, sessions from a view, actions, observers kept 45 s | server/src/rex/server.ts | done | `parse_rex_status`, `read_rex_sessions`, `run_rex_action`, `RexObservers` |
| Hosts: what each said last, reading without a command, one tab at a time looking for its terminal, forgetting | server/src/rex/hosts.ts | done | `RexHosts` |
| `rex` found on the PATH, in ~/.local/bin, in Homebrew's folder and in the Rex app's support folder | server/src/environments/probe-runner.ts `HOST_TOOL_PATH` | done | `probe::host_tool_path` |
| Reaching a remote server: a channel to its Unix socket over Muxus's own SSH connection, and the words when sshd refuses | server/src/rex/server.ts `sshRexDial` | done | `ssh_rex_dial`, `ssh_dial_failure`; `ManagedConnection::open_unix` |
| A host set to system OpenSSH: commands run, no socket | server/src/rex/hosts.ts `NO_DIAL` | done | the host has no dial; the reading says why |
| Routes: sessions of a host, actions | server/src/routes/environments.ts | done | `Backend::rex_sessions(source, fresh)`, `Backend::rex_action`; the client's one `{ rex, tmux }` answer is two calls here, put together by the hub (`RexApi::sessions`) |
| A tab attached to a kept terminal (ready.kept, kept-session, rex-open and its answer, colors, health, transport loss, a connect that came by itself starts nothing, a session that is gone ends as completed) | server/src/ws/kept-terminal.ts, terminal-session.ts | done | `Session::rex` |
| Sessions inside a WSL distribution: `rex` asked through `wsl.exe`, the socket reached by a relay the distribution has a tool for (socat, rex, python3, perl), a list that starts nothing and is taken seldom for a distribution nothing of Muxus keeps running, no connection left open to such a one, a stopped one started for what a person asks, sessions found or started told to the distribution's keeper, a tab told where it is (`ready.wsl`) | server/src/local/wsl-hosts.ts `wslRexHost`, `wslRexDial`; routes/environments.ts `inWsl`, `noteWslSessions`; ws/kept-terminal.ts | done, not run on Windows | `crate::rex::wsl_rex_host`, `rex_sessions_found`; `WslHosts::{polled, within, note_kept, session_started, on_let_go}` of the WSL package; `tests/it/rex_wsl.rs` (3 cases with a program in the place of `wsl.exe`, a fake server and this computer's socat) |


## App logic

Port of `client/src/rex-session-info.ts`, `state/rex-hosts.ts`, `rex-tabs.ts`, `rex-open.tsx`, `rex-sessions.ts`,
`rex-actions.ts` and the Rex half of `terminal/kept-replies.ts`. No views; a window is told what to do by events.

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| What a session, a window and a terminal are called, what a terminal reports, counts and notes | rex-session-info.ts | done | `features/rex/info.rs` |
| Remembered hosts: records, links, what was found, hidden, monitored, folded, order of hosts and sessions, the stored form (`muxus-rex-hosts`, version 2) | state/rex-hosts.ts | done | `features/rex/hosts.rs` `RexHosts`; records are typed, so a field this version does not know is not written back |
| Tabs of kept terminals: profiles, which tabs show a host or a session, laying out a window, opening a session, titles that follow, siblings for a split, where new terminals are sessions of a server | rex-tabs.ts | done | `features/rex/tabs.rs` over `TabsState`; `NewTerminals` (also a shell that stands for a WSL distribution: `wsl_shell_profile`) |
| Links a program asks for: ask, remember the choice, forward a port of the host first | rex-open.tsx | done | `features/rex/open.rs` `RexOpenGate` |
| Answers a kept terminal's server gives itself are held back in the window | terminal/kept-replies.ts | done | `features/rex/replies.rs`; applied with `TerminalView::set_replies_muted`; the two colour cases are the terminal package's (`muxus_term::terminal_colors`) |
| Reading hosts, keeping them current, connecting for a list, monitoring by choice, staying connected, news from tabs | rex-sessions.ts | done | `features/rex/sessions.rs` (rules) and `hub.rs` (`RexHub`, one per window, over `RexApi`, which `Backend` answers) |
| What a person asks of a session: new, rename, end, close, detach, with the questions and "Don’t ask again" | rex-actions.ts | done | `features/rex/actions.rs`; the questions are data (`RexQuestion`), answered through `RexHub::rex_answered` |
| Remembered sessions in the quick launcher | lib/environment-launcher.ts `rememberedRexLaunchItems` | done | `features/environments/launcher.rs` |

Three ports of the records exist side by side, each written by the package that needed it first: this one,
`features/tmux/{names,records}` and `hosts::kept_hosts` (the Hosts panel's mirror, fed by the hub). They
agree by their tests; folding them into one is left for after the merge.

## Views (run V1)

Pictures: `hack/shot.sh --name rex-<scene> --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=<scene> [--env MUXUS_THEME=dark] out.png -- target/debug/examples/scenes rex`;
share of differing pixels light/dark against the v0.18.0 client in the same frame (1420x880 at scale 2).

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| The questions as one dialog (name, end with "Don’t ask again", close choice Detach/End terminal, link) | client/src/components/rex/*, rex-open.tsx, actions.ts | done | `features/rex/dialogs.rs` `RexDialog`; scenes new, new-tmux, rename, rename-window, rename-terminal, end, end-one, close-window, close-terminal, close, link, link-own-port; paper crop: new 3.95%/3.79%, rename 3.60%/3.49%, end 4.79%/4.43%, end-one 4.70%/4.39%, rename-terminal 3.91%/3.74%, close-terminal 5.89%/5.62%, close 4.82%/4.53%, link 5.22%/4.72%, link-own-port 4.61%/4.16%; differs: text rasterisation, the dimmed app behind the paper, the focus ripple of the reference's default button, a paper up to 1.5px taller where gpui rounds each text block up to a device pixel; the link box has no text selection |
| The Rex and tmux section of the Workloads panel, its state mark | client/src/components/environments/RexSection.tsx, RexStateIcon.tsx | done | `features/rex/section.rs` (data), `state_icon.rs`, `features/environments/kept.rs` (lines); scenes sessions, stopped, empty, problem, tmux, windows, hidden; sheet crop 47,58,554,790: sessions 1.67%/1.67%, stopped 0.59%/0.58%, empty 0.62%/0.60%, problem 0.74%/0.70%; differs: rasterisation of the 11px texts, rows after a two-line row 1 device px lower, the empty note wraps a word earlier; menus have no scene |
| Kept terminals and remembered sessions in the launcher | client/src/lib/environment-launcher.ts | done | `features/environments/launcher.rs` `kept_terminal_items`, `remembered_rex_launch_items`; both upstream cases ported (`features/rex/tests/launcher.rs`) |
| Settings page Rex & tmux and its search entries | client/src/components/settings/RexSettings.tsx, settings-search.ts | done | `features/settings/view/rex.rs`; `MUXUS_SETTINGS_SECTION=rex` of the settings scene at 1000x720; page crop 6.11%/6.51% (text rasterisation); the open selects have no scene |

## In the window

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| One hub per window: preferences, keepalive, visibility, coming back, running WSL distributions; questions, toasts, links | useRexHosts and its effects, App.tsx | done | `ui/rex.rs` (`sync_rex`, `sync_rex_tabs`, `rex_request`, `rex_asked`); other windows reload the stored hosts after a write |
| The Hosts panel lists what the hub knows; move, fold, hide through the hub | useSidebarSessions.ts | done | `ui/sidebar_feed.rs` (`KeptHosts` per window follows the hub) |
| Menus of a host, of this computer, of a WSL distribution, of a session row and of a terminal row | HostContextMenu, LocalShellContextMenu, SessionRowMenu | done | `ui/sidebar_menus.rs`, `ui/rex.rs` (`on_kept_ask`, `on_kept_row_ask`); `a_hosts_menu_looks_for_sessions_hides_them_and_connects` |
| The + of a row (`NewOnHost`, `plusOutcome`) | sidebar/NewOnHost.tsx | done | `SessionSidebar::new_on_row` and `new_on_host_of`, `SidebarMenu::NewOnHost`: the + reads what the host was found to offer, so a host that keeps nothing yet is offered its first session, and the menu opens under the button's left corner (302,152 against the client's 300,153 in a 1420x880 window); `the_menu_of_a_rows_plus_opens_a_terminal_or_asks_for_a_sessions_name` |
| New terminals as sessions of a server: this computer, an SSH destination, a saved host, a shell that stands for a WSL distribution, a launched group; "Connect without …" | session-actions.ts | done | `NewTerminalRule` in `ui/rex.rs`; `connect_managed_host_as`, `connect_target_as`, `open_local_shell_profile_as`, `session_set_entry_as` |
| Tabs: × detaches or ends as the setting says, with its tooltip; Detach tab, Detach all, End terminal…; a group's Detach session and End session…; split and duplicate ask the server for a sibling; no live-session question for a kept tab | TabStrip, tab menus, pane-actions.ts | done | `ui/rex.rs` (`request_close_tab_terminal`, `tab_close_label`, `end_tab_terminal`, `detach_session_tabs`, `open_rex_sibling`), the tab's menu (`state::tab_menu`), a group's menu (`ui/group_controls.rs`); "Open in new window" has its second line. The window's tests are `mod rex` of `ui/shell_tests.rs` (19); by hand against a real Rex and a real tmux, see ui-shell.md |
| A tab of a kept terminal: `ready.kept`, `kept-session`, `rex-open`, `terminal-cwd`, colors told to the server, `unattended` | terminal-session.ts | done | `ui/terminal.rs`: `kept-session` to `RexHub::rex_tab_news`, `terminal-cwd` to `hosts::wsl::follow_server_cwd`, `terminal-size` (a tmux pane only) to `TerminalView::apply_server_size` |
| The Rex / tmux form of the Add host editor | host-editor/RexForm | done | `EditorHosts` in `ui/rex.rs`, `set_rex_hosts` |
| The Workloads panel: requests of the section, the launcher's kept items, readings told to the hub | EnvironmentsPanel, environment-launcher.ts | done | `ui/environments.rs`, `EnvironmentsHub::show_kept_reading` |
| WSL: distributions that stopped, were removed or are first seen to run | useEnvironmentDiscovery.ts (WSL effect) | done, not run on Windows | `AppShell::follow_wsl` → `RexHub::{wsl_stopped, forget_host, refresh_rex}`; `RexHubEvent::ReadWsl` → `refresh_wsl_distributions` |
| The Rex / tmux mark and the notes of a host, session and terminal rows beneath it with what their programs report, their order by drag and Alt+Arrow, the group "Session hosts not saved" with "Save as host", the rows beneath a WSL distribution | sidebar/{RexHostMark,RexHostNotes,HostRow,SessionRow,HostTree,SidebarPinnedRows}.tsx, session-row-status.ts | done | `features/rex/host_mark.rs`, `save_host.rs`, `ui/sidebar_kept.rs`; a kept session's row dragged out of the list opens on the pane or the row of tabs it is let go on (`ui/canvas_drop.rs::resume_dropped_session`); the rows above the tree (this computer's, a host's that is not saved) are tab stops of their own with Alt+Up and Alt+Down (`ui/sidebar.rs::pinned_session_rows`) |
| The same in the hosts tab | components/hosts/* | done | `features/hosts_tab/kept.rs`; scenes `MUXUS_HOSTS_TAB_SCENE=kept` and `table-kept`, checked by eye (upstream has no picture). Alt+Arrow moves a session's row (`model.rs::session_row_key`), the rows drag onto the panes and the rows of tabs (`DraggedSession`), and the + of a host reads what was found on it, listed or not (`card.rs::new_on_host_of`), so a host that keeps nothing yet is offered its first session; "Move up" and "Move down" of a row's menu follow the rows the tab lists, not the panel's (`hosts-tab.md`) |
| The picture of the docs (`docs/assets/screenshots/rex.png`, `rex-dark.png`) | hack/capture.mjs | done | `MUXUS_SCENE=rex` (`ui/rex_scenes.rs`, `features/rex/demo.rs`); differing pixels light/dark: whole picture 0.83%/0.84%, sidebar region (330x802 at 40,53) 2.80%/2.78%, the rows of build-01 5.87%/5.67% (glyph edges). The frame is the reference's; in the panel's head the client draws "1 active" in the browser's own button font |
| Hosts dropped on the canvas or on a tab strip, and several hosts opened at once, follow "new terminals" | session-actions.ts, useTabDrop.ts | done | `drop_on_canvas(.., as_new)`, `open_managed_hosts(.., as_new)`, `open_dragged_hosts`; `open_host_sftp` stays plain as upstream |

## Tests

| TypeScript | Cases | Here | Cases |
|---|---|---|---|
| tests/unit/server/rex-protocol, rex-names, rex-program-status | 28, 10, 3 | `crates/muxus-rex` `tests/rex_protocol.rs` and the modules' own | 143 in the crate |
| tests/unit/server/rex-terminal | 64 | `crates/muxus-rex/src/tests/rex_terminal.rs` | 66 |
| tests/unit/server/rex-hosts | 48 | `crates/muxus-rex/src/tests/rex_hosts.rs` (33), `crates/muxus-session/tests/it/rex_hosts.rs` (12), `src/rex/tests.rs` (4) | 49 |
| tests/unit/server/rex-ssh | 2 | `crates/muxus-session/tests/it/rex_ssh.rs` | 3 |
| tests/rex/sessions (a real `rex`) | 15 | `crates/muxus-session/tests/it/rex_real.rs`, ignored, scratch HOME | 15 (+1 in `src/rex/tests.rs`) |
| (none) | | `crates/muxus-session/tests/it/rex_wsl.rs` | 3 |
| tests/unit/client/rex-host-records | 22 | `features/rex/tests/host_records.rs` | 24 |
| tests/unit/client/rex-session-tabs | 39 | `session_tabs.rs` (37, three of them of the tmux half), `tab_news.rs` (5), `launcher.rs` (1) | |
| tests/unit/client/rex-sessions | 35 | `sessions.rs` (12), `session_flows.rs` (18), `tab_news.rs` | |
| tests/unit/client/rex-connections | 30 | `connections.rs` | 30 |
| tests/unit/client/rex-host-actions | 35 | `host_actions.rs` | 35 |
| tests/unit/client/rex-actions | 11 | `actions.rs` | 11 |
| tests/unit/client/rex-open | 13 | `open.rs` | 13 |
| tests/unit/client/rex-replies | 8 | `replies.rs` (6); the two colour cases in `muxus_term::terminal_colors`; the xterm handler order has no counterpart | |
| tests/unit/client/new-terminals | 20 | `new_terminals.rs` | 22 (two of WSL shells) |
| tests/unit/client/sidebar-sessions | 29 | `hosts/sidebar_sessions.rs` (the hosts package's) | 29 |

## Known differences

- A Rex server started through the status command's runner inherits `LC_ALL=C`, as it does from the client.
- A sandboxed backend (tests, `BackendOptions::rex_program`) asks only the `rex` under its own home, never the one on
  the PATH.
- Stored host records are typed: an unknown field of a record is not written back.
- Nothing of the WSL half has run on Windows; it is compiled for Windows by `hack/cross-check.sh` and tested here with
  a program in the place of `wsl.exe`.
- The questions are one dialog type; the + menu opens at the pointer, not under its button.
