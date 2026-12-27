# Parity: port forwarding

The forwarding panel, the rule form with its diagram, "Forward on …", the tunnel editor and the
forward manager behind them, at v0.18.0. Upstream commits since the last sync (`d5ddca70`):
`adc18822` (forwards and connections without waiting for the poll), `55041c8d` and `4a8edcc5`
(one rule form with a diagram for tunnels, sessions and host settings), `f2662e6a`, `57b86fcd`
and `2ab546a2` (nothing typed is lost, typed jump hosts are kept, no error after a cancelled
sign-in, a question before discarding), `5e34bc00` (a jump host's questions name the tunnel),
`875e3d97` (open and copy a running forward), `59dd32ee` and `82ae5bd8` (wording, rows that fit
narrow panes), `23ce8203` and `94f957c1` (the panel in the sidebar's sheet and as a tool of a
tab), `605933a1` (forwards on the Rust engine). User guide: `../muxus/docs/guide/tunnels.md`.

- App: `crates/muxus-app/src/features/forwarding/`: the logic in `rule.rs`, `refresh.rs`,
  `tunnel_draft.rs`, `model.rs`, `start.rs`; the views in `panel.rs`, `rule_form.rs`,
  `diagram.rs`, `dialog.rs`, `tunnel_editor.rs`.
- Server: `crates/muxus-ssh/src/forwards/` (`manager.rs`, `listeners.rs`, `socks.rs`,
  `tunnel.rs`), `crates/muxus-session/src/routes/forwards.rs`.
- Scenes: `crates/muxus-app/examples/scenes/forwarding.rs`.

```bash
cargo test -p muxus-app --lib -- features::forwarding             # 43: rules, drafts, the panel's model, tunnel start
cargo test -p muxus-app --test it ui_forwarding::                 # the panel and its editor against a live backend
cargo test -p muxus-session -p muxus-ssh --lib --tests forwards   # manager, listeners, SOCKS, routes
# The forwards of upstream's OpenSSH suite (a container; ignored by default):
eval "$(hack/e2e/openssh.sh up)"
cargo test -p muxus-ssh --lib forwards::tests::openssh -- --ignored
hack/e2e/openssh.sh down
# The pictures (MUXUS_THEME=dark for the dark ones, MUXUS_SCENE as in the table below):
cargo build -p muxus-app --example scenes
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=panel out.png \
  -- target/debug/examples/scenes forwarding
python3 hack/compare.py out.png ../muxus/docs/assets/screenshots/tunnels.png cmp --crop 48,59,278,788
```

## Server

| Feature | TypeScript / engine source | Status | Note |
|---|---|---|---|
| Local, remote and SOCKS5 forwards on a connection, the forwards of a session's ssh_config rules, saved tunnels with a connection of their own, start with Muxus, reconnect | `server/src/forwards/forward-manager.ts`, `engine/src/forward.rs` | done | `muxus_ssh::forwards`, ported earlier (see [ssh.md](ssh.md)); the rows below are what changed since |
| A remote forward on port 0 says which port the server picked, a SOCKS5 forward on port 0 which port it listens on | `forward-manager.ts` (`start`), engine `tcpip_forward` | done | `listeners.rs`; `a_remote_forward_on_port_0_reports_the_port_the_server_picked`, `reports_the_port_a_socks5_forward_on_port_0_was_given` |
| What went wrong is worded as the engine words it: `remote bind failed: the server refused to listen on 127.0.0.1:<port>`, `Channel open failure: connect failed` (and `administratively prohibited`, `unknown channel type`, `resource shortage`), `Not connected`, `Keepalive timeout` | `engine/src/error.rs`, `engine/src/forward.rs` | done | `listeners::engine_error`. A forward asked for on a connection that has closed answers 500 `Not connected` |
| A local client whose channel the server refuses is dropped and the forward keeps running; one that resets while its channel opens does no harm | `forward-manager.ts` (`serveLocal`) | done | `drops_a_local_client_whose_channel_the_server_refuses`, `survives_a_local_client_resetting_while_its_channel_opens` |
| Routes `/api/forwards` and `/api/tunnels` | `server/src/routes/forwards.ts`, `tunnels.ts` | done | unchanged between `d5ddca70` and v0.18.0 |

Upstream tests: every case of `tests/unit/server/forward-manager.test.ts` is in
`forwards/tests/forward_manager.rs` (24 tests), the 4 of `tunnel-reconnect.test.ts` in
`tests/tunnel_reconnect.rs` (the fourth, a SOCKS request left over from a dead connection, came
with this port). `tests/openssh/forwards.test.ts` is `forwards/tests/openssh.rs`
(5 cases against the container of `hack/e2e/openssh.sh`); its sixth case, a client that stops
reading, is in `connection::tests::openssh`, with the rule it tests. Two cases see less than
upstream's: "releases a remote forward whose connection is already gone" checks that the forward
goes without an error, not that no cancel was sent, and the in-process "resets while its channel
opens" resets the client once the target has seen the connection, as the test server cannot hold
a channel back while it opens.

## App: logic

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| A rule as the form holds it, the rule it makes, what counts as typed, which port is wrong and why, the text of a rule, the page of a local forward, the labels and placeholders of each kind, the sentence under the route | `client/src/forward-rule.ts`, `ForwardRuleForm.tsx` | done | `rule.rs`; `forward-rule.test.ts` (6 cases) and 4 more |
| The connections a window is on as one value, the lists read again 800 ms after one went, the forwards asked for every second while one starts or reconnects and every 5 s otherwise | `client/src/forwarding-refresh.ts`, `api/queries.ts` (`forwardsPollInterval`) | done | `refresh.rs`; `forwarding-refresh.test.ts` (5 cases) |
| The tunnel editor's draft: a saved tunnel opens on the route it has, a direct connection drops the jump hosts, a jump host or key file that was typed but not added holds saving back, only the connection that is chosen counts as a change, the checks before saving, how a configured host signs in | `TunnelEditorDialog.tsx` | done | `tunnel_draft.rs`; `tunnel-draft.test.ts` (7 cases) and 3 more |
| The panel's rules: tunnels and connections with their forwards, the state of a tunnel's row, the rule that runs once a tunnel is up, the two halves of a rule, what the address of a running forward offers, where the buttons of a forward go (under 266 px below, to 440 px beside the address, wider beside the rule), every connection or one tab's, the bookmark into ssh_config, save as tunnel | `ForwardingPanel.tsx`, `api/tunnels.ts` | done | `model.rs`, 12 tests |
| Starting a tunnel: ride a live connection to a configured host, else dial with the status, sign-in and host-key questions; a dismissed question cancels and is not an error; the questions of a jump host name the tunnel | `api/tunnels.ts` (`startTunnel`), `api/dial.ts` | done | `start.rs`: `start` returns `DialError { message, cancelled }`; 6 tests against the in-process SSH server |

## App: views

| Screen | TypeScript source | Status | Note |
|---|---|---|---|
| The panel in the sidebar: the header with **Tunnel**; Tunnels (dot, name, the marks for start with Muxus and reconnect, start, stop or dismiss, the rule in two halves, where it connects, "Starting…", "Reconnecting — …" or the error); Connections (dot, target, user@host, **+**, each forward with its address, where it leads, the `config` chip or save as tunnel and save to ssh config, stop) | `ForwardingPanel.tsx` | done | `panel::ForwardingPanel`. A name is not cut after two lines nor a status after three: the kit's paragraph has no line clamp |
| The panel as a tool of a tab: that connection alone, without header and tunnels, on the pane's colour, the rule on one line where the pane is wide | `ForwardingPanel.tsx` (`connId`), `ToolPane.tsx` | done | the same view with `Some(conn_id)`; see [Hook points](#hook-points) for what the window still has to do |
| A new forward or connection is listed at once | `forwarding-refresh.ts`, `api/queries.ts` | done | the panel follows `Backend::subscribe_forwards` and reads the connections with every change; `connections_changed` for the window's own tabs |
| The address of a running local forward is a link that opens its page ("Open http://127.0.0.1:8080/"); a right-click and the row's menu offer **Open in browser** and **Copy address** | `ForwardingPanel.tsx` (`ForwardSource`, `forwardAddressItems`) | done | the menu opens where the right-click was; its button shows under the pointer in windows from 900 px and always in narrower ones |
| A tunnel's menu: the addresses of a running one, **Start when Muxus starts**, **Reconnect automatically**, **Edit tunnel…**, **Delete tunnel…** with its question | `ForwardingPanel.tsx` | done | |
| The rule form: Local, Remote and SOCKS proxy with their flags, the route (application, this computer, the SSH tunnel, the server, the destination) on one line or folded where it is narrow, the port over each arrow, the fields under the machine they belong to, SOCKS explained in words where the destination would be, the sentence that says what the rule does | `ForwardRuleForm.tsx`, `ForwardDiagram.tsx` | done | `rule_form::ForwardRuleForm`, `diagram`. The chosen kind shows the keyboard focus with the kit's ripple, not a 2 px outline |
| "Forward on <host>": the frame both dialogs share, and the forward of a session | `ForwardDialog.tsx`, `ForwardingPanel.tsx` (`SessionForwardDialog`) | done | `dialog::{forward_dialog, SessionForwardDialog}`. Title and description have the title's tracking while they fit one line; longer ones wrap without it, as the kit tracks single lines only |
| The tunnel editor: the name, a configured host with how it signs in or a connection of its own (host, user, port, Authentication, Jump hosts), the rule form, the two switches, **Save** and **Save & start** or **Save & restart**; a jump host, key or port that was typed but not added is not dropped; "Discard changes?" before anything typed is lost, and nothing closes while it saves | `TunnelEditorDialog.tsx` | done | `tunnel_editor::TunnelEditorDialog`. Authentication and Jump hosts are the host editor's sections (`host_editor::view::ssh_access`, with `tunnel_route`: jump hosts only). It replaces the tunnel editor of 0.15 that the host editor had |
| The host editor's Forwarding section writes its rule in the same form | `host-editor/ForwardsSection.tsx` | done | `host_editor::view::ssh` keeps one `ForwardRuleForm` over `pending_forward`: `Changed` copies `draft()` back, **Add rule** and Enter push `rule()` and call `clear_ports`, a rule that is not one yet calls `report_errors` |

## Pictures

Device pixels that differ by more than 24/255 inside the crop (CSS pixels of the 1420×880
window at 2×). `tunnels.png` and `host-editor-forwards.png` are the published pictures; the
other references are captures of the v0.18.0 client on the `hack/demo-env.mjs` sandbox (a
directory and ports of its own, headless Chrome), which is also how the menus, both dialogs and
the tool pane were looked at in the real program.

| Scene (`MUXUS_SCENE`) | Reference | Crop | Light | Dark |
|---|---|---|---|---|
| `panel` | tunnels | 48,59,278,788 | 2.26% | 2.11% |
| `menu` (a tunnel's menu) | client capture | 48,59,470,788 | 3.24% | 3.32% |
| `forward-menu` (right-click on an address) | client capture | 48,59,278,788 | 2.42% | 2.30% |
| `tool` (the tool of a tab) | client capture | 877.5,97,535.5,750 | 0.38% | 0.48% |
| `tool-two` (after a second forward was started) | client capture | 877.5,97,535.5,750 | 0.56% | 0.68% |
| `adhoc` ("Forward on web-01") | client capture | 350,229,720,422 | 2.27% | 2.15% |
| `editor` (New tunnel) | client capture | 350,151,720,578 | 3.52% | 3.45% |
| `editor-saved` (Edit tunnel) | client capture | 350,151,720,578 | 3.60% | 3.51% |
| `editor-custom` (a connection of its own) | client capture | 350,76,720,728 | 2.94% | 2.85% |
| `editor-custom-open` (Authentication and Jump hosts open) | client capture | 350,12,720,856 | 3.57% | 3.45% |
| `form` (the rule form alone, where the host editor has it) | host-editor-forwards | 492,395.5,638.5,241 | 2.81% | 2.77% |
| The host editor's Forwarding section (`MUXUS_EDITOR_SCENE=forwards` of `scenes host_editor`) | host-editor-forwards | 260,115,900,650 | 3.13% | 3.02% |

The host editor's section stood at 4.43% and 4.57% with the form of 0.15.

What still differs is glyph rasterization and edges that land on the other side of a device
pixel. The engine rounds every measured line of text up to a device pixel where the browser
adds the lines up first, so text stands up to 1 px off in the dialogs and their heights differ
by about 1 px; in the panel the second line of a tunnel's row takes what is left of the pair,
which keeps the rows at the client's 69 px. The Authentication and Jump hosts sections of the
tunnel editor are the host editor's and about half a pixel taller per row. The scenes have the
focus ring of the first field where the capture of the client has none, and the tool pane's
reference has the rounded corners of the pane around it. The arrow of a rule is in neither
program's monospace face; both draw it in the system's.

The scenes without a reference were captured in both themes and looked over: `states` (tunnels
that run, reconnect, failed and start; session forwards with the `config` chip, with the two
save buttons, a SOCKS proxy whose words wrap and an error on a second line), `form-remote` and
`form-socks`.

## Hook points

- `forwarding::panel::forwarding_panel(backend, conn_id, cx)` → `Entity<ForwardingPanel>`, the
  one constructor. `None` is the sidebar's panel (`Sidebar.tsx`, inside the sheet);
  `Some(conn_id)` is the tool of a tab on that connection (`ToolPane.tsx`:
  `<ForwardingPanel connId={connId} />`), with `set_connection` when the tab's connection
  changes. The view fills what holds it: no width, border or close button of its own.
- `ForwardingPanelEvent::Prompt { prompt, reply }`, its only event: show the sign-in or host-key
  dialog and send a `DialAnswer`; dropping `reply` cancels the start.
- `connections_changed(cx)` when `refresh::live_connections_key` of the window's tabs changes
  (`useForwardingRefresh` in `AppShell.tsx`); `refresh(cx)` after a change made elsewhere.
- `start::start(backend, tunnel, keepalive, on_status, ask)` for a caller that starts tunnels
  itself: on `DialError { cancelled: true, .. }` it shows no error (`QuickLauncherDialog.tsx`).
- `rule_form::ForwardRuleForm` wherever else a rule is written: `new(draft, server, window, cx)`,
  the events `Changed` and `Submit`, `draft()`, `rule()`, `typed()`, `report_errors`,
  `clear_ports`, `set_server`, `set_draft`.
- `tunnel_editor::open_tunnel_editor(window, cx, backend, TunnelEditorState)` with
  `TunnelEditorEvent::{Close, Saved { record, start }}`; the panel opens it itself for
  **Tunnel** and **Edit tunnel…**, and `ForwardingPanel::open_editor(state, window, cx)` does
  for a tunnel that starts from a host.

In the window (`ui/window_features.rs`, `ui/sidebar_panel.rs`, `ui/tool_pane.rs`, `ui/launcher.rs`):
the panel for every connection is the sidebar's Port forwarding view, in the sidebar's card
under the window's title row with "+ Tunnel" (`sync_forwarding_panel`, `render_forwarding_panel`),
and the Ports tool of a tab is a panel for that tab's connection (`sync_ports_panes`,
`render_ports_tool`). The 380 px column beside the canvas is gone. `connections_changed` is
called whenever the tabs' live connections change. The quick launcher starts tunnels through
`start_tunnel`, which goes through `start::start` with the window's sign-in questions and says
nothing after a sign-in that was cancelled. See `ui-shell.md`.

## Known differences

- A tunnel's name and status wrap without a line clamp.
- The words of a rule and of an error go on to the next line word by word; a single word wider
  than the row is cut where the client breaks it.
- The keyboard focus of the three kinds is the kit's ripple.
- A dialog title too long for one line wraps without the title's tracking.

## Attribution

No third-party code was adapted.
