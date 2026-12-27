//! The hosts sidebar in a headless window: dragging hosts and folders
//! (`useTreeDnd.ts`), the tree's keyboard (`useTreeKeyboard.ts`, Alt+Arrow
//! reordering) and the selection bar, driven with simulated input.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use muxus_app::model::{Catalog, HostMetadata, ResolvedHostSettings, SshHostEntry};
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::sidebar::row_style::{TREE_ROW_HEIGHT, TREE_ROW_PITCH};
use muxus_ui::gpui_kit::{Bounds, Entity, Pixels, Point, point, px};

use super::sidebar::{SessionSidebar, SidebarAction, SidebarEvent};
use super::sidebar_dnd::{FolderDrop, HostDrop};

const CONFIG: &str = "/home/test/.ssh/config";

fn host(alias: &str, group: Option<&str>) -> SshHostEntry {
    SshHostEntry {
        alias: alias.into(),
        aliases: vec![alias.into()],
        file: CONFIG.into(),
        resolved: ResolvedHostSettings {
            hostname: format!("{alias}.example.test"),
            port: 22,
            ..Default::default()
        },
        metadata: group.map(|group| HostMetadata {
            profile_id: format!("ssh-{alias}"),
            group: Some(group.into()),
            ..Default::default()
        }),
        description: None,
        options: Default::default(),
    }
}

/// Lab (gamma), Prod (alpha, beta) and delta outside every folder.
fn catalog() -> Catalog {
    let mut catalog = Catalog::default();
    catalog.ssh.path = CONFIG.into();
    catalog.ssh.files = vec![CONFIG.into()];
    catalog.ssh.hosts = vec![
        host("alpha", Some("Prod")),
        host("beta", Some("Prod")),
        host("gamma", Some("Lab")),
        host("delta", None),
    ];
    catalog
}

struct Harness<'a> {
    sidebar: Entity<SessionSidebar>,
    cx: &'a mut VisualTestContext,
    events: Rc<RefCell<Vec<SidebarEvent>>>,
}

fn harness(cx: &mut TestAppContext) -> Harness<'_> {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let (sidebar, cx) = cx.add_window_view(|window, cx| {
        SessionSidebar::new(catalog(), FolderPrefs::default(), window, cx)
    });
    let events: Rc<RefCell<Vec<SidebarEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        cx.subscribe(&sidebar, move |_, event: &SidebarEvent, _| {
            sink.borrow_mut().push(event.clone())
        })
        .detach()
    });
    let mut harness = Harness {
        sidebar,
        cx,
        events,
    };
    harness.redraw();
    harness
}

impl Harness<'_> {
    fn redraw(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    fn tree(&mut self) -> Bounds<Pixels> {
        self.cx
            .debug_bounds("host-tree")
            .expect("the tree is painted")
    }

    fn index_of(&mut self, label: &str) -> usize {
        self.sidebar.read_with(self.cx, |sidebar, _| {
            sidebar
                .rows
                .iter()
                .position(|row| row.node.label() == label)
                .unwrap_or_else(|| panic!("no row {label}"))
        })
    }

    fn key_of(&mut self, label: &str) -> String {
        let index = self.index_of(label);
        self.sidebar
            .read_with(self.cx, |sidebar, _| sidebar.rows[index].key.clone())
    }

    /// A point `ratio` down the row labelled `label`.
    fn row_point(&mut self, label: &str, ratio: f32) -> Point<Pixels> {
        let index = self.index_of(label);
        let tree = self.tree();
        point(
            tree.origin.x + px(80.),
            tree.origin.y + px(index as f32 * TREE_ROW_PITCH + TREE_ROW_HEIGHT * ratio),
        )
    }

    /// Press on `from`, move past the drag threshold, then over `to` and let go there.
    fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
        self.cx
            .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        self.cx.simulate_mouse_move(
            from + point(px(0.), px(6.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        self.redraw();
        self.cx
            .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        self.redraw();
        self.cx
            .simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        self.cx
            .simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        self.redraw();
    }

    fn actions(&mut self) -> Vec<SidebarAction> {
        self.events
            .borrow_mut()
            .drain(..)
            .filter_map(|event| match event {
                SidebarEvent::Action(action) => Some(action),
                _ => None,
            })
            .collect()
    }

    fn focused(&mut self) -> Option<String> {
        self.sidebar
            .read_with(self.cx, |sidebar, _| sidebar.focused_key.clone())
    }
}

/// `layout/Sidebar.tsx` makes the fields of a panel 30px tall, whatever their own `sx`
/// asks for, and the search field's `sx` starts its glass 10px in (`pl: 1.25`).
#[gpui::test]
fn the_search_field_is_as_dense_as_the_fields_of_a_panel(cx: &mut TestAppContext) {
    let h = harness(cx);
    let field = h.cx.debug_bounds("sidebar-search").expect("the field");
    let glass =
        h.cx.debug_bounds("sidebar-search-glass")
            .expect("its glass");
    assert_eq!(field.size.height, px(30.));
    assert_eq!(glass.left() - field.left(), px(10.));
    assert_eq!(glass.size.width, px(17.));
}

/// The drag was never wired: rows only reordered from their menus. A host dragged onto a
/// folder's middle moves into it.
#[gpui::test]
fn a_host_dragged_onto_a_folder_moves_into_it(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let from = h.row_point("delta", 0.5);
    let to = h.row_point("Prod", 0.5);
    h.drag(from, to);
    let delta = h.key_of("delta");
    match h.actions().as_slice() {
        [
            SidebarAction::DropHosts(HostDrop {
                host_keys, path, ..
            }),
        ] => {
            assert_eq!(host_keys, &[delta]);
            assert_eq!(path.as_deref(), Some("Prod"));
        }
        other => panic!("unexpected {other:?}"),
    }
    // Nothing of the drag stays behind.
    h.sidebar.read_with(h.cx, |sidebar, _| {
        assert!(sidebar.drag.source.is_none() && sidebar.drag.target.is_none());
    });
}

/// Grabbing one host of a selection drags the whole selection; dropping on a host's
/// lower half places them after it.
#[gpui::test]
fn a_selection_is_dragged_together(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    for label in ["alpha", "beta"] {
        let at = h.row_point(label, 0.5);
        h.cx.simulate_click(at, Modifiers::control());
    }
    let (alpha, beta, gamma) = (h.key_of("alpha"), h.key_of("beta"), h.key_of("gamma"));
    h.sidebar.read_with(h.cx, |sidebar, _| {
        assert_eq!(sidebar.selection.len(), 2);
    });
    let from = h.row_point("alpha", 0.5);
    let to = h.row_point("gamma", 0.75);
    h.drag(from, to);
    match h.actions().as_slice() {
        [
            SidebarAction::DropHosts(HostDrop {
                host_keys,
                path,
                order,
            }),
        ] => {
            assert_eq!(host_keys, &[alpha.clone(), beta.clone()]);
            assert_eq!(path.as_deref(), Some("Lab"));
            assert_eq!(order, &[gamma, alpha, beta]);
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// Past the last row is "no folder": the root target shows while dragging and takes the drop.
#[gpui::test]
fn dropping_below_the_rows_leaves_every_folder(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let from = h.row_point("gamma", 0.5);
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    h.cx.simulate_mouse_move(
        from + point(px(0.), px(6.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    h.redraw();
    let rows = h.sidebar.read_with(h.cx, |sidebar, _| sidebar.rows.len());
    let tree = h.tree();
    // The "Drop here for no folder" row sits 4px under the last row.
    let below = point(
        tree.origin.x + px(80.),
        tree.origin.y + px(rows as f32 * TREE_ROW_PITCH + 12.),
    );
    h.cx.simulate_mouse_move(below, MouseButton::Left, Modifiers::none());
    h.redraw();
    h.sidebar.read_with(h.cx, |sidebar, _| {
        assert!(sidebar.drag.active());
        assert_eq!(
            sidebar.drag.target,
            Some(muxus_app::sidebar::tree_dnd::DropTarget::Root)
        );
    });
    h.cx.simulate_mouse_up(below, MouseButton::Left, Modifiers::none());
    h.redraw();
    match h.actions().as_slice() {
        [SidebarAction::DropHosts(HostDrop { path, .. })] => {
            assert_eq!(path.as_deref(), Some(""))
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// A folder dropped on another folder's top quarter takes its place among the siblings.
#[gpui::test]
fn a_folder_dropped_beside_another_is_placed_before_it(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let (lab, prod) = (h.key_of("Lab"), h.key_of("Prod"));
    let from = h.row_point("Prod", 0.5);
    let to = h.row_point("Lab", 0.1);
    h.drag(from, to);
    match h.actions().as_slice() {
        [
            SidebarAction::DropFolder(FolderDrop {
                from,
                to,
                placement: Some((_, order)),
            }),
        ] => {
            assert_eq!((from.as_str(), to.as_str()), ("Prod", "Prod"));
            assert_eq!(order, &[prod, lab]);
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// Hovering a collapsed folder opens it after a moment, and it closes again when the drag ends.
#[gpui::test]
fn a_collapsed_folder_opens_while_hovered_in_a_drag(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let lab = h.key_of("Lab");
    h.sidebar.update(h.cx, |sidebar, cx| {
        sidebar.folders.set_collapsed(&lab, true);
        sidebar.rebuild();
        cx.notify();
    });
    h.redraw();
    let visible = |h: &mut Harness| {
        h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar.rows.iter().any(|row| row.node.label() == "gamma")
        })
    };
    assert!(!visible(&mut h));
    let from = h.row_point("delta", 0.5);
    h.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    h.cx.simulate_mouse_move(
        from + point(px(0.), px(6.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    h.redraw();
    let over = h.row_point("Lab", 0.5);
    h.cx.simulate_mouse_move(over, MouseButton::Left, Modifiers::none());
    h.cx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    h.redraw();
    assert!(visible(&mut h), "the folder opened under the pointer");
    h.cx.simulate_mouse_up(
        point(px(5000.), px(5000.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    h.redraw();
    assert!(!visible(&mut h), "it closes again after the drag");
}

/// Type-ahead was missing: printable keys jump to the next row whose label starts with what
/// was typed.
#[gpui::test]
fn typing_at_the_tree_jumps_to_a_matching_row(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.sidebar.update_in(h.cx, |sidebar, window, cx| {
        sidebar.focus_index(0, window, cx)
    });
    h.cx.simulate_keystrokes("g");
    let gamma = h.key_of("gamma");
    assert_eq!(h.focused(), Some(gamma.clone()));
    // A second letter extends the search rather than starting over.
    h.cx.simulate_keystrokes("a");
    assert_eq!(h.focused(), Some(gamma));
    h.cx.simulate_keystrokes("x");
    assert_eq!(
        h.focused(),
        Some(h.key_of("gamma")),
        "no match leaves focus alone"
    );
}

/// Alt+Arrow reorders the focused row: a host asks the window to write the new order, a
/// folder changes the folder order.
#[gpui::test]
fn alt_arrows_reorder_the_focused_row(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let alpha = h.index_of("alpha");
    h.sidebar.update_in(h.cx, |sidebar, window, cx| {
        sidebar.focus_index(alpha, window, cx)
    });
    h.cx.simulate_keystrokes("alt-down");
    let key = h.key_of("alpha");
    match h.actions().as_slice() {
        [SidebarAction::MoveHost { key: moved, delta }] => {
            assert_eq!((moved, *delta), (&key, 1));
        }
        other => panic!("unexpected {other:?}"),
    }
    let lab = h.index_of("Lab");
    h.sidebar.update_in(h.cx, |sidebar, window, cx| {
        sidebar.focus_index(lab, window, cx)
    });
    h.cx.simulate_keystrokes("alt-down");
    assert!(
        h.index_of("Lab") > h.index_of("Prod"),
        "Lab moved below Prod"
    );
    // Plain arrows still move the focus.
    h.cx.simulate_keystrokes("up");
    assert_ne!(h.focused(), Some(h.key_of("Lab")));
}

/// Shift+Space toggles a host into the selection; the selection bar acts on all of them and
/// Escape lets go.
#[gpui::test]
fn the_selection_bar_follows_the_selection(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let alpha = h.index_of("alpha");
    h.sidebar.update_in(h.cx, |sidebar, window, cx| {
        sidebar.focus_index(alpha, window, cx)
    });
    h.cx.simulate_keystrokes("shift-space down shift-space");
    h.redraw();
    let selected = h
        .sidebar
        .read_with(h.cx, |sidebar, _| sidebar.selected_hosts().len());
    assert_eq!(selected, 2);
    assert!(h.actions().is_empty(), "selecting opens nothing");
    h.cx.simulate_keystrokes("escape");
    let selected = h
        .sidebar
        .read_with(h.cx, |sidebar, _| sidebar.selection.len());
    assert_eq!(selected, 0);
}

/// The menus of the panel, read as rows: `HostContextMenu.tsx`, `FolderContextMenu.tsx`,
/// `PanelContextMenu.tsx`, `AddMenu.tsx` and `LocalShellContextMenu.tsx` at v0.18.0.
mod menus {
    use std::sync::Arc;

    use muxus_app::features::tmux::records::{ListedHost, TmuxHostRecord, TmuxInfo};
    use muxus_app::hosts::ManagedHost;
    use muxus_app::hosts::sidebar_sessions::{
        HostSessionRow, KeptLink, KeptLinkReason, KeptLinkState, SessionNode,
    };
    use muxus_app::hosts::system_openssh::{
        SYSTEM_OPENSSH_UNAVAILABLE, SYSTEM_OPENSSH_WINDOWS_UNAVAILABLE,
    };
    use muxus_app::state::tabs::TabStatus;
    use muxus_core::api::{SavedHostKind, SavedHostProfile, WslDistribution};
    use muxus_core::protocol::{SavedHostSessionProfile, SshGateway, TelnetProfile, WebProfile};
    use muxus_core::tmux::{SessionServer, TmuxPane, TmuxSession};
    use muxus_store::prefs::state::{LocalShellProfileConfig, NewTerminalKind};
    use serde_json::json;

    use super::*;
    use crate::ui::sidebar_menus::{
        FolderLink, FolderMenuInput, HostMenuInput, KeptAsk, KeptFacts, KeptRowAsk,
        LocalShellMenuInput, MenuCommand, MenuEntry, MenuRow, NewOn, PanelMenuInput, SidebarMenu,
        add_menu_rows, folder_menu_rows, host_menu_rows, local_shell_menu_rows, new_on_host_rows,
        panel_menu_rows, selected_hosts_menu_rows, session_menu_rows,
    };

    /// A menu as its labels from the top: `---` for a divider, and the rows of a submenu
    /// indented beneath its own.
    fn labels(rows: &[MenuRow]) -> Vec<String> {
        fn walk(rows: &[MenuRow], indent: &str, out: &mut Vec<String>) {
            for row in rows {
                match row {
                    MenuRow::Item(entry) => out.push(format!("{indent}{}", entry.label)),
                    MenuRow::Divider => out.push(format!("{indent}---")),
                    MenuRow::Submenu { label, rows, .. } => {
                        out.push(format!("{indent}{label} >"));
                        walk(rows, &format!("{indent}  "), out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(rows, "", &mut out);
        out
    }

    /// Every row that does something, those of the submenus too.
    fn entries(rows: &[MenuRow]) -> Vec<&MenuEntry> {
        rows.iter()
            .flat_map(|row| match row {
                MenuRow::Item(entry) => vec![&**entry],
                MenuRow::Divider => Vec::new(),
                MenuRow::Submenu { rows, .. } => entries(rows),
            })
            .collect()
    }

    fn row<'a>(rows: &'a [MenuRow], label: &str) -> &'a MenuEntry {
        entries(rows)
            .into_iter()
            .find(|entry| entry.label == label)
            .unwrap_or_else(|| panic!("no row {label} in {:?}", labels(rows)))
    }

    fn has_row(rows: &[MenuRow], label: &str) -> bool {
        entries(rows).iter().any(|entry| entry.label == label)
    }

    /// The rows a submenu opens.
    fn submenu<'a>(rows: &'a [MenuRow], label: &str) -> &'a [MenuRow] {
        rows.iter()
            .find_map(|row| match row {
                MenuRow::Submenu {
                    label: found, rows, ..
                } if *found == label => Some(rows.as_slice()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no submenu {label} in {:?}", labels(rows)))
    }

    /// The labels of the rows that cannot be chosen.
    fn disabled(rows: &[MenuRow]) -> Vec<&str> {
        entries(rows)
            .into_iter()
            .filter(|entry| entry.disabled)
            .map(|entry| entry.label.as_str())
            .collect()
    }

    /// What a row asks of the window.
    fn action(entry: &MenuEntry) -> &SidebarAction {
        match &entry.command {
            MenuCommand::Emit(SidebarEvent::Action(action)) => action,
            other => panic!("{} does {other:?}", entry.label),
        }
    }

    fn keys(hosts: &[ManagedHost]) -> Vec<String> {
        hosts.iter().map(ManagedHost::key).collect()
    }

    fn at() -> Point<Pixels> {
        point(px(0.), px(0.))
    }

    fn ssh(alias: &str) -> ManagedHost {
        ManagedHost::ssh(host(alias, Some("Prod")))
    }

    /// An SSH host set to connect with the system's ssh.
    fn system_ssh(alias: &str) -> ManagedHost {
        let mut entry = host(alias, Some("Prod"));
        if let Some(metadata) = entry.metadata.as_mut() {
            metadata.system_open_ssh = Some(true);
        }
        ManagedHost::ssh(entry)
    }

    fn saved(id: &str, kind: SavedHostKind, profile: SavedHostSessionProfile) -> ManagedHost {
        ManagedHost::profile(SavedHostProfile {
            id: id.into(),
            kind,
            name: id.into(),
            profile,
            metadata: HostMetadata {
                profile_id: id.into(),
                ..Default::default()
            },
            created_at: String::new(),
            updated_at: String::new(),
        })
    }

    fn page(gateway: bool, in_browser: bool) -> ManagedHost {
        saved(
            "wiki",
            SavedHostKind::Web,
            SavedHostSessionProfile::Web(WebProfile {
                url: "https://wiki.example.test/".into(),
                ssh_gateway: gateway.then(|| SshGateway {
                    target: "jump".into(),
                    profile_id: None,
                }),
                open_in_browser: in_browser.then_some(true),
                ..Default::default()
            }),
        )
    }

    /// A host's menu with nothing known about the host but its place: in the middle of
    /// its folder.
    fn menu_of(host: &ManagedHost) -> HostMenuInput<'_> {
        HostMenuInput {
            host,
            profiles: &[],
            can_move_up: true,
            can_move_down: true,
            open_tabs: &[],
            kept: KeptFacts::default(),
            live_connection: false,
            new_terminals: NewTerminalKind::default(),
            stay_connected: false,
            windows: false,
            browsers: None,
        }
    }

    /// What was last read of a host on which tmux was found, keeping this many sessions.
    fn tmux_record(key: &str, sessions: usize) -> TmuxHostRecord {
        let sessions: Vec<serde_json::Value> = (0..sessions)
            .map(|index| {
                json!({
                    "id": format!("session-{index}"),
                    "name": format!("work-{index}"),
                    "server": "tmux",
                })
            })
            .collect();
        let mut record: TmuxHostRecord =
            serde_json::from_value(json!({ "key": key, "label": key, "sessions": sessions }))
                .expect("a record");
        record.servers = Some(vec![SessionServer::Tmux]);
        record.tmux = Some(TmuxInfo {
            version: Some("3.4".into()),
            unsupported: None,
        });
        record
    }

    /// `HostContextMenu.tsx`: an ssh_config host nothing was read from yet.
    #[test]
    fn the_menu_of_an_ssh_host() {
        let alpha = ssh("alpha");
        let rows = host_menu_rows(&menu_of(&alpha));
        assert_eq!(
            labels(&rows),
            [
                "Connect",
                "Open in new window",
                "Open file browser",
                "---",
                "Edit host…",
                "Duplicate…",
                "Color & icon…",
                "Move >",
                "  To folder…",
                "  Up",
                "  Down",
                "Copy ssh command",
                "---",
                "Tools >",
                "  Workloads",
                "  Run script…",
                "  Look for Rex and tmux sessions",
                "  ---",
                "  Add gNMI host for it…",
                "  Add NETCONF host for it…",
                "---",
                "Delete host…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(entries(&rows).iter().all(|entry| entry.detail.is_none()));
        // Only the delete is drawn as one.
        let destructive: Vec<&str> = entries(&rows)
            .into_iter()
            .filter(|entry| entry.destructive)
            .map(|entry| entry.label.as_str())
            .collect();
        assert_eq!(destructive, ["Delete host…"]);
        match &row(&rows, "Copy ssh command").command {
            MenuCommand::Copy(text) => assert_eq!(text, "ssh alpha"),
            other => panic!("unexpected {other:?}"),
        }
        match action(row(&rows, "Run script…")) {
            SidebarAction::RunScript { hosts, what } => {
                assert_eq!(keys(hosts), [alpha.key()]);
                assert_eq!(what, "This host");
            }
            other => panic!("unexpected {other:?}"),
        }
        match action(row(&rows, "Look for Rex and tmux sessions")) {
            SidebarAction::KeptSessions { key, ask } => {
                assert_eq!(key, &alpha.key());
                assert_eq!(*ask, KeptAsk::Look);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Up and Down are the keyboard's way of dragging a host: disabled where there is
    /// nowhere to go.
    #[test]
    fn a_host_at_an_end_of_its_folder_cannot_move_past_it() {
        let alpha = ssh("alpha");
        let rows = host_menu_rows(&HostMenuInput {
            can_move_up: false,
            ..menu_of(&alpha)
        });
        assert_eq!(disabled(&rows), ["Up"]);
        let rows = host_menu_rows(&HostMenuInput {
            can_move_up: false,
            can_move_down: false,
            ..menu_of(&alpha)
        });
        assert_eq!(disabled(&rows), ["Up", "Down"]);
        match action(row(&rows, "Down")) {
            SidebarAction::MoveHost { key, delta } => {
                assert_eq!((key, *delta), (&alpha.key(), 1))
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn a_host_with_tabs_offers_to_close_them() {
        let alpha = ssh("alpha");
        let one = ["tab-1".to_owned()];
        let rows = host_menu_rows(&HostMenuInput {
            open_tabs: &one,
            ..menu_of(&alpha)
        });
        let all = labels(&rows);
        assert_eq!(
            all[all.len() - 3..],
            ["---", "Close its tab", "Delete host…"]
        );
        let three = ["tab-1".to_owned(), "tab-2".to_owned(), "tab-3".to_owned()];
        let rows = host_menu_rows(&HostMenuInput {
            open_tabs: &three,
            ..menu_of(&alpha)
        });
        match action(row(&rows, "Close its 3 tabs")) {
            SidebarAction::CloseTabs(ids) => assert_eq!(ids, &three),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A host reached with the system's ssh is only read over a terminal's login, and on
    /// Windows nothing runs beside that terminal.
    #[test]
    fn a_system_openssh_host_says_what_it_cannot_do() {
        let alpha = system_ssh("alpha");
        let rows = host_menu_rows(&menu_of(&alpha));
        assert_eq!(
            labels(submenu(&rows, "Tools")),
            [
                "Workloads",
                "Run script…",
                "---",
                "Add gNMI host for it…",
                "Add NETCONF host for it…",
            ]
        );
        assert_eq!(disabled(&rows), ["Workloads", "Run script…"]);
        assert_eq!(
            row(&rows, "Workloads").detail,
            Some("Connect a terminal to this host first")
        );
        assert_eq!(
            row(&rows, "Run script…").detail,
            Some(SYSTEM_OPENSSH_UNAVAILABLE)
        );

        // A terminal of the window holds its login.
        let rows = host_menu_rows(&HostMenuInput {
            live_connection: true,
            ..menu_of(&alpha)
        });
        assert_eq!(disabled(&rows), ["Run script…"]);
        assert_eq!(row(&rows, "Workloads").detail, None);

        let rows = host_menu_rows(&HostMenuInput {
            live_connection: true,
            windows: true,
            ..menu_of(&alpha)
        });
        assert_eq!(
            disabled(&rows),
            ["Open file browser", "Workloads", "Run script…"]
        );
        for label in ["Open file browser", "Workloads"] {
            assert_eq!(
                row(&rows, label).detail,
                Some(SYSTEM_OPENSSH_WINDOWS_UNAVAILABLE)
            );
        }

        // What tmux keeps there cannot be attached to either.
        let record = tmux_record(&alpha.key(), 1);
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&record),
                link: None,
                connection_kept: false,
            },
            ..menu_of(&alpha)
        });
        assert_eq!(
            labels(submenu(&rows, "Tools"))[..3],
            ["Workloads", "Run script…", "Connect in tmux session"]
        );
        let connect = row(&rows, "Connect in tmux session");
        assert!(connect.disabled);
        assert_eq!(connect.detail, Some(SYSTEM_OPENSSH_UNAVAILABLE));
        assert!(!has_row(&rows, "Hide its tmux sessions"));
    }

    /// Only an SSH host has tools, and only it has files to browse.
    #[test]
    fn a_telnet_host_has_no_tools() {
        let console = saved(
            "console",
            SavedHostKind::Telnet,
            SavedHostSessionProfile::Telnet(TelnetProfile {
                profile_id: Some("console".into()),
                host: "10.0.0.9".into(),
                port: 23,
            }),
        );
        assert_eq!(
            labels(&host_menu_rows(&menu_of(&console))),
            [
                "Connect",
                "Open in new window",
                "---",
                "Edit host…",
                "Duplicate…",
                "Color & icon…",
                "Move >",
                "  To folder…",
                "  Up",
                "  Down",
                "Copy telnet command",
                "---",
                "Delete host…",
            ]
        );
    }

    /// A saved page is opened, not connected, and a browser of this computer can show it
    /// too (`webBrowserOffer`).
    #[test]
    fn a_page_opens_in_a_tab_or_in_a_browser() {
        let rows = host_menu_rows(&menu_of(&page(false, false)));
        assert_eq!(
            labels(&rows)[..4],
            ["Open", "Open in new window", "Open in browser", "---"]
        );
        assert!(matches!(
            action(row(&rows, "Open in browser")),
            SidebarAction::OpenPage {
                in_browser: true,
                ..
            }
        ));
        assert!(has_row(&rows, "Copy address"));
        assert!(!has_row(&rows, "Open file browser"));

        // Set to open in the browser: that is what opening it does, and the tab is the
        // other way.
        let rows = host_menu_rows(&menu_of(&page(false, true)));
        assert_eq!(
            labels(&rows)[..4],
            [
                "Open in browser",
                "Open in tab",
                "Open in new window",
                "---"
            ]
        );
        assert!(matches!(
            action(row(&rows, "Open in browser")),
            SidebarAction::OpenPage {
                in_browser: true,
                ..
            }
        ));
        assert!(matches!(
            action(row(&rows, "Open in tab")),
            SidebarAction::OpenPage {
                in_browser: false,
                ..
            }
        ));

        // Behind a gateway only a browser that takes a proxy could show it.
        let rows = host_menu_rows(&menu_of(&page(true, true)));
        assert_eq!(labels(&rows)[..3], ["Open", "Open in new window", "---"]);
    }

    /// Where tmux keeps sessions, a terminal can be one of them, and the host's menu looks
    /// after what is listed beneath it (`rexHostMenuItems`, compact).
    #[test]
    fn a_host_with_tmux_sessions() {
        let alpha = ssh("alpha");
        let key = alpha.key();
        let record = tmux_record(&key, 1);
        let live = KeptLink::of(KeptLinkState::Live);
        let input = HostMenuInput {
            kept: KeptFacts {
                record: Some(&record),
                link: Some(&live),
                connection_kept: false,
            },
            ..menu_of(&alpha)
        };
        let rows = host_menu_rows(&input);
        assert_eq!(
            labels(submenu(&rows, "Tools")),
            [
                "Workloads",
                "Run script…",
                "Connect in tmux session",
                "New tmux session…",
                "Monitor tmux in the background",
                "Hide its tmux sessions",
                "---",
                "Add gNMI host for it…",
                "Add NETCONF host for it…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        let connect = row(&rows, "Connect in tmux session");
        assert_eq!(connect.detail, Some("A shell that keeps running"));
        let asked = |label: &str| match action(row(&rows, label)) {
            SidebarAction::KeptSessions { key: of, ask } => {
                assert_eq!(of, &key);
                *ask
            }
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            asked("Connect in tmux session"),
            KeptAsk::Connect(SessionServer::Tmux)
        );
        assert_eq!(
            asked("New tmux session…"),
            KeptAsk::NewSession(SessionServer::Tmux)
        );
        assert_eq!(
            asked("Monitor tmux in the background"),
            KeptAsk::Monitor(true)
        );
        assert_eq!(asked("Hide its tmux sessions"), KeptAsk::Hide(true));
        assert_eq!(
            row(&rows, "Monitor tmux in the background").icon,
            Some("CheckBoxOutlineBlank")
        );
        // New terminals are ordinary ones unless set otherwise: there is nothing to go
        // around.
        assert!(!has_row(&rows, "Connect without tmux"));

        let rows = host_menu_rows(&HostMenuInput {
            new_terminals: NewTerminalKind::Tmux,
            ..input
        });
        assert_eq!(
            labels(&rows)[..3],
            ["Connect", "Connect without tmux", "Open in new window"]
        );
        assert!(matches!(
            action(row(&rows, "Connect without tmux")),
            SidebarAction::ConnectPlain(_)
        ));

        // Read over connections that stay up anyway: nothing to opt into.
        let rows = host_menu_rows(&HostMenuInput {
            stay_connected: true,
            ..input
        });
        assert!(!has_row(&rows, "Monitor tmux in the background"));

        // Watched already: the row turns it off.
        let mut watched = record.clone();
        watched.monitor_sessions = Some(true);
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&watched),
                link: Some(&live),
                connection_kept: false,
            },
            ..input
        });
        let monitor = row(&rows, "Monitor tmux in the background");
        assert_eq!(monitor.icon, Some("CheckBoxOutlined"));
        assert!(matches!(
            action(monitor),
            SidebarAction::KeptSessions {
                ask: KeptAsk::Monitor(false),
                ..
            }
        ));
    }

    /// What was last read of a host on which Rex was found.
    fn rex_record(key: &str, running: bool) -> TmuxHostRecord {
        let mut record: TmuxHostRecord =
            serde_json::from_value(json!({ "key": key, "label": key, "sessions": [] }))
                .expect("a record");
        record.servers = Some(vec![SessionServer::Rex]);
        record.running = running;
        record
    }

    /// Rex is offered like tmux, and has a server to start and a connection to let go of.
    #[test]
    fn a_host_with_rex() {
        let alpha = ssh("alpha");
        let key = alpha.key();
        let record = rex_record(&key, true);
        let live = KeptLink::of(KeptLinkState::Live);
        let input = HostMenuInput {
            kept: KeptFacts {
                record: Some(&record),
                link: Some(&live),
                connection_kept: false,
            },
            ..menu_of(&alpha)
        };
        let rows = host_menu_rows(&input);
        assert_eq!(
            labels(submenu(&rows, "Tools"))[2..6],
            [
                "Connect in Rex session",
                "New Rex session…",
                "Monitor Rex in the background",
                "Hide its Rex sessions",
            ]
        );
        let asked = |rows: &[MenuRow], label: &str| match action(row(rows, label)) {
            SidebarAction::KeptSessions { key: of, ask } => {
                assert_eq!(of, &key);
                *ask
            }
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(
            asked(&rows, "Connect in Rex session"),
            KeptAsk::Connect(SessionServer::Rex)
        );
        assert_eq!(
            asked(&rows, "New Rex session…"),
            KeptAsk::NewSession(SessionServer::Rex)
        );

        // Its server does not run: it is started first, and takes no session until then.
        let stopped = rex_record(&key, false);
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&stopped),
                link: Some(&live),
                connection_kept: true,
            },
            new_terminals: NewTerminalKind::Rex,
            ..menu_of(&alpha)
        });
        assert_eq!(
            labels(submenu(&rows, "Tools"))[2..7],
            [
                "Connect in Rex session",
                "Start the Rex server",
                "Monitor Rex in the background",
                "Disconnect from Rex",
                "Hide its Rex sessions",
            ]
        );
        assert_eq!(asked(&rows, "Start the Rex server"), KeptAsk::StartServer);
        assert_eq!(asked(&rows, "Disconnect from Rex"), KeptAsk::Disconnect);
        assert_eq!(
            row(&rows, "Start the Rex server").icon,
            Some("PlayCircleOutlined")
        );
        // New terminals are Rex sessions: the menu names the way around.
        assert_eq!(
            labels(&rows)[..3],
            ["Connect", "Connect without Rex", "Open in new window"]
        );

        // A server that is known not to run is only known so while the host is read.
        let offline = KeptLink::of(KeptLinkState::Offline);
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&stopped),
                link: Some(&offline),
                connection_kept: false,
            },
            ..menu_of(&alpha)
        });
        assert!(!has_row(&rows, "Start the Rex server"));
        assert!(has_row(&rows, "New Rex session…"));
        assert!(!has_row(&rows, "Disconnect from Rex"));
    }

    /// The + of a row where new terminals are asked for: an ordinary one, or a session of
    /// each server that can take one.
    #[test]
    fn the_plus_of_a_row_asks_which_kind_of_terminal() {
        let alpha = ssh("alpha");
        let key = alpha.key();
        let rows = new_on_host_rows(
            &NewOn::Host(alpha.clone()),
            &[SessionServer::Rex, SessionServer::Tmux],
        );
        assert_eq!(
            labels(&rows),
            ["New session", "New Rex session…", "New tmux session…"]
        );
        assert!(entries(&rows).iter().all(|entry| entry.icon.is_none()));
        assert!(matches!(
            action(row(&rows, "New session")),
            SidebarAction::PlainTerminal(NewOn::Host(host)) if host.key() == key
        ));
        assert!(matches!(
            action(row(&rows, "New tmux session…")),
            SidebarAction::KeptSessions { key: of, ask: KeptAsk::NewSession(SessionServer::Tmux) }
                if *of == key
        ));

        // On this computer an ordinary one is a terminal, and its sessions are kept under
        // this computer's key.
        let rows = new_on_host_rows(&NewOn::Local, &[SessionServer::Tmux]);
        assert_eq!(labels(&rows), ["New terminal", "New tmux session…"]);
        assert!(matches!(
            action(row(&rows, "New terminal")),
            SidebarAction::PlainTerminal(NewOn::Local)
        ));
        assert!(matches!(
            action(row(&rows, "New tmux session…")),
            SidebarAction::KeptSessions { key: of, .. }
                if of == muxus_app::features::environments::model::LOCAL_ENVIRONMENT_KEY
        ));
    }

    /// One row brings the list of a host's sessions up to date, in whatever way its
    /// connection calls for.
    #[test]
    fn the_way_to_a_hosts_tmux_sessions_follows_its_connection() {
        let alpha = ssh("alpha");
        let record = tmux_record(&alpha.key(), 2);
        let link = |state, reason| KeptLink {
            state,
            reason,
            problem: None,
        };
        for (link, label, glyph, ask) in [
            // Nothing was tried yet.
            (
                None,
                "Read its tmux sessions",
                "RefreshOutlined",
                KeptAsk::Read,
            ),
            (
                Some(link(KeptLinkState::Offline, None)),
                "Read its tmux sessions",
                "RefreshOutlined",
                KeptAsk::Read,
            ),
            (
                Some(link(KeptLinkState::Offline, Some(KeptLinkReason::Login))),
                "Sign in for its tmux sessions…",
                "KeyOutlined",
                KeptAsk::Read,
            ),
            (
                Some(link(
                    KeptLinkState::Offline,
                    Some(KeptLinkReason::Unreachable),
                )),
                "Try its tmux sessions again",
                "RefreshOutlined",
                KeptAsk::Read,
            ),
            (
                Some(link(KeptLinkState::Connecting, None)),
                "Stop connecting",
                "StopCircleOutlined",
                KeptAsk::StopConnecting,
            ),
        ] {
            let rows = host_menu_rows(&HostMenuInput {
                kept: KeptFacts {
                    record: Some(&record),
                    link: link.as_ref(),
                    connection_kept: false,
                },
                ..menu_of(&alpha)
            });
            assert_eq!(
                labels(submenu(&rows, "Tools"))[2..7],
                [
                    "Connect in tmux session",
                    "New tmux session…",
                    label,
                    "Monitor tmux in the background",
                    "Hide its tmux sessions",
                ]
            );
            let entry = row(&rows, label);
            assert_eq!(entry.icon, Some(glyph));
            assert!(matches!(
                action(entry),
                SidebarAction::KeptSessions { ask: asked, .. } if *asked == ask
            ));
        }
    }

    /// tmux is installed nearly everywhere: a host on which it keeps nothing gets the way
    /// in and no more, and one whose sessions were hidden the way to put them back.
    #[test]
    fn a_host_whose_tmux_lists_nothing() {
        let alpha = ssh("alpha");
        // What Tools offers between "Run script…" and the hosts to add.
        let offered = |record: &TmuxHostRecord| {
            let rows = host_menu_rows(&HostMenuInput {
                kept: KeptFacts {
                    record: Some(record),
                    link: None,
                    connection_kept: false,
                },
                ..menu_of(&alpha)
            });
            labels(submenu(&rows, "Tools"))[2..]
                .iter()
                .take_while(|label| *label != "---")
                .cloned()
                .collect::<Vec<_>>()
        };
        assert_eq!(
            offered(&tmux_record(&alpha.key(), 0)),
            ["Connect in tmux session"]
        );

        let mut hidden = tmux_record(&alpha.key(), 1);
        hidden.hidden = Some(true);
        assert_eq!(
            offered(&hidden),
            ["Connect in tmux session", "Show its tmux sessions"]
        );
        // Connecting to it starts no session of a server whose sessions are not shown.
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&hidden),
                link: None,
                connection_kept: false,
            },
            new_terminals: NewTerminalKind::Tmux,
            ..menu_of(&alpha)
        });
        assert!(!has_row(&rows, "Connect without tmux"));

        // Older than control mode: listed, and no tab can attach to it.
        let mut old = tmux_record(&alpha.key(), 1);
        old.tmux = Some(TmuxInfo {
            version: Some("1.6".into()),
            unsupported: Some("tmux 1.8 or newer is needed".into()),
        });
        let rows = host_menu_rows(&HostMenuInput {
            kept: KeptFacts {
                record: Some(&old),
                link: None,
                connection_kept: false,
            },
            new_terminals: NewTerminalKind::Tmux,
            ..menu_of(&alpha)
        });
        assert!(!has_row(&rows, "Connect in tmux session"));
        assert!(!has_row(&rows, "Connect without tmux"));
        assert!(!has_row(&rows, "New tmux session…"));
        assert!(has_row(&rows, "Read its tmux sessions"));
    }

    /// `SelectedHostsMenu`: every row names what it acts on, and the hosts open in the
    /// order the list shows them.
    #[test]
    fn the_menu_of_several_selected_hosts() {
        let listed = [ssh("alpha"), ssh("beta"), ssh("gamma")];
        let selected = [listed[2].clone(), listed[0].clone()];
        let rows = selected_hosts_menu_rows(&listed[2], &selected, &listed);
        assert_eq!(
            labels(&rows),
            [
                "Open 2 hosts",
                "---",
                "Edit 2 hosts…",
                "Edit gamma…",
                "Move 2 hosts…",
                "Run script on 2 hosts…",
                "---",
                "Delete 2 hosts…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(row(&rows, "Delete 2 hosts…").destructive);
        match action(row(&rows, "Open 2 hosts")) {
            SidebarAction::OpenHosts(hosts) => {
                assert_eq!(keys(hosts), [listed[0].key(), listed[2].key()])
            }
            other => panic!("unexpected {other:?}"),
        }
        match action(row(&rows, "Edit gamma…")) {
            SidebarAction::EditHosts(hosts) => assert_eq!(keys(hosts), [listed[2].key()]),
            other => panic!("unexpected {other:?}"),
        }
        match action(row(&rows, "Run script on 2 hosts…")) {
            SidebarAction::RunScript { hosts, what } => {
                assert_eq!(hosts.len(), 2);
                assert_eq!(what, "The selection");
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    fn host_named(h: &mut Harness<'_>, name: &str) -> ManagedHost {
        h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar
                .all_hosts()
                .into_iter()
                .find(|host| host.display_name() == name)
                .unwrap_or_else(|| panic!("no host {name}"))
        })
    }

    fn menu_rows(h: &mut Harness<'_>, menu: &SidebarMenu) -> Vec<MenuRow> {
        h.sidebar
            .read_with(h.cx, |sidebar, cx| sidebar.menu_rows(menu, cx))
    }

    fn host_menu(h: &mut Harness<'_>, name: &str) -> Vec<MenuRow> {
        let host = host_named(h, name);
        menu_rows(
            h,
            &SidebarMenu::Host {
                host,
                position: at(),
            },
        )
    }

    /// A right-click inside a selection of several acts on all of them; anywhere else it
    /// is that host's own menu.
    #[gpui::test]
    fn a_host_inside_a_selection_opens_the_selections_menu(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        // Chosen from the bottom up: they still open from the top down.
        for label in ["beta", "alpha"] {
            let at = h.row_point(label, 0.5);
            h.cx.simulate_click(at, Modifiers::control());
        }
        let (alpha, beta) = (h.key_of("alpha"), h.key_of("beta"));
        let rows = host_menu(&mut h, "beta");
        assert_eq!(
            labels(&rows)[..4],
            ["Open 2 hosts", "---", "Edit 2 hosts…", "Edit beta…"]
        );
        match action(row(&rows, "Open 2 hosts")) {
            SidebarAction::OpenHosts(hosts) => assert_eq!(keys(hosts), [alpha, beta]),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(labels(&host_menu(&mut h, "gamma"))[0], "Connect");

        // One selected host is no selection of several.
        let at = h.row_point("beta", 0.5);
        h.cx.simulate_click(at, Modifiers::control());
        assert_eq!(labels(&host_menu(&mut h, "alpha"))[0], "Connect");
    }

    /// Where a host sits among its siblings decides which way it can still move.
    #[gpui::test]
    fn a_hosts_menu_knows_its_place_in_the_folder(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        assert_eq!(disabled(&host_menu(&mut h, "alpha")), ["Up"]);
        assert_eq!(disabled(&host_menu(&mut h, "beta")), ["Down"]);
        assert_eq!(disabled(&host_menu(&mut h, "gamma")), ["Up", "Down"]);
    }

    fn folder_of<'a>(hosts: &'a [ManagedHost], direct: &'a [ManagedHost]) -> FolderMenuInput<'a> {
        FolderMenuInput {
            key: "folder:Prod",
            path: "Prod",
            label: "Prod",
            hosts,
            direct_hosts: direct,
            can_move_up: true,
            can_move_down: true,
            reorder_enabled: true,
            link: None,
        }
    }

    /// `FolderContextMenu.tsx`.
    #[test]
    fn the_menu_of_a_folder() {
        let hosts = [ssh("alpha"), ssh("beta"), ssh("gamma")];
        let rows = folder_menu_rows(&folder_of(&hosts, &hosts[..2]));
        assert_eq!(
            labels(&rows),
            [
                "Launch 3 hosts…",
                "Edit 3 hosts…",
                "Run script on hosts in this folder…",
                "---",
                "Move up",
                "Move down",
                "Sort hosts alphabetically",
                "---",
                "Add host…",
                "Add folder inside…",
                "Rename, move & style…",
                "Collapse all inside",
                "Share folder…",
                "---",
                "Delete folder…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(row(&rows, "Delete folder…").destructive);
        match action(row(&rows, "Run script on hosts in this folder…")) {
            SidebarAction::RunScript { hosts, what } => {
                assert_eq!(hosts.len(), 3);
                assert_eq!(what, "“Prod”");
            }
            other => panic!("unexpected {other:?}"),
        }
        // Sorting puts the hosts directly inside in order, not those of nested folders.
        match action(row(&rows, "Sort hosts alphabetically")) {
            SidebarAction::SortHosts(sorted) => assert_eq!(sorted.len(), 2),
            other => panic!("unexpected {other:?}"),
        }
        match action(row(&rows, "Add host…")) {
            SidebarAction::NewHost(new) => assert_eq!(new.group.as_deref(), Some("Prod")),
            other => panic!("unexpected {other:?}"),
        }

        // One host inside, and it sits in a nested folder.
        let rows = folder_menu_rows(&folder_of(&hosts[..1], &[]));
        assert_eq!(labels(&rows)[..2], ["Launch 1 host…", "Edit host…"]);
        assert_eq!(disabled(&rows), ["Sort hosts alphabetically"]);

        // An empty folder has nothing to launch, edit, run a script on or share.
        let rows = folder_menu_rows(&FolderMenuInput {
            can_move_up: false,
            ..folder_of(&[], &[])
        });
        assert_eq!(labels(&rows)[..2], ["Launch hosts…", "Edit hosts…"]);
        assert_eq!(
            disabled(&rows),
            [
                "Launch hosts…",
                "Edit hosts…",
                "Run script on hosts in this folder…",
                "Move up",
                "Sort hosts alphabetically",
                "Share folder…",
            ]
        );

        // The order is not written while the list is narrowed or a write is under way.
        let rows = folder_menu_rows(&FolderMenuInput {
            reorder_enabled: false,
            ..folder_of(&hosts, &hosts)
        });
        assert_eq!(disabled(&rows), ["Sort hosts alphabetically"]);
    }

    /// A folder that follows a shared hosts link is kept up to date by it: the link can be
    /// read again, edited, and let go of, and the folder is not deleted.
    #[test]
    fn the_menu_of_a_folder_that_follows_a_link() {
        let hosts = [ssh("alpha")];
        let followed = |busy| {
            folder_menu_rows(&FolderMenuInput {
                link: Some(FolderLink { id: "link-1", busy }),
                ..folder_of(&hosts, &hosts)
            })
        };
        let rows = followed(false);
        let all = labels(&rows);
        assert_eq!(
            all[3..8],
            [
                "---",
                "Refresh shared hosts",
                "Edit shared hosts link…",
                "---",
                "Move up",
            ]
        );
        assert_eq!(all[all.len() - 2..], ["---", "Stop following…"]);
        assert!(!has_row(&rows, "Delete folder…"));
        let stop = row(&rows, "Stop following…");
        assert!(stop.destructive);
        assert!(matches!(action(stop), SidebarAction::StopFollowing(id) if id == "link-1"));
        assert!(matches!(
            action(row(&rows, "Edit shared hosts link…")),
            SidebarAction::FollowLink { source: Some(id) } if id == "link-1"
        ));

        let rows = followed(true);
        assert_eq!(labels(&rows)[4], "Reading shared hosts…");
        assert!(row(&rows, "Reading shared hosts…").disabled);
    }

    /// The folders of the panel: Lab holds gamma, Prod alpha and beta.
    #[gpui::test]
    fn a_folders_menu_counts_its_hosts_and_knows_its_place(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let (lab, prod) = (h.key_of("Lab"), h.key_of("Prod"));
        let folder = |key: &str| SidebarMenu::Folder {
            key: key.to_owned(),
            position: at(),
        };
        let rows = menu_rows(&mut h, &folder(&prod));
        assert_eq!(labels(&rows)[..2], ["Launch 2 hosts…", "Edit 2 hosts…"]);
        assert_eq!(disabled(&rows), ["Move down"]);
        let rows = menu_rows(&mut h, &folder(&lab));
        assert_eq!(labels(&rows)[..2], ["Launch 1 host…", "Edit host…"]);
        assert_eq!(disabled(&rows), ["Move up", "Sort hosts alphabetically"]);

        // "Move up" trades the folder's place with the one above it.
        let rows = menu_rows(&mut h, &folder(&prod));
        let up = row(&rows, "Move up").command.clone();
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.run_menu_command(up, cx));
        h.redraw();
        assert!(h.index_of("Prod") < h.index_of("Lab"));
    }

    /// `AddMenu.tsx` and `PanelContextMenu.tsx`: the same three rows add things, and the
    /// panel's own menu also sorts the hosts and moves the sidebar.
    #[test]
    fn what_the_add_button_and_the_panel_offer() {
        let rows = add_menu_rows(true);
        assert_eq!(
            labels(&rows),
            ["Add host…", "Add folder…", "Shared hosts link…"]
        );
        assert!(disabled(&rows).is_empty());
        // Folder paths are rewritten across the full list, never a narrowed one.
        assert_eq!(disabled(&add_menu_rows(false)), ["Add folder…"]);

        let hosts = [ssh("alpha"), ssh("beta")];
        let panel = PanelMenuInput {
            folder_edits: true,
            all_hosts: &hosts,
            reorder_enabled: true,
            on_right: false,
        };
        let rows = panel_menu_rows(&panel);
        assert_eq!(
            labels(&rows),
            [
                "Add host…",
                "Add folder…",
                "Shared hosts link…",
                "---",
                "Sort all hosts alphabetically",
                "---",
                "Move sidebar to the right",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(!row(&rows, "Move sidebar to the right").mirrored);

        // On the right, the row says the other side and its glyph shows it.
        let rows = panel_menu_rows(&PanelMenuInput {
            on_right: true,
            ..panel
        });
        assert!(row(&rows, "Move sidebar to the left").mirrored);

        // Sorting is only safe against the complete, settled list, and needs two hosts.
        let rows = panel_menu_rows(&PanelMenuInput {
            folder_edits: false,
            reorder_enabled: false,
            ..panel
        });
        assert_eq!(
            disabled(&rows),
            ["Add folder…", "Sort all hosts alphabetically"]
        );
        let rows = panel_menu_rows(&PanelMenuInput {
            all_hosts: &hosts[..1],
            ..panel
        });
        assert_eq!(disabled(&rows), ["Sort all hosts alphabetically"]);
    }

    /// `HostMenu` is a `NestedMenu`, which fades in over 120 ms; `SelectedHostsMenu` and
    /// the sidebar's other menus are plain ones and are there at once. Here the menu of a
    /// host was there at once too.
    #[gpui::test]
    fn the_menu_of_one_host_fades_in(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let of_host = |h: &mut Harness<'_>, name: &str| SidebarMenu::Host {
            host: host_named(h, name),
            position: at(),
        };
        let fade = |h: &mut Harness<'_>, menu: &SidebarMenu| {
            h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.menu_fade(menu))
        };
        let alpha = of_host(&mut h, "alpha");
        assert_eq!(fade(&mut h, &alpha), Some(120));
        assert_eq!(fade(&mut h, &SidebarMenu::Panel { position: at() }), None);
        assert_eq!(fade(&mut h, &SidebarMenu::Add { position: at() }), None);

        // Two hosts are selected: the menu of one of them is the menu of the selection, the
        // menu of a host outside it is that host's.
        for label in ["alpha", "beta"] {
            let at = h.row_point(label, 0.5);
            h.cx.simulate_click(at, Modifiers::control());
        }
        assert_eq!(fade(&mut h, &alpha), None);
        let gamma = of_host(&mut h, "gamma");
        assert_eq!(fade(&mut h, &gamma), Some(120));
    }

    /// Choosing a row closes the menu and does what the row says.
    #[gpui::test]
    fn choosing_a_row_closes_the_menu(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let menu = SidebarMenu::Panel { position: at() };
        let rows = menu_rows(&mut h, &menu);
        assert!(disabled(&rows).is_empty());
        let sort = row(&rows, "Sort all hosts alphabetically").command.clone();
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.menu = Some(menu);
            sidebar.run_menu_command(sort, cx);
        });
        h.sidebar
            .read_with(h.cx, |sidebar, _| assert!(sidebar.menu.is_none()));
        match h.actions().as_slice() {
            [SidebarAction::SortHosts(hosts)] => assert_eq!(hosts.len(), 4),
            other => panic!("unexpected {other:?}"),
        }

        // Copying a host's command also says that it was copied.
        let rows = host_menu(&mut h, "alpha");
        let copy = row(&rows, "Copy ssh command").command.clone();
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.run_menu_command(copy, cx));
        let events: Vec<SidebarEvent> = h.events.borrow_mut().drain(..).collect();
        assert!(matches!(
            events.as_slice(),
            [SidebarEvent::Copied(text)] if text == "ssh alpha"
        ));
        assert_eq!(
            h.cx.read_from_clipboard().and_then(|item| item.text()),
            Some("ssh alpha".to_owned())
        );
    }

    /// The row of this computer's shell, with nothing known about it.
    fn local_row<'a>() -> LocalShellMenuInput<'a> {
        LocalShellMenuInput {
            profile: None,
            wsl: false,
            key: muxus_app::features::environments::model::LOCAL_ENVIRONMENT_KEY,
            open_tabs: &[],
            kept: KeptFacts::default(),
            distribution: None,
            wsl_host: None,
            wsl_pending: false,
            stay_connected: false,
        }
    }

    fn wsl_launcher(name: &str) -> LocalShellProfileConfig {
        LocalShellProfileConfig {
            id: format!("wsl:{name}"),
            name: name.into(),
            shell: "wsl.exe".into(),
            args: vec!["-d".into(), name.into()],
            ..Default::default()
        }
    }

    fn wsl_distribution(name: &str, running: Option<bool>) -> WslDistribution {
        WslDistribution {
            name: name.into(),
            is_default: false,
            running,
            kept: None,
            sessions: None,
            icon: None,
        }
    }

    /// The row that stands for a distribution among the hosts: what the distribution keeps
    /// is listed beneath it, it takes a first session, and it is filed in a folder like a
    /// host (`wslHost` of `LocalShellContextMenu.tsx`).
    #[test]
    fn the_menu_of_a_wsl_distribution_listed_with_the_hosts() {
        let ubuntu = wsl_launcher("Ubuntu");
        let listing = muxus_app::hosts::wsl::WslListing::new(
            &[],
            true,
            &[wsl_distribution("Ubuntu", Some(true))],
            &Default::default(),
            &Default::default(),
        );
        let host = &listing.hosts[0];
        let distribution = &listing.distributions[0];
        // tmux was found in it, and keeps nothing yet.
        let found = tmux_record("wsl:ubuntu", 0);
        let tabs = ["tab-1".to_owned()];
        let menu = |pending: bool| {
            local_shell_menu_rows(&LocalShellMenuInput {
                profile: Some(&ubuntu),
                wsl: true,
                key: "wsl:ubuntu",
                open_tabs: &tabs,
                kept: KeptFacts {
                    record: Some(&found),
                    link: None,
                    connection_kept: false,
                },
                distribution: Some(distribution),
                wsl_host: Some(host),
                wsl_pending: pending,
                stay_connected: false,
            })
        };
        let rows = menu(false);
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "New tmux session…",
                "Close its tab",
                "Keep running in background",
                "Stop…",
                "Move to folder…",
                "Save as profile",
                "---",
                "WSL settings…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(matches!(
            action(row(&rows, "New tmux session…")),
            SidebarAction::KeptSessions {
                key,
                ask: KeptAsk::NewSession(SessionServer::Tmux),
            } if key == "wsl:ubuntu"
        ));
        assert!(matches!(
            action(row(&rows, "Move to folder…")),
            SidebarAction::MoveHosts(hosts) if keys(hosts) == ["wsl:ubuntu"]
        ));
        // While it is being started or stopped, neither is asked again.
        assert_eq!(
            disabled(&menu(true)),
            ["Keep running in background", "Stop…"]
        );

        // With sessions, the rows of what keeps them carry the distribution's key.
        let kept = tmux_record("wsl:ubuntu", 2);
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            profile: Some(&ubuntu),
            wsl: true,
            key: "wsl:ubuntu",
            kept: KeptFacts {
                record: Some(&kept),
                link: None,
                connection_kept: false,
            },
            distribution: Some(distribution),
            wsl_host: Some(host),
            ..local_row()
        });
        assert!(matches!(
            action(row(&rows, "New tmux session…")),
            SidebarAction::KeptSessions { key, .. } if key == "wsl:ubuntu"
        ));

        // A stopped one takes no session: it would have to be started for it.
        let stopped = wsl_distribution("Ubuntu", Some(false));
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            profile: Some(&ubuntu),
            wsl: true,
            key: "wsl:ubuntu",
            kept: KeptFacts {
                record: Some(&found),
                link: None,
                connection_kept: false,
            },
            distribution: Some(&stopped),
            wsl_host: Some(host),
            ..local_row()
        });
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "Start in background",
                "Move to folder…",
                "Save as profile",
                "---",
                "WSL settings…",
            ]
        );
    }

    /// The distributions are hosts of the panel: listed with the saved ones, not beneath
    /// "Local terminal", and their menu is that of the shell that enters them.
    #[gpui::test]
    fn wsl_distributions_are_hosts_of_the_panel(cx: &mut TestAppContext) {
        let saved = |id: &str, name: &str, args: &[&str]| LocalShellProfileConfig {
            id: id.into(),
            name: name.into(),
            shell: "wsl.exe".into(),
            args: args.iter().map(|argument| argument.to_string()).collect(),
            ..Default::default()
        };
        let root = saved("root", "Ubuntu as root", &["-d", "Ubuntu", "-u", "root"]);
        let mut h = harness(cx);
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_local_shell_prefs(
                vec![saved("mine", "Ubuntu dev", &["-d", "Ubuntu"]), root.clone()],
                true,
                [(
                    "wsl:debian".to_string(),
                    muxus_store::prefs::state::WslHostPlacement {
                        group: Some("Lab".into()),
                        sort_order: None,
                    },
                )]
                .into_iter()
                .collect(),
                cx,
            );
            sidebar.set_wsl_distributions(
                vec![
                    wsl_distribution("Ubuntu", Some(true)),
                    wsl_distribution("Debian", Some(false)),
                ],
                cx,
            );
        });
        h.redraw();
        let (rows, beneath_local, total) = h.sidebar.read_with(h.cx, |sidebar, _| {
            (
                sidebar
                    .rows
                    .iter()
                    .map(|row| format!("{}{}", "  ".repeat(row.depth), row.node.label()))
                    .collect::<Vec<_>>(),
                sidebar
                    .visible_local_shells()
                    .into_iter()
                    .map(|entry| entry.profile.name)
                    .collect::<Vec<_>>(),
                sidebar.host_total,
            )
        });
        // One nobody has placed yet is listed first; one filed in a folder is in it.
        assert_eq!(
            rows,
            [
                "Ubuntu dev",
                "Lab",
                "  Debian",
                "  gamma",
                "Prod",
                "  alpha",
                "  beta",
                "delta"
            ]
        );
        // The launcher that enters it as another user starts it, and is no row of it.
        assert_eq!(beneath_local, ["Ubuntu as root"]);
        assert_eq!(total, 6);

        // A saved profile stands for its distribution: the menu is that profile's.
        let ubuntu = host_named(&mut h, "Ubuntu dev");
        assert_eq!(ubuntu.key(), "wsl:ubuntu");
        let menu = |h: &mut Harness<'_>, host: ManagedHost| {
            menu_rows(
                h,
                &SidebarMenu::Host {
                    host,
                    position: at(),
                },
            )
        };
        let rows = menu(&mut h, ubuntu.clone());
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "Keep running in background",
                "Stop…",
                "Move to folder…",
                "---",
                "Local shell settings…",
            ]
        );
        // "Open" is the shell itself, whatever new terminals are set to be.
        assert!(matches!(
            action(row(&rows, "Open")),
            SidebarAction::PlainShell(profile) if profile.id == "mine"
        ));
        // One listed automatically can be saved as a profile; stopped, there is nothing
        // of it to stop.
        let debian = host_named(&mut h, "Debian");
        assert_eq!(
            labels(&menu(&mut h, debian)),
            [
                "Open",
                "Start in background",
                "Move to folder…",
                "Save as profile",
                "---",
                "WSL settings…",
            ]
        );
        let rows = menu_rows(
            &mut h,
            &SidebarMenu::LocalShell {
                position: at(),
                profile: Some(root),
                wsl: false,
            },
        );
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "Keep running in background",
                "Stop…",
                "---",
                "Local shell settings…",
            ]
        );

        // While one is being started or stopped, neither is asked of it again.
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_wsl_pending(["ubuntu".to_string()].into(), cx)
        });
        assert_eq!(
            disabled(&menu(&mut h, ubuntu)),
            ["Keep running in background", "Stop…"]
        );
    }

    /// `LocalShellContextMenu.tsx`: Local terminal, and a saved shell profile.
    #[test]
    fn the_menu_of_a_local_shell() {
        let rows = local_shell_menu_rows(&local_row());
        assert_eq!(
            labels(&rows),
            ["New terminal", "---", "Local shell settings…"]
        );
        // Named beside "New Rex session", this one is the ordinary terminal.
        assert!(matches!(
            action(row(&rows, "New terminal")),
            SidebarAction::PlainTerminal(NewOn::Local)
        ));
        assert!(matches!(
            action(row(&rows, "Local shell settings…")),
            SidebarAction::LocalShellSettings { item: None }
        ));

        let tabs = ["tab-1".to_owned(), "tab-2".to_owned()];
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            open_tabs: &tabs,
            ..local_row()
        });
        assert_eq!(
            labels(&rows),
            [
                "New terminal",
                "Close its 2 tabs",
                "---",
                "Local shell settings…",
            ]
        );

        let fish = LocalShellProfileConfig {
            id: "fish".into(),
            name: "fish".into(),
            shell: "/usr/bin/fish".into(),
            ..Default::default()
        };
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            profile: Some(&fish),
            ..local_row()
        });
        assert_eq!(labels(&rows), ["Open", "---", "Local shell settings…"]);
        assert!(matches!(
            action(row(&rows, "Open")),
            SidebarAction::PlainShell(profile) if profile.id == "fish"
        ));
        assert!(matches!(
            action(row(&rows, "Local shell settings…")),
            SidebarAction::LocalShellSettings { item: Some(id) } if id == "fish"
        ));
    }

    /// A WSL distribution can be kept running without a terminal, and stopped with
    /// everything in it.
    #[test]
    fn the_menu_of_a_wsl_distribution() {
        let ubuntu = LocalShellProfileConfig {
            id: "wsl:Ubuntu".into(),
            name: "Ubuntu".into(),
            shell: "wsl.exe".into(),
            args: vec!["-d".into(), "Ubuntu".into()],
            ..Default::default()
        };
        let menu = |running: Option<bool>, kept: Option<bool>, wsl: bool| {
            let distribution = WslDistribution {
                name: "Ubuntu".into(),
                is_default: true,
                running,
                kept,
                sessions: None,
                icon: None,
            };
            local_shell_menu_rows(&LocalShellMenuInput {
                profile: Some(&ubuntu),
                wsl,
                distribution: Some(&distribution),
                ..local_row()
            })
        };
        let rows = menu(Some(true), None, true);
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "Keep running in background",
                "Stop…",
                "Save as profile",
                "---",
                "WSL settings…",
            ]
        );
        assert!(disabled(&rows).is_empty());
        assert!(matches!(
            action(row(&rows, "Keep running in background")),
            SidebarAction::Wsl { name, start: true } if name == "Ubuntu"
        ));
        assert!(matches!(
            action(row(&rows, "Stop…")),
            SidebarAction::Wsl { name, start: false } if name == "Ubuntu"
        ));
        assert!(matches!(
            action(row(&rows, "Save as profile")),
            SidebarAction::SaveWslProfile(profile) if profile.id == "wsl:Ubuntu"
        ));

        // Not running: nothing to stop.
        assert_eq!(
            labels(&menu(Some(false), None, true))[..3],
            ["Open", "Start in background", "Save as profile"]
        );
        // WSL did not say whether it runs.
        assert_eq!(
            labels(&menu(None, None, true))[..3],
            ["Open", "Start in background", "Stop…"]
        );
        // Kept running already.
        assert_eq!(
            labels(&menu(Some(true), Some(true), true))[..3],
            ["Open", "Stop…", "Save as profile"]
        );
        // A saved profile that opens the distribution is a profile already.
        assert_eq!(
            labels(&menu(Some(true), None, false)),
            [
                "Open",
                "Keep running in background",
                "Stop…",
                "---",
                "Local shell settings…",
            ]
        );
    }

    /// This computer's row looks after what tmux keeps here: nothing to connect to, so the
    /// list is only read again (`rexHostMenuItems`, not compact).
    #[test]
    fn this_computers_row_looks_after_its_tmux_sessions() {
        let record = tmux_record("local", 2);
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            kept: KeptFacts {
                record: Some(&record),
                link: None,
                connection_kept: false,
            },
            ..local_row()
        });
        assert_eq!(
            labels(&rows),
            [
                "New terminal",
                "New tmux session…",
                "Refresh its tmux sessions",
                "Hide its tmux sessions",
                "---",
                "Local shell settings…",
            ]
        );
        assert!(matches!(
            action(row(&rows, "Refresh its tmux sessions")),
            SidebarAction::KeptSessions { key, ask: KeptAsk::Refresh } if key == "local"
        ));

        let mut hidden = record.clone();
        hidden.hidden = Some(true);
        let rows = local_shell_menu_rows(&LocalShellMenuInput {
            kept: KeptFacts {
                record: Some(&hidden),
                link: None,
                connection_kept: false,
            },
            ..local_row()
        });
        assert_eq!(
            labels(&rows),
            [
                "New terminal",
                "Show its Rex sessions",
                "---",
                "Local shell settings…",
            ]
        );
        assert!(matches!(
            action(row(&rows, "Show its Rex sessions")),
            SidebarAction::KeptSessions {
                ask: KeptAsk::Hide(false),
                ..
            }
        ));
    }

    /// The menus of the Local terminal row and of the + as the panel opens them.
    #[gpui::test]
    fn the_local_terminal_rows_menu_in_the_panel(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let rows = menu_rows(
            &mut h,
            &SidebarMenu::LocalShell {
                position: at(),
                profile: None,
                wsl: false,
            },
        );
        assert_eq!(
            labels(&rows),
            ["New terminal", "---", "Local shell settings…"]
        );
        let rows = menu_rows(&mut h, &SidebarMenu::Add { position: at() });
        assert_eq!(
            labels(&rows),
            ["Add host…", "Add folder…", "Shared hosts link…"]
        );
        assert!(disabled(&rows).is_empty());
    }

    /// A tab listed beneath its host: shown, or closed.
    #[test]
    fn the_menu_of_a_tab_beneath_a_host() {
        let tab = |status| {
            Arc::new(SessionNode {
                key: "tab:tab-1".into(),
                host_key: "ssh:alpha".into(),
                label: "alpha".into(),
                row: HostSessionRow::Tab {
                    tab_id: "tab-1".into(),
                    title: "alpha".into(),
                    status,
                    cwd: None,
                    failure: None,
                    detaches: false,
                    current: false,
                },
                children: Vec::new(),
            })
        };
        let rows = session_menu_rows(&tab(TabStatus::Connected), (false, false));
        assert_eq!(labels(&rows), ["Show its tab", "Close tab"]);
        assert!(matches!(
            action(row(&rows, "Close tab")),
            SidebarAction::CloseSession(node) if node.key == "tab:tab-1"
        ));
        let rows = session_menu_rows(&tab(TabStatus::Closed), (false, false));
        assert_eq!(labels(&rows), ["Show and reconnect", "Close tab"]);
    }

    /// A session a server keeps and one terminal of it: the rows that ask the server.
    #[test]
    fn the_menu_of_a_kept_session_and_of_one_of_its_terminals() {
        let terminals = json!([
            { "id": "block:a", "label": "shell" },
            { "id": "block:b", "label": "shell" },
        ]);
        let session = |server: &str| -> TmuxSession {
            serde_json::from_value(json!({
                "id": "session:work",
                "label": "work",
                "server": server,
                "windows": [{
                    "id": "window:1",
                    "label": "w",
                    "terminals": terminals,
                    "layout": { "terminal": "block:a" },
                }],
            }))
            .expect("a session")
        };
        let terminal: TmuxPane =
            serde_json::from_value(json!({ "id": "block:a", "label": "shell" }))
                .expect("a terminal");
        let asked = |rows: &[MenuRow], label: &str| match action(row(rows, label)) {
            SidebarAction::KeptRow { node, ask } => {
                assert_eq!(node.host_key, "local");
                *ask
            }
            other => panic!("unexpected {other:?}"),
        };

        let kept = Arc::new(SessionNode {
            key: "session:work".into(),
            host_key: "local".into(),
            label: "work".into(),
            row: HostSessionRow::KeptSession {
                host: ListedHost::local(),
                session: session("rex"),
                terminals: vec![terminal.clone()],
                tab_ids: Vec::new(),
                fallback_tab_ids: Vec::new(),
                live: true,
                current: false,
            },
            children: Vec::new(),
        });
        let rows = session_menu_rows(&kept, (true, false));
        assert_eq!(
            labels(&rows),
            [
                "Open",
                "New terminal",
                "Rename…",
                "---",
                "Move up",
                "Move down",
                "---",
                "Close its tab",
                "End session…",
            ]
        );
        assert_eq!(disabled(&rows), ["Move down", "Close its tab"]);
        assert!(row(&rows, "End session…").destructive);
        assert_eq!(asked(&rows, "New terminal"), KeptRowAsk::NewTerminal);
        assert_eq!(asked(&rows, "Rename…"), KeptRowAsk::Rename);
        assert_eq!(asked(&rows, "End session…"), KeptRowAsk::End);

        let one = |server: &str| {
            Arc::new(SessionNode {
                key: "terminal:block:a".into(),
                host_key: "local".into(),
                label: "shell".into(),
                row: HostSessionRow::KeptTerminal {
                    host: ListedHost::local(),
                    session: session(server),
                    terminal: terminal.clone(),
                    tab_id: None,
                    live: true,
                    current: false,
                },
                children: Vec::new(),
            })
        };
        let rows = session_menu_rows(&one("rex"), (false, false));
        assert_eq!(
            labels(&rows),
            [
                "Attach in a tab",
                "Rename…",
                "Close its tab",
                "---",
                "Close terminal…"
            ]
        );
        assert_eq!(asked(&rows, "Rename…"), KeptRowAsk::Rename);
        assert_eq!(asked(&rows, "Close terminal…"), KeptRowAsk::End);
        assert!(row(&rows, "Close terminal…").destructive);
        // tmux names windows, not the panes that share one.
        let rows = session_menu_rows(&one("tmux"), (false, false));
        assert_eq!(
            labels(&rows),
            ["Attach in a tab", "Close its tab", "---", "Close terminal…"]
        );
    }
}

/// The layouts of 0.18 and what a host lists beneath itself (`useSidebarTree.ts`,
/// `HostViewBar.tsx`, `SessionRow.tsx`).
mod layouts {
    use muxus_app::hosts::RowNode;
    use muxus_app::hosts::sidebar_sessions::SidebarTab;
    use muxus_app::state::tab_state::TabStatus;
    use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView};

    use super::*;
    use crate::ui::sidebar::SidebarFeed;

    fn labels(h: &mut Harness<'_>) -> Vec<String> {
        h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar
                .rows
                .iter()
                .map(|row| row.node.label().to_string())
                .collect()
        })
    }

    fn lay_out(h: &mut Harness<'_>, view: SidebarHostView, grouping: SidebarHostGrouping) {
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_host_layout(view, grouping, cx)
        });
        h.redraw();
    }

    /// A tab of this window on `host_key`.
    fn tab(id: &str, host_key: &str, title: &str) -> SidebarTab {
        SidebarTab {
            id: id.into(),
            host_key: host_key.into(),
            title: title.into(),
            status: TabStatus::Connected,
            cwd: None,
            failure: None,
            kept: None,
        }
    }

    fn feed(h: &mut Harness<'_>, tabs: Vec<SidebarTab>) {
        let active_id = tabs.first().map(|tab| tab.id.clone());
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_feed(
                SidebarFeed {
                    tabs,
                    active_id,
                    ..SidebarFeed::default()
                },
                cx,
            )
        });
        h.redraw();
    }

    #[gpui::test]
    fn the_flat_list_is_one_run_from_a_to_z_or_a_section_for_each_kind(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        lay_out(&mut h, SidebarHostView::List, SidebarHostGrouping::Name);
        // One run of every host has no heading above it.
        assert_eq!(labels(&mut h), ["alpha", "beta", "delta", "gamma"]);
        lay_out(&mut h, SidebarHostView::List, SidebarHostGrouping::Kind);
        assert_eq!(labels(&mut h), ["SSH", "alpha", "beta", "delta", "gamma"]);
        // A heading folds like a folder does.
        let heading = h.key_of("SSH");
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_expanded(&heading, false, cx)
        });
        assert_eq!(labels(&mut h), ["SSH"]);
        // The folder tree is what it was.
        lay_out(&mut h, SidebarHostView::Tree, SidebarHostGrouping::Kind);
        assert_eq!(
            labels(&mut h),
            ["Lab", "gamma", "Prod", "alpha", "beta", "delta"]
        );
    }

    #[gpui::test]
    fn one_folder_at_a_time_steps_in_with_a_click_and_out_with_backspace(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        lay_out(&mut h, SidebarHostView::Scope, SidebarHostGrouping::Recent);
        // The folders of the top, then every host under it.
        assert_eq!(&labels(&mut h)[..2], ["Lab", "Prod"]);
        let prod = h.key_of("Prod");
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.set_expanded(&prod, true, cx));
        h.redraw();
        assert_eq!(labels(&mut h), ["alpha", "beta"]);
        assert!(
            h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.can_scope_up())
        );
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            sidebar.focus_index(0, window, cx)
        });
        h.cx.simulate_keystrokes("backspace");
        h.redraw();
        assert_eq!(&labels(&mut h)[..2], ["Lab", "Prod"]);
        assert!(
            !h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.can_scope_up())
        );
    }

    #[gpui::test]
    fn a_tab_is_listed_beneath_its_host_and_enter_on_it_goes_to_the_tab(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let alpha = h.key_of("alpha");
        feed(&mut h, vec![tab("tab-1", &alpha, "alpha")]);
        let rows = labels(&mut h);
        let at = h.index_of("alpha");
        assert_eq!(rows[at + 1], "alpha", "its tab follows the host");
        let is_session = h.sidebar.read_with(h.cx, |sidebar, _| {
            matches!(sidebar.rows[at + 1].node, RowNode::Session(_))
        });
        assert!(is_session);
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            sidebar.focus_index(at + 1, window, cx)
        });
        h.cx.simulate_keystrokes("enter");
        match h.actions().as_slice() {
            [SidebarAction::OpenSession(node)] => assert_eq!(node.host_key, alpha),
            other => panic!("unexpected {other:?}"),
        }
        // Folded, the host keeps what it lists to itself.
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.set_expanded(&alpha, false, cx));
        h.redraw();
        assert_eq!(labels(&mut h).len(), rows.len() - 1);
        match h.actions().as_slice() {
            [SidebarAction::FoldSessions { key, folded }] => {
                assert_eq!((key, *folded), (&alpha, true));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[gpui::test]
    fn narrowed_to_what_runs_only_the_hosts_with_something_on_them_are_left(
        cx: &mut TestAppContext,
    ) {
        let mut h = harness(cx);
        let gamma = h.key_of("gamma");
        feed(&mut h, vec![tab("tab-1", &gamma, "gamma")]);
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.toggle_active_only(cx));
        h.redraw();
        assert_eq!(labels(&mut h), ["Lab", "gamma", "gamma"]);
        // Hosts keep their place while the list is narrowed.
        assert!(
            !h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.reorder_enabled())
        );
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.toggle_active_only(cx));
        h.redraw();
        assert!(
            h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.reorder_enabled())
        );
    }

    /// A search finds what runs on a host by the name of its tab, and shows it beneath a
    /// host that is folded.
    #[gpui::test]
    fn a_search_finds_a_tab_by_its_title(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        let gamma = h.key_of("gamma");
        feed(&mut h, vec![tab("tab-1", &gamma, "htop on the build box")]);
        h.sidebar
            .update(h.cx, |sidebar, cx| sidebar.set_expanded(&gamma, false, cx));
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            sidebar.set_filter("htop", window, cx)
        });
        h.redraw();
        assert_eq!(labels(&mut h), ["Lab", "gamma", "htop on the build box"]);
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            sidebar.set_filter("", window, cx)
        });
        h.redraw();
        assert_eq!(
            labels(&mut h),
            ["Lab", "gamma", "Prod", "alpha", "beta", "delta"]
        );
    }

    /// Only the tree shows the hosts in their own order: a drop between two rows of the
    /// flat list says nothing.
    #[gpui::test]
    fn the_flat_list_takes_no_drops(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        lay_out(&mut h, SidebarHostView::List, SidebarHostGrouping::Name);
        let from = h.row_point("alpha", 0.5);
        let to = h.row_point("gamma", 0.9);
        h.drag(from, to);
        assert!(h.actions().is_empty());
    }
}

/// What a host's row says and offers of the servers that keep its sessions, the hosts with
/// kept sessions that are not saved, a session dragged among its neighbours, and what a WSL
/// distribution keeps (`RexHostMark.tsx`, `SidebarPinnedRows.tsx`, `SessionRow.tsx`,
/// `LocalShellContextMenu.tsx`).
mod kept {
    use muxus_app::features::tmux::records::{ListedHost, TmuxHostRecord};
    use muxus_app::hosts::RowNode;
    use muxus_app::hosts::sidebar_sessions::{
        KeptLink, KeptLinkReason, KeptLinkState, KeptListing,
    };
    use muxus_app::state::tab_state::Edge;
    use muxus_core::api::WslDistribution;
    use muxus_core::tmux::SessionServer;
    use serde_json::json;

    use super::*;
    use crate::ui::sidebar::{SidebarFeed, UnlistedKept};
    use crate::ui::sidebar_menus::{KeptAsk, MenuCommand, MenuRow, SidebarMenu};

    /// What was last read of a host that keeps these sessions, each with one shell.
    fn record(host: &ListedHost, server: SessionServer, sessions: &[&str]) -> TmuxHostRecord {
        let sessions: Vec<serde_json::Value> = sessions
            .iter()
            .map(|name| {
                json!({
                    "id": format!("session:{name}"),
                    "label": name,
                    "server": server.as_str(),
                    "windows": [{
                        "id": format!("window:{name}"),
                        "label": "w",
                        "terminals": [{ "id": format!("block:{name}"), "label": "shell" }],
                        "layout": { "terminal": format!("block:{name}") },
                    }],
                })
            })
            .collect();
        let mut record: TmuxHostRecord = serde_json::from_value(json!({
            "key": host.key,
            "label": host.label,
            "running": true,
            "seenAt": 1_000,
            "sessions": sessions,
        }))
        .expect("a record");
        record.servers = Some(vec![server]);
        record
    }

    fn listing(host: ListedHost, sessions: &[&str], link: KeptLink) -> KeptListing {
        KeptListing {
            record: record(&host, SessionServer::Rex, sessions),
            host,
            link,
        }
    }

    fn alpha(sessions: &[&str], link: KeptLink) -> KeptListing {
        let host = ListedHost::remote(
            "ssh:alpha",
            "alpha",
            json!({ "kind": "ssh", "target": "alpha" }),
        );
        listing(host, sessions, link)
    }

    fn offline(reason: Option<KeptLinkReason>) -> KeptLink {
        KeptLink {
            state: KeptLinkState::Offline,
            reason,
            problem: None,
        }
    }

    fn feed(h: &mut Harness<'_>, listings: Vec<KeptListing>) {
        feed_with(h, listings, Vec::new());
    }

    fn feed_with(h: &mut Harness<'_>, listings: Vec<KeptListing>, unlisted: Vec<TmuxHostRecord>) {
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_feed(
                SidebarFeed {
                    listings,
                    unlisted: unlisted
                        .into_iter()
                        .map(|record| (record.key.clone(), UnlistedKept { record, link: None }))
                        .collect(),
                    ..SidebarFeed::default()
                },
                cx,
            )
        });
        h.redraw();
    }

    /// A click in the middle of what was painted under `selector`.
    fn click(h: &mut Harness<'_>, selector: &'static str) {
        let bounds =
            h.cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} is not painted"));
        h.cx.simulate_click(bounds.center(), Modifiers::none());
        h.redraw();
    }

    fn labels(rows: &[MenuRow]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                MenuRow::Item(entry) => entry.label.clone(),
                MenuRow::Divider => "---".into(),
                MenuRow::Submenu { label, .. } => (*label).into(),
            })
            .collect()
    }

    fn action<'a>(rows: &'a [MenuRow], label: &str) -> &'a SidebarAction {
        rows.iter()
            .find_map(|row| match row {
                MenuRow::Item(entry) if entry.label == label => match &entry.command {
                    MenuCommand::Emit(SidebarEvent::Action(action)) => Some(action),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or_else(|| panic!("no row {label}"))
    }

    fn menu(h: &mut Harness<'_>, menu: SidebarMenu) -> Vec<MenuRow> {
        h.sidebar
            .read_with(h.cx, |sidebar, cx| sidebar.menu_rows(&menu, cx))
    }

    fn at() -> Point<Pixels> {
        point(px(10.), px(10.))
    }

    /// The mark at the end of a host's row is the way out of the state it names.
    #[gpui::test]
    fn the_mark_of_a_host_asks_what_its_state_calls_for(cx: &mut TestAppContext) {
        const MARK: &str = "kept-host-mark-ssh:alpha";
        let mut h = harness(cx);
        let asked = |h: &mut Harness<'_>| match h.actions().as_slice() {
            [SidebarAction::KeptSessions { key, ask }] => {
                assert_eq!(key, "ssh:alpha");
                *ask
            }
            other => panic!("unexpected {other:?}"),
        };
        // Read as they are: the row says nothing of its server.
        feed(
            &mut h,
            vec![alpha(&["main"], KeptLink::of(KeptLinkState::Live))],
        );
        assert!(h.cx.debug_bounds(MARK).is_none());
        // Its login needs the person: "Sign in" connects.
        feed(
            &mut h,
            vec![alpha(&["main"], offline(Some(KeptLinkReason::Login)))],
        );
        click(&mut h, MARK);
        assert_eq!(asked(&mut h), KeptAsk::Read);
        // Out of reach: "retry" tries again.
        feed(
            &mut h,
            vec![alpha(&["main"], offline(Some(KeptLinkReason::Unreachable)))],
        );
        click(&mut h, MARK);
        assert_eq!(asked(&mut h), KeptAsk::Read);
        // Merely not connected: the small mark reads its sessions.
        feed(&mut h, vec![alpha(&["main"], offline(None))]);
        click(&mut h, MARK);
        assert_eq!(asked(&mut h), KeptAsk::Read);
        // While Muxus connects, the ring stops that.
        feed(
            &mut h,
            vec![alpha(&["main"], KeptLink::of(KeptLinkState::Connecting))],
        );
        click(&mut h, MARK);
        assert_eq!(asked(&mut h), KeptAsk::StopConnecting);
        // A Rex server that does not run is started from the row.
        let mut stopped = alpha(&[], KeptLink::of(KeptLinkState::Live));
        stopped.record.running = false;
        feed(&mut h, vec![stopped]);
        click(&mut h, MARK);
        assert_eq!(asked(&mut h), KeptAsk::StartServer);
        // The click was the mark's own: the row beneath did not open.
        assert!(h.events.borrow().is_empty());
    }

    /// A session is dragged to another place among the sessions of its host, and Alt+Arrow
    /// moves it a place.
    #[gpui::test]
    fn a_session_moves_among_the_sessions_of_its_host(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        feed(
            &mut h,
            vec![alpha(
                &["main", "logs", "notes"],
                KeptLink::of(KeptLinkState::Live),
            )],
        );
        let at = h.index_of("alpha");
        let beneath: Vec<String> = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar.rows[at + 1..at + 4]
                .iter()
                .map(|row| row.node.label().to_string())
                .collect()
        });
        assert_eq!(beneath, ["main", "logs", "notes"]);

        // Onto the lower half of another session: after it.
        let (from, to) = (h.row_point("main", 0.5), h.row_point("notes", 0.8));
        h.drag(from, to);
        match h.actions().as_slice() {
            [
                SidebarAction::PlaceSession {
                    host,
                    session,
                    target,
                    edge,
                },
            ] => {
                assert_eq!(
                    (host.as_str(), session.as_str(), target.as_str(), *edge),
                    ("ssh:alpha", "session:main", "session:notes", Edge::After)
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        // Onto the upper half: before it.
        let (from, to) = (h.row_point("notes", 0.5), h.row_point("logs", 0.2));
        h.drag(from, to);
        match h.actions().as_slice() {
            [
                SidebarAction::PlaceSession {
                    session,
                    target,
                    edge,
                    ..
                },
            ] => {
                assert_eq!(
                    (session.as_str(), target.as_str(), *edge),
                    ("session:notes", "session:logs", Edge::Before)
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        // Dropped on itself it stays, and nothing of the drag is left.
        let (from, to) = (h.row_point("logs", 0.3), h.row_point("logs", 0.7));
        h.drag(from, to);
        assert!(h.actions().is_empty());
        let over = h
            .sidebar
            .read_with(h.cx, |sidebar, _| sidebar.kept.drag.source.is_none());
        assert!(over);

        // Alt+Arrow on the row moves the session one place.
        let logs = h.index_of("logs");
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            sidebar.focus_index(logs, window, cx)
        });
        h.cx.simulate_keystrokes("alt-up");
        match h.actions().as_slice() {
            [SidebarAction::MoveSession { node, up }] => {
                assert_eq!((node.label.as_str(), *up), ("logs", true));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// `SessionRows` of `SidebarPinnedRows.tsx`: the rows beneath a host that is listed above
    /// the tree are no part of the tree, and each is a tab stop of its own. In the client Tab
    /// went from this computer's row to each of its sessions in turn; on one of them Alt+Down
    /// and Alt+Up moved it among the others, and the arrows alone did nothing.
    #[gpui::test]
    fn the_rows_beneath_this_computer_are_tab_stops_of_their_own(cx: &mut TestAppContext) {
        use gpui::{KeyUpEvent, Keystroke};
        use muxus_app::features::environments::model::LOCAL_ENVIRONMENT_KEY;
        use muxus_app::sidebar::row_clicks::SidebarOpenGesture;

        /// The row that has the keys.
        fn keyed(h: &mut Harness<'_>) -> Option<String> {
            h.sidebar.update_in(h.cx, |sidebar, window, _| {
                let rows = sidebar.pinned_focus.borrow();
                rows.iter()
                    .find(|(_, focus)| focus.is_focused(window))
                    .map(|(key, _)| key.clone())
            })
        }
        let here = |sessions: &[&str]| {
            listing(
                ListedHost::local(),
                sessions,
                KeptLink::of(KeptLinkState::Live),
            )
        };
        let mut h = harness(cx);
        feed(&mut h, vec![here(&["main", "logs", "notes"])]);
        let keys: Vec<String> = h.sidebar.read_with(h.cx, |sidebar, _| {
            let local = &sidebar.sessions.by_key[LOCAL_ENVIRONMENT_KEY];
            local.rows.iter().map(|row| row.key.clone()).collect()
        });
        assert_eq!(keys.len(), 3);

        // Tab walks them in the order they are listed, after the search and what is beside
        // it, and leaves them after the last.
        h.sidebar.update_in(h.cx, |sidebar, window, cx| {
            let search = sidebar.search_focus(cx);
            window.focus(&search, cx);
        });
        h.redraw();
        let mut walked = Vec::new();
        for _ in 0..24 {
            h.cx.update(|window, cx| window.focus_next(cx));
            h.redraw();
            match keyed(&mut h) {
                Some(key) => walked.push(key),
                None if walked.is_empty() => {}
                None => break,
            }
        }
        assert_eq!(walked, keys);

        // A press puts the keys on a row. Where hosts open on a double click, it opens
        // nothing.
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.open_gesture = SidebarOpenGesture::DoubleClick;
            cx.notify();
        });
        h.redraw();
        let logs = keys[1].clone();
        click(
            &mut h,
            Box::leak(format!("pinned-row-{logs}").into_boxed_str()),
        );
        assert_eq!(keyed(&mut h), Some(logs.clone()));
        assert!(h.actions().is_empty());

        // Alt+Up and Alt+Down are the row's own.
        for (keys, to) in [("alt-up", true), ("alt-down", false)] {
            h.cx.simulate_keystrokes(keys);
            match h.actions().as_slice() {
                [SidebarAction::MoveSession { node, up }] => {
                    assert_eq!((node.label.as_str(), *up), ("logs", to));
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        // The keys of the tree are not: the row is no part of it.
        h.cx.simulate_keystrokes("down up home delete");
        assert!(h.actions().is_empty());
        assert_eq!(keyed(&mut h), Some(logs.clone()));

        // Enter and Space open it under either gesture: the click a button makes of them.
        for key in ["enter", "space"] {
            h.cx.simulate_keystrokes(key);
            h.cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("a key"),
            });
            h.redraw();
            match h.actions().as_slice() {
                [SidebarAction::OpenSession(node)] => assert_eq!(node.label, "logs"),
                other => panic!("unexpected {other:?} on {key}"),
            }
        }

        // A row that is listed no longer is no tab stop.
        feed(&mut h, vec![here(&["main"])]);
        let left: Vec<String> = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar.pinned_focus.borrow().keys().cloned().collect()
        });
        assert_eq!(left, [keys[0].clone()]);
    }

    /// The controls of the bar and the rows above the tree that are no session's are tab
    /// stops, as the client's are (`HostViewBar.tsx`: raw `ButtonBase`s;
    /// `SidebarPinnedRows.tsx`: `ListItemButton`s). From the search Tab goes over "Add" to
    /// "1 active", the three layouts, "Open the hosts as a tab", "Local terminal" and the
    /// rows beneath it, then to the hosts that are not saved; Enter and Space press what
    /// has the keys under either gesture.
    #[gpui::test]
    fn the_bar_and_the_rows_above_the_tree_are_tab_stops(cx: &mut TestAppContext) {
        use gpui::{KeyUpEvent, Keystroke};
        use muxus_app::sidebar::row_clicks::SidebarOpenGesture;
        use muxus_store::prefs::state::{SidebarHostGrouping, SidebarHostView};

        const KEY: &str = "target:ops@build-01";
        fn keyed(h: &mut Harness<'_>) -> Option<String> {
            h.sidebar
                .update_in(h.cx, |sidebar, window, _| sidebar.stop_with_keys(window))
        }
        /// The stops Tab reaches from the search, in their order.
        fn walk(h: &mut Harness<'_>) -> Vec<String> {
            h.sidebar.update_in(h.cx, |sidebar, window, cx| {
                let search = sidebar.search_focus(cx);
                window.focus(&search, cx);
            });
            h.redraw();
            let mut walked = Vec::new();
            for _ in 0..32 {
                h.cx.update(|window, cx| window.focus_next(cx));
                h.redraw();
                if let Some(name) = keyed(h) {
                    if walked.contains(&name) {
                        break;
                    }
                    walked.push(name);
                }
            }
            walked
        }
        fn tap(h: &mut Harness<'_>, key: &'static str) {
            h.cx.simulate_keystrokes(key);
            h.cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("a key"),
            });
            h.redraw();
        }
        /// Tab until the stop `name` has the keys.
        fn reach(h: &mut Harness<'_>, name: &str) {
            for _ in 0..40 {
                if keyed(h).as_deref() == Some(name) {
                    return;
                }
                h.cx.update(|window, cx| window.focus_next(cx));
                h.redraw();
            }
            panic!("Tab does not reach {name}");
        }

        let mut h = harness(cx);
        let typed = ListedHost::remote(
            KEY,
            "ops@build-01",
            json!({ "kind": "ssh", "target": "ops@build-01" }),
        );
        let unsaved = format!("unsaved-host-{KEY}");
        feed(
            &mut h,
            vec![
                listing(
                    ListedHost::local(),
                    &["main"],
                    KeptLink::of(KeptLinkState::Live),
                ),
                listing(typed, &["build"], KeptLink::of(KeptLinkState::Live)),
            ],
        );
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.open_gesture = SidebarOpenGesture::DoubleClick;
            cx.notify();
        });
        h.redraw();
        assert_eq!(
            walk(&mut h),
            [
                "hosts-active-only",
                "host-view-AccountTreeOutlined",
                "host-view-FormatListBulleted",
                "host-view-KeyboardDoubleArrowRight",
                "local-terminal",
                "unsaved-kept-hosts",
                unsaved.as_str(),
            ]
        );

        // Enter and Space on a row are the click a button makes of them: they open under
        // either gesture.
        reach(&mut h, "local-terminal");
        h.events.borrow_mut().clear();
        for key in ["enter", "space"] {
            tap(&mut h, key);
            let events: Vec<SidebarEvent> = h.events.borrow_mut().drain(..).collect();
            assert!(
                matches!(events.as_slice(), [SidebarEvent::OpenLocalTerminal]),
                "{key}: {events:?}"
            );
        }
        reach(&mut h, &unsaved);
        tap(&mut h, "enter");
        match h.actions().as_slice() {
            [
                SidebarAction::OpenTypedHost {
                    target,
                    new_session,
                },
            ] => {
                assert_eq!((target.as_str(), *new_session), ("ops@build-01", false));
            }
            other => panic!("unexpected {other:?}"),
        }
        // Shift+Enter opens another session there (`onShiftEnter`).
        h.cx.simulate_keystrokes("shift-enter");
        match h.actions().as_slice() {
            [
                SidebarAction::OpenTypedHost {
                    target,
                    new_session,
                },
            ] => {
                assert_eq!((target.as_str(), *new_session), ("ops@build-01", true));
            }
            other => panic!("unexpected {other:?}"),
        }
        // The group folds under the keys, and Tab finds its hosts no more.
        reach(&mut h, "unsaved-kept-hosts");
        tap(&mut h, "space");
        h.redraw();
        let walked = walk(&mut h);
        assert!(!walked.contains(&unsaved), "{walked:?}");

        // "1 active" narrows the list and widens it again, the keys staying with it.
        reach(&mut h, "hosts-active-only");
        tap(&mut h, "enter");
        assert!(h.sidebar.read_with(h.cx, |sidebar, _| sidebar.active_only));
        tap(&mut h, "space");
        assert!(!h.sidebar.read_with(h.cx, |sidebar, _| sidebar.active_only));
        assert_eq!(keyed(&mut h).as_deref(), Some("hosts-active-only"));

        // The flat list: what it is grouped by is three stops ahead of the others.
        reach(&mut h, "host-view-FormatListBulleted");
        tap(&mut h, "enter");
        assert_eq!(
            h.sidebar.read_with(h.cx, |sidebar, _| sidebar.host_view),
            SidebarHostView::List
        );
        let walked = walk(&mut h);
        assert_eq!(
            walked[..3],
            [
                "host-grouping-Recent",
                "host-grouping-A–Z",
                "host-grouping-Kind"
            ]
        );
        reach(&mut h, "host-grouping-Kind");
        tap(&mut h, "enter");
        assert_eq!(
            h.sidebar
                .read_with(h.cx, |sidebar, _| sidebar.host_grouping),
            SidebarHostGrouping::Kind
        );

        // One folder at a time: the way back begins with "All hosts".
        reach(&mut h, "host-view-KeyboardDoubleArrowRight");
        tap(&mut h, "enter");
        let walked = walk(&mut h);
        assert_eq!(walked[0], "host-scope-");
        // What is drawn no longer is no stop.
        assert!(
            !walked.iter().any(|name| name.starts_with("host-grouping-")),
            "{walked:?}"
        );
    }

    /// A destination that was only typed is listed above the tree with what it keeps,
    /// where it is saved as a host, and has a menu of its own.
    #[gpui::test]
    fn a_host_that_is_not_saved_has_a_row_and_a_menu_of_its_own(cx: &mut TestAppContext) {
        const KEY: &str = "target:ops@build-01";
        let typed = |link: KeptLink| {
            let host = ListedHost::remote(
                KEY,
                "ops@build-01",
                json!({ "kind": "ssh", "target": "ops@build-01" }),
            );
            listing(host, &["main"], link)
        };
        let mut h = harness(cx);
        feed(&mut h, vec![typed(KeptLink::of(KeptLinkState::Live))]);
        let unsaved: Vec<String> = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar
                .unsaved_hosts()
                .iter()
                .map(|(key, ..)| (*key).clone())
                .collect()
        });
        assert_eq!(unsaved, [KEY]);
        // It is no row of the tree.
        let in_tree = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar.rows.iter().any(|row| row.key == KEY)
        });
        assert!(!in_tree);

        // "Save as host" opens the editor for it.
        click(&mut h, "kept-host-mark-save-target:ops@build-01");
        match h.actions().as_slice() {
            [SidebarAction::SaveKeptHost { key }] => assert_eq!(key, KEY),
            other => panic!("unexpected {other:?}"),
        }
        // Beside a mark that is spelled out there is no room for it: the mark has the row.
        feed(&mut h, vec![typed(offline(Some(KeptLinkReason::Login)))]);
        assert!(
            h.cx.debug_bounds("kept-host-mark-save-target:ops@build-01")
                .is_none()
        );
        click(&mut h, "kept-host-mark-target:ops@build-01");
        match h.actions().as_slice() {
            [SidebarAction::KeptSessions { key, ask }] => {
                assert_eq!((key.as_str(), *ask), (KEY, KeptAsk::Read));
            }
            other => panic!("unexpected {other:?}"),
        }

        // Its menu: what its server takes, its tabs, saving it, and taking it out.
        let rows = menu(
            &mut h,
            SidebarMenu::KeptHost {
                key: KEY.into(),
                position: at(),
            },
        );
        assert_eq!(
            labels(&rows),
            [
                "New Rex session…",
                "Sign in for its Rex sessions…",
                "Monitor Rex in the background",
                "Close its tab",
                "---",
                "Save as host…",
                "Show in Workloads",
                "Remove from the sidebar",
            ]
        );
        assert!(matches!(
            action(&rows, "Save as host…"),
            SidebarAction::SaveKeptHost { key } if key == KEY
        ));
        assert!(matches!(
            action(&rows, "Show in Workloads"),
            SidebarAction::ShowKeptHost { key } if key == KEY
        ));
        assert!(matches!(
            action(&rows, "Remove from the sidebar"),
            SidebarAction::KeptSessions { key, ask: KeptAsk::Hide(true) } if key == KEY
        ));
        // Nothing is open to it: there is no tab to close.
        let disabled: Vec<&str> = rows
            .iter()
            .filter_map(|row| match row {
                MenuRow::Item(entry) if entry.disabled => Some(entry.label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(disabled, ["Close its tab"]);
    }

    fn ubuntu() -> ListedHost {
        ListedHost {
            key: "wsl:ubuntu".into(),
            label: "Ubuntu".into(),
            system_open_ssh: false,
            rest: json!({ "wsl": "Ubuntu" })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        }
    }

    /// A WSL distribution is a host of the panel: what Rex and tmux keep in it is listed
    /// beneath its row, and its menu starts a first session or puts hidden sessions back.
    #[gpui::test]
    fn what_a_wsl_distribution_keeps_is_listed_beneath_it(cx: &mut TestAppContext) {
        let mut h = harness(cx);
        h.sidebar.update(h.cx, |sidebar, cx| {
            sidebar.set_local_shell_prefs(Vec::new(), true, Default::default(), cx);
            sidebar.set_wsl_distributions(
                vec![WslDistribution {
                    name: "Ubuntu".into(),
                    is_default: false,
                    running: Some(true),
                    kept: None,
                    sessions: None,
                    icon: None,
                }],
                cx,
            );
        });
        h.redraw();
        let host = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar
                .all_hosts()
                .into_iter()
                .find(|host| host.key() == "wsl:ubuntu")
                .expect("the distribution is a host")
        });
        let shell_menu = |h: &mut Harness<'_>| {
            menu(
                h,
                SidebarMenu::Host {
                    host: host.clone(),
                    position: at(),
                },
            )
        };

        // Nothing was read of it yet: its menu is the shell's.
        assert_eq!(
            labels(&shell_menu(&mut h)),
            [
                "Open",
                "Keep running in background",
                "Stop…",
                "Move to folder…",
                "Save as profile",
                "---",
                "WSL settings…",
            ]
        );

        // Its sessions were taken out of the sidebar by hand: nothing is listed beneath it,
        // and its menu puts them back.
        let mut hidden = record(&ubuntu(), SessionServer::Rex, &["build"]);
        hidden.hidden = Some(true);
        feed_with(&mut h, Vec::new(), vec![hidden.clone()]);
        let rows = shell_menu(&mut h);
        assert_eq!(labels(&rows)[..2], ["Open", "Show its Rex sessions"]);
        assert!(matches!(
            action(&rows, "Show its Rex sessions"),
            SidebarAction::KeptSessions { key, ask: KeptAsk::Hide(false) } if key == "wsl:ubuntu"
        ));
        // Only tmux was found in it, and it keeps nothing: there is nothing to list, and it
        // takes a first session.
        let mut tmux_only = record(&ubuntu(), SessionServer::Tmux, &[]);
        tmux_only.running = false;
        feed_with(&mut h, Vec::new(), vec![tmux_only]);
        let rows = shell_menu(&mut h);
        assert_eq!(labels(&rows)[..2], ["Open", "New tmux session…"]);
        assert!(matches!(
            action(&rows, "New tmux session…"),
            SidebarAction::KeptSessions {
                key,
                ask: KeptAsk::NewSession(SessionServer::Tmux),
            } if key == "wsl:ubuntu"
        ));

        // What it keeps is listed beneath its row, under its own key.
        let kept = KeptListing {
            record: {
                let mut record = record(&ubuntu(), SessionServer::Rex, &["build", "notes"]);
                record.servers = Some(vec![SessionServer::Rex, SessionServer::Tmux]);
                record
            },
            host: ubuntu(),
            link: KeptLink::of(KeptLinkState::Live),
        };
        feed(&mut h, vec![kept]);
        let at_row = h.index_of("Ubuntu");
        let beneath: Vec<(String, String)> = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar.rows[at_row + 1..]
                .iter()
                .map_while(|row| match &row.node {
                    RowNode::Session(node) => Some((node.host_key.clone(), node.label.clone())),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(
            beneath,
            [
                ("wsl:ubuntu".to_owned(), "build".to_owned()),
                ("wsl:ubuntu".to_owned(), "notes".to_owned()),
            ]
        );
        let listed_here = h.sidebar.read_with(h.cx, |sidebar, _| {
            sidebar
                .sessions
                .by_key
                .get("wsl:ubuntu")
                .is_some_and(|sessions| sessions.rows.len() == 2)
                && !sessions_of_this_computer(sidebar)
        });
        assert!(listed_here, "not with this computer's own sessions");
        // With sessions listed, the menu carries the rows of what keeps them.
        let rows = shell_menu(&mut h);
        assert_eq!(
            labels(&rows)[..5],
            [
                "Open",
                "New Rex session…",
                "New tmux session…",
                "Refresh its Rex sessions",
                "Hide its Rex sessions",
            ]
        );
        for (label, server) in [
            ("New Rex session…", SessionServer::Rex),
            ("New tmux session…", SessionServer::Tmux),
        ] {
            assert!(matches!(
                action(&rows, label),
                SidebarAction::KeptSessions { key, ask: KeptAsk::NewSession(asked) }
                    if key == "wsl:ubuntu" && *asked == server
            ));
        }
        // "Open" is the distribution's own shell, whatever new terminals are set to be.
        assert!(matches!(
            action(&rows, "Open"),
            SidebarAction::PlainShell(profile) if profile.id == "wsl:Ubuntu"
        ));
    }

    /// Whether anything is listed with this computer's own row.
    fn sessions_of_this_computer(sidebar: &SessionSidebar) -> bool {
        sidebar
            .sessions
            .by_key
            .get(muxus_app::features::environments::model::LOCAL_ENVIRONMENT_KEY)
            .is_some_and(|sessions| !sessions.rows.is_empty())
    }
}
