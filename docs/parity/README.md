# Parity with Muxus 0.18.0

One file per area. Each has a table with a row per feature: the TypeScript source it comes
from (`../muxus` at tag v0.18.0), its status (`done`, `partial` with what is missing,
`missing`, `n/a` with the reason) and what a later reader needs to know. A row is changed
with the code it describes. The crate layers and the rules of a port are in
[../architecture.md](../architecture.md).

## Data and backend

| File | What it tracks |
|---|---|
| [core-store.md](core-store.md) | Shared types and the session protocol (`muxus-core`); the database at schema 40, preferences, the password vault, backup (`muxus-store`) |
| [session.md](session.md) | The backend that replaces the Node server: routes as methods, terminal sessions, the data folder (`muxus_session::Backend`) |
| [ssh.md](ssh.md) | The SSH client: configuration, authentication, jump hosts, agents, X11 (`muxus-ssh`) |
| [transports.md](transports.md) | Local shells, WSL distributions, Telnet, serial; session logging, login sequences, diagnostics and host statistics on top of them |
| [rex.md](rex.md) | Rex sessions: the protocol, the backend, kept terminals as tabs (`muxus-rex`, `features/rex`) |
| [tmux.md](tmux.md) | tmux sessions: control mode, layouts, attached panes (`muxus-tmux`, `features/tmux`) |
| [forwarding.md](forwarding.md) | Tunnels and port forwarding |
| [environments.md](environments.md) | Workloads: containers, clusters, VMs and labs on a host, listening ports |
| [scripts.md](scripts.md) | A script run on many hosts |
| [import.md](import.md) | Reading the host lists of other clients (`muxus-import`) |
| [password-managers.md](password-managers.md) | Login passwords from external password managers (`muxus-passwords`) |
| [remote-desktop.md](remote-desktop.md) | RDP and VNC (`muxus-rdp`, `muxus-vnc`) |
| [management.md](management.md) | NETCONF, gNMI, gNOI and gNSI (`muxus-mgmt`) |

## Terminal

| File | What it tracks |
|---|---|
| [terminal.md](terminal.md) | The terminal engine (rio-vt), what xterm.js does differently, and the view: selection, search, links, pictures, paste |
| [terminal-perf.md](terminal-perf.md) | Throughput, frame pacing and memory against xterm.js, with the measurements |

## Window and features

| File | What it tracks |
|---|---|
| [ui-shell.md](ui-shell.md) | The theme and the widget kit (`muxus-ui`); the window's chrome: top bar, sidebar, tab strip, tab views, panes |
| [app.md](app.md) | The window with live sessions: startup, how a session ends and reconnects, prompts, the status bar, how each feature is mounted |
| [hosts-tab.md](hosts-tab.md) | The hosts as a tab: cards, table, search, what runs on each host |
| [host-editor.md](host-editor.md) | The host editors of every kind, bulk edit, organize, the icon picker |
| [shared-sessions.md](shared-sessions.md) | Shared host lists |
| [sftp.md](sftp.md) | The file browser, transfers, previews, the remote file editor |
| [sr-language.md](sr-language.md) | The Nokia SR configuration language in the editor |
| [source-control.md](source-control.md) | Source control for the repositories on a host |
| [host-monitor.md](host-monitor.md) | The host monitor and a host's statistics |
| [remote-desktop-ui.md](remote-desktop-ui.md) | The remote desktop view and its sessions |
| [management-ui.md](management-ui.md) | The NETCONF and gNMI workbench |
| [web-hosts.md](web-hosts.md) | Saved web pages in tabs, through an SSH gateway (`muxus-webview`) |
| [settings.md](settings.md) | The settings window, appearance, keyboard shortcuts |
| [dialogs-a.md](dialogs-a.md) | Quick launcher, workspaces, session history, command buttons |
| [dialogs-b.md](dialogs-b.md) | Import, forwarding, logs, vault and notice dialogs |

## Desktop and what ships

| File | What it tracks |
|---|---|
| [desktop.md](desktop.md) | One running instance, launches from the command line and links, the updater, the main log, always on top, the question before quitting |
| [packaging.md](packaging.md) | The version, the Linux packages and what they depend on, the disk image and the Windows zip, licenses, the workflows, the release feed |

## Reading a status

- Windows and macOS code is compiled and linted from Linux (`hack/cross-check.sh`) and on
  their own runners; a row says so where the code has never run.
- What only exists because of the browser or Electron (the local HTTP server's token, asar,
  React's lazy loading) is `n/a`, with the reason in the row.
