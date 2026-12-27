//! The views other packages bring to the window (`ui::panels`): Workloads, Port forwarding
//! and Source control in the sidebar's panel under its title row, and as the tools of panes.

// The fixture of the window's tests (`ui/shell_tests.rs` brings it in the same way): a
// second module of one file, which the tests of a file of their own cannot avoid.
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/it/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use muxus_app::data_source::BackendSource;
use muxus_app::features::environments::panel::PanelPlacement;
use muxus_app::features::forwarding::panel::ForwardingPanel;
use muxus_app::features::launcher::catalog::LauncherAction;
use muxus_app::features::launcher::view::LauncherEvent;
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::features::source_control::hub::{PrefsChange, SourceControlEvent};
use muxus_app::model::SessionProfile;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_app::state::pane_actions;
use muxus_app::state::sidebar_rail::RailItemId;
use muxus_app::state::tabs::{TabPatch, TabStatus};
use muxus_app::state::ui::SidebarView;
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
use muxus_core::api::{ForwardType, TunnelInput, TunnelRecord, TunnelSshOptions};
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitRepository, SourceControlStatusResponse,
};
use muxus_ui::gpui_kit::{Bounds, Pixels, px, size};
use muxus_ui::theme::Status;
use support::{Fixture, allow_backend_threads, wait_until};

use crate::ui::prompts::{PromptAnswer, SessionPrompt};
use crate::ui::shell::AppShell;

/// A main window on the fixture's backend, as `ui::run` opens one.
fn main_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    allow_backend_threads(cx);
    let backend = fx.backend.clone();
    cx.update(|cx| {
        muxus_ui::init(muxus_ui::theme::Mode::Light, cx);
        SettingsPrefs::init(backend.clone(), Default::default(), cx);
        crate::ui::features::install(&backend, cx);
    });
    let backend = fx.backend.clone();
    cx.add_window(move |window, cx| {
        let mut shell = AppShell::new(
            Arc::new(BackendSource::new(backend)),
            muxus_app::model::Catalog::default(),
            FolderPrefs::default(),
            Default::default(),
            window,
            cx,
        );
        shell.install_window_features(None, window, cx);
        shell
    })
}

/// Two frames: one lays the window out, the next is drawn with what the first measured.
fn frames(window: &WindowHandle<AppShell>, cx: &mut TestAppContext) {
    for _ in 0..2 {
        window.update(cx, |_, window, _| window.refresh()).unwrap();
        cx.run_until_parked();
    }
}

/// A window of 1200 by 800 with nothing open.
fn panels_window(fx: &Fixture, cx: &mut TestAppContext) -> WindowHandle<AppShell> {
    let window = main_window(fx, cx);
    cx.simulate_window_resize(window.into(), size(px(1200.), px(800.)));
    frames(&window, cx);
    window
}

/// Click the rail's item of a view.
fn click_rail(window: &WindowHandle<AppShell>, view: SidebarView, cx: &mut TestAppContext) {
    let at = window
        .update(cx, |shell, _, _| {
            shell
                .rail
                .item_bounds(RailItemId::View(view))
                .expect("the item is drawn")
                .center()
        })
        .unwrap();
    VisualTestContext::from_window((*window).into(), cx).simulate_click(at, Modifiers::none());
    frames(window, cx);
}

/// Where the element named `selector` was painted in the last frame, if it was.
fn painted(
    window: &WindowHandle<AppShell>,
    selector: impl Into<String>,
    cx: &mut TestAppContext,
) -> Option<Bounds<Pixels>> {
    let selector: &'static str = Box::leak(selector.into().into_boxed_str());
    VisualTestContext::from_window((*window).into(), cx).debug_bounds(selector)
}

/// Change the window's tabs and draw them.
fn change<T>(
    window: &WindowHandle<AppShell>,
    cx: &mut TestAppContext,
    change: impl FnOnce(&mut AppShell) -> T,
) -> T {
    let result = window
        .update(cx, |shell, _, cx| {
            let result = change(shell);
            shell.tabs_changed(cx);
            result
        })
        .unwrap();
    frames(window, cx);
    result
}

/// A tab of the host "box" that does not connect, so that no test waits for a session.
fn idle_tab(window: &WindowHandle<AppShell>, title: &str, cx: &mut TestAppContext) -> String {
    change(window, cx, |shell| {
        let id = shell.tabs.open(muxus_app::model::ssh_profile("box"), title);
        if let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.connect_on_mount = false;
        }
        id
    })
}

/// A tool of `profile` in a tab of its own, which dials nothing: the tests say what it is
/// connected over.
fn tool_tab(
    window: &WindowHandle<AppShell>,
    profile: SessionProfile,
    tool: PaneTool,
    cx: &mut TestAppContext,
) -> String {
    change(window, cx, |shell| {
        let id = pane_actions::open_tool(&mut shell.tabs, &profile, tool, "tool", None, None, None)
            .expect("the tool's tab");
        if matches!(profile, SessionProfile::Ssh(_))
            && let Some(tab) = shell.tabs.tabs.iter_mut().find(|tab| tab.id == id)
        {
            tab.connect_on_mount = false;
        }
        id
    })
}

/// A tab's session as it is on `conn_id`, or without a connection.
fn on_connection(
    window: &WindowHandle<AppShell>,
    tab: &str,
    conn_id: Option<&str>,
    cx: &mut TestAppContext,
) {
    change(window, cx, |shell| {
        shell.tabs.update(
            tab,
            TabPatch {
                status: Some(if conn_id.is_some() {
                    TabStatus::Connected
                } else {
                    TabStatus::Closed
                }),
                conn_id: Some(conn_id.map(str::to_owned)),
                ..Default::default()
            },
        );
    });
}

/// `layout/Sidebar.tsx`: Workloads, Port forwarding and Source control open under the
/// title row every panel has (`PanelHeader`), which the views do not draw themselves.
/// Workloads and Port forwarding are in the panel only while in front; Source control
/// stays once it was shown.
#[gpui::test]
fn the_views_of_other_packages_open_under_the_panels_title_row(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    // The hosts have a row of their own kind.
    assert_eq!(painted(&window, "panel-title-row", cx), None);
    let made = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                (
                    shell.environments_view(cx).is_some(),
                    shell.features.forwarding.is_some(),
                    shell.source_control_view().is_some(),
                )
            })
            .unwrap()
    };
    assert_eq!(made(cx), (false, false, false));
    // How wide the panel is with a view in front.
    let width = |view: SidebarView, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| match view {
                SidebarView::Environments => shell.prefs.environments_panel_width,
                _ => shell.prefs.sidebar_width,
            })
            .unwrap() as f32
    };
    for (view, views) in [
        (SidebarView::Environments, (true, false, false)),
        (SidebarView::Forwarding, (true, true, false)),
        (SidebarView::SourceControl, (true, true, true)),
    ] {
        click_rail(&window, view, cx);
        assert_eq!(made(cx), views, "{view:?}");
        let row = painted(&window, "panel-title-row", cx).expect("the title row");
        assert_eq!(row.size.height, px(38.), "{view:?}");
        // The row spans the card, which is the panel without its grip and its borders.
        let panel = px(width(view, cx));
        assert!(row.size.width <= panel, "{view:?}: {row:?}");
        assert!(row.size.width >= panel - px(16.), "{view:?}: {row:?}");
    }
    let (title, placement) = window
        .update(cx, |shell, _, cx| {
            let view = shell.environments_view(cx).unwrap();
            let view = view.read(cx);
            (view.title(cx), view.placement().clone())
        })
        .unwrap();
    assert_eq!(title, "Workloads");
    assert_eq!(placement, PanelPlacement::Sidebar);
    // Behind the hosts no title row is drawn, and Source control is kept.
    click_rail(&window, SidebarView::Hosts, cx);
    assert_eq!(painted(&window, "panel-title-row", cx), None);
    assert!(made(cx).2);
    // "Open source control" of the quick launcher brings the same view back.
    window
        .update(cx, |shell, window, cx| {
            let action = LauncherEvent::Action(LauncherAction::SourceControl);
            shell.on_launcher_event(&action, window, cx);
        })
        .unwrap();
    frames(&window, cx);
    let front = window
        .update(cx, |shell, _, _| {
            (shell.sidebar_view(), shell.rail.sidebar.sidebar_panel_open)
        })
        .unwrap();
    assert_eq!(front, (SidebarView::SourceControl, true));
    assert!(painted(&window, "panel-title-row", cx).is_some());
}

/// `EnvironmentsPanel`: Workloads filling the window goes back beside the panes when
/// another tab comes to the front, so that the tab the user asked for is seen.
#[gpui::test]
fn workloads_gives_the_window_back_when_another_tab_comes_to_the_front(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    let a = idle_tab(&window, "a", cx);
    let b = idle_tab(&window, "b", cx);
    click_rail(&window, SidebarView::Environments, cx);
    let full = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.sidebar_full())
            .unwrap()
    };
    window
        .update(cx, |shell, _, cx| shell.set_sidebar_full(true, cx))
        .unwrap();
    frames(&window, cx);
    assert!(full(cx));
    // Drawn again with the same tab in front, it stays.
    frames(&window, cx);
    assert!(full(cx));
    let front = window
        .update(cx, |shell, _, _| shell.tabs.active_id.clone())
        .unwrap();
    let other = if front.as_deref() == Some(a.as_str()) {
        b
    } else {
        a
    };
    change(&window, cx, |shell| shell.tabs.activate(&other));
    assert!(!full(cx));
    // The view itself stays in front.
    let view = window
        .update(cx, |shell, _, _| shell.sidebar_view())
        .unwrap();
    assert_eq!(view, SidebarView::Environments);
}

/// `useForwardingRefresh`: the forwarding panels, the sidebar's and a tool pane's, read
/// their lists again whenever a tab of the window connects or its connection ends.
#[gpui::test]
fn the_forwarding_panels_read_again_when_a_connection_comes_or_goes(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    let tab = idle_tab(&window, "a", cx);
    let ports = tool_tab(
        &window,
        muxus_app::model::ssh_profile("box"),
        PaneTool::Ports,
        cx,
    );
    on_connection(&window, &ports, Some(&fx.conn_id), cx);
    click_rail(&window, SidebarView::Forwarding, cx);
    let panels = window
        .update(cx, |shell, _, _| {
            [
                shell.features.forwarding.clone().expect("the sidebar's"),
                shell.ports_pane(&ports).expect("the pane's"),
            ]
        })
        .unwrap();
    // Cut off from the backend, a panel lists only what it reads when it is told to.
    let forget = |panels: &[Entity<ForwardingPanel>; 2], cx: &mut TestAppContext| {
        cx.update(|cx| {
            for panel in panels {
                panel.update(cx, |panel, cx| {
                    panel.set_lists(Vec::new(), Vec::new(), Vec::new(), cx)
                });
            }
        });
    };
    let listed = |panels: &[Entity<ForwardingPanel>; 2], cx: &mut TestAppContext| {
        cx.update(|cx| {
            panels
                .iter()
                .all(|panel| !panel.read(cx).connections().is_empty())
        })
    };
    // Reads that were on their way when the panels were made land first.
    support::settle(cx, Duration::from_millis(300));
    forget(&panels, cx);
    frames(&window, cx);
    support::settle(cx, Duration::from_millis(200));
    assert!(!listed(&panels, cx), "nothing changed, nothing is read");
    // A tab connects.
    on_connection(&window, &tab, Some("conn-of-a"), cx);
    wait_until(
        cx,
        Duration::from_secs(10),
        "the lists after a connect",
        |cx| listed(&panels, cx),
    );
    // Its connection ends.
    support::settle(cx, Duration::from_millis(200));
    forget(&panels, cx);
    on_connection(&window, &tab, None, cx);
    wait_until(
        cx,
        Duration::from_secs(10),
        "the lists after an end",
        |cx| listed(&panels, cx),
    );
}

/// `ToolPane.tsx`: the tools of other packages are views made once for their tab and
/// kept. Under a heading their buttons are the heading's (`PanelActionsSlotContext`);
/// alone under its tab a pane has no heading, and the tool has its title row. Port
/// forwarding of one connection has no title row at all.
#[gpui::test]
fn a_tool_is_made_once_for_its_tab_and_has_a_title_row_where_no_heading_is(
    cx: &mut TestAppContext,
) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    let a = idle_tab(&window, "a", cx);
    let local = muxus_app::model::local_profile;
    let rows = |tab: &str, cx: &mut TestAppContext| {
        (
            painted(&window, format!("tool-title-row-{tab}"), cx).is_some(),
            painted(&window, format!("pane-heading-{tab}"), cx).is_some(),
        )
    };
    // Workloads of this computer, alone under its tab.
    let workloads = tool_tab(&window, local(), PaneTool::Workloads, cx);
    frames(&window, cx);
    let view = window
        .update(cx, |shell, _, _| shell.workloads_pane(&workloads))
        .unwrap()
        .expect("the workloads view");
    assert_eq!(rows(&workloads, cx), (true, false));
    let (title, placement) = cx.update(|cx| {
        let view = view.read(cx);
        (view.title(cx), view.placement().clone())
    });
    assert!(title.starts_with("Workloads · "), "{title}");
    assert!(matches!(placement, PanelPlacement::Pane { .. }));
    // Beside another pane it is under a heading, which has its button.
    change(&window, cx, |shell| {
        shell
            .tabs
            .show_beside(&workloads, PaneDirection::Right, Some(&a), None);
    });
    assert_eq!(rows(&workloads, cx), (false, true));
    assert!(painted(&window, format!("pane-actions-{workloads}"), cx).is_some());
    let again = window
        .update(cx, |shell, _, _| shell.workloads_pane(&workloads))
        .unwrap();
    assert_eq!(again, Some(view), "the view is kept");
    // Source control of a local session.
    let git = tool_tab(&window, local(), PaneTool::Git, cx);
    frames(&window, cx);
    let view = window
        .update(cx, |shell, _, _| shell.git_pane(&git))
        .unwrap()
        .expect("the source control view");
    assert_eq!(rows(&git, cx), (true, false));
    change(&window, cx, |shell| {
        shell.tabs.activate(&a);
        shell.tabs.activate(&git);
    });
    let again = window
        .update(cx, |shell, _, _| shell.git_pane(&git))
        .unwrap();
    assert_eq!(again, Some(view), "the view is kept");
    // Port forwarding waits for its tab's connection, shows that connection's forwards,
    // and follows the tab to the next one.
    let ports = tool_tab(
        &window,
        muxus_app::model::ssh_profile("box"),
        PaneTool::Ports,
        cx,
    );
    let pane = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.ports_pane(&ports).map(|panel| {
                    let connection = panel.read(cx).connection().map(str::to_owned);
                    (panel, connection)
                })
            })
            .unwrap()
    };
    assert_eq!(pane(cx), None);
    on_connection(&window, &ports, Some("conn-1"), cx);
    let (panel, connection) = pane(cx).expect("the forwarding panel");
    assert_eq!(connection.as_deref(), Some("conn-1"));
    assert_eq!(rows(&ports, cx), (false, false));
    on_connection(&window, &ports, None, cx);
    assert_eq!(pane(cx), Some((panel.clone(), Some("conn-1".into()))));
    on_connection(&window, &ports, Some("conn-2"), cx);
    assert_eq!(pane(cx), Some((panel, Some("conn-2".into()))));
    // A closed tab takes its view with it.
    change(&window, cx, |shell| {
        shell.tabs.close(&ports);
        shell.tabs.close(&git);
        shell.tabs.close(&workloads);
    });
    let left = window
        .update(cx, |shell, _, _| {
            (
                shell.ports_pane(&ports).is_some(),
                shell.git_pane(&git).is_some(),
                shell.workloads_pane(&workloads).is_some(),
            )
        })
        .unwrap();
    assert_eq!(left, (false, false, false));
}

/// `useSourceControlCount` and what the hub asks of its window: the hub follows the tab
/// in front, its changed files are the rail's count, a file it opens goes to the session's
/// editor with the session in front, and its choices are written to the preferences.
#[gpui::test]
fn source_control_follows_the_front_tab_and_asks_the_window(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    // The hub shows what it is given: nothing is asked of a host.
    let hub = window
        .update(cx, |shell, _, cx| {
            let hub = shell.source_control_hub(cx).expect("the window's hub");
            hub.update(cx, |hub, _| hub.freeze());
            hub
        })
        .unwrap();
    let other = idle_tab(&window, "other", cx);
    let tab = idle_tab(&window, "session", cx);
    change(&window, cx, |shell| {
        for (id, folder) in [(&other, "/srv/other"), (&tab, "/srv/app")] {
            shell.tabs.update(
                id,
                TabPatch {
                    status: Some(TabStatus::Connected),
                    conn_id: Some(Some(fx.conn_id.clone())),
                    terminal_cwd: Some(Some(folder.into())),
                    ..Default::default()
                },
            );
        }
        shell.tabs.activate(&tab);
    });
    // The hosts are read before a host's own choice is known.
    wait_until(cx, Duration::from_secs(10), "the session's scope", |cx| {
        frames(&window, cx);
        cx.update(|cx| {
            let hub = hub.read(cx);
            hub.followed() == Some(tab.as_str()) && hub.scope_view(Some(&tab)).readable
        })
    });
    cx.update(|cx| {
        hub.update(cx, |hub, cx| {
            let scope = hub.scope_view(Some(&tab)).scope.expect("the scope");
            let change = |path: &str, area| GitFileChange::new(path, area, GitChangeKind::Modified);
            let repository = GitRepository {
                root: "/srv/app".into(),
                folders: vec!["/srv/app".into()],
                changes: vec![
                    change("a.txt", GitChangeArea::Staged),
                    change("b.txt", GitChangeArea::Unstaged),
                ],
                ..GitRepository::default()
            };
            hub.show_reading(
                &scope,
                SourceControlStatusResponse::Ok {
                    git_version: Some("2.43.0".into()),
                    repositories: vec![repository],
                    problems: Vec::new(),
                },
                cx,
            );
        })
    });
    frames(&window, cx);
    let count = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| shell.source_control_count())
            .unwrap()
    };
    assert_eq!(count(cx), 2);
    // The session of another folder in front: nothing is known of it, nothing is counted.
    change(&window, cx, |shell| shell.tabs.activate(&other));
    assert_eq!(count(cx), 0);
    // A file the view opens: in the session's editor, with the session in front.
    cx.update(|cx| {
        hub.update(cx, |_, cx| {
            cx.emit(SourceControlEvent::OpenEditor {
                tab_id: tab.clone(),
                path: "/srv/app/a.txt".into(),
                preview: false,
            })
        })
    });
    frames(&window, cx);
    let (front, files) = window
        .update(cx, |shell, _, _| {
            (
                shell.tabs.active_id.clone(),
                shell.tabs.tab(&tab).unwrap().editor_paths.clone(),
            )
        })
        .unwrap();
    assert_eq!(front.as_deref(), Some(tab.as_str()));
    assert_eq!(files, ["/srv/app/a.txt"]);
    assert_eq!(count(cx), 2);
    // Its choices are the window's preferences.
    let remote = window
        .update(cx, |shell, _, _| shell.prefs.source_control_remote)
        .unwrap();
    cx.update(|cx| {
        hub.update(cx, |_, cx| {
            cx.emit(SourceControlEvent::Prefs(PrefsChange {
                off_hosts: None,
                remote: Some(!remote),
            }))
        })
    });
    frames(&window, cx);
    let (now, input) = window
        .update(cx, |shell, _, cx| {
            (
                shell.prefs.source_control_remote,
                hub.read(cx).input().remote,
            )
        })
        .unwrap();
    assert_eq!((now, input), (!remote, !remote));
}

/// `toggleTunnel` of the quick launcher: a sign-in the person gave up on says nothing; a
/// tunnel that could not start says why.
#[gpui::test]
fn a_tunnel_of_the_launcher_says_nothing_when_its_sign_in_was_cancelled(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    let window = panels_window(&fx, cx);
    let tunnel = |port: u16| -> TunnelRecord {
        let free = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        fx.runtime
            .block_on(fx.backend.save_tunnel(TunnelInput {
                id: None,
                name: Some(format!("to {port}")),
                target: "127.0.0.1".into(),
                ssh_options: Some(TunnelSshOptions {
                    // Not the fixture's own user, whose connection a tunnel would share.
                    user: Some("someone".into()),
                    port: Some(port),
                    password_only: Some(true),
                    ..Default::default()
                }),
                kind: ForwardType::Dynamic,
                bind_port: free,
                target_host: None,
                target_port: None,
                auto_start: None,
                auto_reconnect: None,
            }))
            .unwrap()
    };
    let toast = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, _| {
                shell.toast.as_ref().map(|toast| toast.status)
            })
            .unwrap()
    };
    // The password is asked for, and the question dismissed.
    let asked = tunnel(fx.server.port());
    window
        .update(cx, |shell, _, cx| shell.start_tunnel(asked, cx))
        .unwrap();
    let mut dismissed = false;
    wait_until(
        cx,
        Duration::from_secs(30),
        "the sign-in to be dismissed",
        |cx| {
            cx.executor().advance_clock(Duration::from_millis(10));
            cx.run_until_parked();
            window
                .update(cx, |shell, window, cx| {
                    window.refresh();
                    let answer = match shell.prompts.first().map(|(_, prompt)| prompt) {
                        Some(SessionPrompt::HostKey(_)) => Some(PromptAnswer::HostKey(true)),
                        Some(SessionPrompt::Auth(_)) => {
                            dismissed = true;
                            Some(PromptAnswer::Auth(None))
                        }
                        _ => None,
                    };
                    if let Some(answer) = answer {
                        shell.sync_prompt_dialog(window, cx);
                        if let Some((dialog, _)) = shell.prompt_dialog.as_ref() {
                            dialog.clone().update(cx, |_, cx| cx.emit(answer));
                        }
                        return false;
                    }
                    dismissed && shell.prompts.is_empty()
                })
                .unwrap()
        },
    );
    support::settle(cx, Duration::from_millis(500));
    assert_eq!(toast(cx), None);
    // Nothing listens on the port this one dials.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let failing = tunnel(closed);
    window
        .update(cx, |shell, _, cx| shell.start_tunnel(failing, cx))
        .unwrap();
    wait_until(cx, Duration::from_secs(30), "the failure's toast", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        toast(cx).is_some()
    });
    assert_eq!(toast(cx), Some(Status::Error));
}
