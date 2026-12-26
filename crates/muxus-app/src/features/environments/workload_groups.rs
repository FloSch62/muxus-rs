//! How the Workloads panel groups what hosts run (`client/src/workload-groups.ts`):
//! the tools found across the hosts, the tool or host the panel opens on, and
//! the routine inactive items that fold away under their owner.

use muxus_core::environments::{
    ContainerInfo, HostEnvironment, KubernetesPod, LibvirtDomain, ProxmoxGuest,
};

use super::model::{EnvironmentKind, EnvironmentStatus, HostEnvironmentsEntry, pod_workload};

/// A tool of the panel: one of the kinds discovery finds, or a host's listening ports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum WorkloadTool {
    Kind(EnvironmentKind),
    Ports,
}

impl WorkloadTool {
    /// The name the client-state and element ids use.
    pub fn id(self) -> &'static str {
        match self {
            WorkloadTool::Kind(EnvironmentKind::Docker) => "docker",
            WorkloadTool::Kind(EnvironmentKind::Podman) => "podman",
            WorkloadTool::Kind(EnvironmentKind::Containerlab) => "containerlab",
            WorkloadTool::Kind(EnvironmentKind::Kubernetes) => "kubernetes",
            WorkloadTool::Kind(EnvironmentKind::Proxmox) => "proxmox",
            WorkloadTool::Kind(EnvironmentKind::Libvirt) => "libvirt",
            WorkloadTool::Kind(EnvironmentKind::Rex) => "rex",
            WorkloadTool::Kind(EnvironmentKind::Tmux) => "tmux",
            WorkloadTool::Ports => "ports",
        }
    }
}

impl From<EnvironmentKind> for WorkloadTool {
    fn from(kind: EnvironmentKind) -> Self {
        WorkloadTool::Kind(kind)
    }
}

/// What the tool view shows: every tool as an index, or one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolView {
    All,
    Tool(WorkloadTool),
}

const TOOL_ORDER: [WorkloadTool; 9] = [
    WorkloadTool::Kind(EnvironmentKind::Docker),
    WorkloadTool::Kind(EnvironmentKind::Podman),
    WorkloadTool::Kind(EnvironmentKind::Containerlab),
    WorkloadTool::Kind(EnvironmentKind::Kubernetes),
    WorkloadTool::Kind(EnvironmentKind::Proxmox),
    WorkloadTool::Kind(EnvironmentKind::Libvirt),
    WorkloadTool::Kind(EnvironmentKind::Rex),
    WorkloadTool::Kind(EnvironmentKind::Tmux),
    WorkloadTool::Ports,
];

/// The tool an environment belongs to (`workloadTool`).
pub fn workload_tool(environment: &HostEnvironment) -> EnvironmentKind {
    EnvironmentKind::of(environment)
}

/// A tool with nothing to list. A tool with folded items still has workloads (`idleTool`).
pub fn idle_tool(environment: &HostEnvironment) -> bool {
    match environment {
        HostEnvironment::Containers(runtime) => !runtime
            .containers
            .iter()
            .any(|container| container.containerlab.is_none()),
        HostEnvironment::Containerlab(lab) => lab.labs.is_empty(),
        HostEnvironment::Kubernetes(kube) => kube.contexts.is_empty(),
        HostEnvironment::Proxmox(pve) => pve.guests.is_empty(),
        HostEnvironment::Libvirt(libvirt) => libvirt.domains.is_empty(),
        HostEnvironment::Rex(rex) => rex.sessions.is_empty(),
        HostEnvironment::Tmux(tmux) => tmux.sessions.is_empty(),
    }
}

/// Keep ports available during a refresh, including on hosts with no other tools (`hasPorts`).
pub fn has_ports(host: &HostEnvironmentsEntry) -> bool {
    host.status == EnvironmentStatus::Ready
        || (host.status == EnvironmentStatus::Loading && host.sampled_at.is_some())
}

/// One entry per installed tool, independent of host order and the text filter
/// (`workloadTools`).
pub fn workload_tools(hosts: &[HostEnvironmentsEntry]) -> Vec<WorkloadTool> {
    let mut found: Vec<WorkloadTool> = Vec::new();
    let mut add = |tool: WorkloadTool| {
        if !found.contains(&tool) {
            found.push(tool);
        }
    };
    for host in hosts {
        for environment in &host.environments {
            add(workload_tool(environment).into());
        }
        for problem in &host.problems {
            add(EnvironmentKind::provider(problem.provider).into());
        }
        if has_ports(host) {
            add(WorkloadTool::Ports);
        }
    }
    TOOL_ORDER
        .into_iter()
        .filter(|tool| found.contains(tool))
        .collect()
}

/// Prefer a populated tool until the user picks a tab (`workloadToolView`).
pub fn workload_tool_view(
    tools: &[WorkloadTool],
    hosts: &[HostEnvironmentsEntry],
    picked: Option<ToolView>,
) -> ToolView {
    match picked {
        Some(ToolView::All) => return ToolView::All,
        Some(ToolView::Tool(tool)) if tools.contains(&tool) => return ToolView::Tool(tool),
        _ => {}
    }
    tools
        .iter()
        .find(|tool| {
            hosts.iter().any(|host| {
                host.environments.iter().any(|environment| {
                    WorkloadTool::from(workload_tool(environment)) == **tool
                        && !idle_tool(environment)
                })
            })
        })
        .or(tools.first())
        .map(|tool| ToolView::Tool(*tool))
        .unwrap_or(ToolView::All)
}

/// The host the panel shows: the chosen one, else one with workloads when
/// this computer has none (`workloadHost`).
pub fn workload_host<'a>(
    hosts: &'a [HostEnvironmentsEntry],
    key: Option<&str>,
) -> Option<&'a HostEnvironmentsEntry> {
    hosts
        .iter()
        .find(|host| Some(host.key()) == key)
        .or_else(|| {
            hosts.iter().find(|host| {
                host.environments
                    .iter()
                    .any(|environment| !idle_tool(environment))
            })
        })
        .or(hosts.first())
}

/// The hosts that have a tool, or failed to read it (`hostsForTool`).
pub fn hosts_for_tool(
    hosts: &[HostEnvironmentsEntry],
    tool: WorkloadTool,
) -> Vec<&HostEnvironmentsEntry> {
    hosts
        .iter()
        .filter(|host| match tool {
            WorkloadTool::Ports => has_ports(host),
            WorkloadTool::Kind(kind) => {
                host.environments
                    .iter()
                    .any(|environment| workload_tool(environment) == kind)
                    || host
                        .problems
                        .iter()
                        .any(|problem| EnvironmentKind::provider(problem.provider) == kind)
            }
        })
        .collect()
}

/// `/^exited \([1-9]\d*\)/i`: the engine's status of a container that exited with an error.
fn exited_with_error(status: &str) -> bool {
    let Some(head) = status.get(..8) else {
        return false;
    };
    if !head.eq_ignore_ascii_case("exited (") {
        return false;
    }
    let rest = &status[8..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && !rest.starts_with('0') && rest[digits..].starts_with(')')
}

/// A failed exit is actionable. Only ordinary stops belong in the folded list
/// (`containerFailed`).
pub fn container_failed(container: &ContainerInfo) -> bool {
    container.state == "dead" || exited_with_error(&container.status)
}

/// The folded list a container belongs in, if any (`containerGroup`).
pub fn container_group(container: &ContainerInfo) -> Option<&'static str> {
    ((container.state == "exited" || container.state == "stopped") && !container_failed(container))
        .then_some("Stopped containers")
}

/// The folded list a Proxmox guest belongs in, if any (`guestGroup`).
pub fn guest_group(guest: &ProxmoxGuest) -> Option<&'static str> {
    if guest.template == Some(true) {
        return Some("Templates");
    }
    (guest.status == "stopped").then_some("Stopped guests")
}

/// The folded list a VM belongs in, if any (`domainGroup`).
pub fn domain_group(domain: &LibvirtDomain) -> Option<&'static str> {
    (domain.state == "shut off").then_some("Shut off VMs")
}

/// The pods of one workload, or the completed pods of one namespace (`PodGroup`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PodGroup {
    /// What tells the group from the others of its list.
    pub id: String,
    pub label: String,
    pub kind: Option<String>,
    pub namespace: String,
    pub completed: bool,
    pub pods: Vec<KubernetesPod>,
}

/// Successful jobs have finished. Count readiness only for the remaining pods,
/// keeping failed runs with their workload and namespaces separate (`podGroups`).
pub fn pod_groups(pods: &[KubernetesPod]) -> Vec<PodGroup> {
    let mut active: Vec<PodGroup> = Vec::new();
    let mut finished: Vec<PodGroup> = Vec::new();
    for pod in pods {
        let completed = pod.phase == "Succeeded";
        let workload = if completed { None } else { pod_workload(pod) };
        let id = match (&workload, completed) {
            (_, true) => format!("{}/completed", pod.namespace),
            (Some((kind, name)), false) => format!("{}/{kind}/{name}", pod.namespace),
            (None, false) => format!("{}//", pod.namespace),
        };
        let groups = if completed {
            &mut finished
        } else {
            &mut active
        };
        let index = match groups.iter().position(|group| group.id == id) {
            Some(index) => index,
            None => {
                groups.push(PodGroup {
                    id,
                    label: if completed {
                        "Completed pods".into()
                    } else {
                        workload
                            .as_ref()
                            .map(|(_, name)| name.clone())
                            .unwrap_or_else(|| "Standalone pods".into())
                    },
                    kind: workload.as_ref().map(|(kind, _)| kind.clone()),
                    namespace: pod.namespace.clone(),
                    completed,
                    pods: Vec::new(),
                });
                groups.len() - 1
            }
        };
        groups[index].pods.push(pod.clone());
    }
    active.extend(finished);
    active
}

#[cfg(test)]
mod tests;
