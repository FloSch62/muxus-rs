# Parity: tmux sessions

Upstream 0.17, 0.17.2 and 0.18: the sessions a host's tmux keeps are listed beneath the host
(and those of this computer beneath it), a session opens with every pane in a tab with its
screen and scrollback, a window tmux keeps split is split the same way, splitting a tmux tab
splits the pane in tmux, sessions are started, renamed and ended, and the file browser and
source control follow the folder of a pane.

TypeScript sources: `server/src/tmux/*`, the tmux half of `server/src/ws/kept-terminal.ts`,
`server/src/routes/environments.ts` and `server/src/environments/discovery.ts`, and on the
client the tmux half of `rex-sessions.ts`, `rex-tabs.ts`, `rex-actions.ts`,
`rex-session-info.ts`, `state/rex-hosts.ts` and `terminal/pinned-size.ts`.

Where it lives here:

| Layer | Crate / module | What |
|---|---|---|
| L0 | `muxus_core::tmux` | Sessions, windows, panes, layouts, actions and their answers as they travel. Ids, names and `SessionServer` are the shared ones of `muxus_core::environments`. |
| L2 | `muxus-tmux` | Everything about tmux that needs no SSH and no store: control mode, layouts, screens, window names, the client a session's tabs share, listing and actions, hosts. Depends on `muxus-core` only. |
| L3 | `muxus_session::tmux`, `terminal/run/tmux.rs` | The backend's tmux: clients over SSH exec channels and local processes, the list and action calls, and a pane as a tab's terminal. |
| L6 | `muxus_app::features::tmux` | What the rows and tabs of a window do, as logic without views, and the three dialogs. |

Run the tests with:

```bash
hack/cargo-gate.sh test -p muxus-tmux -p muxus-session --lib --tests
hack/cargo-gate.sh test -p muxus-tmux -p muxus-session --lib --tests -- tmux:: --ignored   # against the tmux of this computer
hack/cargo-gate.sh test -p muxus-app --lib -- features::tmux::
```

The ignored tests (`crates/muxus-session/tests/it/tmux.rs`, the port of `tests/tmux`) start a
tmux server of their own on a socket named `muxus-it-<n>` under a scratch `HOME`, once on this
computer and once behind the in-process SSH server, and kill it when they are done. They pass
with tmux 3.3a.

## Status

### Server

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| Control mode client | `server/src/tmux/control.ts` | done | `muxus_tmux::control`: `tmux -u -C attach-session` over a stream the caller opens (`TmuxOpen`), commands answered in order, `%output` unescaped, quoting of arguments. |
| Layouts | `server/src/tmux/layout.ts` | done | `parse_tmux_layout`, `layout_panes`, `fit_layout` (the sizes several tabs ask for, as far as they fit together), `to_session_layout` (see "How a tmux window maps to splits"). |
| A pane's screen for a window that has not seen it | `server/src/tmux/screen.ts` | done | Scrollback, the screen, the alternate screen beneath a full-screen program, cursor and modes. |
| Window names in a pane's output | `server/src/tmux/window-name.ts` | done | `WindowNameFilter`; `tmux-window-name.test.ts` ported (7). |
| The client a session's tabs share | `server/src/tmux/link.ts` | done | `TmuxLink` / `TmuxTerminal`: one client per session, a pane per tab, pane sizes, pause and resume, the folder of a pane every second, names that change, tabs ended with their pane or session, no client left behind when a connection closes mid-output (#453). A terminal has one ordered queue of output and notices, where upstream has listeners and a buffer. One deviation: a pane the link does not know yet is looked for once more before it is refused, because a pane made a moment ago can be asked for before tmux has told of it (seen with a real tmux). |
| Listing, versions, actions | `server/src/tmux/listing.ts` | done | The list format, ids made of the server's start and tmux's id, tmux 3.2 as the oldest, new session, new window, split, rename, close, end. |
| Hosts | `server/src/tmux/hosts.ts` | done | `TmuxHosts`: readings no older than asked, attaching with a start key so that several tries make one session, the client's command line for a shell and for SSH. |
| A fake tmux for tests | `tests/unit/server/tmux-fake.ts` | done | `muxus_tmux::testing` (feature `testing`). |
| Reaching a host's tmux | `hosts.ts` (`localTmuxOpen`, `sshTmuxOpen`), `probe-runner.ts` | done | `muxus_session::tmux::{local_tmux_open, ssh_tmux_open, tmux_probe_run}`; `TmuxSessions` is `ctx.tmux`, kept by the backend and closed with it. A host reached with the system's ssh is listed and never attached to. |
| Sessions of a host, and changing them | `server/src/routes/environments.ts` (`/sessions`, `/sessions/action`, tmux half) | done | `Backend::tmux_sessions(source, fresh)` and `Backend::tmux_action(source, action)` for this computer and for a connection. |
| A pane as a tab's terminal | `server/src/ws/kept-terminal.ts` (tmux) | done | `terminal/run/tmux.rs`: a `connect` whose profile has `environment: { kind: 'tmux', … }` makes the connection as for any terminal, says "Attaching to the tmux pane …", attaches, answers `ready` with `kept`, and passes on `kept-session`, `terminal-size` and `terminal-cwd`. A session that is gone ends the tab as completed. `colors` sets what tmux answers programs with. The window is told `ready` first and the pane's size and folder after it, both before the screen; upstream sends what tmux said before the window listened ahead of `ready`. |
| tmux in a host's discovery | `server/src/environments/discovery.ts` | partial | `tmux::discovery_probes()` and `tmux::discovered(results)` are there; the discovery of environments does not call them yet (environments' ground, and `HostEnvironment` has no tmux entry in this tree). |
| Sessions of a WSL distribution | `server/src/local/wsl-hosts.ts` (`wslTmuxHost`) | backend done, not runnable here | `WslHosts::tmux_host` is the `TmuxHost` behind `wsl.exe -d <name> --exec`. The routes take `EnvironmentSource::Wsl`: a stopped distribution answers 409 and is not started, one that nothing keeps running is read at most once a minute, and a distribution with a session is kept running by a watcher. A tab attaches through `KeptHost::Local`. Tested with a `wsl.exe` of the test's own (`muxus-session/tests/it/wsl.rs`). The list beneath the distribution's row comes with the window views port (`hosts::wsl::wsl_source` names its source). See “WSL distributions as hosts” in `transports.md`. |

### Window

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| What sessions, windows and panes are called | `client/src/rex-session-info.ts` | done | `features::tmux::names`. |
| What is remembered of a host | `client/src/state/rex-hosts.ts` | partial | `features::tmux::records` reads and writes the records of `muxus-rex-hosts` (version 2) with Rex's half untouched, and decides what a reading changes (`remember_tmux`), what is listed, which servers a host offers, and whether a host is watched (`monitors`, `with_monitoring`, `keeps_current`). Keeping the store, the 200 host limit and the order belong to whoever keeps the records (hosts). |
| Opening a session, a window, a pane | `client/src/rex-tabs.ts`, `rex-sessions.ts` | done | `features::tmux::plan` over `TmuxCanvas`, which the window implements on its tabs; `tmux_profile`, `tmux_target_on` and `tab_source` are `rexProfile`, `rexTargetOn` and `tabKeptSource` for tmux. |
| New session, new terminal, split, rename, close, end, look again | `client/src/rex-sessions.ts`, `rex-actions.ts` | done | `features::tmux::actions` over `TmuxApi`, which `Backend` implements. |
| **New tmux session…**, **Rename…**, **End session…** | `client/src/rex-actions.ts`, `components/DialogHost.tsx` | done | `features::tmux::dialogs::TmuxDialog`; scenes `tmux` with `MUXUS_SCENE=new|new-local|rename|end|end-one`. The contained **End session** button has the kit's elevation where upstream turns it off. |
| A pane drawn at tmux's size says so | `client/src/terminal/pinned-size.ts` | partial | `features::tmux::pinned_size` decides it; drawing a terminal at a size that is not its pane's is the terminal view's. |
| Session rows beneath a host, their menus | `client/src/components/sidebar/*` | partial | The rows show beneath their host and a press attaches (`ui/kept_sessions.rs::open_listed_kept`); the + of a host and a host's menu ask tmux (`new_on_host`, `on_kept_ask`). Missing: the rows of a session's own menu that ask the server ("New terminal", "Rename…", "End session…", "Close terminal…": `ui/sidebar_menus.rs::session_menu_rows`). |
| Tabs: title, menu, split, reconnect to the pane | `client/src/components/terminal/terminal-session.ts`, tab menus | partial | `ui/terminal.rs` handles `ready.kept`, `kept-session` and `terminal-cwd` through `state::kept_tabs` (`kept_tab_attached`, `kept_session_news`, `follow_kept_cwd`); the tab's menu has "End terminal…", a group's "Detach session" and "End session…", and a duplicate and every split ask tmux for another terminal of the session (`ui/kept_sessions.rs::kept_sibling`). Missing: `terminal-size` is passed over (see the row above). See `ui-shell.md`, "Terminals a server keeps". |
| File browser and source control follow a pane's folder | `terminal-session.ts` (`terminal-cwd`) | done | The backend tells the folder and the window takes it (`terminal-cwd` in `ui/terminal.rs`, `state::kept_tabs::follow_kept_cwd`). |
| Keeping a host's lists current, connecting quietly | `client/src/rex-sessions.ts` (`tendRexHost`, `connectQuietly`, `withRexAccess`) | done for tmux | `ui/kept_sessions.rs`: `start_kept_sessions`, `tend_kept_hosts` (the listed hosts, every few seconds while the window is on screen), `connect_kept_host` (a login of the window's own, quiet or asking), `read_kept`, `remember_kept`; the decisions are in `records` and `actions::listed_now`. Rex's half of the mechanism is open. |
| Settings: stay connected, ask before ending, where new terminals go | `rexStayConnected`, `confirmRexEnd`, `newTerminals` | missing | Settings package; the rules here take the values as arguments. |

## How a tmux window maps to splits

tmux lays a window out as rows and columns of panes. `muxus_tmux::to_session_layout` turns
that into nested halves (`SessionLayout`): a row or column of several panes is its first pane
beside the rest; a row is `horizontal` (left and right), a column `vertical` (top and bottom);
the ratio is the first part's share of the cells, borders counted, kept between 0.05 and 0.95;
panes that are not listed are left out.

`plan::open_window` walks that tree: a `horizontal` split splits the pane to the right, a
`vertical` one down; the first part stays in the pane that was split and the second goes into
the new one; the split gets the layout's ratio. In a shared strip of tabs every pane opens as a
tab and the tree is handed to `TmuxCanvas::show_together` as `Tiled` (ratio kept between 0.1
and 0.9). The arrangement is taken once; what is moved afterwards stays where each side put it.

## Tests

| TypeScript | Here |
|---|---|
| `tests/unit/server/tmux.test.ts` (40) | `crates/muxus-tmux/src/tests/protocol.rs` (41) |
| `tests/unit/server/tmux-panes.test.ts` (28) | `crates/muxus-tmux/src/tests/panes.rs` (28) |
| `tests/unit/server/tmux-window-name.test.ts` (7) | `crates/muxus-tmux/src/window_name.rs` (7) |
| `tests/unit/client/tmux-sessions.test.ts` (17) | `crates/muxus-app/src/features/tmux/tests.rs` (25): 16 ported, "leaves a Rex session to the window Rex has in front" is Rex's; the rest are this module's own. |
| `tests/tmux/sessions.test.ts` (18) | `crates/muxus-session/tests/it/tmux.rs` (18; 17 need a tmux and are ignored without `--ignored`): 17 of the 18 cases in 15 tests, 2 for a window's tab over `connect`, 1 for what the calls refuse. |
| | `crates/muxus-session/src/tmux/tests.rs` (9): the wiring, against the fake tmux. |

Not ported: "says so when a session’s client cannot be started, and still lists through the ones
it has" needs a host that refuses channels (`MaxSessions`); the in-process SSH server does not
count them. The rule itself (`describe_open_failure`, listing through the clients there are) is
covered by the unit tests.
