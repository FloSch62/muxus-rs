# Parity: web page hosts

Saved web pages as of v0.18.0: a **Web** host keeps a page's address in the host list and opens it
in a tab, optionally through a SOCKS5 proxy on an SSH gateway, with more gateways to fall back on
and a direct connection tried first when asked. A page can instead be handed to a browser of this
computer. Ports `client/src/web-hosts.ts`, `client/src/web-page-views.ts`,
`shared/src/web-pages.ts`, `electron/src/web-pages.ts`, `electron/src/web-browser.ts`,
`components/WebPageView.tsx`, `components/WebHostEditorContent.tsx`,
`components/host-editor/web-draft.ts`, the page's part of `session-actions.ts` and
`shortcuts.ts`, and the server's port-0 and independent forwards (`electron/src/web-windows.ts`
is gone upstream, and so are the page windows of the earlier port). The data layer (the `web`
kind, `WebProfile` with `sshGatewayFallbacks`, `directFirst`, `openInBrowser`) is tracked in
`core-store.md`.

```bash
cargo test -p muxus-webview --lib                                   # 59 tests (67 with --features webview)
cargo test -p muxus-core --lib web_pages                            # what a window and a page's view say to each other
cargo test -p muxus-app --lib -- web_hosts web_open_in_browser web_page_tabs web_draft
cargo test -p muxus-ui --lib -- occlusion                           # what is drawn over a page
cargo run -p muxus-app --example scenes -- web_page                 # the tab's bar and states (MUXUS_SCENE=…)
# One page process alone (needs libwebkit2gtk-4.1-dev on Linux):
cargo run -p muxus-webview --features webview --example web_window -- https://example.com \
    [--proxy <socks-port>] [--parent <window id>] [--bounds x,y,w,h]
cargo run -p muxus-app --features webview                           # the app with pages in tabs
```

## What a user gets, per platform

| Platform and build | The page | The tab |
|---|---|---|
| **Linux, X11** (GPUI runs on X11: an X11 session, or a Wayland session started with `WAYLAND_DISPLAY` unset), build with the `webview` feature (the deb and the AppImage) | **Inside the tab.** It is split, moved between panes, hidden with its tab and restored with the workspace like any tab; menus, tooltips and toasts are drawn over it; the keyboard goes to it with its tab | Browser bar and states as in v0.18.0 |
| **Linux, Wayland** (GPUI runs on Wayland), same build | **In a window of its own that follows the tab**: it opens when the page's route is found, comes forward when its tab comes to the front or "Show window" is pressed (as far as the compositor lets a window raise itself), and closes with the tab. Closing that window leaves the tab at "Open page" | The same browser bar, driving that window (back, forward, reload/stop, home, address, "via *gateway*", "Open in *browser*"), and the same states; where the page would be it says "This page is open in a window of its own." with **Show window** |
| **Windows** (every build has the feature; WebView2) | In a window of its own that follows the tab, as on Wayland | As on Wayland. A page that does not load shows the engine's own error page there: the tab is not told (wry has no hook), so "Try again" is reached with Reload or "Force reconnect" |
| **macOS** (the package is built without the feature for now; built with it, as Windows, never run) | In a browser of this computer, as "Open in browser" does | No page tabs are opened. A page tab restored from a workspace saved elsewhere shows "Pages are shown in tabs in the Muxus desktop app. Here the page opens in your browser." with **Open in browser** |
| Any build without the `webview` feature (plain `cargo build` on Linux and macOS) | As on macOS | As on macOS |

`MUXUS_WEB_PAGES=window` (read once at startup) asks for the window of its own on X11 too. A
window a page cannot sit in is a limit of the platform, not a choice: GPUI draws its window itself
and has no place for a view of another toolkit, so the page is another process's window put
*inside* the app's window, which only X11 offers (a child window that is moved, clipped and given
the keyboard by its parent). Wayland has no such thing for another process's surface, and wry's
child views on Windows and macOS need the parent's event loop in the same process.

## Design

The app's windows are GPUI; a web page needs a browser engine. A saved page is therefore drawn by a
**process of its own**: the `muxus` binary started with the hidden `--web-window` switch
(`muxus_webview::run_if_requested`, the first thing `main` does) runs a tao event loop with wry
views (WebKitGTK on Linux, WKWebView on macOS, WebView2 on Windows). There is **one process per
saved page**, shared by every tab and window that shows it, as one Electron session is: one cookie
jar under `<user data>/web-pages/<key>` and one route. It reads one JSON line that says what it is
for, then `PageCommand`s (open a view, navigate, back, forward, reload, stop, place, focus, blur,
title, close a view, route, shortcuts, close) and writes `PageEvent`s (opened, refused, state,
failed, crashed, key, close tab, cycle tab, pressed, focused, closed); it ends when its input ends,
so it never outlives the app. `muxus_webview::PageHosts` is the app's side.

In the app, `features::web_hosts` (library, no window code) holds the logic: `routes`
(`findWebRoute`: direct first, gateways in order, the SOCKS5 forward of each), `prepare`
(`prepareWebPage`: one search per page, shared by the tabs that wait for it), `offer`
(`webBrowserOffer`, `webHostOpensInBrowser`, `openWebPageInBrowser`), `failure`
(`loadFailureMessage`), `views` (`web-page-views.ts`), `page` (the state of one tab's page and
what it says) and `view` (`WebPageView`: the browser bar, the notices and the place of the page, an
entity the shell mounts in a pane). `ui::web_pages` is the Electron main process's half and the
window's glue: the sessions of the open pages (`muxus_webview::pages::PageSessions`), their
release a moment after the last view (`LAST_VIEW_GRACE`, 5 s) with the forward behind it, the
pages' keys, and what the page processes tell. `ui::web_hosts` opens pages from the window
(`connectSavedHost`) and hands them to browsers (`muxus_webview::browser`).

**A page inside the tab (X11).** The tab paints an empty slot; after every frame
(`AppShell::place_web_pages`) the page's process is told where that slot is in the window, whether
it was painted at all, and which rectangles the window drew over it (`PageCommand::Place`). The
page's X11 window is a child of the app's window, clipped with the Shape extension to the slot
without those rectangles. What is drawn over a page is known from `muxus_ui::widgets::occlusion`:
menus, their flyouts, tooltips and toasts register their bounds while a window asks for them
(a rectangle each), and a dialog or modal layer registers the whole window, so a page under a
dialog is hidden whole. The keyboard is the tab's: while the view's GPUI focus has it and the page
is on screen, the page's window holds the X11 input focus (`Focus`/`Blur`), and the window still
looks active (`occlusion::window_is_active`). A press inside a page never reaches GPUI, so the page
tells it (`PageEvent::Pressed`): open menus close as for a press beside them
(`occlusion::press_outside`), and the page's pane comes to the front.

The window code is behind the `webview` cargo feature (`muxus-app/webview` →
`muxus-webview/webview`), so the workspace builds without WebKitGTK. `muxus-webview` sits in layer
L5 (it depends on `muxus-core` only; `muxus-app` uses it).

## Features

| Feature | TypeScript | State | Notes |
|---|---|---|---|
| Web host editor: name, address (http:// added when no scheme, on leaving the field), folder, color, icon, **Open in the browser instead of a tab** | `WebHostEditorContent.tsx`, `web-draft.ts` | done | `features/host_editor/{logic/web_draft.rs,view/web.rs}`; "Web" type tab in Add host; save then folder/color/icon metadata (`services::save_web_host`); `web-host-draft.test.ts` ported. The switch's caption names the browser once `HostEditor::set_web_browsers` is called with what the computer has (see [host-editor.md](host-editor.md)) |
| Connection route: an SSH gateway (SOCKS5) with the TS explanation, more gateways to try in order ("Then try", "Add fallback gateway") and **Try a direct connection first** | `WebHostEditorContent.tsx` (`SshGatewayRouteField`) | done | The gateway route field of the desktop/management editors (system-OpenSSH hosts listed but not pickable); `sshGatewayFallbacks` and `directFirst` are saved only with a first gateway (`logic::web_draft`) |
| Validation of the draft (`webDraftProblem`) | `web-draft.ts` | done | `new URL()` is the `url` crate (WHATWG) |
| A page opens in a tab; one that is open comes to the front instead of opening twice | `session-actions.ts` (`connectSavedHost`) | done | `state::session_actions::connect_managed_host_with` (`OpenOptions`); the tab carries the page's profile with its saved host's ID. From the sidebar, the quick launcher, the host picker, Save & connect, a command-line host launch. Tests: `state/tests/web_page_tabs.rs` |
| The tab is a tab like any other: split beside a terminal, moved between panes and windows, renamed, flagged, pinned, restored with the workspace | `tabs.ts`, `TerminalPane.tsx` | done (X11) | The shell's model; the page's view is mounted by `AppShell::web_page_element`. Checked in the running app: two pages side by side, a workspace with a page in front and one behind restored at startup. Where the page has a window of its own, the tab is split and moved all the same and the window stays where it is |
| **Always open in the browser** (`openInBrowser`): opening the page hands it to a browser; given a place (dropped on a pane or a tab strip, "Open in tab", "Open in new window") it opens there all the same | `session-actions.ts` (`connectSavedHost`, `openPageInItsBrowser`), `web-hosts.ts` (`webHostOpensInBrowser`) | done | Without a browser that can take the page (a gateway, and no browser that takes a proxy) it opens in a tab after all, with "“*name*” opened in a tab." / "No browser on this computer can open the page through its gateway."; the "New tab" it was picked in closes (`close_picked_empty_tab`). `web-open-in-browser.test.ts` ported (`state/tests/web_open_in_browser.rs`) |
| Launch a folder with pages | `session-actions.ts` (`launchManagedHostGroup`, `openManagedHosts`) | done | Pages set to open in the browser open there, next to the tabs; the others are tabs of the group |
| **Open in new window** | `session-actions.ts` (`openSavedHostInNewWindow`) | done | An app window with the page in a tab, on the page's session: one process shows the page in both windows. Checked in the running app |
| Browser bar: Back, Forward, Reload / Stop loading, Go to *address*, the address field (Enter goes there, Escape gives the keyboard back to the page), "via *gateway*" with its tooltip, "Open in *browser*", the 2 px progress row | `WebPageView.tsx` | done | `features::web_hosts::view`. Compared with the v0.18.0 client in the demo sandbox (dark, 1079×750 at 2×): 0.22 % of the pixels differ with the page up, 0.36 % while loading (text rendering and where the moving bar is), 0.30 % for the "could not be opened" notice |
| What the tab says: "Opening *address* …" or the dial's own words, *address* with **Open page** (a restored tab), "The page could not be opened." with **Try again**, a page that did not load (`loadFailureMessage`) with **Try again** and "Open in *browser*", "The page stopped working." | `WebPageView.tsx`, `web-hosts.ts` (`loadFailureMessage`) | done | `features::web_hosts::{page,failure}`; a scene for each (`scenes web_page`) |
| Route of a page: a direct connection first when asked and the address answers, then the gateways in order; each dial with the window's sign-in and host-key prompts; a SOCKS5 forward on a free port, independent of terminal tabs | `web-hosts.ts` (`findWebRoute`, `startProxy`), `forward-manager.ts`, `routes/forwards.ts` | done | `features::web_hosts::routes` on `forwarding::start::dial_connection`; `web-hosts.test.ts` ported. Checked in the running app against the demo sandbox's SSH servers: host-key prompt, "via web-01", the forward in the forwarding panel |
| One search for a page's route at a time, shared by the tabs that wait for it; a tab that stops waiting takes back the prompts when it was the last | `web-hosts.ts` (`prepareWebPage`) | done | `features::web_hosts::prepare` |
| One session per page: cookies and storage kept between visits, one route for all its tabs; released a moment after its last view closed, with the forward behind it | `web-pages.ts` (`setWebPageRoute`, `releaseLater`) | done | `muxus_webview::pages::PageSessions` (`electron/src/web-pages.test.ts` ported), `PageHosts`. WebKit's data is not Chromium's: pages opened by the Electron build sign in again once |
| A lost route: a page that fails for its gateway says "The route through *gateway* is no longer there." and **Try again** looks for the route again from the top of the list | `WebPageView.tsx`, `web-hosts.ts` | done | `muxus_webview::failures` gives WebKit's failures the numbers the client knows. Checked in the running app: the forward stopped, the notice, and a new forward after **Try again** |
| The app's shortcuts work inside a page; Back/Forward/Reload of the keymap act on the page; **Ctrl+W closes the tab** (with the tab's own question when it asks one), Ctrl+Tab / Ctrl+Shift+Tab cycle | `web-pages.ts` (`before-input-event`), `web-page-views.ts`, `shortcuts.ts` | done (X11) | `keymap::web_page_reserved_chords` → `PageCommand::Shortcuts`; `web-page-views.test.ts` ported. In a window of its own the page has the same keys |
| A press inside a page brings its pane to the front and closes open menus | `web-pages.ts` (`before-mouse-event`), `web-page-views.ts` | done (X11) | `PageEvent::Pressed` |
| Every request through the proxy, name lookups included; `localhost` is the gateway | `web-pages.ts` (`proxyRules`, `<-loopback>`) | done | WebKitGTK network proxy settings, changed in place when the route changes; on Windows and macOS a view's proxy is fixed when it is made, so a changed route starts the page's process again |
| Alt+Left/Right, Ctrl+[ / Ctrl+], F5 / Ctrl+R inside the page | `web-pages.ts` (`browserKey`) | done (Linux) | WebKitGTK `key-press-event`; macOS/Windows use an injected key handler, unverified |
| Right-click menu (Back, Forward, Reload, Cut, Copy, Paste) | `web-pages.ts` (`pageMenu`) | done (Linux) | WebKitGTK `context-menu` signal, as before; macOS/Windows show the engine's own menu (wry has no hook) |
| Pages stay on http(s); pages they open (target=_blank) get a window in the page's session and route, with the same rules, and close with it | `web-pages.ts` (`confine`) | done (Linux) | Popups are GTK windows with a related view; macOS/Windows let the engine open them in the opener's environment, without the navigation guard |
| No camera, microphone, location or notifications | `web-pages.ts` (`setPermissionRequestHandler`) | done | wry permission handler denies everything |
| Untrusted certificate: ask once per certificate, "Go back" / "Continue anyway" | `link-ipc.ts`, `web-pages.ts` (`handleWebCertificateError`) | done (Linux) | GTK dialog on `load-failed-with-tls-errors`; the answer holds while the page's process runs. macOS/Windows: wry offers no hook, so such pages fail to load (gap) |
| **Open in browser**: a page reached directly opens in the default browser; a page behind a gateway opens in Chrome, Edge, Brave, Vivaldi, Chromium or Firefox with the page's proxy and a profile of its own, kept for the page; a browser that is still open for the page is used again; the route stops when that browser closes | `web-hosts.ts` (`openWebPageInBrowser`, `webBrowserOffer`), `web-browser.ts` | done | `muxus_webview::browser` (`electron/src/web-browser.test.ts` ported: where each platform has its browsers, the arguments, the Firefox `user.js`), `features::web_hosts::offer`. Profiles under `<user data>/web-browsers`. Toasts: "“*title*” opened in *browser* through *gateway*." / "It runs with a profile of its own, kept for this page. The route stops when that browser closes."; "“*title*” could not be opened in a browser: *message*". Not run against a real browser here (none in the container) |
| The offer names the browser: "Open in Chrome" in the bar, the host's menu and the editor's caption; nothing is offered for a page behind a gateway while no browser can take a proxy | `web-hosts.ts` (`useWebBrowsers`, `useWebBrowserOffer`) | done | The browsers are looked for off the window's thread and remembered (`WebPages::browser_names`); `HostEditor::set_web_browsers` and the host menu's input get them |
| The host's menu for a page ("Open", "Open in tab", "Open in new window", "Open in *browser*", "Close its tab") and the rows beneath a host for its open tabs | `HostActionMenu.tsx` | done | The hosts package's menu (see [ui-shell.md](ui-shell.md)); an open page has a tab ID like any session |
| A double click opens once | `web-hosts.ts` (`opening`) | done | App-wide (`WebPages::opening`) |
| A failed dial takes back its queued prompts | `dial-prompts.ts`, `WindowDialPrompts.tsx` | done | `close_prompts_of` once the search ends |
| Pages close with the app | `main.ts` | done | On app quit; a page's process also ends when the app's end of its input closes (checked: none left after the app was killed) |
| Browser build: pages open in the browser; a restored page tab says so | `WebPageView.tsx` (`!desktop`), `web-hosts.ts` (`webTabsAvailable`) | done | What a build without the `webview` feature does |
| `openInBrowserTab` of the browser build (a tab of the same browser) | `web-hosts.ts` | n/a | The native app is never inside a browser |
| Sidebar details "via SOCKS5 on …", address, Copy address, kind icon, search, duplicate, export/import | `host-details.ts`, `saved-hosts.ts`, `managed-hosts.ts`, `data-transfer.ts` | done | Data-layer commit; duplicate goes through the web editor ("<name> copy") |
| Links never name a page | `command-line-launch.ts` | done | Data-layer commit (`muxus-import` launch resolve) |
| Packages | — | done (Linux, Windows) | `packages.yml` deb job installs `libwebkit2gtk-4.1-dev` and builds with `--features webview`; `build-deb.sh` adds `libwebkit2gtk-4.1-0` to Depends when the binary links it; the AppImage does not bundle WebKitGTK (fixed helper-process path) and `AppRun` names the missing package; the license list follows the feature. Windows builds always have the feature (`muxus-app`'s Windows dependencies; WebView2 comes with Windows); the macOS package is still built without it |

## Platforms

- **Linux, X11** (WebKitGTK 4.1, wry 0.58, tao 0.38, gtk 0.19, webkit2gtk 3.1): built with the
  feature, linted and unit-tested in a Debian 13 container, and the app itself run there under Xvfb
  with openbox (2026-12-27) on a scratch home with the demo hosts: a page opens in its tab and takes
  the keyboard (typing reaches the page); Back, Forward and the address field work; a second tab
  hides the page and shows it again; the tab's menu, the host's menu, tooltips and toasts are drawn
  over the page and a press in the page closes the menu; a dialog hides the page and gives the
  keyboard back when it closes (the question before a tab closes, the quick launcher); Ctrl+W inside
  the page closes its tab; a terminal tab beside the page tabs takes the keyboard with its tab; two
  pages side by side each take the keyboard and bring their pane to the front; resizing the window
  and collapsing the sidebar moves the page; while a tab is dragged the page is hidden; a workspace
  with two pages is restored with the page behind loaded out of sight; a page behind a gateway asks
  to trust the gateway's key, loads "via web-01", says "The route through web-01 is no longer
  there." when its forward is stopped and loads again after **Try again**; the same page in a second
  app window; no page process is left when the app ends. The page process alone
  (`examples/web_window.rs`) was checked there against a logging SOCKS5 proxy: two views in one
  window, another application taking the keyboard, the parent window going away, routes changed
  while the page is open, and the failure numbers.
- **Linux, a window of its own**: the same run with `MUXUS_WEB_PAGES=window`: the window opens
  with the tab, the bar's address field drives it and brings it forward, **Show window** focuses
  it, closing it leaves **Open page** (which opens it again), and it closes with its tab. Not run
  on a Wayland compositor here.
- **Windows** (WebView2, every Windows build): cross-compiled and linted (`hack/cross-check.sh`);
  the page process was last run on Windows 11 as the page window of the earlier port. Pages in
  windows of their own with a tab each were not run there.
- **macOS**: not compiled here (a build script needs Apple's toolchain); never run. The package is
  built without the feature. `mac-proxy` makes the SOCKS5 proxy need macOS 14.

## Not ported / differences

- The page is inside the tab on X11 only; elsewhere it has a window of its own that follows the
  tab (see the table at the top). The words of that state are this port's own: "This page is open
  in a window of its own." and **Show window**.
- While something is dragged over the window, and under a dialog, the page is hidden (the client
  covers it with a transparent shield instead; the page cannot be drawn dimmed under GPUI's
  backdrop).
- What is drawn over a page is cut out of it as rectangles: the round corners and the shadow of a
  menu end at its box. Only the kit's menus, flyouts, tooltips, dialogs and the app's toasts
  register themselves; a popup drawn by other means, or by a view that is cached between frames,
  would be covered by the page.
- A load failure's second line is the engine's own description (WebKit's "Could not connect to
  proxy server …"), where Chromium gives its error name.
- Windows and macOS: no load failures reported to the tab, no certificate question, the engine's
  own right-click menu, a changed route restarts the page's process (the page loads again).
- WebKit's own data layout per page; nothing migrates from Electron partitions.
- A build without the `webview` feature (the default for `cargo build` on Linux and macOS, and the
  macOS package for now) behaves like the browser build of Muxus.
