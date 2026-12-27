//! The Workloads panel on the documentation's demo hosts: web-01 with its Compose project
//! and the ports it listens on, one of them forwarded to this computer
//! (`environments.png`). No host is asked: the readings of `hack/capture-fakes.mjs` are
//! handed to the list. Nothing touches the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes workloads
//! ```
//!
//! `MUXUS_SCENE`: `host` (default, `environments.png`: the sidebar's sheet on web-01),
//! `hosts` (every host), `tools` (grouped by tool, on the index of every tool), `tool`
//! (grouped by tool, on Docker), `tool-wide` (the same, 900 px wide), `tool-full` (filling the window), `host-narrow` and `lab-narrow` (288 px wide), `pane` (dropped onto a
//! tab as a tool pane of web-01, 900 px wide), `lab` and `lab-pane` (an invented hypervisor with every other tool: stopped
//! and failed containers, a Containerlab lab, Kubernetes contexts, Proxmox guests and libvirt
//! VMs), `wsl` (every host of a computer with WSL: the distribution Ubuntu beside web-01,
//! with the picture `MUXUS_SCENE_WSL_ICON` names). `MUXUS_THEME=dark` for the dark variant.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::support::scene;

use muxus_app::features::environments::hub::{EnvironmentsHub, PanelScope};
use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::environments::panel::{EnvironmentsPanel, PanelPlacement, workloads_view};
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::model::SshProfile;
use muxus_core::api::{ForwardInfo, ForwardLifecycle, ForwardOrigin, ForwardStatus, ForwardType};
use muxus_core::environments::{
    ContainerInfo, ContainerPort, ContainerRuntime, ContainerRuntimeEnvironment,
    ContainerlabEnvironment, ContainerlabLab, ContainerlabLabels, ContainerlabNode,
    HostEnvironment, KubernetesEnvironment, LibvirtDomain, LibvirtEnvironment, LibvirtUri,
    ListeningPort, ProxmoxEnvironment, ProxmoxGuest, ProxmoxGuestType,
};
use muxus_store::prefs::state::{ThemeMode, WorkloadGrouping};
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, Mode};

/// The connection the demo forward runs on.
const CONNECTION: &str = "demo-web-01";

fn published(host_ip: &str, port: u16) -> ContainerPort {
    ContainerPort {
        host_ip: Some(host_ip.into()),
        host_port: Some(port),
        container_port: port,
        protocol: "tcp".into(),
    }
}

fn container(id: &str, name: &str, image: &str, ports: Vec<ContainerPort>) -> ContainerInfo {
    ContainerInfo {
        id: id.into(),
        name: name.into(),
        image: image.into(),
        state: "running".into(),
        status: "Up 12 days".into(),
        ports,
        compose_project: Some("edge".into()),
        containerlab: None,
    }
}

/// The Compose project the demo web servers run (`WEB_CONTAINERS`).
fn web_containers(host: &str) -> Vec<HostEnvironment> {
    vec![HostEnvironment::Containers(ContainerRuntimeEnvironment {
        runtime: ContainerRuntime::Docker,
        version: Some("27.3.1".into()),
        containers: vec![
            container(
                &format!("{host}a1"),
                "edge",
                "registry.internal/edge:2.14.1",
                vec![published("127.0.0.1", 8080)],
            ),
            container(
                &format!("{host}b2"),
                "nginx",
                "nginx:1.27-alpine",
                vec![published("0.0.0.0", 443), published("0.0.0.0", 80)],
            ),
            container(
                &format!("{host}c3"),
                "node-exporter",
                "prom/node-exporter:v1.8.2",
                vec![published("0.0.0.0", 9100)],
            ),
        ],
    })]
}

fn standalone(id: &str, name: &str, image: &str, state: &str, status: &str) -> ContainerInfo {
    ContainerInfo {
        state: state.into(),
        status: status.into(),
        compose_project: None,
        ..container(id, name, image, Vec::new())
    }
}

fn lab_node(name: &str, kind: &str, state: &str, ipv4: Option<&str>) -> ContainerlabNode {
    ContainerlabNode {
        name: name.into(),
        container: format!("clab-fabric-{name}"),
        kind: kind.into(),
        image: "ghcr.io/nokia/srlinux:24.10".into(),
        state: state.into(),
        ipv4: ipv4.map(String::from),
        ipv6: None,
    }
}

fn guest(
    vmid: u32,
    name: &str,
    guest_type: ProxmoxGuestType,
    status: &str,
    template: bool,
) -> ProxmoxGuest {
    let running = status == "running";
    ProxmoxGuest {
        vmid,
        name: name.into(),
        guest_type,
        status: status.into(),
        node: Some("hv-01".into()),
        cpu: running.then_some(0.07),
        maxcpu: running.then_some(4.),
        mem: running.then_some(3.2 * 1024. * 1024. * 1024.),
        maxmem: running.then_some(8. * 1024. * 1024. * 1024.),
        uptime: None,
        template: template.then_some(true),
    }
}

fn domain(name: &str, state: &str, id: Option<i64>) -> LibvirtDomain {
    LibvirtDomain {
        name: name.into(),
        state: state.into(),
        id,
        uri: Some(LibvirtUri::System),
    }
}

/// An invented hypervisor that has every tool but the ones the web servers show.
fn lab_environments() -> Vec<HostEnvironment> {
    let mut spine = container("f1", "clab-fabric-spine1", "srlinux", Vec::new());
    spine.compose_project = None;
    spine.ports = vec![ContainerPort {
        host_ip: Some("0.0.0.0".into()),
        host_port: Some(57400),
        container_port: 57400,
        protocol: "tcp".into(),
    }];
    spine.containerlab = Some(ContainerlabLabels {
        lab: "fabric".into(),
        node: "spine1".into(),
        kind: "nokia_srlinux".into(),
        topology_file: Some("/home/ops/fabric/fabric.clab.yml".into()),
        owner: Some("ops".into()),
        internal: None,
        root_container: None,
    });
    vec![
        HostEnvironment::Containers(ContainerRuntimeEnvironment {
            runtime: ContainerRuntime::Podman,
            version: Some("5.2.3".into()),
            containers: vec![
                standalone("p1", "registry", "registry:2", "running", "Up 3 weeks"),
                standalone(
                    "p2",
                    "backup",
                    "restic:0.17",
                    "exited",
                    "Exited (1) 2 hours ago",
                ),
                standalone(
                    "p3",
                    "migrate",
                    "edge-migrate:2.14",
                    "exited",
                    "Exited (0) 5 days ago",
                ),
                standalone("p4", "seed", "edge-seed:2.14", "created", "Created"),
                standalone(
                    "p5",
                    "old-proxy",
                    "haproxy:2.8",
                    "exited",
                    "Exited (0) 3 weeks ago",
                ),
            ],
        }),
        HostEnvironment::Containers(ContainerRuntimeEnvironment {
            runtime: ContainerRuntime::Docker,
            version: Some("27.3.1".into()),
            containers: vec![spine],
        }),
        HostEnvironment::Containerlab(ContainerlabEnvironment {
            labs: vec![ContainerlabLab {
                name: "fabric".into(),
                runtime: ContainerRuntime::Docker,
                topology_file: Some("/home/ops/fabric/fabric.clab.yml".into()),
                owner: Some("ops".into()),
                nodes: vec![
                    lab_node("spine1", "nokia_srlinux", "running", Some("172.20.20.11")),
                    lab_node("leaf1", "nokia_srlinux", "running", Some("172.20.20.21")),
                    lab_node("leaf2", "nokia_srlinux", "exited", None),
                ],
                helpers: Some(2),
            }],
        }),
        HostEnvironment::Kubernetes(KubernetesEnvironment {
            version: Some("1.31.2".into()),
            contexts: vec!["prod".into(), "staging".into()],
            current_context: None,
        }),
        HostEnvironment::Proxmox(ProxmoxEnvironment {
            version: Some("8.2.7".into()),
            guests: vec![
                guest(101, "db-01", ProxmoxGuestType::Qemu, "running", false),
                guest(204, "runner", ProxmoxGuestType::Lxc, "running", false),
                guest(310, "scratch", ProxmoxGuestType::Qemu, "stopped", false),
                guest(900, "debian-12", ProxmoxGuestType::Qemu, "stopped", true),
            ],
        }),
        HostEnvironment::Libvirt(LibvirtEnvironment {
            version: Some("10.0.0".into()),
            domains: vec![
                domain("design-vm", "running", Some(3)),
                domain("win-build", "shut off", None),
                domain("fuzz", "crashed", None),
            ],
        }),
    ]
}

fn listening(port: u16, addresses: &[&str], process: &str) -> ListeningPort {
    ListeningPort {
        port,
        addresses: addresses.iter().map(|address| (*address).into()).collect(),
        process: Some(process.into()),
        pid: None,
    }
}

/// What web-01 listens on (`PORTS`).
fn web_ports() -> Vec<ListeningPort> {
    vec![
        listening(22, &["0.0.0.0", "::"], "sshd"),
        listening(80, &["0.0.0.0"], "docker-proxy"),
        listening(443, &["0.0.0.0"], "docker-proxy"),
        listening(8080, &["127.0.0.1"], "docker-proxy"),
        listening(9100, &["0.0.0.0"], "docker-proxy"),
    ]
}

/// The `LocalForward 8080 127.0.0.1:8080` of web-01's ssh_config, running.
fn web_forward() -> ForwardInfo {
    ForwardInfo {
        id: "demo-forward".into(),
        conn_id: CONNECTION.into(),
        kind: ForwardType::Local,
        bind_port: 8080,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(8080),
        origin: ForwardOrigin::Config,
        lifecycle: ForwardLifecycle::Session,
        status: ForwardStatus::Active,
        error: None,
        tunnel_id: None,
    }
}

fn web_host(alias: &str) -> EnvironmentHost {
    EnvironmentHost {
        key: format!("ssh:{alias}"),
        label: alias.into(),
        profile: Some(SshProfile::new(alias)),
        color: Some("#3b82f6".into()),
        icon: Some("debian".into()),
        ..EnvironmentHost::default()
    }
}

/// Where the reference pictures have the sidebar's sheet, and the panel in it.
struct Sheet {
    panel: Entity<EnvironmentsPanel>,
    /// Left, top, width and height, in px.
    frame: (f32, f32, f32, f32),
}

impl Render for Sheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.theme().palette;
        let (left, top, width, height) = self.frame;
        // The sidebar draws the title row of its panels; a pane's heading is not drawn here.
        let header = (*self.panel.read(cx).placement() == PanelPlacement::Sidebar).then(|| {
            let title = self.panel.read(cx).title(cx);
            let actions = self.panel.update(cx, |panel, cx| panel.header_actions(cx));
            actions.into_iter().fold(
                muxus_ui::widgets::PanelHeader::new("ViewInArOutlined", title),
                |header, action| header.action(action),
            )
        });
        // Tab walks the panel's stops, as in the window.
        muxus_ui::widgets::focus::tab_order(div())
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(10.))
            .border_1()
            .border_color(p.sidebar_edge)
            .bg(p.sidebar_sheet)
            .children(header)
            .child(self.panel.clone())
    }
}

pub fn main() {
    let which = scene::scene("host");
    let scratch = tempfile::tempdir().unwrap();
    let (backend, runtime) = scene::demo_backend(scratch.path());
    let by_tool = which.starts_with("tool");
    let prefs = runtime.block_on(async {
        let mut prefs = backend.prefs().await.expect("read the preferences");
        prefs.workload_grouping = if by_tool {
            WorkloadGrouping::Tool
        } else {
            WorkloadGrouping::Host
        };
        prefs.theme_mode = match scene::mode() {
            Mode::Dark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        };
        prefs
    });
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            SettingsPrefs::init(backend.clone(), prefs.clone(), cx);
            let backend = backend.clone();
            let which = which.clone();
            scene::open(cx, move |window, cx| {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis() as u64)
                    .unwrap_or_default();
                let lab = which.starts_with("lab");
                let web = if lab {
                    EnvironmentHost {
                        color: Some("#8b5cf6".into()),
                        icon: None,
                        ..web_host("hv-01")
                    }
                } else {
                    web_host("web-01")
                };
                if which == "wsl" {
                    // The list every view reads the distributions' pictures from.
                    muxus_app::features::wsl::WslFeed::of(&backend, cx).update(cx, |feed, cx| {
                        feed.publish(crate::support::wsl::listed(), cx)
                    });
                }
                let hub = cx.new(|_| EnvironmentsHub::new(backend));
                hub.update(cx, |hub, cx| {
                    let environments = if lab {
                        lab_environments()
                    } else {
                        web_containers("web-01")
                    };
                    hub.show_reading(web.clone(), environments, now, cx);
                    if which == "hosts" || which.starts_with("tool") {
                        hub.show_reading(web_host("web-02"), web_containers("web-02"), now, cx);
                        hub.show_reading(EnvironmentHost::local(), Vec::new(), now, cx);
                    }
                    if which == "wsl" {
                        let ubuntu = EnvironmentHost::wsl("Ubuntu");
                        hub.show_reading(ubuntu, web_containers("ubuntu"), now, cx);
                    }
                    let scope = match which.as_str() {
                        "host" | "host-narrow" | "lab" | "lab-narrow" => {
                            PanelScope::Host(web.key.clone())
                        }
                        _ => PanelScope::All,
                    };
                    hub.set_panel(scope, cx);
                });
                let pane = which.ends_with("pane");
                let placement = if pane {
                    PanelPlacement::Pane {
                        host_key: web.key.clone(),
                    }
                } else {
                    PanelPlacement::Sidebar
                };
                let panel = workloads_view(hub, placement, window, cx);
                panel.update(cx, |panel, cx| {
                    if !lab {
                        panel.show_ports(
                            &web.key,
                            web_ports(),
                            Some(CONNECTION.into()),
                            vec![web_forward()],
                            cx,
                        );
                    }
                    match which.as_str() {
                        "hosts" | "wsl" => panel.pick_host(None, cx),
                        "tools" => panel.show_tool("all", cx),
                        "tool" | "tool-wide" | "tool-full" => panel.show_tool("docker", cx),
                        _ => {}
                    }
                });
                let frame = if pane || which.ends_with("wide") {
                    (260., 58., 900., 790.)
                } else if which.ends_with("full") {
                    (47., 58., 1326., 790.)
                } else if which.ends_with("narrow") {
                    (47., 58., 290., 790.)
                } else {
                    (47., 58., 554., 790.)
                };
                cx.new(|_| Sheet { panel, frame }).into()
            });
        });
    drop(runtime);
}
