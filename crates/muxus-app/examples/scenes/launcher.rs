//! The quick launcher on the documentation's demo sandbox, in the state of
//! the `quick-launcher` screenshot (`hack/capture.mjs`): web-01 connected
//! and in its home folder, its containers read, "web" typed, and the sessions
//! the capture run left in the history.
//!
//! ```bash
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env TZ=UTC out.png \
//!   -- target/debug/examples/scenes launcher
//! ```
//!
//! - `MUXUS_THEME=light|dark` (default light)
//! - `MUXUS_LAUNCHER_QUERY=<text>` (default `web`; empty shows the suggestions)
//! - `MUXUS_LAUNCHER_SCENE=picker` shows the empty pane's host picker instead
//!   (the `host-picker` capture: opened from the "Saved host" card)
//! - `MUXUS_LAUNCHER_WSL=1` lists the WSL distributions of `support::wsl` among the shells
//!   (try `MUXUS_LAUNCHER_QUERY=wsl`)
//! - `MUXUS_WINDOW=fullscreen` fills the monitor
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use std::cell::RefCell;
use std::rc::Rc;

use muxus_app::features::environments::launcher::{
    EnvironmentLaunchItem, environment_launch_items,
};
use muxus_app::features::environments::model::{
    EnvironmentHost, EnvironmentStatus, HostEnvironmentsEntry,
};
use muxus_app::features::launcher::demo::{
    DemoLayoutHost, DemoSession, connected_tab, demo_env, run_demo, seed_history, seed_workspaces,
};
use muxus_app::features::launcher::{LauncherContext, open_host_picker, open_quick_launcher};
use muxus_app::features::workspaces::{WorkspaceBus, WorkspaceInitialSelection, Workspaces};
use muxus_app::state::tabs::{IdGen, TabPatch, TabsState};
use muxus_core::protocol::SshProfile;
use muxus_store::prefs::command_buttons::DEFAULT_COMMAND_GROUP_ID;
use muxus_ui::gpui_kit::AppContext;

/// The compose project the demo web servers run (`WEB_CONTAINERS` of
/// `hack/capture-fakes.mjs`), as the launcher lists it once the host was read.
fn web_containers(host: &str) -> Vec<EnvironmentLaunchItem> {
    let environments = serde_json::from_value(serde_json::json!([{
        "kind": "containers",
        "runtime": "docker",
        "version": "27.3.1",
        "containers": [
            { "id": format!("{host}a1"), "name": "edge", "image": "registry.internal/edge:2.14.1",
              "state": "running", "status": "Up 12 days", "composeProject": "edge",
              "ports": [{ "hostIp": "127.0.0.1", "hostPort": 8080, "containerPort": 8080, "protocol": "tcp" }] },
            { "id": format!("{host}b2"), "name": "nginx", "image": "nginx:1.27-alpine",
              "state": "running", "status": "Up 12 days", "composeProject": "edge",
              "ports": [{ "hostIp": "0.0.0.0", "hostPort": 443, "containerPort": 443, "protocol": "tcp" },
                        { "hostIp": "0.0.0.0", "hostPort": 80, "containerPort": 80, "protocol": "tcp" }] },
            { "id": format!("{host}c3"), "name": "node-exporter", "image": "prom/node-exporter:v1.8.2",
              "state": "running", "status": "Up 12 days", "composeProject": "edge",
              "ports": [{ "hostIp": "0.0.0.0", "hostPort": 9100, "containerPort": 9100, "protocol": "tcp" }] },
        ],
    }]))
    .expect("the demo containers");
    environment_launch_items(&[HostEnvironmentsEntry {
        host: EnvironmentHost {
            key: format!("ssh:{host}"),
            label: host.to_owned(),
            profile: Some(SshProfile::new(host)),
            color: None,
            discover: None,
            system_open_ssh: None,
            icon: None,
            wsl: None,
        },
        status: EnvironmentStatus::Ready,
        message: None,
        environments,
        problems: Vec::new(),
        sampled_at: None,
        automatic: true,
    }])
}

pub fn main() {
    let query = std::env::var("MUXUS_LAUNCHER_QUERY").unwrap_or_else(|_| "web".into());
    let env = demo_env("launcher", |_| {});
    // web-01 has been connected to before (the shot connects to it first).
    let _ = env.backend.database().record_open_ssh_connection("web-01");
    // What the capture run had retained by this shot: the web-01 shells of the shots before
    // it, each on the connection the first one opened, the last one still running.
    let output: &[&str] = &["deploy@web-01:~$ "];
    let sessions: Vec<DemoSession<'_>> = (0..12)
        .map(|index| DemoSession {
            host: "web-01",
            started_at: "2026-12-22T16:07:12.000Z",
            active: index == 0,
            reused: true,
            raw_size: 0,
            output,
        })
        .collect();
    seed_history(&env.backend, &sessions);
    if query.is_empty() {
        // What the reference run had saved by then, the newest open.
        seed_workspaces(
            &env.backend,
            &[
                &[("Fabric lab", &["lab-leaf-01", "lab-spine-01"][..])],
                &[("Workspace 2", &["web-01"][..])],
                &[("Workspace 3", &["web-01"][..])],
                &[("Workspace 4", &["web-01"][..])],
                &[("Workspace 5", &["web-01"][..])],
            ],
        );
    }
    let backend = env.backend.clone();
    let picker = std::env::var("MUXUS_LAUNCHER_SCENE").is_ok_and(|scene| scene == "picker");
    run_demo(&env, move |window, cx| {
        if picker {
            // The bottom-left corner of the empty pane's "Saved host" card at 1420×880.
            let position = muxus_ui::gpui_kit::point(
                muxus_ui::gpui_kit::px(743.),
                muxus_ui::gpui_kit::px(560.),
            );
            return open_host_picker(backend.clone(), position, None, window, cx).into();
        }
        let mut tabs = TabsState::with_pane("pane-1", IdGen::sequential());
        let id = connected_tab(&mut tabs, "web-01");
        tabs.update(
            &id,
            TabPatch {
                terminal_cwd: Some(Some("/home/deploy".into())),
                ..Default::default()
            },
        );
        let context = LauncherContext {
            tabs: tabs.tabs.clone(),
            active_id: Some(id),
            recent_tab_ids: Vec::new(),
            editing_host: false,
            always_on_top: false,
            shown_command_group: DEFAULT_COMMAND_GROUP_ID.into(),
            wsl_shell_profiles: wsl_shells(&backend, cx),
            environments: web_containers("web-01"),
            workspaces: query.is_empty().then(|| {
                let host = Rc::new(DemoLayoutHost {
                    tabs: RefCell::new(TabsState::with_pane("pane-1", IdGen::sequential())),
                });
                let initial = WorkspaceInitialSelection::OpenName {
                    name: "Workspace 5".into(),
                };
                let bus = WorkspaceBus::default();
                let workspaces =
                    cx.new(|_| Workspaces::new(backend.clone(), &bus, host, Some(initial)));
                workspaces.update(cx, |workspaces, cx| workspaces.start(cx));
                workspaces
            }),
        };
        let launcher = open_quick_launcher(backend.clone(), context, window, cx);
        let query = query.clone();
        launcher.update(cx, |launcher, cx| launcher.set_query(&query, window, cx));
        launcher.into()
    });
}

/// `MUXUS_LAUNCHER_WSL`: the shells that enter the distributions of a computer with WSL,
/// whose list every view reads their pictures from.
fn wsl_shells(
    backend: &muxus_session::Backend,
    cx: &mut muxus_ui::gpui_kit::App,
) -> Vec<muxus_store::prefs::state::LocalShellProfileConfig> {
    if std::env::var_os("MUXUS_LAUNCHER_WSL").is_none() {
        return Vec::new();
    }
    let distributions = crate::support::wsl::listed();
    let shells = muxus_app::hosts::wsl::wsl_shell_launchers(&[], true, &distributions);
    muxus_app::features::wsl::WslFeed::of(backend, cx)
        .update(cx, |feed, cx| feed.publish(distributions, cx));
    shells
}
