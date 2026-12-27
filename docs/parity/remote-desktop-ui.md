# Parity: remote desktop sessions and view

RDP and VNC tabs end to end: the backend flow of `server/src/remote-desktop/desktop-socket.ts`
and `desktop-passwords.ts` (in `muxus-session`, module `desktop`) and the view of
`client/src/components/RemoteDesktopViewImpl.tsx` (in `muxus-app`, feature
`remote_desktop`). The protocol clients are `muxus-rdp` and `muxus-vnc` (see
`remote-desktop.md`).

```bash
cargo test -p muxus-session --lib desktop     # 18 tests, and 4 live ones that are ignored
cargo test -p muxus-app --lib remote_desktop  # 23 tests
cargo build -p muxus-app --example scenes
hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes remote_desktop
```

The example serves the documentation's invented desktop (`hack/demo-vnc.mjs`, ported) from an
in-process RFB server, or from IronRDP's own server with `MUXUS_DESKTOP=rdp`, and opens the view
where the reference screenshot of v0.18.0 shows the pane (334, 97; 1079×750). `MUXUS_THEME=dark`,
`MUXUS_DESKTOP_STATE=connected|connecting|ended|idle`, `MUXUS_DESKTOP_TOOLBAR=pinned|auto`.

## Architecture

In TypeScript a control socket (`/ws/desktop`) carried prompts and decisions, single-use
tickets authorized a second socket, and IronRDP (WebAssembly) or noVNC ran in the renderer
behind an RDCleanPath proxy or a WebSocket relay. Natively the backend runs the whole
connection: `Backend::open_desktop_session(profile, options) -> DesktopHandle` resolves the
saved host, dials the SSH gateway, gets the logon (vault or prompt), connects the RDP/VNC
client, retries a rejected logon, records the connection, remembers the password, and forwards
the client's picture/pointer/clipboard events until `DesktopEvent::Exit`. The live
`DesktopConnection` (RDP or VNC) is handed to the view for input and framebuffer reads.
`retry`, `connected`, `credentials-request`, `server-key(-verdict)` and the tickets have no
counterpart.

## Status

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| Saved-host resolution (current settings, kind check, "This saved host no longer exists.") | `desktop-socket.ts` `resolveProfile` | done | `DesktopEvent::Dialing` carries the dialled profile (`ready.profile`). |
| SSH gateway: connect with the session's prompts (host key, password), wait for post-auth, `direct-tcpip` tunnel (15 s), channel-open errors as socket sentences, gateway close ends the session ("The SSH gateway X disconnected…"), lease released with the session | `desktop-socket.ts` `dialGateway`, `openStream`; `util/dial.ts` | done | Tunnel passed as `RdpTransport::Tunnel`/`VncTransport::Tunnel`. A session that ends right after its gateway reports the gateway (250 ms grace). Never dials around a gateway it could not reach (tested). The gateway's host-key and password questions say where the connection leads (`jumpHostIo`, 0.18): the saved host's name as the sidebar shows it, else the desktop's address; the desktop's own questions name nobody (tested both ways). |
| RDP logon: saved password (with vault unlock), `Remote Desktop logon` prompt (user name asked when the host has none), remember offer, rejected-logon instructions, retry on `credentials` failures, `Logon cancelled.` | `loadRdpCredentials`, `askLogin`, view `startRdp` | done | Tested against IronRDP's server with NLA (wrong password → prompt again). |
| VNC credentials mid-handshake (saved password unless rejected, `VNC authentication` prompt, user name only when the server wants one) and retry after a rejected login | `provideVncCredentials`, view `startVnc` / `onDisconnect` | done | |
| `DesktopVault` over the store's vault (login-password service, scrypt off the async workers) | `desktop-passwords.ts` | done | `StoreDesktopVault`; prompts via `DesktopPasswords`. |
| After login: record recent connection once, remember the password (vault create/unlock prompts), keep a typed user name on the saved host, failures only as a note | `loginSucceeded` | done | Tested: mismatched vault confirmation leaves the desktop up with "The password could not be remembered: …"; a remembered password is used next time without a prompt. |
| RDP certificate pinning (challenge only when unverified and not pinned, pin on accept, keyed by host/port/gateway) | `acceptCertificate`, `certificates.ts` | done | Tested: pinned on first connect, not asked again. |
| VNC RSA-AES server key pinning (new / mismatch / per port) | `acceptServerKey` | done | Tested at the handler (no RA2 server in the session tests; the crate tests the handshake). |
| Session end sentences and reasons (completed / disconnected / failed; user close = "The connection closed.") | view `finish`, `run()` | done | |
| Failure cases of `desktop-socket.test.ts`: refused TCP, X.224 refusal, reset while the certificate prompt is open, unknown saved host | `desktop-socket.test.ts` | done | Plus tickets/RDCleanPath cases: n/a. |
| Picture: framebuffer drawn as tiled GPU images (256 px tiles with a 1 px border), only tiles a dirty rectangle touches are copied and uploaded, replaced tiles leave the atlas a frame later | canvas in `RemoteDesktopViewImpl.tsx`, ironrdp-web `canvas.rs`, noVNC `display.js` | done | BGRA framebuffer straight into `RenderImage`, no swizzle. Seamless when scaled (border texels feed the bilinear filter). |
| Scaling: RDP `fitRect` (whole-pixel box, centred); VNC noVNC `autoscale` (exact ratio, fractional centring) | `fitRect`, noVNC `Display.autoscale` | done | Pointer mapping per client: RDP rounds, noVNC truncates. |
| Remote resize after the pane settles (300 ms), first RDP size from the measured pane (falls back to 1280×800 when not drawn within 250 ms) | `resize` effect, `startRdp` box | done | |
| Keyboard: GPUI keystrokes → DOM `code`/`key`; modifier keydown/keyup rebuilt from modifier-state changes; event flags from the window's live state (keeps Shift GPUI drops from `!`); Caps Lock toggles reported as key presses | browser `KeyboardEvent` | partial | Verified in the headless shell against IronRDP's server: Shift+1 sends Shift down, `2`, Shift up; Caps Lock toggles then syncs. GPUI gives no physical key code, so `code` is derived from the produced key in US-layout terms (exact on a US layout; other layouts map by character); left/right modifiers are not distinguished; Num Lock / Scroll Lock state is unknown (reported off); AltGr is not reported; keypad digits arrive as digits. Looked at again for 0.18: GPUI 0.3.0 (under gpui-kit 1.1.0) still gives a `Keystroke` of `modifiers`, `key` and `key_char` only, so the row cannot be finished without a change in GPUI. |
| Key grabbing: app shortcuts first (capture), then the desktop; keys the client cannot send propagate; Ctrl+Shift+I / Cmd+Alt+I unbound in the `RemoteDesktop` context | `shortcuts.ts`, canvas `onKeyDown` | done | `remote_desktop::init`. |
| Pointer: move, buttons incl. back/forward, drag capture beyond the desktop, release on blur; wheel (GPUI lines → 40 px each, 120 px a notch) | canvas mouse handlers, `wheel` | done | Chrome's pixels-per-notch on Linux is assumed to be 120 (one RDP `WHEEL_DELTA`). |
| Cursor shapes | ironrdp-web cursor callback, noVNC cursor | partial | Shapes reach the view (`RemoteDesktopView::cursor`), but GPUI 0.3.0 (the release gpui-kit 1.1 is built on) cannot set an image cursor or hide the pointer: the system arrow stays over the desktop. Looked at again for 0.18: `CursorStyle` is still the list of system shapes, and the window can only hide the pointer until it next moves. |
| Focus: focus on connect when active and on click; release all keys on blur, tab hidden or window deactivated | `focusDesktop`, `onBlur`, `active` effect | done | |
| A desktop that comes to the front because the tab before it closed by itself leaves the keyboard with whoever is typing elsewhere (0.18) | `leavesKeyboard` of `tab-focus.ts` in the `active` effect | partial | The view's half is done: `RemoteDesktopView::set_active_unattended` shows the desktop and offers it the clipboard, and takes the keyboard only when nothing else has it (rule tested). The window still tells every view with `set_active` (`ui/session_views.rs`): calling the new entry for an `Arrival::Unattended` is the shell's. |
| Clipboard: local text offered on focus, window activation and connect; remote text written to the clipboard; off with `shareClipboard: false` | `pushClipboard`, `onRemoteClipboard` | done | |
| Toolbar: `KIND · host:port`, Ctrl+Alt+Del (not for view-only VNC), Windows key (RDP), Reconnect, Disconnect; shown 2.5 s after connecting, and longer while the pointer is at the top edge or rests on it | toolbar `Paper` | done | The caption is `text.secondary`, as v0.18.0 draws it (the reference before 0.18 had it in the primary colour). A pointer that rests where the toolbar appears enters nothing, so the toolbar looks for it when it is painted. |
| Toolbar along the whole top edge (0.18): the pointer within 8 px of the pane's top brings it up wherever that is, 64 px below the edge or out of the pane hides it, a drag along the edge does neither; nothing lies over the desktop there, so a click at the edge reaches the remote computer; 4 px slide and fade in 160 ms; never wider than the pane less 12 px, the caption giving way before the buttons | `followPointer`, `TOOLBAR_SHOW_PX`, `TOOLBAR_HIDE_PX`, `hideToolbar` | done | `follow_pointer` (tested), fed from the pane's own mouse-move listener; the pointer leaving the window from the pane hides it too. Checked in the example under Xvfb with pointer steps: hidden at rest, shown at the edge far left of the middle, kept 53 px below, hidden 203 px below and on leaving the pane. |
| The hidden toolbar's buttons reachable with the keyboard (`:has(:focus-visible)` shows it) | toolbar `Paper` | missing | A hidden toolbar is not drawn, so its buttons are no Tab stops; shown, they are. GPUI has no way to keep a subtree in the Tab order and let presses through it (`pointer-events: none`): buttons kept there while hidden would take the clicks meant for the desktop under them. A focused desktop sends Tab to the remote computer in both builds. |
| Ctrl+Alt+Del from the tab's menu (0.18) | `desktop-handles.ts`, row in `TabContextMenu.tsx` | partial | The action is there: `RemoteDesktopView::takes_input` (connected, not a VNC host that is only watched: when `registerDesktop` holds), `send_ctrl_alt_del` (sends, and gives the desktop the keyboard back when its tab is shown), the words and the icon in `SEND_CTRL_ALT_DEL` and `SEND_CTRL_ALT_DEL_ICON`. No registry by tab id: the window's own views (`ui/session_views.rs`) are it, and a tab's id says nothing outside its window. The cases of `desktop-handles.test.ts` are kept as the rule of when a desktop offers itself. The row in the tab menu is the shell's (after "Cancel login sequence", before "Session actions"). |
| The sidebar's icon for an open desktop (0.18) | `paneIcon` of `SessionStatusIcon` | n/a | The row is the hosts package's; the icons are `sidebar::kind_icon::host_kind_icon_name` (`DesktopWindowsOutlined` for RDP, `ScreenShareOutlined` for VNC). |
| Connecting / ended / idle screens: spinner, status line, Cancel; icon, message (wrapped, 520 px), redial countdown caption, Connect / Reconnect / Reconnect now | overlay `Stack` | done | muxus-ui `CircularProgress`, `Button`, `IconButton`; colours from the theme tokens `remote_desktop_bg` / `remote_desktop_ink`. No reference screenshot; not yet compared with Electron. |
| Status lines: overlay while connecting, toasts for lasting notes once up | `status` handler | done | `RemoteDesktopViewEvent::Toast`. |
| Auto-reconnect (preference, attempts, stable reset, no redial after a declined certificate or a user disconnect) | `autoReconnectDelayMs` use | done | `muxus_session::recovery`. |
| Prompts: auth, host key, certificate, vault unlock/create | `AuthPromptDialog`, `HostKeyDialog`, `DesktopCertificateDialog` | done | The view emits `RemoteDesktopViewEvent::Prompt`; the window queues it with every other session's questions and draws the shared dialogs (`ui/prompts.rs`, the certificate dialog ported from `DesktopCertificateDialog.tsx`, vault prompts with the new-master-password checks), answering through `answer_auth`/`answer_host_key`/`answer_certificate` (`ui/session_views.rs`). |
| Live check against a container | — | done | `muxus_session::desktop::tests::live` (ignored unless `MUXUS_DESKTOP_LIVE_HOST` is set) against the `muxus-desktop-lab` image: xrdp over TLS after the certificate question and the logon prompt, a FreeRDP shadow server that only speaks NLA, TigerVNC with its VncAuth password, and x11vnc reached through the container's sshd as SSH gateway; each up with a first picture, then closed by the user. The view itself against the same container: the example with `MUXUS_DESKTOP_TARGET=host:port` (and `MUXUS_DESKTOP_USER`/`_PASSWORD`) showed TigerVNC's and xrdp's XFCE desktops, resized to the pane, toolbar on top (captured under Xvfb). Run on 2026-11-07 with Docker on WSL2 (the commands are in the module's comment). |

## Screenshots

Reference: `docs/assets/screenshots/remote-desktop{,-dark}.png` of v0.18.0 (1420×880 at 2×). The
example draws only the pane (the sidebar, the tab strip and the pane's rounded frame are the
app's), so the comparison crops the pane (`--crop 334,97,1079,750`) and the toolbar
(`--crop 673,99,400,45`). Share of device pixels differing by more than 24/255:

| Shot | Pane | Toolbar | Remaining differences |
|---|---|---|---|
| light | 0.49% | 2.91% | picture edges (GPU vs Chrome filtering of the 0.953× downscale), the frame's rounded corners (square in the example), toolbar text rasterization and a toolbar 1 px wider |
| dark | 0.46% | 1.79% | same |

Before 0.18 the pane was at 250, 93 (1170×787) and the shares were 0.40% / 3.76% (light) and
0.38% / 2.67% (dark).

The remote picture is the same invented desktop (ported drawing), so the pane comparison
covers the picture placement and scaling too. Captured states without a reference:
RDP connected (IronRDP server), RDP connecting (logon unanswered), VNC ended (refused), VNC after
clicking Disconnect.

## Added to muxus-ui

- Theme tokens `Components::remote_desktop_bg` (`#101014`, both modes) and
  `Components::remote_desktop_ink` (MUI grey 300) in `crates/muxus-ui/src/theme.rs`.

## Hook points for the app

- `muxus_app::features::remote_desktop::init(cx)` once at startup.
- `open_remote_desktop_view(backend, profile, title, connect, window, cx) -> Entity<RemoteDesktopView>`;
  render the entity as the pane content.
- `RemoteDesktopView::{set_active, set_active_unattended, set_title, set_auto_reconnect,
  reconnect, disconnect, answer_auth, answer_host_key, answer_certificate, prompts, phase,
  current_profile}`.
- For the tab's menu: `RemoteDesktopView::{takes_input, send_ctrl_alt_del}` with
  `SEND_CTRL_ALT_DEL` and `SEND_CTRL_ALT_DEL_ICON`.
- Events: `RemoteDesktopViewEvent::{Status, Prompt, PromptsClosed, Toast}`.
- Backend: `Backend::open_desktop_session` with `muxus_session::desktop::{DesktopHandle,
  DesktopEvent, DesktopConnection, DesktopOptions}`.

## Attribution

No third-party code was adapted. The example's desktop drawing and RFB server port Muxus's own
`hack/demo-vnc.mjs`.

## Integration pass

Remote desktop tabs run in the window (`ui/session_views.rs`): status, reconnects, titles,
focus, toasts, and the shared auth, host-key and certificate dialogs (`ui/prompts.rs`, the
certificate dialog ported from `DesktopCertificateDialog.tsx`).
