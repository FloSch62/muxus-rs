# Parity: the host monitor and a host's statistics

Upstream commits `6091618b` (a host monitor tab, 0.16), `8daf9122` (poll host stats and
discovery less while the window is unfocused, 0.16.3), `13f6d8c6` (fit the host monitor into
the default window, 0.18) and `cb8249b7` (lay out the host cell's attributes like its
neighbours, 0.18). User guide: `../muxus/docs/guide/host-monitor.md`. The state described is
v0.18.0.

- Types: `muxus_core::host_monitor` (the hosts and the messages of the stream) and
  `HostStatsSample.{disk_io, gpus}` in `muxus_core::api`.
- Backend: `crates/muxus-session/src/stats/` (`mod.rs` the script and its parser,
  `reader.rs` who is asked and readers sharing one run, `monitor.rs` the loop and the
  stream), `Backend::open_host_monitor()`, `Backend::local_host_stats()`,
  `Backend::ssh_host_stats(conn_id)`.
- App: `crates/muxus-app/src/features/host_monitor/` (`columns.rs`, `model.rs`, `rows.rs`,
  `stream.rs`, `keep.rs`, `layout.rs`, `pace.rs`, `view.rs`, `stats_pane.rs`).
- Scene: `crates/muxus-app/examples/scenes/host_monitor.rs`.

```bash
cargo test -p muxus-core --lib host_monitor                 # the wire shapes of the stream
cargo test -p muxus-session --lib --tests host_             # script, parser, reader, monitor loop
cargo test -p muxus-app --test it host_monitor::            # columns, cells, sorting, rows, notes, store, table widths
cargo test -p muxus-app --test it host_stats_pane::         # the pane's polling and readings
cargo test -p muxus-app --test it ui_host_monitor::         # the view and the pane against a live backend, kept hosts against the test SSH server
cargo test -p muxus-app --test it ui_host_monitor_controls:: # menus, popover, row menu, scrollbar, fades, tooltip delays, driven in a window
cargo test -p muxus-app --lib host_monitor::pace            # the pace of the tooltips
# The pictures (MUXUS_THEME=dark; MUXUS_SCENE=default|notes|wide|empty|stats, and with a
# control open: interval|columns|keep|keep-ticked|kept|row-menu|row-context (at MUXUS_AT=x,y)
# |wide-scrolled|wide-end; --step move:X,Y puts the pointer on a row, an option or a tooltip):
hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes host_monitor
python3 hack/compare.py out.png ../muxus/docs/assets/screenshots/host-monitor.png cmp --crop 48,97,1365,750
```

## Backend

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Hosts and messages of the stream (`watch`, `retry`; `hosts`, `sample`, `state`), the intervals 2/5/10/30/60 s | shared/src/host-monitor.ts | done | `muxus_core::host_monitor`; serde shapes tested against the TypeScript's JSON |
| Disk I/O counters and GPUs in a sample, asked for only by who shows them | server/src/stats/host-stats.ts | done | `HostStatsDetail`; the plain script stays byte-identical to the TypeScript's (golden file), the disk and GPU parts are added only when asked for; host-stats tests ported |
| Who is asked: only connections whose server already ran a command, unless forced; a host that ran no shell is not asked again on that connection; a late answer is a timeout, not "unable" | server/src/stats/host-stats-reader.ts | done | `HostStatsReader`, `HostStatsOutcome`; host-stats-reader tests ported |
| One run shared by everything that reads a host at the same moment (status bar, pane, monitor), with how long the host took | host-stats-reader.ts, routes/host-stats.ts | done | `latency_ms` of the run each reader joined |
| The monitor's roster: this computer first, one row per host whatever the number of tabs, panes and transports; two users of one machine apart; system OpenSSH tabs of one host as one row | server/src/stats/host-monitor.ts `monitorRoster` | done | tests ported |
| The loop: nothing until the window says how often, second reading after 1 s, then the interval; one reading of a host at a time, 8 hosts at once; idle hosts looked at again without opening anything; `force` by connection; next connection of a host when one cannot be read; retry delays 15 s to 5 min with the reason; `retry` | host-monitor.ts | done | `HostMonitorSession` on a clock the tests drive; host-monitor tests ported |
| The stream a window watches | server/src/ws/host-monitor-socket.ts | done | `Backend::open_host_monitor() -> HostMonitorHandle` (`send`, `recv`, `messages`); dropping the handle stops the readings. No socket, so no origin check and no reconnect |

## App: logic

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Columns, their order, the defaults (no GPU: it costs every host a moment; no Uptime since 0.18, so the table fits the default window), sort and its turns | client/src/host-monitor.ts, shared prefs | done | `columns.rs` re-exports `muxus_store::prefs::monitor`; the labels and hints of the columns are the trait `model::MonitorColumnText`. This computer's connection is `muxus_core::LOCAL_FILES_CONNECTION` |
| Rates (CPU, network, disk) between two readings, no rate from one reading or from counters that went backwards | host-monitor.ts `monitorView` | done | tests ported |
| Cells: meters with the amounts behind them, rates, load, uptime, latency (amber from 400 ms, red from 1.5 s), "–" where nothing is known, "none" for a host without swap, the busiest GPU with every card behind it | host-monitor.ts `monitorCell` | done | tests ported |
| Sorting: names as a person orders them with this computer first, hosts without a value last in either direction, by the number behind a cell | host-monitor.ts `sortMonitorRows` | done | names by `muxus_core::collate::base_numeric_compare`; names that differ only in accents can come out in another order than `Intl.Collator` gives |
| Rows named as the sidebar names them, ad-hoc targets, kept hosts before they have a connection, the filter, the connections a forced reading asks | client/src/host-monitor-rows.ts | done | tests ported |
| What the stream last said: roster, readings, rates over at most max(30 s, 3 intervals), the last values of a host whose reading failed | client/src/api/host-monitor.ts | done | `MonitorStore`. Messages are taken as they arrive and drawn once per batch (upstream collects them for 60 ms) |
| Kept hosts: a connection of their own while a monitor is open, dialed without asking anything ("Sign-in needed"), redialed after 15 s to 5 min, let go when unticked or when the monitor closes | client/src/host-monitor-keep.ts | done | `KeptHosts`; the dial is the backend's `dial` session, a prompt is declined unless the user pressed Connect, whose prompts go to the window (`HostMonitorEvent::Prompt`). Driven against the test SSH server in `ui_host_monitor.rs`: a ticked host is dialed and waits as "Sign-in needed" without a question, "Connect" asks for the host key and the password and connects, the row is read, a dropped or refused connection is dialed again after 15 s (then 30 s) and not before, a host with a session shares it, an unticked host is let go |
| A host's statistics read every 3 s, every 15 s while the window is not focused, the second reading after 1 s; the last values kept on failure; a host that cannot answer not asked again | client/src/api/host-stats.ts | done | `stats_pane::HostStatsReadings`; the status bar cases of unfocused-polling.test.ts ported for the pane. The status bar keeps its own poller (`ui/status_bar.rs`), so the two do not share a cache as upstream's hook does; the backend shares the reading |

## App: the monitor's tab

`HostMonitorView::new(backend, MonitorInput, window, cx)` is an entity a window mounts as a
tab. The window feeds it with `sync(MonitorInput)` (whether the tab is shown, the four
preferences, the keepalive seconds, its tabs) and `set_catalog(MonitorCatalog)` (the hosts of
the sidebar), and acts on `HostMonitorEvent`.

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Toolbar: title, "n hosts" with " · connecting…" and " · paused", filter (Escape empties it), "Every …", "Keep connected (n)", "Columns" | components/HostMonitorViewImpl.tsx | done | the select is 1 px wider than Chrome draws it and starts 1 to 1.5 px further left: the kit's select field takes the width of its text on whole device pixels |
| Table: host column and buttons stay, the numbers scroll sideways between them; widths as the CSS grid gives them (`minmax(180px, 1.6fr)`, `max-content`, `minmax(120px, 1fr)`) | HostMonitorViewImpl.tsx | done | `layout.rs` works the tracks out; GPUI has no grid. A column of text is as wide as its longest line on whole device pixels, so that line is never cut. Where the table is wider than the pane, a long host name does not widen the host column |
| The sideways scrollbar: a 10 px strip under the rows across the whole pane, the thumb dragged, a press on the track paging towards it (7/8 of what is shown), the wheel left to the rows | Chrome's scrollbar of `overflow-x: auto`, `MuiCssBaseline` | done | the kit's scrollbar (6 px thumb 2 px from the strip's edges, stronger under the pointer and while dragged), which is the look of every scrollbar of the app. Measured in both: the thumb is 6 px high on the same rows and moves 204 px for 300 px of scrolling. Chrome on Linux also draws an arrow button of 12 px at each end of a sideways scrollbar, so its thumb runs between them (12 px later at the start, 12 px sooner at the end); the kit draws arrow buttons nowhere and the monitor follows the kit |
| Sorting by a click on a heading, arrow of the sorted one, hints of the headings | HostMonitorViewImpl.tsx `HeaderCell` | done | |
| Host cell: icon (the host's own, in its colour), name that goes to the host's tab or opens a terminal, address, warning that the values are older | `HostCell` (0.18 layout) | done | the name is the kit's `host_name`, as in the sidebar |
| Cells: 44 px meter and number, numbers right-aligned in the terminal font, latency colours, values of a failed host at half strength, tooltips with the amounts (one line per GPU) | `Cell` | done | a meter moves to a new value in 300 ms on the browser's `ease-out` (`muxus_ui::widgets::meter::meter_fill`), from where it is when another value arrives on the way; the first value is drawn at once; no motion when the system asks for less of it. The colour is the new value's from the start |
| Rows without numbers say why: "Connecting…", "Sign-in needed", "Not connected: …", "Reading…", "Not read: no command has run on this connection yet" with "Read anyway", "No statistics: …" with "Try again", the failure | `RowNote`, `rowNote` | done | `rows::row_note`, tested |
| Row buttons: new terminal, keep connected (pin), more; at 0.55 until the row is under the pointer; double click opens; right click opens the menu ("Go to its tab", "New terminal", "Workloads", "Copy address") | `RowActions`, `RowMenu` | done | the strength changes in 120 ms on the browser's `ease`, turned back as fast as it had come when the pointer leaves on the way; full strength also while the keyboard is on one of the row's buttons (`:focus-within`) and always for a kept host. Row menu: under the "more" button's corner or where the right button pressed, 16 px inside the window |
| "Every …" menu, Columns menu (ticks, hints, a ticked column scrolled into view) | HostMonitorViewImpl.tsx | done | the list of "Every …" is centred under the field and at least as wide; the Columns menu stays open while columns are ticked. Rows within half a pixel of Chrome's (the rows of the Columns menu are 43.22 px apart, kept by a device pixel added where the whole pixels fall behind) |
| Keep connected: popover with the search, ad-hoc targets to untick, the sidebar's groups, system OpenSSH hosts greyed with the reason | `KeepConnectedMenu` | done | the popover's right edge 16 px right of the button's, as MUI places it; "No saved hosts match." when the search finds none |
| Reads only while its tab is shown in a visible window; rows keep their last values meanwhile | HostMonitorViewImpl.tsx `useHostMonitor` | done | `MonitorInput.visible` |
| Empty states: "Hosts appear here while …", "No host matches “…”." | HostMonitorViewImpl.tsx | done | |
| Tooltip delays: 600 ms on headings and the host's name, 400 ms on cells and notes, 300 ms on a cut address (150 ms after another tooltip), MUI's 100 ms on the row's buttons and the "older" warning; the next tooltip at once while one is open and for 800 ms after it closed (`enterNextDelay`) | HostMonitorViewImpl.tsx, TruncationTooltip.tsx, MUI `Tooltip` | done | `pace.rs`: GPUI takes a delay per element when it paints, so the view counts its frames, a bubble says in which it was drawn, and the frame after the last one starts the 800 ms. Bubbles are centred under their control with the arrow on it and stay 2 px inside the window, as Popper keeps them |
| Accessible names (`aria-label`s of the select, the search, the sort buttons) | HostMonitorViewImpl.tsx | not ported | GPUI windows expose no accessibility tree here |
| Mounted in the window | views/HostMonitorView.tsx, TerminalPanes | pending | the window views (shell phase 2) call the entry points above from `render_host_monitor_tab` |

## App: the statistics pane of one host

`HostStatsPane::new(backend)`, then `sync(conn_id, visible, focused, cx)` every time one of
the three changes (`conn_id` is `"local"` for this computer).

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Heading (the host's name, what it runs), CPU or Load, Memory with swap, Disk with its mount, Network, Uptime, Logged in; meters; the figures behind each | components/HostStatsPane.tsx | done | `stats_readings`, `stats_heading`, tested |
| "Reading statistics…", "This host gives no statistics", the failure | HostStatsPane.tsx, PaneNotice.tsx | done | |
| Mounted in a tool pane | components/ToolPane.tsx | pending | the window views call it from `render_stats_tool` |

## Pictures

Compared with `hack/compare.py` over the pane (`--crop 48,97,1365,750`), the scene on the
readings of the reference:

| Reference | Scene | Differing pixels |
|---|---|---|
| host-monitor.png | `host_monitor` | 1.08 % |
| host-monitor-dark.png | `host_monitor`, `MUXUS_THEME=dark` | 1.09 % |

What differs is the anti-aliasing of text and icons and offsets of half a pixel to one pixel:
GPUI measures a line of text a fraction of a pixel wider than Chrome, which moves the filter
field and the select by 1 px and the columns right of Disk by half a pixel. The scene gives
the four hosts the icons the capture's demo data gives them, since the demo hosts of the Rust
side carry none yet.

The controls have no picture in the user guide. They were captured in upstream's built client
at the same window size (1420 × 880 at two device pixels per pixel, demo data, both themes)
and compared over the control, light / dark:

| Control | Scene and step | Differing pixels |
|---|---|---|
| "Every …" list | `interval` | 8.2 % / 8.5 % |
| Columns menu | `columns` | 3.4 % / 3.2 % |
| Keep connected | `keep` | 3.5 % / 3.1 % |
| … narrowed by the search, and finding none | `keep`, typed into | 4.4 % / 3.8 %, 5.5 % / 4.6 % |
| … with a host ticked, and the row of a kept host | `keep-ticked`, `kept` | 3.2 % / 3.0 %, 6.9 % / 6.9 % |
| Row menu under its button, and where the right button pressed | `row-menu`, `row-context` | 3.6 % / 3.5 %, 3.9 % / 5.5 % |
| A row under the pointer | `default`, `move:700,213` | 6.4 % / 6.4 % |
| Tooltips of a name, a heading, a row button, a cell | `default`, `move:` onto each | 7.6 % / 6.6 %, 13.6 % / 9.9 %, 5.6 % / 5.0 %, 15.1 % / 10.3 % |
| Every column, at the start, scrolled by 300 px, at the end | `wide`, `wide-scrolled`, `wide-end` | 2.6 % / 2.7 %, 3.2 % / 3.2 %, 3.4 % / 3.5 % |

The edges of the papers, the rows and the text lines are where Chrome has them to half a
pixel; the percentages are the glyphs' anti-aliasing over small crops and the numbers of the
demo data, which upstream's server changes with every reading (a wider number also widens its
column). The list of "Every …" is 1 px wider with its field, and the sideways scrollbar has
no arrow buttons (see the table above).
