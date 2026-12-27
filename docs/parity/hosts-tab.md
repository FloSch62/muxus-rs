# Parity: the hosts tab

The hosts as a tab (v0.18.0, `client/src/components/hosts/*`): every saved host as a card or as
a row of a table that sorts by any column, one section per folder, with a search, a filter per
kind of host, what runs on each host listed beneath it, and hosts dragged from one folder to
another. `features::hosts_tab` is a view of the library; the window mounts it in a tab
(`ViewKind::Hosts`), feeds it and does what its events ask. The rules it draws on were ported
before it and are tracked elsewhere (`hosts::{sections,table,navigation,drop,sidebar_sessions}`,
`sidebar::{open_host,row_clicks,host_drag}`).

```bash
cargo test -p muxus-app --lib -- features::hosts_tab        # 54 tests
cargo build -p muxus-app --example scenes
# The tab where the window's pane shows it in the `hosts-tab` screenshot (hack/capture.mjs):
hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes hosts_tab
python3 hack/compare.py out.png ../muxus/docs/assets/screenshots/hosts-tab.png cmp --crop 334,97,1079,750
# MUXUS_THEME=dark; MUXUS_HOSTS_TAB_SCENE=table | running | table-running | empty | kept | table-kept
```

## Design

- `model.rs` holds every decision of `HostsViewImpl.tsx` that needs no window: what the search
  and the kinds leave, the sections and the sorted rows, the selection and its clicks, the keys
  of the list, what Enter in the search does, the folds of what a host lists, the menu's "Move
  up/down", the + of a host (`NewOnHost.tsx`), the last column of the table.
- `layout.rs` places every card, row and heading from the list's width (`HostListItem.tsx`,
  the CSS grids of the cards and of `TABLE_COLUMNS`) and answers from those boxes what the arrow
  keys, a drag's drop line (`hitTest` of `useHostsDnd.ts`) and the drawing need. The client
  mounts a card when it scrolls near and draws an outline before; here only the boxes within
  600px of what shows are drawn at all, and nothing has to be measured afterwards.
- `view.rs` is the view (`HostsTab`), `controls.rs`, `card.rs`, `table.rs` and `rows.rs` draw
  its parts, `dnd.rs` is the drag, `kept.rs` what a host's line says of the servers that keep
  its sessions, the hosts that are not saved and the drag of a session. The view owns the search, the kind filter, the selection, the
  keyboard focus and the scroll position; the catalog, the folders' styles and order, the
  window's tabs and kept sessions, the live counts and the preferences are set from outside.
- Menus, dialogs, opening and writing are the window's: the tab emits `HostsTabEvent`s (open a
  host with its gesture and the box its session list belongs to, a row beneath a host, the menus
  with their position, add/edit/move/delete/run a script, `hostsTabView`/`hostsTabSort`, a
  drop's `SectionDropPlan`, the start and end of a drag).

## Features

| Feature | TypeScript | State | Notes |
|---|---|---|---|
| Search: narrows by name, address and what runs on a host; Enter opens the best match or dials `[user@]host[:port]`, Shift+Enter another session, Escape clears, Down goes to the list, the clear button | `HostsViewImpl.tsx` | done | `search_match`, `search_enter`; `OpenHost { from_search }`, `QuickConnect` |
| Kind filters with counts, in the order of `HOST_KIND_LABELS`; a kind whose last host is gone stops filtering | `HostsViewImpl.tsx`, `KindChip` | done | `kind_counts`, `settled_kind`, `pressed_kind` |
| Cards / table toggle, "Arrange by folder", "Add host…" | `HostsViewImpl.tsx`, `LayoutToggle` | done | `SetView`, `SetSort`, `AddHost` |
| Sections: the hosts in no folder first and without a heading, a folder's icon in its colour, its path and count, the menu of a folder on its heading, empty folders ("Add host…", "Drop here" during a drag) | `HostListControls.tsx` | done | `shown_sections`, `section_rendered`; `FolderMenu` with the hosts a search leaves |
| Cards: icon tile with the live dot, name (cut in its middle), ×n, address, hover border, selected look, focus outline, the menu button | `HostCard.tsx` | done | On whole pixels like the client's grid (`card_slot`); the text keeps the track's width (`card_spare`) |
| This computer's card and row ("Local terminal", "Shell on this computer") | `RunCard`, `RunTableRow` | done | `RunItem::local`, `run_card`, `run_row`; `OpenLocalTerminal`, `LocalMenu` |
| A host that keeps sessions: after its address "Unreachable ·" and "read 5 min ago" while the listing is not current, then the way out ("Sign in", "retry", "Start Rex", the ring that stops connecting, the mark that reads its sessions) | `RunningLine`, `RexHostNotes`, `RexHostMark` | done (0.18) | `kept.rs` `running_line` over `features::rex::host_mark`; `KeptMark { key, ask }`. In the table the line is the address cell |
| "Session hosts not saved": the hosts with kept sessions that are no saved host, after the hosts in no folder and before the folders (a sorted table lists them first), each with "Not saved", "Save as host", its sessions, its + and its menu; none while a kind is picked | `UnsavedRexHost`, `HostsViewImpl.tsx` | done (0.18) | `ListShape::unsaved`, `ListLayout::unsaved`, `unsaved_group`; `UnsavedHost { key, ask }` with `UnsavedAsk::{Open, NewSessionMenu, Menu, Save}`. They are no part of the sections: the arrow keys and a drag of hosts pass them by |
| Table: sticky header, select-all box, six columns that sort, rows with box, icon, dot, cells, "Open" in green or when it was last used | `HostTable.tsx` | done | Columns sized like the CSS grid (`table_columns`); least width 860px, then it scrolls sideways |
| What runs on a host beneath it: tabs, kept sessions and their terminals, status, where, the server's mark, fold, close, menu; a session moved before or after another of its host; a row dragged onto the panes and the rows of tabs; a host found by its rows stays listed | `CardRows`, `TableRunningRows`, `SessionRow.tsx`, `SidebarPinnedRows.tsx` (`SessionRows`), `layout/PaneCanvas.tsx` | done (0.18) | `rows.rs`; `session_mark` of `features::rex::host_mark`, the ring of "Working 31%" on its track; a row too narrow for the name and the report drops the report whole. Each row is a tab stop (`session_row_focus`), and Alt+Up and Alt+Down move the row of a Rex or tmux session (`model.rs::session_row_key`, `kept.rs::move_session`, `PlaceSession`): `alt_and_an_arrow_move_the_row_of_a_session`. A row is picked up as the panel's are (`kept.rs` `with_session_drag`, `DraggedSession`, one drag for the panel and the tab): where the canvas aims it takes the row (`set_session_drag_over_canvas`), elsewhere the rows of its host do; `a_session_is_dragged_among_the_sessions_of_its_host`, `the_row_of_a_session_in_a_hosts_tab_opens_where_it_is_let_go` |
| The + and × of a host that runs something | `RunningActions`, `NewOnHost.tsx` | done | `new_on_host`: opens what new terminals are set to be, or `NewSessionMenu` where that is asked, under the button's left corner. It reads what was found on the host, listed or not (`HostsTabFeed::unlisted`), so a host that keeps nothing yet is offered its first session: `the_plus_of_a_host_that_keeps_nothing_yet_offers_a_first_session` |
| Clicks: open or select by the sidebar's gesture, Ctrl/Cmd toggles, Shift selects a range, middle click another session, right click and ⋮ the menu (the selection's when the host is in it) | `HostsViewImpl.tsx` | done | `HostSelection::activate`, `menu_moves` |
| Keys: arrows over the cards as they wrap or the rows, Shift extends, Home/End, Enter, Shift+Enter, Space, Ctrl+A, Escape, Delete; one tab stop for the hosts, and the rows beneath a host have keys of their own | `HostsViewImpl.tsx`, `host-navigation.ts` | done | `list_key`, `key_activation`, `tab_stop`; the focused host scrolls into view under the header. With the keyboard on a row beneath a host only Ctrl+A and Escape are the list's (`KeyPress::in_rows`): `the_rows_beneath_a_host_have_keys_of_their_own`. A button at the end of a host's line (its menu, one more session, closing its tabs) is no tab stop, and a press gives it the keys (`card.rs::holding_keys`, `HeldButton`): the list goes on from its host, Delete asks for it, and Enter and Space are the button's click, not the host's (`KeyPress::on_button`); on the line of this computer or of a host that is not saved only Ctrl+A and Escape stay the list's. Checked in the client with the menu button of a card: `a_pressed_button_of_a_hosts_line_keeps_the_keys` (cards and table), `a_button_of_a_hosts_line_keeps_enter_and_space_and_leaves_the_rest_to_the_list` |
| Selection bar: count, Edit…, move, run a script, delete, clear | `SelectionBar` | done | `EditHosts`, `MoveHosts`, `RunScript`, `DeleteHosts` |
| Empty states: "No saved hosts yet." with its two actions, nothing matching with "Add …" | `EmptyState` | done | `empty_list` |
| Environment marks on a host | `EnvironmentBadges` | done | `set_environment_marks`, `Environments` |
| Dragging hosts: to a place among a section's hosts with the line where they land, onto a heading or an empty folder, a selection as one, scrolling near the edges; not while filtered, sorted or writing | `useHostsDnd.ts` | done in the tab | `hit_test`, `edge_scroll`, `DropHosts(plan_section_drop)`; out of the tab: see below |

## Pictures

`hosts-tab.png` / `hosts-tab-dark.png`, the pane's region (1079×750 at 334,97), at two device
pixels per px: **1.46%** (light) and **1.76%** (dark) of the pixels differ by more than 24/255.

- At one device pixel per px every box is on the pixel the capture has it on (field 111–149,
  cards at 354/616/878/1139 and 254 wide, rows of cards at 167, 263, 359 …). The capture is that
  layout doubled (its browser emulates the scale); a window at 2× places halves of a px: the
  search field is 38.36px tall, so the list starts one device pixel lower than in the capture,
  and a card's name another one. With the list moved up by that pixel 1.08% and 1.01% differ.
- The kind filters are `ButtonBase`s whose sx names no font family, so the capture shows them in
  the capturing computer's own font for controls. Here they are in Inter like the rest, with the
  tabular figures the sx asks for: the six are 9.5px wider together, which the search field
  gives up (342px against 351.5px).
- Icons on their tiles and the buttons of the bar are one device pixel off (the capture's SVG
  snapping, see `ui-shell.md`); the rest is glyph edges.

## Not ported / differences

- **WSL distributions as hosts** (`host.kind === 'wsl'`) are ported and cannot be run here: a
  card and a table row each, with the state where other hosts have an address ("Stopped",
  "Kept running for its 2 sessions"), the distribution's picture, the kind filter "WSL" and the
  shell menu (`HostsTab::set_wsl`; “WSL distributions as hosts” in `transports.md`). Scene:
  the window with `MUXUS_SCENE=hosts-tab MUXUS_SCENE_WSL=1`.
- **Rex**: ported (see the table): the mark and the notes of a host in its line, the group
  "Session hosts not saved" with "Save as host", and a session dragged among its neighbours.
  What they ask is the window's to do, as for the rows of the Hosts panel
  (`ui/hosts_tab.rs`): `KeptMark` is `SidebarAction::KeptSessions`, `UnsavedHost` opens what
  was typed (`OpenTypedHost`), the + menu (`NewOn::Typed`), the panel's menu of such a host
  (`SidebarMenu::KeptHost`) or the editor (`SaveKeptHost`), and `PlaceSession` goes to the hub.
  The client has no picture of these; `MUXUS_HOSTS_TAB_SCENE=kept` and `table-kept` show every
  state beside each other (build-01 with the sessions of the documentation's `rex.png`, hosts as
  they were last seen, one connecting, one whose server does not run, two that are not saved;
  captured for a look as `rex-hosts-tab-kept-light.png` and `rex-hosts-tab-kept-table-dark.png`).
- **The rows beneath a host** are tab stops of their own, as the client's `SessionRows` are: a
  press on a row or Tab puts the keyboard there (a row reached with Tab shows
  `action.focus`), and Alt+Up and Alt+Down move the row of a session among those of its host.
  A row is dragged as in the Hosts panel, and the two share the drag: an open row acts as its
  tab, another is opened where it is let go. As in the client, the canvas takes a dragged
  session ahead of the tab's own rows wherever it aims (`PaneCanvas` stops the event in its
  capture phase and leaves only dragged hosts to the hosts tab), so with one row of tabs for
  all panes a session is not put before or after a sibling by dragging it inside the tab: on
  the client, a row let go on a sibling opened beside the tab and the order stayed. Alt+Arrow,
  the row's menu and the panel's rows reorder.
- While a drag scrolls the list near an edge, it scrolls as the pointer moves, not on a timer.
- **In the window** (`ui/hosts_tab.rs`): a tab of the hosts gets its view when the window is next
  drawn (`AppShell::sync_hosts_tabs`, called with what the Hosts panel is fed), and
  `on_hosts_tab_event` does for it what the window does for the panel: `open_host_as`, the rows
  beneath a host, the editors, the deletes, the script dialog, `hostsTabView` and `hostsTabSort`.
  The menus of a host, a folder, this computer and a row are the panel's, drawn over the tab
  (`SessionSidebar::open_menu_outside`), so they show with the panel folded away too. The
  folder's menu acts on the whole folder, not on what a search left of it; the + of a host asks
  which kind where new terminals are set to be asked for (`SidebarMenu::NewOnHost`, under the
  button's left corner). "Move up" and "Move down" of a row's menu are settled against the rows
  of the tab that asked (`SessionSidebar::outside_tab`, `MenuCommand::MoveSession`), as the
  client's `SessionRowMenu` is given the tab's own `sessions`: the tab's search can leave out a
  session the panel lists between two others
  (`the_menu_of_a_row_of_the_hosts_tab_moves_a_session_among_the_rows_listed_there`). What a
  menu was told of where it was asked for goes with the menu, so the panel's next menu is the
  panel's to draw again.
- **The buttons of a host's line**: the three that show while the line is hovered take the keys
  when pressed (see the table). Not so the badge of what the host runs, the Rex mark and "Save
  as host", and the box of a table row, which the client focuses with a press as well; those are
  no tab stops in the client either. The line of what is no saved host (this computer, a
  host that is not saved) is a tab stop of its own, as the head of the client's `RunCard`
  and its `RunTableRow` are: Tab reaches it, Enter and Space open it under either gesture,
  a press leaves the keys with it, the list leaves its keys alone but for the selection's
  (`[data-run-head]`), and reached with the keyboard its card shows the outline a pixel off
  it and its row the one inside (`the_line_of_this_computer_is_a_tab_stop_of_its_own`). So
  are the kinds, the two layouts and the "Add host…" of an empty folder, each with the
  client's mark of the keyboard (`HostListControls.tsx`;
  `the_controls_above_the_hosts_are_tab_stops`); all of it seen in both themes in the
  running app. In the
  running window the keys are back with what had them once a menu or a dialog closes (tried on
  Xvfb in the window of 0.18: the menu of a card's button closed with Escape and opened again
  with Enter; a card's menu closed with Escape while the tab's search had the keys; a terminal
  after its tab's menu closed with Escape or with a press beside it, and after "Rename tab"
  closed with Escape).
- **Drags across the tab's edge**: hosts picked up in the tab are filed by a drop on the panel's
  folders and open on the tab strip they are dropped on (`DraggedHosts`, `DragStarted`); hosts
  picked up in the panel are filed where they are dropped in the tab (`set_host_drag`,
  `drag_moved`, `drag_left`, `drop_dragged`). These paths have no test that presses, moves and
  lets go: the screenshot harness cannot. Hosts picked up in the tab open in the
  panes and at the sides of the window as those of the panel do (see `ui-shell.md`, "Drags and
  drops"), and so do the tab's session rows (`HostsTabEvent::SessionDragStarted`,
  `AppShell::hosts_tabs_hear_of_session_drag`).
- `OpenGesture::position` of a click on a table row is given in the window's coordinates.
