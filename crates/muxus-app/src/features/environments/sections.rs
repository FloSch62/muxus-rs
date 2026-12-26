//! One section per tool a host has (`components/environments/EnvironmentSections.tsx`):
//! Docker and Podman containers grouped by Compose project, Containerlab labs,
//! Proxmox guests and libvirt domains, each line with its actions. Routine
//! inactive items fold away under their owner.

use muxus_core::environments::{
    ComposeAction, ContainerAction, ContainerInfo, ContainerRuntimeEnvironment, ContainerShell,
    ContainerlabEnvironment, ContainerlabLab, EnvironmentAction, EnvironmentTarget, LibvirtAction,
    LibvirtDomain, LibvirtEnvironment, LibvirtUri, ProxmoxAction, ProxmoxEnvironment, ProxmoxGuest,
    ProxmoxGuestType, environment_command_line,
};
use muxus_ui::gpui_kit::{AnyElement, Context, Window};
use muxus_ui::icon::icon;
use muxus_ui::theme::Theme;

use super::hosts::JumpHostOptions;
use super::listening_ports::published_container_ports;
use super::model::{
    EnvironmentHost, EnvironmentKind, HostEnvironmentsEntry, is_running, plain_containers,
};
use super::panel::{EnvironmentsPanel, GuestRef, MenuEntry, PanelAction};
use super::sessions::{NODE_USER, containerlab_node_entry, node_uses_ssh, port_scheme};
use super::tree::{
    Health, LineSpec, LineStatus, PanelWidth, chip_row, note_line, port_chip, status_dot, tree_line,
};
use super::workload_groups::{container_failed, container_group, domain_group, guest_group};

/// What a section is drawn for (`SectionProps`). The search text, the open lines and the
/// actions are the panel's.
#[derive(Clone, Copy)]
pub(super) struct Section<'a> {
    pub entry: &'a HostEnvironmentsEntry,
    /// In the tool view, the host takes the tool's place on the heading.
    pub by_tool: bool,
    pub depth: usize,
    pub width: PanelWidth,
    pub theme: &'a Theme,
}

/// How Muxus says a feature needs the built-in SSH client (`unavailableWithSystemOpenSsh`).
pub(super) fn unavailable_with_system_open_ssh(what: &str) -> String {
    format!("{what} is not available with system OpenSSH")
}

/// A saved host only exists as a jump hop inside Muxus, and only the ssh program can log in to
/// a host set to use it, so such a host has no way to be jumped through (`jumpUnavailable`).
fn jump_unavailable(host: &EnvironmentHost) -> bool {
    host.uses_system_open_ssh()
        && host
            .profile
            .as_ref()
            .is_some_and(|profile| profile.profile_id.is_some())
}

/// Whether the host editor opens to finish it, or it is added at once (`addToHostsLabel`).
fn add_to_hosts_label(opens_editor: bool) -> &'static str {
    if opens_editor {
        "Add to hosts…"
    } else {
        "Add to hosts"
    }
}

pub(super) fn matches(filter: &str, values: &[Option<&str>]) -> bool {
    filter.is_empty()
        || values
            .iter()
            .flatten()
            .any(|value| value.to_lowercase().contains(filter))
}

/// `bytes`: a size with one decimal under 10 of its unit.
fn bytes(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| *value != 0.) else {
        return "0 B".into();
    };
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = value;
    let mut unit = 0;
    while size >= 1024. && unit < UNITS.len() - 1 {
        size /= 1024.;
        unit += 1;
    }
    if size >= 10. || unit == 0 {
        format!("{size:.0} {}", UNITS[unit])
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

fn container_health(container: &ContainerInfo) -> Health {
    if is_running(&container.state) {
        return Health::Up;
    }
    if matches!(
        container.state.as_str(),
        "restarting" | "paused" | "created"
    ) {
        return Health::Warn;
    }
    if container_failed(container) {
        return Health::Down;
    }
    Health::Off
}

/// Items in the order they are listed: those in view first, then each folded group in the
/// order it was first met (`WorkloadList`).
pub(super) struct Folded<'a, T> {
    pub visible: Vec<&'a T>,
    pub groups: Vec<(&'static str, Vec<&'a T>)>,
}

pub(super) fn fold<'a, T>(
    items: &[&'a T],
    group_of: impl Fn(&T) -> Option<&'static str>,
) -> Folded<'a, T> {
    let mut folded = Folded {
        visible: Vec::new(),
        groups: Vec::new(),
    };
    for item in items.iter().copied() {
        match group_of(item) {
            None => folded.visible.push(item),
            Some(label) => match folded.groups.iter_mut().find(|(known, _)| *known == label) {
                Some((_, group)) => group.push(item),
                None => folded.groups.push((label, vec![item])),
            },
        }
    }
    folded
}

impl EnvironmentsPanel {
    /// Keep routine inactive items within their owning host, project or context. A
    /// disclosure is drawn only when this list has something to fold (`WorkloadList`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn workload_list<T>(
        &mut self,
        section: &Section,
        items: &[&T],
        group_of: impl Fn(&T) -> Option<&'static str>,
        scope: &str,
        depth: usize,
        cx: &mut Context<Self>,
        mut line: impl FnMut(&mut Self, &T, usize, &mut Context<Self>) -> Vec<AnyElement>,
    ) -> Vec<AnyElement> {
        let folded = fold(items, group_of);
        let mut lines = Vec::new();
        for item in folded.visible {
            lines.extend(line(self, item, depth, cx));
        }
        for (label, group) in folded.groups {
            let key = format!("{scope}/group/{label}");
            let open = self.is_open(&key, false);
            let spec = LineSpec::new(key.clone(), depth, label)
                .count(group.len())
                .open(open);
            let click = self.line_click(Some((key, false)), None, cx);
            lines.push(tree_line(spec, section.width, section.theme, click));
            if open {
                for item in group {
                    lines.extend(line(self, item, depth + 1, cx));
                }
            }
        }
        lines
    }

    // -----------------------------------------------------------------------
    // Docker and Podman
    // -----------------------------------------------------------------------

    pub(super) fn containers_section(
        &mut self,
        section: &Section,
        environment: &ContainerRuntimeEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let depth = section.depth;
        let kind = EnvironmentKind::runtime(environment.runtime);
        let all = plain_containers(&environment.containers);
        let running = all.iter().filter(|c| is_running(&c.state)).count();
        let filter = self.filter.clone();
        let matching: Vec<&ContainerInfo> = all
            .iter()
            .copied()
            .filter(|c| {
                matches(
                    &filter,
                    &[Some(&c.name), Some(&c.image), c.compose_project.as_deref()],
                )
            })
            .collect();
        if !filter.is_empty() && matching.is_empty() {
            return Vec::new();
        }
        let key = format!("{}/{}", host.key, environment.runtime.as_str());
        let open = self.is_open(&key, true);
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            kind.into(),
            key.clone(),
            open,
            environment.version.clone(),
            Some(LineStatus::Text(
                format!("{running} of {} running", all.len()).into(),
            )),
            Vec::new(),
            click,
            window,
            cx,
        )];
        if !open {
            return lines;
        }
        // Compose projects in the order their first container was met.
        let mut projects: Vec<(String, Vec<&ContainerInfo>)> = Vec::new();
        let mut standalone = Vec::new();
        for container in &matching {
            match &container.compose_project {
                Some(project) => match projects.iter_mut().find(|(known, _)| known == project) {
                    Some((_, containers)) => containers.push(container),
                    None => projects.push((project.clone(), vec![container])),
                },
                None => standalone.push(*container),
            }
        }
        for (project, containers) in projects {
            lines.extend(self.compose_group(section, environment, &project, &containers, cx));
        }
        lines.extend(self.workload_list(
            section,
            &standalone,
            container_group,
            &key,
            depth + 1,
            cx,
            |this, container, depth, cx| {
                vec![this.container_line(section, environment, container, depth, cx)]
            },
        ));
        if all.is_empty() {
            lines.push(note_line(
                depth + 1,
                "No containers.",
                section.theme.palette.text.secondary,
            ));
        }
        lines
    }

    fn compose_group(
        &mut self,
        section: &Section,
        environment: &ContainerRuntimeEnvironment,
        project: &str,
        containers: &[&ContainerInfo],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let depth = section.depth + 1;
        let theme = section.theme;
        let key = format!(
            "{}/{}/compose/{project}",
            host.key,
            environment.runtime.as_str()
        );
        let stopped = containers
            .iter()
            .all(|container| container_group(container).is_some());
        let open = self.is_open(&key, !stopped);
        let running = containers.iter().filter(|c| is_running(&c.state)).count();
        let compose = |action: ComposeAction| PanelAction::Act {
            host: host.clone(),
            action: EnvironmentAction::Compose {
                runtime: environment.runtime,
                project: project.to_string(),
                action,
            },
            confirm: (action == ComposeAction::Stop).then(|| {
                (
                    format!("Stop {project}?"),
                    "Every container of the Compose project stops.".to_string(),
                )
            }),
        };
        let spec = LineSpec::new(key.clone(), depth, project.to_string())
            .icon(icon("LayersOutlined", 16., theme.palette.text.secondary))
            .detail("Compose")
            .status_text(if stopped {
                format!("{} stopped", containers.len())
            } else {
                format!("{running} of {} running", containers.len())
            })
            .open(open);
        let spec = self.with_menu(
            spec,
            format!("env-compose-menu-{key}"),
            format!("More actions for {project}"),
            vec![
                MenuEntry::new("Start project", compose(ComposeAction::Start)),
                MenuEntry::new("Restart project", compose(ComposeAction::Restart)),
                MenuEntry::new("Stop project…", compose(ComposeAction::Stop)).destructive(),
            ],
            cx,
        );
        let click = self.line_click(Some((key.clone(), !stopped)), None, cx);
        let mut lines = vec![tree_line(spec, section.width, theme, click)];
        if open {
            // A project that is stopped altogether lists its containers as they are.
            lines.extend(self.workload_list(
                section,
                containers,
                |container| {
                    if stopped {
                        None
                    } else {
                        container_group(container)
                    }
                },
                &key,
                depth + 1,
                cx,
                |this, container, depth, cx| {
                    vec![this.container_line(section, environment, container, depth, cx)]
                },
            ));
        }
        lines
    }

    fn container_line(
        &mut self,
        section: &Section,
        environment: &ContainerRuntimeEnvironment,
        container: &ContainerInfo,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &section.entry.host;
        let theme = section.theme;
        let runtime = environment.runtime;
        let up = is_running(&container.state);
        let paused = container.state == "paused";
        let can_start = matches!(container.state.as_str(), "created" | "stopped" | "exited");
        let name = container.name.clone();
        let shell = |shell: Option<ContainerShell>| {
            PanelAction::Target(
                host.clone(),
                EnvironmentTarget::Container {
                    runtime,
                    container: name.clone(),
                    shell,
                },
            )
        };
        let logs = PanelAction::Target(
            host.clone(),
            EnvironmentTarget::ContainerLogs {
                runtime,
                container: name.clone(),
            },
        );
        let lifecycle = |action: ContainerAction| PanelAction::Act {
            host: host.clone(),
            action: EnvironmentAction::Container {
                runtime,
                container: name.clone(),
                action,
            },
            confirm: match action {
                ContainerAction::Stop => Some((
                    format!("Stop {name}?"),
                    "Its processes are asked to exit.".to_string(),
                )),
                ContainerAction::Remove => Some((
                    format!("Remove {name}?"),
                    format!(
                        "{}, with what it wrote outside its volumes. Its image and named volumes are kept.",
                        if up {
                            "The container is stopped and deleted"
                        } else {
                            "The container is deleted"
                        }
                    ),
                )),
                _ => None,
            },
        };
        let mut menu: Vec<MenuEntry> = Vec::new();
        if up {
            menu.push(MenuEntry::new(
                "Shell (bash)",
                shell(Some(ContainerShell::Bash)),
            ));
            menu.push(MenuEntry::new("Shell (sh)", shell(Some(ContainerShell::Sh))).divider());
            menu.push(MenuEntry::new(
                "Restart",
                lifecycle(ContainerAction::Restart),
            ));
            menu.push(MenuEntry::new("Pause", lifecycle(ContainerAction::Pause)));
            menu.push(
                MenuEntry::new("Stop…", lifecycle(ContainerAction::Stop))
                    .destructive()
                    .divider(),
            );
        } else if paused {
            menu.push(MenuEntry::new("Resume", lifecycle(ContainerAction::Unpause)).divider());
        } else if can_start {
            menu.push(MenuEntry::new("Start", lifecycle(ContainerAction::Start)).divider());
        }
        let target = EnvironmentTarget::Container {
            runtime,
            container: name.clone(),
            shell: None,
        };
        menu.push(MenuEntry::new(
            add_to_hosts_label(host.profile.is_some()),
            PanelAction::AddEnter {
                host: host.clone(),
                name: name.clone(),
                target: target.clone(),
            },
        ));
        menu.push(
            MenuEntry::new(
                "Copy exec command",
                PanelAction::Copy(environment_command_line(&target).unwrap_or_default()),
            )
            .divider(),
        );
        menu.push(MenuEntry::new("Remove…", lifecycle(ContainerAction::Remove)).destructive());

        let ports_hint = container
            .ports
            .iter()
            .map(|port| match port.host_port {
                Some(host_port) => format!(
                    "{}{host_port}→{}/{}",
                    port.host_ip
                        .as_ref()
                        .map(|ip| format!("{ip}:"))
                        .unwrap_or_default(),
                    port.container_port,
                    port.protocol
                ),
                None => format!("{}/{}", port.container_port, port.protocol),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let id = format!("{}/{}/{}", host.key, runtime.as_str(), container.id);
        let mut spec = LineSpec::new(id.clone(), depth, name.clone())
            .icon(status_dot(container_health(container), theme))
            .detail(container.image.clone())
            .status_text(container.status.clone())
            .hint("Image", container.image.clone())
            .hint("Status", container.status.clone())
            .hint("Compose", container.compose_project.clone())
            .hint(
                "ID",
                muxus_core::js::utf16_prefix(&container.id, 12).to_string(),
            )
            .hint("Ports", ports_hint);
        spec.detail_mono = true;
        spec.port_columns = true;
        spec.dim = container_group(container).is_some();
        if up {
            spec = spec.action(self.line_action(
                format!("env-shell-{id}"),
                "Open shell",
                "TerminalOutlined",
                shell(None),
                false,
                cx,
            ));
        }
        if can_start {
            spec = spec.action(self.line_action(
                format!("env-start-{id}"),
                "Start",
                "PlayArrowOutlined",
                lifecycle(ContainerAction::Start),
                false,
                cx,
            ));
        }
        if paused {
            spec = spec.action(self.line_action(
                format!("env-resume-{id}"),
                "Resume",
                "PlayArrowOutlined",
                lifecycle(ContainerAction::Unpause),
                false,
                cx,
            ));
        }
        spec = spec.action(self.line_action(
            format!("env-logs-{id}"),
            "Follow logs",
            "SubjectOutlined",
            logs.clone(),
            false,
            cx,
        ));
        spec = self.with_menu(
            spec,
            format!("env-menu-{id}"),
            format!("More actions for {name}"),
            menu,
            cx,
        );
        if up {
            let system = host.uses_system_open_ssh();
            for port in container
                .ports
                .iter()
                .filter(|port| port.host_port.is_some_and(|p| p != 0) && port.protocol == "tcp")
            {
                let host_port = port.host_port.unwrap_or_default();
                let scheme = port_scheme(host_port);
                let title = if system {
                    unavailable_with_system_open_ssh("Open this port")
                } else {
                    format!(
                        "Open {scheme}://…:{host_port}{}",
                        if host.profile.is_some() {
                            format!(", forwarded from {}", host.label)
                        } else {
                            String::new()
                        }
                    )
                };
                let action = PanelAction::Port {
                    host: host.clone(),
                    address: port.host_ip.clone(),
                    port: host_port,
                    scheme,
                };
                spec = spec.port(port_chip(
                    format!("env-port-{id}-{host_port}-{}", port.container_port),
                    if host_port == port.container_port {
                        host_port.to_string()
                    } else {
                        format!("{host_port} → {}", port.container_port)
                    },
                    title,
                    system,
                    self.on(action, cx),
                    theme,
                ));
            }
        }
        let open = if up { shell(None) } else { logs };
        let click = self.line_click(None, Some(open), cx);
        tree_line(spec, section.width, theme, click)
    }

    // -----------------------------------------------------------------------
    // Containerlab
    // -----------------------------------------------------------------------

    pub(super) fn containerlab_section(
        &mut self,
        section: &Section,
        environment: &ContainerlabEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let filter = self.filter.clone();
        let labs: Vec<&ContainerlabLab> = environment
            .labs
            .iter()
            .filter(|lab| {
                matches(&filter, &[Some(&lab.name)])
                    || lab.nodes.iter().any(|node| {
                        matches(
                            &filter,
                            &[Some(&node.name), Some(&node.kind), node.ipv4.as_deref()],
                        )
                    })
            })
            .collect();
        if !filter.is_empty() && labs.is_empty() {
            return Vec::new();
        }
        let key = format!("{}/containerlab", host.key);
        let open = self.is_open(&key, true);
        let count = environment.labs.len();
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            EnvironmentKind::Containerlab.into(),
            key,
            open,
            None,
            Some(LineStatus::Text(
                format!("{count} lab{}", if count == 1 { "" } else { "s" }).into(),
            )),
            Vec::new(),
            click,
            window,
            cx,
        )];
        if open {
            for lab in labs {
                lines.extend(self.lab_lines(section, lab, cx));
            }
        }
        lines
    }

    fn lab_lines(
        &mut self,
        section: &Section,
        lab: &ContainerlabLab,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let theme = section.theme;
        let depth = section.depth + 1;
        let key = format!("{}/containerlab/{}", host.key, lab.name);
        let open = self.is_open(&key, true);
        let running = lab
            .nodes
            .iter()
            .filter(|node| is_running(&node.state))
            .count();
        let filter = self.filter.clone();
        let lab_matches = matches(&filter, &[Some(&lab.name)]);
        let nodes: Vec<_> = lab
            .nodes
            .iter()
            .filter(|node| {
                lab_matches
                    || matches(
                        &filter,
                        &[Some(&node.name), Some(&node.kind), node.ipv4.as_deref()],
                    )
            })
            .collect();
        let file = lab
            .topology_file
            .as_ref()
            .map(|file| file.rsplit('/').next().unwrap_or(file).to_string());
        let health = if running == lab.nodes.len() {
            Health::Up
        } else if running > 0 {
            Health::Warn
        } else {
            Health::Off
        };
        let mut spec = LineSpec::new(key.clone(), depth, lab.name.clone())
            .icon(status_dot(health, theme))
            .maybe_detail(file)
            .status_text(format!("{running} / {} nodes", lab.nodes.len()))
            .hint("Topology", lab.topology_file.clone())
            .hint("Owner", lab.owner.clone())
            .hint("Nodes", format!("{running} of {} running", lab.nodes.len()))
            // Containerlab's own containers, such as the ones holding a node's network namespace.
            .hint(
                "Helpers",
                lab.helpers.filter(|helpers| *helpers != 0).map(|helpers| {
                    format!(
                        "{helpers} container{}, not listed",
                        if helpers == 1 { "" } else { "s" }
                    )
                }),
            )
            .open(open)
            .action(self.line_action(
                format!("env-topology-{key}"),
                "Show topology",
                "HubOutlined",
                PanelAction::Topology {
                    host: host.clone(),
                    lab: lab.clone(),
                },
                lab.topology_file.is_none(),
                cx,
            ));
        spec.emphasis = true;
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![tree_line(spec, section.width, theme, click)];
        if !open {
            return lines;
        }
        let system = host.uses_system_open_ssh();
        for node in &nodes {
            let up = is_running(&node.state);
            let ssh = node_uses_ssh(node);
            let open_node = PanelAction::Open(containerlab_node_entry(host, lab, node));
            let container_target = EnvironmentTarget::Container {
                runtime: lab.runtime,
                container: node.container.clone(),
                shell: None,
            };
            let name = format!("{}-{}", lab.name, node.name);
            let mut menu = vec![
                MenuEntry::new(
                    "Shell in the container",
                    PanelAction::Target(host.clone(), container_target.clone()),
                )
                .disabled(!up),
            ];
            if let Some(ipv4) = &node.ipv4 {
                menu.push(
                    MenuEntry::new(
                        "SSH as…",
                        PanelAction::SshAs {
                            host: host.clone(),
                            address: ipv4.clone(),
                            name: node.name.clone(),
                        },
                    )
                    .disabled(!up),
                );
            }
            menu.push(
                MenuEntry::new(
                    "Follow container logs",
                    PanelAction::Target(
                        host.clone(),
                        EnvironmentTarget::ContainerLogs {
                            runtime: lab.runtime,
                            container: node.container.clone(),
                        },
                    ),
                )
                .divider(),
            );
            if let Some(ipv4) = &node.ipv4 {
                menu.push(MenuEntry::new(
                    "Copy management address",
                    PanelAction::Copy(ipv4.clone()),
                ));
            }
            let add = match (&node.ipv4, ssh) {
                (Some(ipv4), true) => PanelAction::AddAddress {
                    host: host.clone(),
                    options: JumpHostOptions {
                        name: name.clone(),
                        address: ipv4.clone(),
                        user: Some(NODE_USER.into()),
                        group: Some(lab.name.clone()),
                    },
                },
                _ => PanelAction::AddEnter {
                    host: host.clone(),
                    name: name.clone(),
                    target: container_target,
                },
            };
            menu.push(
                MenuEntry::new(add_to_hosts_label(ssh || host.profile.is_some()), add)
                    .disabled(ssh && jump_unavailable(host)),
            );
            let published = published_container_ports(
                &section.entry.environments,
                lab.runtime,
                &node.container,
            );
            let id = format!("{key}/{}", node.container);
            let main_label = if ssh {
                let label = format!("SSH to {} as admin", node.ipv4.clone().unwrap_or_default());
                if system {
                    unavailable_with_system_open_ssh(&label)
                } else {
                    label
                }
            } else {
                "Open shell".to_string()
            };
            let mut spec = LineSpec::new(id.clone(), depth + 1, node.name.clone())
                .icon(status_dot(if up { Health::Up } else { Health::Off }, theme))
                .detail(node.kind.clone())
                .hint("Kind", node.kind.clone())
                .hint("Image", node.image.clone())
                .hint("State", node.state.clone())
                .hint("IPv4", node.ipv4.clone())
                .hint("IPv6", node.ipv6.clone())
                .hint("Container", node.container.clone())
                .hint(
                    "Ports",
                    published
                        .iter()
                        .map(|port| {
                            format!(
                                "{}→{}/{}",
                                port.host_port.unwrap_or_default(),
                                port.container_port,
                                port.protocol
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                )
                .action(self.line_action(
                    format!("env-node-{id}"),
                    main_label,
                    if ssh {
                        "LoginOutlined"
                    } else {
                        "TerminalOutlined"
                    },
                    open_node.clone(),
                    !up || (ssh && system),
                    cx,
                ));
            spec = match node.ipv4.as_ref().filter(|_| up) {
                Some(ipv4) => spec.status_mono(ipv4.clone()),
                None => spec.status_text(node.state.clone()),
            };
            spec.dim = !up;
            spec = self.with_menu(
                spec,
                format!("env-node-menu-{id}"),
                format!("More actions for {}", node.name),
                menu,
                cx,
            );
            let click = self.line_click(None, (up && !(ssh && system)).then_some(open_node), cx);
            lines.push(tree_line(spec, section.width, theme, click));
            // A node that publishes ports, such as a lab's Grafana, opens them like any container.
            if up && !published.is_empty() {
                let mut chips = Vec::new();
                for port in &published {
                    let host_port = port.host_port.unwrap_or_default();
                    let scheme = port_scheme(host_port);
                    let title = if system {
                        unavailable_with_system_open_ssh("Open this port")
                    } else {
                        format!(
                            "Open {scheme}://…:{host_port}{}",
                            if host.profile.is_some() {
                                format!(", forwarded from {}", host.label)
                            } else {
                                String::new()
                            }
                        )
                    };
                    let action = PanelAction::Port {
                        host: host.clone(),
                        address: port.host_ip.clone(),
                        port: host_port,
                        scheme,
                    };
                    chips.push(port_chip(
                        format!("env-node-port-{id}-{host_port}-{}", port.container_port),
                        format!("{host_port} → {}", port.container_port),
                        title,
                        system,
                        self.on(action, cx),
                        theme,
                    ));
                }
                lines.push(chip_row(depth + 1, chips));
            }
        }
        lines
    }

    // -----------------------------------------------------------------------
    // Proxmox VE
    // -----------------------------------------------------------------------

    pub(super) fn proxmox_section(
        &mut self,
        section: &Section,
        environment: &ProxmoxEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let theme = section.theme;
        let filter = self.filter.clone();
        let guests: Vec<&ProxmoxGuest> = environment
            .guests
            .iter()
            .filter(|guest| matches(&filter, &[Some(&guest.name), Some(&guest.vmid.to_string())]))
            .collect();
        if !filter.is_empty() && guests.is_empty() {
            return Vec::new();
        }
        let instances = environment
            .guests
            .iter()
            .filter(|guest| guest.template != Some(true));
        let running = instances
            .clone()
            .filter(|guest| guest.status == "running")
            .count();
        let system = host.uses_system_open_ssh();
        let key = format!("{}/proxmox", host.key);
        let open = self.is_open(&key, true);
        let web = self.line_action(
            format!("env-pve-web-{}", host.key),
            if system {
                unavailable_with_system_open_ssh("Open the web interface")
            } else {
                "Open the web interface (https :8006)".into()
            },
            "PublicOutlined",
            PanelAction::Port {
                host: host.clone(),
                address: Some("127.0.0.1".into()),
                port: 8006,
                scheme: "https",
            },
            system,
            cx,
        );
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            EnvironmentKind::Proxmox.into(),
            key.clone(),
            open,
            environment.version.clone(),
            Some(LineStatus::Text(
                format!("{running} of {} running", instances.count()).into(),
            )),
            vec![web],
            click,
            window,
            cx,
        )];
        if !open {
            return lines;
        }
        lines.extend(self.workload_list(
            section,
            &guests,
            guest_group,
            &key,
            section.depth + 1,
            cx,
            |this, guest, depth, cx| vec![this.guest_line(section, &key, guest, depth, cx)],
        ));
        if guests.is_empty() {
            lines.push(note_line(
                section.depth + 1,
                "No guests.",
                theme.palette.text.secondary,
            ));
        }
        lines
    }

    fn guest_line(
        &mut self,
        section: &Section,
        key: &str,
        guest: &ProxmoxGuest,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &section.entry.host;
        let theme = section.theme;
        let system = host.uses_system_open_ssh();
        let template = guest.template == Some(true);
        let up = !template && guest.status == "running";
        let can_start = !template && guest.status == "stopped";
        let lxc = guest.guest_type == ProxmoxGuestType::Lxc;
        let console_target = if lxc {
            EnvironmentTarget::ProxmoxLxc { vmid: guest.vmid }
        } else {
            EnvironmentTarget::ProxmoxSerial { vmid: guest.vmid }
        };
        let console = PanelAction::Target(host.clone(), console_target.clone());
        let power = |action: ProxmoxAction| PanelAction::Act {
            host: host.clone(),
            action: EnvironmentAction::Proxmox {
                guest_type: guest.guest_type,
                vmid: guest.vmid,
                action,
            },
            confirm: match action {
                ProxmoxAction::Stop => Some((
                    format!("Stop {}?", guest.name),
                    "The guest is switched off without shutting down.".to_string(),
                )),
                ProxmoxAction::Shutdown => Some((
                    format!("Shut down {}?", guest.name),
                    "The guest is asked to shut down.".to_string(),
                )),
                _ => None,
            },
        };
        let loaded = up && guest.maxcpu.is_some_and(|max| max != 0.);
        let load = if loaded {
            format!(
                "CPU {}% · {} / {}",
                (guest.cpu.unwrap_or(0.) * 100.).round(),
                bytes(guest.mem),
                bytes(guest.maxmem)
            )
        } else if template {
            "template".into()
        } else {
            guest.status.clone()
        };
        let kind = if lxc { "CT" } else { "VM" };
        let id = format!("{key}/{}", guest.vmid);
        let guest_ref = GuestRef::Proxmox(guest.guest_type, guest.vmid);
        let mut spec = LineSpec::new(id.clone(), depth, guest.name.clone())
            .icon(status_dot(
                if up {
                    Health::Up
                } else if guest.status == "paused" {
                    Health::Warn
                } else {
                    Health::Off
                },
                theme,
            ))
            .detail(format!(
                "{kind} {}{}",
                guest.vmid,
                guest
                    .node
                    .as_ref()
                    .map(|node| format!(" · {node}"))
                    .unwrap_or_default()
            ))
            .status_text(load.clone())
            .hint(
                "Type",
                if lxc {
                    "Container (LXC)".to_string()
                } else {
                    "Virtual machine".to_string()
                },
            )
            .hint("ID", guest.vmid.to_string())
            .hint("Node", guest.node.clone())
            .hint(
                "Status",
                if template {
                    "template".to_string()
                } else {
                    guest.status.clone()
                },
            )
            .hint("Load", loaded.then(|| load.clone()));
        spec.dim = guest_group(guest).is_some();
        if up {
            spec = spec
                .action(self.line_action(
                    format!("env-console-{id}"),
                    if lxc {
                        "Enter the container (pct enter)"
                    } else {
                        "Serial console (qm terminal)"
                    },
                    "TerminalOutlined",
                    console.clone(),
                    false,
                    cx,
                ))
                .action(self.line_action(
                    format!("env-ssh-{id}"),
                    if system {
                        unavailable_with_system_open_ssh("SSH to the guest")
                    } else {
                        "SSH to the guest".into()
                    },
                    "LoginOutlined",
                    PanelAction::SshGuest {
                        host: host.clone(),
                        guest: guest_ref.clone(),
                        name: guest.name.clone(),
                    },
                    system,
                    cx,
                ));
        }
        if can_start {
            spec = spec.action(self.line_action(
                format!("env-start-{id}"),
                "Start",
                "PlayArrowOutlined",
                power(ProxmoxAction::Start),
                false,
                cx,
            ));
        }
        let mut menu = Vec::new();
        if up {
            menu.push(MenuEntry::new("Reboot", power(ProxmoxAction::Reboot)));
            menu.push(MenuEntry::new("Shut down…", power(ProxmoxAction::Shutdown)));
            menu.push(
                MenuEntry::new("Stop (force)…", power(ProxmoxAction::Stop))
                    .destructive()
                    .divider(),
            );
        } else if can_start {
            menu.push(MenuEntry::new("Start", power(ProxmoxAction::Start)).divider());
        }
        if !template {
            menu.push(
                MenuEntry::new(
                    add_to_hosts_label(true),
                    PanelAction::AddGuest {
                        host: host.clone(),
                        name: guest.name.clone(),
                        guest: guest_ref,
                        console: console_target,
                    },
                )
                .disabled(jump_unavailable(host)),
            );
        }
        spec = self.with_menu(
            spec,
            format!("env-guest-menu-{id}"),
            format!("More actions for {}", guest.name),
            menu,
            cx,
        );
        let click = self.line_click(None, up.then_some(console), cx);
        tree_line(spec, section.width, theme, click)
    }

    // -----------------------------------------------------------------------
    // libvirt
    // -----------------------------------------------------------------------

    pub(super) fn libvirt_section(
        &mut self,
        section: &Section,
        environment: &LibvirtEnvironment,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let host = &section.entry.host;
        let theme = section.theme;
        let filter = self.filter.clone();
        let domains: Vec<&LibvirtDomain> = environment
            .domains
            .iter()
            .filter(|domain| matches(&filter, &[Some(&domain.name)]))
            .collect();
        if !filter.is_empty() && domains.is_empty() {
            return Vec::new();
        }
        let running = environment
            .domains
            .iter()
            .filter(|domain| domain.state == "running")
            .count();
        let key = format!("{}/libvirt", host.key);
        let open = self.is_open(&key, true);
        let click = self.line_click(Some((key.clone(), true)), None, cx);
        let mut lines = vec![self.tool_heading(
            section,
            EnvironmentKind::Libvirt.into(),
            key.clone(),
            open,
            environment.version.clone(),
            Some(LineStatus::Text(
                format!("{running} of {} running", environment.domains.len()).into(),
            )),
            Vec::new(),
            click,
            window,
            cx,
        )];
        if !open {
            return lines;
        }
        lines.extend(self.workload_list(
            section,
            &domains,
            domain_group,
            &key,
            section.depth + 1,
            cx,
            |this, domain, depth, cx| vec![this.domain_line(section, &key, domain, depth, cx)],
        ));
        if domains.is_empty() {
            lines.push(note_line(
                section.depth + 1,
                "No VMs.",
                theme.palette.text.secondary,
            ));
        }
        lines
    }

    fn domain_line(
        &mut self,
        section: &Section,
        key: &str,
        domain: &LibvirtDomain,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &section.entry.host;
        let theme = section.theme;
        let system = host.uses_system_open_ssh();
        let up = domain.state == "running";
        let can_start = domain.state == "shut off" || domain.state == "crashed";
        let folded = domain_group(domain).is_some();
        let console_target = EnvironmentTarget::LibvirtConsole {
            domain: domain.name.clone(),
            uri: domain.uri,
        };
        let console = PanelAction::Target(host.clone(), console_target.clone());
        let power = |action: LibvirtAction| PanelAction::Act {
            host: host.clone(),
            action: EnvironmentAction::Libvirt {
                uri: domain.uri,
                domain: domain.name.clone(),
                action,
            },
            confirm: match action {
                LibvirtAction::Destroy => Some((
                    format!("Force off {}?", domain.name),
                    "The VM is switched off without shutting down.".to_string(),
                )),
                LibvirtAction::Shutdown => Some((
                    format!("Shut down {}?", domain.name),
                    "The VM is asked to shut down.".to_string(),
                )),
                _ => None,
            },
        };
        let guest_ref = GuestRef::Libvirt(domain.uri, domain.name.clone());
        let id = format!(
            "{key}/{}:{}",
            domain.uri.map(LibvirtUri::as_str).unwrap_or(""),
            domain.name
        );
        let mut spec = LineSpec::new(id.clone(), depth, domain.name.clone())
            .icon(status_dot(
                if up {
                    Health::Up
                } else if domain.state == "crashed" {
                    Health::Down
                } else if folded {
                    Health::Off
                } else {
                    Health::Warn
                },
                theme,
            ))
            .maybe_detail((domain.uri == Some(LibvirtUri::Session)).then_some("user session"))
            .status_text(domain.state.clone())
            .hint("State", domain.state.clone())
            .hint("Connection", domain.uri.map(|uri| uri.as_str().to_string()))
            .hint("ID", domain.id.map(|id| id.to_string()));
        spec.dim = folded;
        if up {
            spec = spec
                .action(self.line_action(
                    format!("env-console-{id}"),
                    "Serial console (virsh console)",
                    "TerminalOutlined",
                    console.clone(),
                    false,
                    cx,
                ))
                .action(self.line_action(
                    format!("env-vnc-{id}"),
                    if system {
                        unavailable_with_system_open_ssh("VNC display")
                    } else {
                        "VNC display".into()
                    },
                    "ScreenShareOutlined",
                    PanelAction::Vnc {
                        host: host.clone(),
                        uri: domain.uri,
                        domain: domain.name.clone(),
                    },
                    system,
                    cx,
                ))
                .action(self.line_action(
                    format!("env-ssh-{id}"),
                    if system {
                        unavailable_with_system_open_ssh("SSH to the VM")
                    } else {
                        "SSH to the VM".into()
                    },
                    "LoginOutlined",
                    PanelAction::SshGuest {
                        host: host.clone(),
                        guest: guest_ref.clone(),
                        name: domain.name.clone(),
                    },
                    system,
                    cx,
                ));
        }
        if can_start {
            spec = spec.action(self.line_action(
                format!("env-start-{id}"),
                "Start",
                "PlayArrowOutlined",
                power(LibvirtAction::Start),
                false,
                cx,
            ));
        }
        let mut menu = Vec::new();
        if up {
            menu.push(MenuEntry::new("Reboot", power(LibvirtAction::Reboot)));
            menu.push(MenuEntry::new("Shut down…", power(LibvirtAction::Shutdown)));
            menu.push(
                MenuEntry::new("Force off…", power(LibvirtAction::Destroy))
                    .destructive()
                    .divider(),
            );
        } else if can_start {
            menu.push(MenuEntry::new("Start", power(LibvirtAction::Start)).divider());
        }
        menu.push(
            MenuEntry::new(
                add_to_hosts_label(true),
                PanelAction::AddGuest {
                    host: host.clone(),
                    name: domain.name.clone(),
                    guest: guest_ref,
                    console: console_target,
                },
            )
            .disabled(jump_unavailable(host)),
        );
        spec = self.with_menu(
            spec,
            format!("env-domain-menu-{id}"),
            format!("More actions for {}", domain.name),
            menu,
            cx,
        );
        let click = self.line_click(None, up.then_some(console), cx);
        tree_line(spec, section.width, theme, click)
    }
}
