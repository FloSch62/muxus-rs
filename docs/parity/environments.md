# Parity: Workloads (containers, clusters and VMs on your hosts)

Upstream commits `bff978f` (show containers, clusters and VMs on hosts), `1345c99` (refresh
them, add them to the sidebar) and `693ee67` (one logo mark in the sidebar), and the panel as
v0.18.0 has it: named Workloads, grouped by host or by tool, with the ports a host listens on.
User guide: `../muxus/docs/guide/environments.md`. Port forwarding has a page of its own,
[forwarding.md](forwarding.md).

- Backend: `crates/muxus-session/src/environments/` (`parse.rs`, `probe.rs`, `discovery.rs`)
  and the `Backend` methods in `crates/muxus-session/src/routes/environments.rs`
  (`environments`, `environment_namespaces`, `environment_pods`, `environment_topology`,
  `environment_libvirt_addresses`, `environment_libvirt_display`,
  `environment_proxmox_addresses`, `environment_action`, `environment_port`,
  `environment_listening_ports`, `kubus_available`); the listening ports in
  `environments/ports.rs`.
- App: `crates/muxus-app/src/features/environments/` (logic, hub, panel, topology, viewer,
  logos) and the window wiring in `crates/muxus-app/src/ui/environments.rs`. The panel is
  `panel::workloads_view(hub, placement, window, cx)`: one constructor for the column beside
  the workspace, the sidebar and a tool pane (`PanelPlacement`); the topology
  window in `crates/muxus-webview` (`topology.rs`, `window/topology.rs`, `assets/`).
- Data (already in `76fd879`): `muxus_core::environments`, `environment` on local and SSH
  profiles, the host field `discover_environments`, prefs `discoverEnvironments`,
  `environmentRefreshSeconds`, `environmentsPanelWidth`.

```bash
cargo test -p muxus-session --lib environments        # parsers, probe script, discovery, actions
cargo test -p muxus-session --test it environments::  # route validation, missing connection
cargo test -p muxus-ssh --lib environment             # environment sessions over SSH
cargo test -p muxus-local --test it pty_manager::     # local environment sessions
cargo test -p muxus-app --lib environments            # client logic (environments, sessions, hosts, launcher, workload groups, listening ports)
cargo test -p muxus-app --test it ui_environments::   # hub + panel against a live SSH connection
cargo test -p muxus-webview --features webview topology   # the topology window (protocol, serving, nodes)
# The topology window alone, the way the app opens it (needs libwebkit2gtk-4.1-dev on Linux):
cargo run -p muxus-webview --features webview --example topology_window -- lab.clab.yml [light|dark] [seconds]
# The panel on the documentation's demo hosts (MUXUS_SCENE=host|hosts|tools|tool|pane, MUXUS_THEME=dark):
cargo run -p muxus-app --example scenes -- workloads
```

## Backend

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Parsers (docker/podman ps, ports, inspect, labs, kubectl, pvesh, virsh, guest agent, lxc-info) | server/src/environments/parse.ts | done | tests ported |
| Probe script, output parsing, failure sentence | server/src/environments/probe-runner.ts | done | one `sh -s` batch per host; tests ported |
| Remote runner over the live connection | probe-runner.ts `remoteProbeRunner` | done | `ConnectionCommand` exec channel, the path the status bar statistics use |
| Local runner | probe-runner.ts `localProbeRunner` | done | runs in the backend's local terminal environment (login shell PATH; sandbox HOME in tests); Windows runs each probe on its own |
| Discovery (podman-docker once, lab addresses, libvirt system + session, problems) | server/src/environments/discovery.ts | done | tests ported |
| A Rex server among what a host runs (the status command in the batch, the sessions read over the server's socket, a problem under provider `rex`) | discovery.ts `discoverEnvironments(run, readRex)`, routes/environments.ts `ctx.rex.read(rex, status)` | done | `HostEnvironment::Rex`; `discover_environments_with` takes the reader, `discover_environments` reads no Rex; the route reads through `RexHosts` (`Runner::rex_host`); tests in `src/rex/tests.rs` and `tests/it/rex_hosts.rs` |
| Lookups: namespaces, pods, lab topology, libvirt/Proxmox addresses, VNC display | discovery.ts | done | |
| Lifecycle actions (container, compose, Proxmox, libvirt) | discovery.ts `actionArgv` | done | tests ported |
| Routes, validation, shared in-flight reading | server/src/routes/environments.ts | done | `Backend` methods; route tests ported |
| Automatic discovery skips hosts that never ran a command | routes/environments.ts, ssh/remote-shell-integration.ts `ranCommand` | done | `ManagedConnection::ran_command` (the shell probe's `ShellProbeMemo`, set when it printed its marker) |
| Published port through an SSH forward (reused when one exists) | routes/environments.ts `/ports` | done | shows in the forwarding panel |
| Environment sessions over SSH (target command, forced TTY) | ssh/connection-manager.ts `environmentSession` | done | test ported |
| Saved hosts keep the session's environment | connection-manager.ts `resolveProfile` | done | test ported |
| Local environment sessions (tool argv, no shell integration) | local/pty-manager.ts | done | test added |
| No login sequence for environment sessions | ws/terminal-socket.ts | done | |
| Kubus detection and `kubus://` links | electron/src/main.ts | done | `xdg-mime` on Linux, `/Applications/Kubus.app` on macOS, the registry on Windows; route check tested |
| Listening TCP ports of a host and the program behind each (`ss`, else `netstat`, else `lsof`; this computer on macOS and Windows too) | server/src/environments/ports.ts, routes/environments.ts `/ports` | done | `environments/ports.rs`, `Backend::environment_listening_ports`; tests ported (`ports/tests.rs`). The route's `host=` query for a system OpenSSH tab is `EnvironmentSource` here |
| Containerlab's own helper containers are hidden behind their lab and counted on it | parse.ts (`internal`, `root-container`), discovery.ts | done | `ContainerlabLabels::{internal, root_container}`, `ContainerlabLab::helpers`; tests ported |
| A lab node's management addresses from the container that holds its network namespace | discovery.ts | done | tests ported |
| libvirt VMs listed without asking for a password (`virsh` read-only, no polkit prompt) | probe-runner.ts, discovery.ts | done | tests ported |
| A port forwarded on the same port number here when that is free (`samePort`) | routes/environments.ts `/port`, shared `EnvironmentPortRequest` | done | `EnvironmentPortRequest::same_port`; falls back to any free port; test ported |
| tmux and Rex among what a host runs | discovery.ts, shared/src/environments.ts | done | `HostEnvironment::{Rex, Tmux}`; what they hold is the tmux and Rex features' ([tmux.md](tmux.md)) |
| A WSL distribution as a place workloads run | routes/environments.ts `/wsl/:distribution`, probe-runner.ts | done, not runnable here | `EnvironmentSource::Wsl` is read through the backend's WSL (`WslHosts::probe_runner` inside `within`/`polled`): a stopped distribution answers 409 and is never started for a reading, and one that nothing of Muxus keeps running is read at most once a minute. Tested with a `wsl.exe` of the test's own (`muxus-session/tests/it/wsl.rs`) |
| Requests admitted a few at a time per host | server/src/environments/environment-gate.ts | n/a | the gate protects the HTTP server from many windows asking at once; here one process reads, and readings of a host are already shared while in flight |
| The login shell's environment for local tools | electron/src/login-shell-environment.ts | done | the backend's local terminal environment, as before |
| Discovery over system OpenSSH (over the login the terminal shares, after the command probe; no ports) | routes/environments.ts `systemOpenSsh`, probe-runner.ts `scriptProbeRunner` | done | `probe::script_probe_runner` over `SystemOpenSshSession::run_script`; automatic readings ask `runs_commands` first; `environment_port` refuses such sessions |

## App

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Hosts, entries, store, live transports, forgetting disconnected hosts; system OpenSSH tabs without a shared login are skipped | client/src/environments.ts (`tabRunsCommands`), state/environments.ts | done | `model.rs`; tests ported |
| Badges (counts) | environments.ts `environmentBadges` | done | `EnvironmentCount` (a `…Badge` type name reads as a widget to `xtask style`); the `rex` case counts terminals, sessions and those waiting |
| Rex in the panel and the launcher | EnvironmentSections.tsx, environment-launcher.ts (`rex` case), workload-groups.ts | done | `EnvironmentKind::Rex` (label, tag, logo and dark logo) and the badge; the panel's section is `kept.rs` over the Rex feature's `kept_section`; the launcher lists a server's sessions and terminals (`environment_launch_items`) and those remembered for hosts nothing has read in this run (`remembered_rex_launch_items`, fed from the window's Rex hub), and a pick goes to the hub as `EnvironmentLaunch::Kept` |
| Discovery on window open, on connect, on the refresh interval; host override | components/environments/useEnvironmentDiscovery.ts | done | `hub.rs`, one per window; the shell feeds it tabs and prefs every frame (cheap when unchanged) and the catalog when loaded |
| Nothing is read again while the window is hidden or not in front | useEnvironmentDiscovery.ts `refreshConnectedHosts` | done | `HubInput::{visible, focused}` |
| A WSL distribution in the list (`wsl:<name>`), sessions into it through `wsl.exe -d`, kept as a local terminal profile with `--cd ~ --exec` | client/src/wsl-hosts.ts, environment-sessions.ts, environment-hosts.ts | done, not runnable here | `EnvironmentHost::wsl`, `environment_profile`, `local_enter_profile`. `EnvironmentsHub::follow_wsl` (`hub/wsl.rs`) is handed the distributions as they start and stop: one is read when it is first seen to run, and what was read of one that stopped, was removed or lost its row is dropped (`hosts::wsl::wsl_source` names its source: only while it runs, or for something the person asked for). Its picture shows beside its name (`MUXUS_SCENE=wsl` of the workloads scene). Test: `follows_wsl_distributions_as_they_start_and_stop` (`tests/it/wsl_hosts.rs`) |
| The tools of a host, the hosts of a tool, the view to fall back on, what folds away, pods by owner | client/src/workload-groups.ts | done | `workload_groups.rs`; tests ported |
| A port's publisher, reach, search and the forward that carries it | client/src/listening-ports.ts | done | `listening_ports.rs`; tests ported |
| Panel dials a host without a terminal, prompts through the window, lets go on close | environments.ts `environmentSource`, EnvironmentsPanel.tsx | done | prompts reuse the window's auth/host key dialogs |
| Session profiles (container, pod, logs, consoles, SSH through the host, VNC through the host, lab nodes) | client/src/environment-sessions.ts | done | `sessions.rs`; tests ported |
| Add to hosts (enter draft, jump draft, local terminal profile) | client/src/environment-hosts.ts | done | `hosts.rs`; tests ported; the host editor opens with `NewHost::draft` |
| Quick launcher entries, "Open workloads", names are not SSH targets | environment-launcher.ts, quick-launcher-results.ts, QuickLauncherDialog.tsx | done | tests ported; logo as the row icon |
| Panel: title row "Workloads" (tab-strip height), the grouping menu, read again, fill the window and shrink back (Esc too) | EnvironmentsPanel.tsx, layout/PanelHeader | done | in the window's sidebar the window draws the title row (`ui/panels.rs::headed_panel`) from the view's `header_actions()`; the panel's own row (`render_header`) is for `PanelPlacement::Column` alone; as a tool pane it draws none and hands `header_actions()` to the pane's heading, or to the window's title row where the pane has no heading (`headed_tool`) |
| One view for the sidebar and for a tool pane of one host | EnvironmentsPanel.tsx (`fixedHostKey`), tool-pane | done | `PanelPlacement::{Column, Sidebar, Pane}`; mounting is the shell's |
| Group **By host** or **By tool**, remembered (`workloadGrouping`) | WorkloadNavigation.tsx `GroupingMenu`, EnvironmentsPanel.tsx | done | a host opened from the sidebar stays the picked one when the view goes to the tools |
| By host: the host picker (icon, name, age or state, All hosts), its menu "Remove from this list" | WorkloadNavigation.tsx `HostPicker` | done | a menu at the pointer instead of a select |
| By tool: a tab per tool found and All, the index of tools with their hosts, the host on each heading | WorkloadNavigation.tsx `ToolTabs`, `ToolGroup`, `ToolHeading` | done | |
| Search: the placeholder names what the tab holds; a search opens every line except those that read when opened; Esc clears it | EnvironmentsPanel.tsx, EnvironmentTree.tsx `useExpansion`, `useLazyLine` | done | |
| Stopped containers, templates, stopped guests and shut off VMs fold into a counted line; failed exits stay in view; a Compose project that is stopped altogether closes | EnvironmentSections.tsx `WorkloadList` | done | replaces the Stopped toggle |
| Tools that run nothing gather in "Idle tools" with their logos | EnvironmentsPanel.tsx `HostCard` | done | |
| Panel: resize (drag, double-click resets), width pref | EnvironmentsPanel.tsx, PanelResizeHandle | done | in the column placement; in the sidebar the sidebar's width is the shell's |
| Host cards: tools, status, age, problems, Connect, Remove from this list | EnvironmentsPanel.tsx `HostCard` | done | |
| Tree lines: chevron, icon, detail, count, status, port chips, hover actions, hover details, the menu on right-click | EnvironmentTree.tsx | done | details show as a card under the line whenever it has them; a line without them shows its name, detail and status in the card only while its name or detail is cut off (`Tooltip::card_when_cut`). A port chip takes the primary color under the pointer |
| Lines by the panel's width: at most 300 px every line stacks, with less indent and a leaf's actions on a line of their own; at most 560 px a leaf puts its status under its name; from 700 px the picker and the search share a row and a tool's tab is its icon beside its name; from 800 px a container's name, image, status and ports stand in columns; from 1050 px the tool tabs stand beside the search | EnvironmentTree.tsx, EnvironmentsPanel.tsx, WorkloadNavigation.tsx (container queries) | done | measured from the panel's own width (`PanelWidth`) |
| Lines from the keyboard: every line and port chip is a stop of the Tab key with the primary ring, Enter runs a line's main action or opens and closes it, Space does the latter, the right arrow opens a closed line and the left arrow closes an open one | EnvironmentTree.tsx | done | `KeyboardLine`, `line_press`; tests in `tests.rs` and `tests/it/ui_environments.rs` |
| Docker/Podman: compose groups, shells, logs, lifecycle with confirmation, port chips, Add to hosts, copy exec | EnvironmentSections.tsx | done | "N of M running", a project "N stopped" |
| Containerlab: labs, nodes, SSH as admin through the host, shell, logs, Add to hosts; helpers counted in the lab's details; a node's published ports as chips | EnvironmentSections.tsx | done | |
| Kubernetes: contexts, namespaces, pods by workload, shells, logs, previous logs, Kubus | KubernetesSection.tsx | done | namespace picker is a menu instead of a select; completed workloads closed with their count, "Completed" on their pods; Kubus only for this computer's own kubeconfig |
| Proxmox: guests, pct enter / qm terminal, SSH via guest agent, web UI, power, Add to hosts | EnvironmentSections.tsx | done | |
| libvirt: domains, serial console, VNC through the hypervisor, SSH, power, Add to hosts | EnvironmentSections.tsx | done | a crashed VM can be started |
| Listening ports under every host, read when the line opens; read again; the container that publishes a port instead of the engine's proxy; "Nothing listens on a TCP port." | PortsSection.tsx | done | `ports_section.rs` |
| **Forward to this computer**: one click, the same port number when free; the line then shows `localhost:<port>`, opens it in the browser and stops the forward; Open as http/https, Copy forwarded address, Copy port; this computer's ports open directly | PortsSection.tsx, environment-sessions.ts `forwardHostPort` | done | the forwards are read again every 5 s while such a list is open (the TS shares the forwarding panel's query) |
| Rex and tmux sessions under a host | RexSection.tsx | done | `kept.rs` draws what the Rex feature's `kept_section` says (sessions, windows, terminals, their state and actions); what a line asks for goes to the window as `EnvironmentsPanelEvent::Kept` and to its Rex hub. A reading of the panel is remembered by the hub (`EnvironmentsHubEvent::Read`), the two read over each other's logins (`KeptLogins`, `dialed`), and a login the panel lets go of is taken over where the lists keep the host current (`Released`) |
| Lab topology | ClabTopologyDialog.tsx | done | With the `webview` feature (the Linux packages; every Windows build, on WebView2): the containerlab viewer, as the TS frames it. The dialog reads the topology file (spinner, error), then hands it to a window of its own (`features/environments/viewer.rs`, `muxus_webview::topology`; one per lab, focused when opened again). The window starts hidden with its page area over the dialog's place on screen (`dialog_placement`, physical pixels) and shows once its page has loaded (at the latest after 3 s); the dialog keeps its spinner until then and closes as the window shows, so the dialog seems to become the window. Should the window close without showing, the dialog draws the topology natively. The window serves the viewer build the client ships (`@containerlab/clab-viewer` 0.2.0, `crates/muxus-webview/assets/clab-viewer`) on a scheme of its own and frames it in a page drawing the dialog's header and node bar in the app's colors; the frame speaks the same `clab-viewer:ready/render/select/error/theme` messages with the same options (controls, dots, link labels on select, link hover, fit padding 0.6, appearance). "SSH as admin" / "Open shell" (off as in the TS, with the system OpenSSH tooltip) opens the node in the app window that asked and closes the window; viewer links open in the browser. The window follows the theme (the canvas colors too; the TS sends only the mode) and closes with the app; one that fails once started (no display) says why in a toast. Checked on WSLg with the example: the viewer draws a lab, selecting a node shows the bar, its button reaches the app and closes the window, a theme switch recolors it. Without the feature, or when the window process cannot be started: drawn natively from the `.clab.yml` (nodes, links) and saved annotation positions, fitted as the viewer's `fitView` fits them (centered, padding 0.6, zoom at most 4) |
| Logos in the tools' own colors (dark containerlab variant) | environment-icons.tsx, logos/*.svg | done | `assets/icons/env-*.svg`, copied by `hack/extract_icons.mjs`, rasterized per size and scale |
| Sidebar mark (overlapped logos, counts in tooltip, toggles the panel) on hosts and the local terminal row | EnvironmentBadges.tsx, HostRow.tsx, SessionSidebar.tsx | done | |
| Options button takes no width until the row is hovered | HostRow.tsx (`693ee67`) | done | |
| Host menu "Workloads" (greyed for a system OpenSSH host on Windows, or without a connected terminal that can run commands) | sidebar/HostContextMenu.tsx | done | `ENVIRONMENTS_PANEL_LABEL`; | the window's hosts with such a terminal reach the sidebar with its marks (`SidebarMarks::live`) |
| Top bar control | layout/TopBar.tsx | done | tooltip "Workloads"; 0.17 moved it to the sidebar's rail, which is the shell's |
| Panel beside the sidebar, hidden in focus mode | layout/AppShell.tsx | done | since 0.17 one of the sidebar's panels and a tool pane; the shell mounts `workloads_view` |
| Tab icons of environment sessions | components/host-kind-icon.ts `environmentTabIcon` | done | |
| Settings → Behavior: Find containers…, Refresh … | SettingsDialog.tsx | done | |
| Host editor → Advanced → Find containers, clusters and VMs (with count) | host-editor/AdvancedSection.tsx, HostEditorDialog.tsx | done | the TS bulk editor has no such field, so neither does this one |
| Greying out actions for system OpenSSH hosts | EnvironmentSections.tsx (`9b1aaf9`) | done | follows the host's `systemOpenSsh` metadata |

## Screenshots (device pixels differing by more than 24/255)

The scene `workloads` shows the panel on the demo host of the documentation, with the readings
`hack/capture-fakes.mjs` gives the Electron capture. Compared inside the sidebar's sheet
(`--crop 49,60,550,786`), which is 552 px wide in the reference: the narrow form, a leaf's
status under its name.

```bash
hack/shot.sh --env MUXUS_WINDOW=fullscreen [--env MUXUS_THEME=dark] out.png -- target/debug/examples/scenes workloads
python3 hack/compare.py out.png ../muxus/docs/assets/screenshots/environments[-dark].png cmp --crop 49,60,550,786
```

| Scene | Reference | Differing |
|---|---|---|
| `host`, light | environments.png | 1.45% |
| `host`, dark | environments-dark.png | 1.42% |

Every line stands within one CSS pixel of the reference. What differs: glyph rasterization;
"By host" and the picked host's "just now", which Electron draws in the system's font (they are
text of a `button` that does not inherit the app's font) and this build in the app's own, so
they are a few pixels wider; lines of 46.75 px, which Chromium places on half pixels.

Without a reference picture, checked by eye in both themes: `hosts` (every host, each under its
own heading), `tools` (the index of tools), `tool` (the Docker tab, a heading per host),
`tool-wide` (the same 900 px wide: tabs in a row), `tool-full` (filling the window: tabs beside the search), `host-narrow` and `lab-narrow` (288 px wide),
`pane` (a tool pane 900 px wide: one line per item, no title row), `lab` and `lab-pane` (an
invented hypervisor: a failed and a created container in view over "Stopped containers (2)", a
lab with its nodes' addresses and a published port, Kubernetes closed, Proxmox with "Stopped
guests" and "Templates", libvirt with a crashed VM over "Shut off VMs"), and the menus of the
grouping, the host picker and a container.
