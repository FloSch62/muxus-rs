//! Workloads: the window's hub and the panel against a live SSH connection, in a
//! headless window. The test server answers commands without a shell, so it is a host that
//! "runs no commands": automatic discovery leaves it alone, an explicit reading does not.

use crate::support;

use std::time::Duration;

use gpui::{TestAppContext, VisualTestContext};
use muxus_app::features::environments::hub::{EnvironmentsHub, HubInput, PanelScope};
use muxus_app::features::environments::model::{
    EnvironmentHost, EnvironmentStatus, LOCAL_ENVIRONMENT_KEY, LiveTab,
};
use muxus_app::features::environments::panel::{EnvironmentsPanel, PanelPlacement};
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::model::{SshProfile, ssh_profile};
use muxus_core::api::{ForwardInfo, ForwardLifecycle, ForwardOrigin, ForwardStatus, ForwardType};
use muxus_core::environments::{HostEnvironment, ListeningPort};
use muxus_store::prefs::state::WorkloadGrouping;
use muxus_ui::gpui_kit::AppContext;
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

#[gpui::test]
fn reads_connected_hosts_that_run_commands_and_the_panel_reads_the_rest(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let config = fx
        .runtime
        .block_on(fx.backend.ssh_config())
        .expect("ssh_config reads");
    let backend = fx.backend.clone();
    let hub = cx.update(|cx| cx.new(|_| EnvironmentsHub::new(backend)));
    hub.update(cx, |hub, cx| {
        hub.set_catalog(config.hosts.clone(), Vec::new(), cx);
        hub.sync(
            HubInput {
                tabs: vec![LiveTab {
                    profile: Some(ssh_profile("box")),
                    connected: true,
                    conn_id: Some(fx.conn_id.clone()),
                    runs_commands: true,
                }],
                discover: true,
                refresh_seconds: 0.,
                keepalive_seconds: 0.,
                visible: true,
                focused: true,
            },
            cx,
        );
    });

    // This computer is read at start; the connected host is asked only whether it runs
    // commands, which the test server never showed.
    wait_until(cx, Duration::from_secs(30), "both hosts to be read", |cx| {
        hub.read_with(cx, |hub, _| {
            let local = hub.entry(LOCAL_ENVIRONMENT_KEY).map(|entry| entry.status);
            let remote = hub.entry("ssh:box").map(|entry| entry.status);
            local.is_some_and(|status| status != EnvironmentStatus::Loading)
                && remote == Some(EnvironmentStatus::Unsupported)
        })
    });

    // The panel on that host reads it on request, over the same connection.
    let window = cx.add_window({
        let hub = hub.clone();
        move |window, cx| EnvironmentsPanel::new(hub, PanelPlacement::Column, window, cx)
    });
    hub.update(cx, |hub, cx| {
        hub.set_panel(PanelScope::Host("ssh:box".into()), cx)
    });
    wait_until(cx, Duration::from_secs(30), "the explicit reading", |cx| {
        hub.read_with(cx, |hub, _| {
            hub.entry("ssh:box")
                .is_some_and(|entry| entry.status == EnvironmentStatus::Ready && !entry.automatic)
        })
    });
    window
        .update(cx, |_, window, _| window.refresh())
        .expect("the panel draws");
    cx.run_until_parked();

    // The tab disconnects: the host is forgotten once the panel no longer shows it.
    hub.update(cx, |hub, cx| {
        hub.sync(
            HubInput {
                tabs: Vec::new(),
                discover: true,
                refresh_seconds: 0.,
                keepalive_seconds: 0.,
                visible: true,
                focused: true,
            },
            cx,
        );
        hub.set_panel(PanelScope::Closed, cx);
    });
    cx.run_until_parked();
    hub.read_with(cx, |hub, _| {
        assert!(hub.entry("ssh:box").is_none());
        assert!(hub.entry(LOCAL_ENVIRONMENT_KEY).is_some());
    });
}

/// What a hypervisor with every tool reports, as the backend sends it.
fn every_tool() -> Vec<HostEnvironment> {
    serde_json::from_value(serde_json::json!([
        {"kind": "containers", "runtime": "docker", "version": "27.3.1", "containers": [
            {"id": "a1", "name": "edge", "image": "edge:2", "state": "running", "status": "Up 12 days",
             "composeProject": "edge",
             "ports": [{"hostIp": "127.0.0.1", "hostPort": 8080, "containerPort": 8080, "protocol": "tcp"}]},
            {"id": "b2", "name": "backup", "image": "restic", "state": "exited",
             "status": "Exited (1) 2 hours ago", "ports": []},
            {"id": "c3", "name": "old", "image": "haproxy", "state": "exited",
             "status": "Exited (0) 3 weeks ago", "ports": []},
            {"id": "d4", "name": "clab-fabric-spine1", "image": "srl", "state": "running", "status": "Up",
             "ports": [{"hostIp": "0.0.0.0", "hostPort": 57400, "containerPort": 57400, "protocol": "tcp"}],
             "containerlab": {"lab": "fabric", "node": "spine1", "kind": "nokia_srlinux"}}
        ]},
        {"kind": "containers", "runtime": "podman", "containers": []},
        {"kind": "containerlab", "labs": [{"name": "fabric", "runtime": "docker", "helpers": 1, "nodes": [
            {"name": "spine1", "container": "clab-fabric-spine1", "kind": "nokia_srlinux", "image": "srl",
             "state": "running", "ipv4": "172.20.20.11"},
            {"name": "leaf1", "container": "clab-fabric-leaf1", "kind": "nokia_srlinux", "image": "srl",
             "state": "exited"}
        ]}]},
        {"kind": "kubernetes", "version": "1.31.2", "contexts": ["prod", "staging"]},
        {"kind": "proxmox", "version": "8.2.7", "guests": [
            {"vmid": 101, "name": "db-01", "type": "qemu", "status": "running", "cpu": 0.07, "maxcpu": 4.0,
             "mem": 1024.0, "maxmem": 4096.0},
            {"vmid": 204, "name": "runner", "type": "lxc", "status": "stopped"},
            {"vmid": 900, "name": "debian-12", "type": "qemu", "status": "stopped", "template": true}
        ]},
        {"kind": "libvirt", "version": "10.0.0", "domains": [
            {"name": "design-vm", "state": "running", "id": 3, "uri": "qemu:///system"},
            {"name": "fuzz", "state": "crashed", "uri": "qemu:///system"},
            {"name": "win-build", "state": "shut off", "uri": "qemu:///session"}
        ]},
        {"kind": "tmux", "version": "3.4", "sessions": [{"id": "$0", "label": "deploy", "windows": []}]}
    ]))
    .expect("the environments parse")
}

/// Every view of the panel draws what hosts run: in the sidebar and as a tool pane, by host
/// and by tool, narrow and wide, with and without a search. No host is asked.
#[gpui::test]
fn draws_every_view_of_what_hosts_run(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    let prefs = fx
        .runtime
        .block_on(fx.backend.prefs())
        .expect("the preferences read");
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
        SettingsPrefs::init(fx.backend.clone(), prefs, cx);
    });
    let backend = fx.backend.clone();
    let hub = cx.update(|cx| cx.new(|_| EnvironmentsHub::new(backend)));
    let hypervisor = EnvironmentHost {
        key: "ssh:hv-01".into(),
        label: "hv-01".into(),
        profile: Some(SshProfile::new("hv-01")),
        ..EnvironmentHost::default()
    };
    let environments = every_tool();
    hub.update(cx, |hub, cx| {
        hub.show_reading(hypervisor.clone(), environments.clone(), 1, cx);
        hub.show_reading(EnvironmentHost::local(), environments[..1].to_vec(), 1, cx);
        hub.set_panel(PanelScope::All, cx);
    });
    let ports = vec![
        ListeningPort {
            port: 22,
            addresses: vec!["0.0.0.0".into(), "::".into()],
            process: Some("sshd".into()),
            pid: Some(812),
        },
        ListeningPort {
            port: 8080,
            addresses: vec!["127.0.0.1".into()],
            process: Some("docker-proxy".into()),
            pid: None,
        },
    ];
    let forward = ForwardInfo {
        id: "f1".into(),
        conn_id: "conn-1".into(),
        kind: ForwardType::Local,
        bind_port: 8080,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(8080),
        origin: ForwardOrigin::Manual,
        lifecycle: ForwardLifecycle::Independent,
        status: ForwardStatus::Active,
        error: None,
        tunnel_id: None,
    };

    for placement in [
        PanelPlacement::Sidebar,
        PanelPlacement::Column,
        PanelPlacement::Pane {
            host_key: hypervisor.key.clone(),
        },
    ] {
        let pane = matches!(placement, PanelPlacement::Pane { .. });
        let window = cx.add_window({
            let hub = hub.clone();
            move |window, cx| EnvironmentsPanel::new(hub, placement, window, cx)
        });
        let panel = window.root(cx).expect("the panel is the window's root");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        let cx = &mut cx;
        panel.update(cx, |panel, cx| {
            panel.show_ports(
                &hypervisor.key,
                ports.clone(),
                Some("conn-1".into()),
                vec![forward.clone()],
                cx,
            );
            assert_eq!(
                panel.title(cx),
                if pane {
                    "Workloads · hv-01"
                } else {
                    "Workloads"
                }
            );
        });
        for width in [280., 520., 640., 760., 1200.] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(700.)));
            for grouping in [WorkloadGrouping::Host, WorkloadGrouping::Tool] {
                panel.update(cx, |panel, cx| panel.group_by(grouping, cx));
                let steps: [&dyn Fn(
                    &mut EnvironmentsPanel,
                    &mut gpui::Window,
                    &mut gpui::Context<EnvironmentsPanel>,
                ); 9] = [
                    &|panel, _, cx| panel.pick_host(Some("ssh:hv-01".into()), cx),
                    &|panel, _, cx| panel.pick_host(None, cx),
                    &|panel, _, cx| panel.show_tool("all", cx),
                    &|panel, _, cx| panel.show_tool("docker", cx),
                    &|panel, _, cx| panel.show_tool("ports", cx),
                    &|panel, _, cx| panel.show_tool("tmux", cx),
                    &|panel, window, cx| panel.search("edge", window, cx),
                    &|panel, window, cx| panel.search("nothing has this name", window, cx),
                    &|panel, window, cx| panel.search("", window, cx),
                ];
                for step in steps {
                    panel.update_in(cx, |panel, window, cx| step(panel, window, cx));
                    cx.run_until_parked();
                }
            }
        }
        // The view on every host is the one the next placement starts from.
        panel.update(cx, |panel, cx| {
            panel.group_by(WorkloadGrouping::Host, cx);
            if !pane {
                panel.pick_host(None, cx);
            }
        });
        cx.run_until_parked();
    }
    hub.read_with(cx, |hub, _| {
        assert_eq!(
            hub.entry("ssh:hv-01").map(|entry| entry.status),
            Some(EnvironmentStatus::Ready)
        );
    });
}

/// A line is a stop of the Tab key: the left arrow closes an open one, the right arrow opens
/// it again, and Space and Enter do either.
#[gpui::test]
fn opens_and_closes_a_line_from_the_keyboard(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    let prefs = fx
        .runtime
        .block_on(fx.backend.prefs())
        .expect("the preferences read");
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
        SettingsPrefs::init(fx.backend.clone(), prefs, cx);
    });
    let backend = fx.backend.clone();
    let hub = cx.update(|cx| cx.new(|_| EnvironmentsHub::new(backend)));
    let hypervisor = EnvironmentHost {
        key: "ssh:hv-01".into(),
        label: "hv-01".into(),
        profile: Some(SshProfile::new("hv-01")),
        ..EnvironmentHost::default()
    };
    hub.update(cx, |hub, cx| {
        hub.show_reading(hypervisor.clone(), every_tool(), 1, cx);
        hub.set_panel(PanelScope::Host(hypervisor.key.clone()), cx);
    });
    let window = cx.add_window({
        let hub = hub.clone();
        move |window, cx| EnvironmentsPanel::new(hub, PanelPlacement::Sidebar, window, cx)
    });
    let panel = window.root(cx).expect("the panel is the window's root");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(gpui::px(520.), gpui::px(700.)));
    cx.run_until_parked();

    let choices =
        |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.expansion().clone());
    let release = |cx: &mut VisualTestContext, key: &'static str| {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).expect("a key"),
        });
        cx.run_until_parked();
    };
    // Walk the stops until the left arrow closes the line the keyboard is on: buttons and
    // closed lines leave it alone.
    assert!(choices(cx).is_empty());
    let mut line = None;
    for _ in 0..80 {
        cx.update(|window, cx| window.focus_next(cx));
        cx.simulate_keystrokes("left");
        cx.run_until_parked();
        if let Some((key, open)) = choices(cx).into_iter().next() {
            assert!(!open, "the left arrow closes");
            line = Some(key);
            break;
        }
    }
    let line = line.expect("an open line among the stops");
    let open = |cx: &mut VisualTestContext| choices(cx).get(&line).copied();

    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_eq!(open(cx), Some(false), "a closed line has nothing to close");
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert_eq!(open(cx), Some(true));
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert_eq!(open(cx), Some(true), "an open line has nothing to open");
    release(cx, "space");
    assert_eq!(open(cx), Some(false));
    release(cx, "enter");
    assert_eq!(open(cx), Some(true));
}
