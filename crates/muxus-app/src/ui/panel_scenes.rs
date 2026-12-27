//! `MUXUS_SCENE=environments`, `tunnels` and `source-control`: the windows of the reference
//! pictures of those names (`hack/capture.mjs`), with the sidebar's panel that other packages
//! bring in front of web-01's terminal.
//!
//! A scene has no backend of the app's, and the panels' views are made on one. So these
//! scenes start a sandbox of their own, as the packages' own scenes do
//! (`examples/scenes/`): the documentation's demo hosts and tunnels in a scratch folder under
//! the temporary directory, never the real home directory. Nothing is read from a host: what
//! the capture's invented readings (`hack/capture-fakes.mjs`) say is handed to the views.
//!
//! - `environments`: web-01 after `status`; Workloads on web-01, 560 wide, with the ports the
//!   host listens on, one of them forwarded.
//! - `tunnels`: web-01; Port forwarding with the demo's three tunnels and the forward of
//!   web-01's ssh_config.
//! - `source-control`: web-01; Source control 450 wide on the repository of the capture. The
//!   capture also opens a changed file's comparison above the terminal; that is the editor's,
//!   which is made on the app's backend, and is not part of this scene.
//!
//! Two more have no picture in the documentation; they show a tool of a pane both ways:
//!
//! - `tool-workloads`: web-01 with its workloads in a pane beside the terminal, under the
//!   pane's heading, which has the tool's button.
//! - `tool-workloads-alone`: the same tool in a tab of its own, where no heading is and
//!   the tool has its title row.

use std::time::{SystemTime, UNIX_EPOCH};

use muxus_app::features::environments::model::{
    EnvironmentHost, environment_badges, environment_host_for_managed,
};
use muxus_app::features::host_editor::demo::{DemoSandbox, seed};
use muxus_app::features::sftp::editor::foreign::{
    ForeignTab, ForeignTabKind, ForeignTabLabel, ForeignTabRequest, register_foreign_tab_kind,
};
use muxus_app::features::sftp::editor::workspace::EditorSource;
use muxus_app::features::source_control::diff_view::{GitDiffEvent, GitDiffTab, diff_heading};
use muxus_app::features::source_control::model::{
    DiffRequest, DiffTab, diff_tab_file, parse_diff_tab_path, working_diff,
};
use muxus_app::hosts::ManagedHost;
use muxus_app::model::SessionProfile;
use muxus_app::state::pane_actions::{self, ToolSource};
use muxus_app::state::tabs::{TabPatch, TabStatus, TerminalTab};
use muxus_app::state::ui::SidebarView;
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
use muxus_core::api::{
    ConnectionInfo, ForwardInfo, ForwardLifecycle, ForwardOrigin, ForwardStatus, ForwardType,
    SftpEntry, SftpEntryType, SftpListResponse,
};
use muxus_core::environments::{
    ContainerInfo, ContainerPort, ContainerRuntime, ContainerRuntimeEnvironment, HostEnvironment,
    ListeningPort,
};
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitFileChange, GitHead, GitRemote, GitRepository,
    SourceControlFileResponse, SourceControlStatusResponse, SourceControlTarget,
};
use muxus_ui::gpui_kit::{App, AppContext, Context, Focusable, Window};

use crate::ui::prefs::Prefs;
use crate::ui::shell::AppShell;

/// The host every one of these scenes is about.
const HOST: &str = "web-01";

/// Whether `scene` is one of this file's.
pub fn is_panel_scene(scene: &str) -> bool {
    matches!(
        scene,
        "environments" | "tunnels" | "source-control" | "tool-workloads" | "tool-workloads-alone"
    )
}

/// What these scenes need of the preferences: the widths the capture opens them with, and
/// nothing read behind the scene's back (the sandbox has none of the demo's connections).
pub fn prefs(scene: &str, prefs: &mut Prefs) {
    if !is_panel_scene(scene) {
        return;
    }
    prefs.discover_environments = false;
    prefs.environment_refresh_seconds = 0.;
    match scene {
        "environments" => prefs.environments_panel_width = 560.,
        "source-control" => prefs.sidebar_width = 450.,
        _ => {}
    }
}

/// A backend of the scene's own, in a folder of this run.
fn sandbox_backend() -> Result<muxus_session::Backend, String> {
    let root = std::env::temp_dir().join(format!("muxus-panels-{}", std::process::id()));
    DemoSandbox::create(&root)
        .map_err(|error| error.to_string())
        .and_then(|sandbox| sandbox.backend())
}

/// Before the window's first frame: the sandbox the panels are made on, and what is known
/// before a panel opens, so that nothing is asked of a host that is not there.
pub fn set_up(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let backend = match sandbox_backend() {
        Ok(backend) => backend,
        Err(message) => {
            eprintln!("the scene's sandbox did not start: {message}");
            return;
        }
    };
    if let Err(message) = futures_lite::future::block_on(seed(&backend)) {
        eprintln!("the scene's sandbox was not seeded: {message}");
    }
    shell.panels.scene_backend = Some(backend);
    // Source control shows what it is given.
    if let Some(hub) = shell.source_control_hub(cx) {
        hub.update(cx, |hub, _| hub.freeze());
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// web-01 as the workloads know the sidebar's host.
fn web_host(shell: &AppShell) -> Option<EnvironmentHost> {
    demo_host(shell, HOST)
}

/// A host of the demo's ssh_config as the workloads know it.
fn demo_host(shell: &AppShell, alias: &str) -> Option<EnvironmentHost> {
    let host = shell
        .catalog
        .ssh
        .hosts
        .iter()
        .find(|host| host.alias == alias)
        .cloned()
        .map(ManagedHost::ssh)?;
    environment_host_for_managed(&host)
}

/// What discovery reads on a demo host a tab has connected to. The capture answers it for
/// the web servers with their Compose project (`installCaptureFakes`), so in every picture
/// that shows one of them connected its row ends with Docker's mark. No other demo host
/// runs anything.
///
/// Called when a scene's steps are done: a tab that connects is read by itself, and that
/// reading of a host that is not there would take this one's place.
pub fn show_discoveries(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let connected: Vec<String> = shell
        .tabs
        .tabs
        .iter()
        .filter(|tab| tab.status == TabStatus::Connected)
        .filter_map(|tab| match &tab.profile {
            Some(SessionProfile::Ssh(profile)) => Some(profile.target.clone()),
            _ => None,
        })
        .filter(|alias| alias.starts_with("web-"))
        .collect();
    if connected.is_empty() {
        return;
    }
    // A scene with a sandbox of its own has the window's hub, which the rows follow.
    if let Some(hub) = shell.environments_hub(cx) {
        for alias in connected {
            if let Some(host) = demo_host(shell, &alias) {
                hub.update(cx, |hub, cx| {
                    hub.show_reading(host, web_containers_of(&alias), now_ms(), cx)
                });
            }
        }
        return;
    }
    // The demo's own window reads nothing: its rows are told.
    let mut marks = shell.sidebar.read(cx).environment_marks.clone();
    for alias in connected {
        if let Some(host) = demo_host(shell, &alias) {
            marks
                .marks
                .insert(host.key, environment_badges(&web_containers_of(&alias)));
        }
    }
    shell
        .sidebar
        .update(cx, |sidebar, cx| sidebar.set_environment_marks(marks, cx));
}

/// web-01's tab.
fn web_tab(shell: &AppShell) -> Option<TerminalTab> {
    shell.tabs.active_tab().cloned()
}

/// The keyboard is no longer the terminal's once a panel was clicked: its caret is an
/// outline in the pictures.
fn leave_the_terminal(cx: &mut Context<AppShell>) {
    cx.defer(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, cx| window.blur(cx));
        }
    });
}

fn published(host_ip: &str, port: u16) -> ContainerPort {
    ContainerPort {
        host_ip: Some(host_ip.into()),
        host_port: Some(port),
        container_port: port,
        protocol: "tcp".into(),
    }
}

fn container(
    host: &str,
    id: &str,
    name: &str,
    image: &str,
    ports: Vec<ContainerPort>,
) -> ContainerInfo {
    ContainerInfo {
        id: format!("{host}{id}"),
        name: name.into(),
        image: image.into(),
        state: "running".into(),
        status: "Up 12 days".into(),
        ports,
        compose_project: Some("edge".into()),
        containerlab: None,
    }
}

/// The Compose project web-01 runs.
fn web_containers() -> Vec<HostEnvironment> {
    web_containers_of(HOST)
}

/// The Compose project the demo web servers run (`WEB_CONTAINERS`).
fn web_containers_of(host: &str) -> Vec<HostEnvironment> {
    vec![HostEnvironment::Containers(ContainerRuntimeEnvironment {
        runtime: ContainerRuntime::Docker,
        version: Some("27.3.1".into()),
        containers: vec![
            container(
                host,
                "a1",
                "edge",
                "registry.internal/edge:2.14.1",
                vec![published("127.0.0.1", 8080)],
            ),
            container(
                host,
                "b2",
                "nginx",
                "nginx:1.27-alpine",
                vec![published("0.0.0.0", 443), published("0.0.0.0", 80)],
            ),
            container(
                host,
                "c3",
                "node-exporter",
                "prom/node-exporter:v1.8.2",
                vec![published("0.0.0.0", 9100)],
            ),
        ],
    })]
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

/// The `LocalForward 8080 127.0.0.1:8080` of web-01's ssh_config, running on `conn_id`.
fn web_forward(conn_id: &str) -> ForwardInfo {
    ForwardInfo {
        id: "demo-forward".into(),
        conn_id: conn_id.into(),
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

/// `environments`: a click on the rail's Workloads item, with web-01 the host it shows.
/// The host's reading is there first, as it is once a tab has connected with discovery on:
/// a host nothing is known of would be asked, and the sandbox has no connection to it.
pub fn open_workloads(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if let (Some(hub), Some(host)) = (shell.environments_hub(cx), web_host(shell)) {
        hub.update(cx, |hub, cx| {
            hub.show_reading(host.clone(), web_containers(), now_ms(), cx);
            hub.show_host(host, cx);
        });
    }
    leave_the_terminal(cx);
    cx.notify();
}

/// `environments`: a click on "Listening ports", answered with the capture's reading.
pub fn show_listening_ports(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let (Some(view), Some(host)) = (shell.environments_view(cx), web_host(shell)) else {
        return;
    };
    let conn_id = web_tab(shell).and_then(|tab| tab.conn_id);
    let forwards = conn_id.iter().map(|id| web_forward(id)).collect();
    view.update(cx, |view, cx| {
        view.show_ports(&host.key, web_ports(), conn_id, forwards, cx)
    });
}

/// `tunnels`: a click on the rail's Port forwarding item.
pub fn open_forwarding(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    shell.set_forwarding_open(true, cx);
    leave_the_terminal(cx);
}

/// `tunnels`: the sandbox's tunnels as the panel read them, with web-01's connection and the
/// forward its ssh_config starts, which the sandbox does not have.
pub fn show_forwards(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let (Some(panel), Some(tab)) = (shell.features.forwarding.clone(), web_tab(shell)) else {
        return;
    };
    let Some(conn_id) = tab.conn_id else {
        return;
    };
    let connection = ConnectionInfo {
        id: conn_id.clone(),
        target: HOST.into(),
        host: "web-01.prod.internal".into(),
        port: 22,
        user: "deploy".into(),
        metadata_alias: Some(HOST.into()),
        profile_id: None,
        use_config: Some(true),
        sftp_available: true,
    };
    panel.update(cx, |panel, cx| {
        let tunnels = panel.tunnels().to_vec();
        panel.set_lists(tunnels, vec![web_forward(&conn_id)], vec![connection], cx)
    });
}

/// A tool of web-01's workloads, beside the terminal or in a tab of its own. A scene dials
/// nothing, so the pane is told the connection the terminal is on.
fn open_workloads_tool(shell: &mut AppShell, beside: bool, cx: &mut Context<AppShell>) {
    let Some(tab) = web_tab(shell) else {
        return;
    };
    let Some(profile) = tab.profile.clone() else {
        return;
    };
    let from = beside.then(|| ToolSource {
        source: tab.id.clone(),
        direction: Some(PaneDirection::Right),
    });
    let Some(id) = pane_actions::open_tool(
        &mut shell.tabs,
        &profile,
        PaneTool::Workloads,
        HOST,
        None,
        from.as_ref(),
        None,
    ) else {
        return;
    };
    if let Some(tool) = shell.tabs.tabs.iter_mut().find(|tool| tool.id == id) {
        tool.connect_on_mount = false;
    }
    shell.tabs.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(tab.conn_id.clone()),
            ..Default::default()
        },
    );
    leave_the_terminal(cx);
    shell.tabs_changed(cx);
}

/// `tool-workloads`: "Workloads" of the terminal's pane menu, to its right.
pub fn workloads_tool_beside(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    open_workloads_tool(shell, true, cx);
}

/// `tool-workloads-alone`: the tool in a tab of its own.
pub fn workloads_tool_alone(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    open_workloads_tool(shell, false, cx);
}

/// What the pane's read of web-01 would have found: the sandbox cannot reach the host, so
/// the capture's reading takes the place of the failure.
pub fn show_tool_reading(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if let (Some(hub), Some(host)) = (shell.environments_hub(cx), web_host(shell)) {
        hub.update(cx, |hub, cx| {
            hub.show_reading(host, web_containers(), now_ms(), cx)
        });
    }
}

fn change(path: &str, area: GitChangeArea, lines: (u32, u32)) -> GitFileChange {
    let mut change = GitFileChange::new(path, area, GitChangeKind::Modified);
    change.additions = Some(lines.0);
    change.deletions = Some(lines.1);
    change
}

/// The repository of the reference capture (`fakeSourceControl`).
pub(crate) fn edge() -> GitRepository {
    GitRepository {
        root: "/home/deploy/edge".into(),
        folders: vec!["/home/deploy".into()],
        head: GitHead {
            branch: Some("rollout".into()),
            oid: Some("4f9d2c1a".repeat(5)),
            upstream: Some("origin/rollout".into()),
            ahead: Some(1),
            behind: Some(0),
        },
        changes: vec![
            change("deploy.sh", GitChangeArea::Staged, (4, 1)),
            change("docker-compose.yml", GitChangeArea::Unstaged, (3, 2)),
            change("README.md", GitChangeArea::Unstaged, (2, 0)),
        ],
        remotes: vec![GitRemote {
            name: "origin".into(),
            url: "https://git.example.net/ops/edge.git".into(),
        }],
        ..GitRepository::default()
    }
}

/// `source-control`: a click on the rail's Source control item, with the session in the
/// folder the capture's repository is found from.
pub fn open_source_control(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(tab) = web_tab(shell) else {
        return;
    };
    shell.tabs.update(
        &tab.id,
        TabPatch {
            terminal_cwd: Some(Some("/home/deploy".into())),
            ..Default::default()
        },
    );
    shell.set_sidebar_view(SidebarView::SourceControl, cx);
    // The hub follows the session from here on.
    shell.sync_source_control(cx);
    if let Some(hub) = shell.source_control_hub(cx) {
        hub.update(cx, |hub, cx| {
            let view = hub.scope_view(hub.followed());
            let Some(scope) = view.scope else {
                return;
            };
            hub.show_reading(
                &scope,
                SourceControlStatusResponse::Ok {
                    git_version: Some("2.43.0".into()),
                    repositories: vec![edge()],
                    problems: Vec::new(),
                },
                cx,
            );
        });
    }
    leave_the_terminal(cx);
    shell.tabs_changed(cx);
}

/// The connection the File browser of `grouped-panes` shows its folder over: one of the
/// scene's own, which nothing is asked of.
const FILES_CONNECTION: &str = "scene-files";

/// web-01's home as the demo hosts lay it out (`hack/demo-hosts.mjs` upstream), with the
/// sizes and the time the reference picture shows.
fn web_home() -> SftpListResponse {
    use chrono::TimeZone;
    let modified = chrono::Local
        .with_ymd_and_hms(2026, 12, 22, 16, 6, 0)
        .single()
        .map(|at| at.timestamp_millis());
    let entry = |name: &str, kind: SftpEntryType, size: Option<u64>, mode: u32| SftpEntry {
        name: name.to_owned(),
        kind,
        size,
        mtime_ms: modified,
        mode: Some(mode),
        owner: Some("deploy".into()),
        group: Some("deploy".into()),
        target: None,
        download_ticket: None,
    };
    let folder = |name: &str| entry(name, SftpEntryType::Dir, None, 0o775);
    SftpListResponse {
        path: "/home/deploy".into(),
        entries: vec![
            folder("backups"),
            folder("bin"),
            folder("conf"),
            folder("logs"),
            entry("deploy.sh", SftpEntryType::File, Some(198), 0o775),
            entry("docker-compose.yml", SftpEntryType::File, Some(292), 0o664),
            entry("README.md", SftpEntryType::File, Some(188), 0o664),
        ],
    }
}

/// `grouped-panes`: the File browser beside web-01's terminal shows the host's home. A scene
/// dials nothing, so the browser is given the folder it would have listed: the listing is
/// there before the browser asks for it, and the pane is told a connection of the scene's.
pub fn show_host_files(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    use muxus_app::features::sftp::services::{self, SftpServices};

    let files = |tab: &&TerminalTab| tab.tool == Some(PaneTool::Files);
    let Some(id) = shell.tabs.tabs.iter().find(files).map(|tab| tab.id.clone()) else {
        return;
    };
    if !cx.has_global::<SftpServices>() {
        let backend = match sandbox_backend() {
            Ok(backend) => backend,
            Err(message) => {
                eprintln!("the scene's sandbox did not start: {message}");
                return;
            }
        };
        services::init(backend, std::rc::Rc::new(|_, _, _, _| {}), cx);
    }
    let home = web_home();
    services::services(cx).listings.update(cx, |listings, _| {
        let generation = listings.generation(FILES_CONNECTION);
        // Under the path the browser opens with and under the one the host answers with.
        for path in [".", home.path.as_str()] {
            listings.store(FILES_CONNECTION, path, home.clone(), generation);
        }
    });
    if let Some(tool) = shell.tabs.tabs.iter_mut().find(|tool| tool.id == id) {
        tool.connect_on_mount = false;
    }
    shell.tabs.update(
        &id,
        TabPatch {
            status: Some(TabStatus::Connected),
            conn_id: Some(Some(FILES_CONNECTION.to_owned())),
            ..Default::default()
        },
    );
    shell.tabs_changed(cx);
}

/// The two versions the capture compares (`fakeSourceControl`): web-01's docker-compose.yml
/// as the index has it and as the working tree does.
pub(crate) fn compose_versions() -> (String, String) {
    let original = [
        "services:",
        "  edge:",
        "    image: ghcr.io/acme/edge:2.8.1",
        "    restart: unless-stopped",
        "    ports:",
        "      - \"80:8080\"",
        "    environment:",
        "      LOG_LEVEL: info",
        "      UPSTREAM: http://cache-01:6379",
        "    healthcheck:",
        "      test: curl -fsS localhost:8080/healthz",
        "      interval: 10s",
        "",
    ]
    .join("\n");
    let modified = original
        .replace("2.8.1", "2.14.1")
        .replace("interval: 10s", "interval: 5s\n      retries: 3");
    (original, modified)
}

/// What the editor's strip says of the comparison a path names, as it says of any.
pub(crate) fn comparison_label(path: &str) -> Option<ForeignTabLabel> {
    let tab = parse_diff_tab_path(path)?;
    let file = diff_tab_file(&tab);
    Some(ForeignTabLabel {
        name: tab.request.title.clone(),
        tooltip: Some(diff_heading(&tab)),
        icon_name: file.rsplit('/').next().unwrap_or(file).to_owned(),
    })
}

/// The comparisons of a scene: the editor shows them as it shows any, but with the two
/// versions the scene brings, since there is no repository to read them from.
struct SceneComparisons {
    backend: muxus_session::Backend,
}

impl ForeignTabKind for SceneComparisons {
    fn claims(&self, path: &str, _: &EditorSource) -> bool {
        parse_diff_tab_path(path).is_some()
    }

    fn label(&self, path: &str) -> Option<ForeignTabLabel> {
        comparison_label(path)
    }

    fn open(&self, request: ForeignTabRequest, window: &mut Window, cx: &mut App) -> ForeignTab {
        let tab = parse_diff_tab_path(&request.path).unwrap_or_else(|| DiffTab {
            target: SourceControlTarget::Local,
            root: String::new(),
            request: DiffRequest {
                title: String::new(),
                original: None,
                modified: None,
            },
        });
        let backend = self.backend.clone();
        let view = cx.new(|cx| {
            let mut view = GitDiffTab::new(tab, backend, cx).in_editor(&request.tab_id, cx);
            let (original, modified) = compose_versions();
            let text = |text| SourceControlFileResponse::Ok { text };
            view.show(text(original), text(modified), cx);
            view
        });
        let host = request.host;
        window
            .subscribe(
                &view,
                cx,
                move |_, event: &GitDiffEvent, window, cx| match event {
                    GitDiffEvent::OpenFile { path } => host.open_file(path, cx),
                    GitDiffEvent::Close => host.close(window, cx),
                },
            )
            .detach();
        ForeignTab {
            focus: Some(view.focus_handle(cx)),
            view: view.into(),
        }
    }
}

/// `source-control`: a click on the change of docker-compose.yml, which opens the index
/// against the working tree beside the session's files, in the tab the next one takes over.
pub fn open_compose_change(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    use muxus_app::features::sftp::services::{self, SftpServices};

    let Some(backend) = shell.panels.scene_backend.clone() else {
        return;
    };
    // The editor the comparison is a tab of works with the files' services.
    if !cx.has_global::<SftpServices>() {
        services::init(backend.clone(), std::rc::Rc::new(|_, _, _, _| {}), cx);
    }
    register_foreign_tab_kind(std::rc::Rc::new(SceneComparisons { backend }), cx);
    let Some(hub) = shell.source_control_hub(cx) else {
        return;
    };
    hub.update(cx, |hub, cx| {
        let Some(scope) = hub.scope_view(hub.followed()).scope else {
            return;
        };
        let repository = edge();
        let compose = |change: &&GitFileChange| change.path == "docker-compose.yml";
        if let Some(change) = repository.changes.iter().find(compose) {
            hub.open_diff(&scope, &repository.root, working_diff(change), false, cx);
        }
    });
}
