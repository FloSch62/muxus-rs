//! Quick launcher entries for what runs on the hosts read so far
//! (`client/src/environment-launcher.ts`).

use std::collections::HashSet;

use muxus_core::environments::{EnvironmentTarget, HostEnvironment, LibvirtUri, ProxmoxGuestType};
use muxus_core::rex::{RexSession, SessionServer};

use super::model::{
    EnvironmentHost, EnvironmentKind, HostEnvironmentsEntry, is_running, plain_containers,
};
use super::sessions::{containerlab_node_entry, environment_entry, node_uses_ssh};
use crate::features::rex::hosts::{RexHostRecord, rex_record_host};
use crate::features::rex::info::{rex_status_label, rex_tab_title, rex_terminals, server_name};
use crate::features::rex::section::RexRequest;
use crate::state::tabs::SessionSetEntry;

/// What running a launcher entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum EnvironmentLaunch {
    /// Open a session: a container's shell, a lab node, a guest's console.
    Open(Box<SessionSetEntry>),
    /// Show the host in the containers and VMs panel (clusters and labs).
    ShowHost(Box<EnvironmentHost>),
    /// Attach to a terminal a Rex server or tmux keeps running: the window hands the
    /// request to its `RexHub` (`RexHub::request`).
    Kept(Box<RexRequest>),
}

/// One container, lab node, guest, VM or cluster the launcher can open.
#[derive(Clone, Debug, PartialEq)]
pub struct EnvironmentLaunchItem {
    pub id: String,
    pub kind: EnvironmentKind,
    pub label: String,
    pub detail: String,
    pub keywords: Vec<String>,
    pub launch: EnvironmentLaunch,
}

/// Everything running on the hosts read so far, ready to open from the quick
/// launcher. Only what is running is offered; clusters and labs open their
/// host in the panel (`environmentLaunchItems`).
pub fn environment_launch_items(entries: &[HostEnvironmentsEntry]) -> Vec<EnvironmentLaunchItem> {
    let mut items = Vec::new();
    for entry in entries {
        let host = &entry.host;
        let where_ = host.label.clone();
        for environment in &entry.environments {
            match environment {
                HostEnvironment::Containers(runtime) => {
                    let kind = EnvironmentKind::runtime(runtime.runtime);
                    for container in plain_containers(&runtime.containers) {
                        if !is_running(&container.state) {
                            continue;
                        }
                        let project = container
                            .compose_project
                            .as_ref()
                            .map(|project| format!(" · {project}"))
                            .unwrap_or_default();
                        items.push(EnvironmentLaunchItem {
                            id: format!(
                                "environment:{}:{}:{}",
                                host.key,
                                runtime.runtime.as_str(),
                                container.name
                            ),
                            kind,
                            label: container.name.clone(),
                            detail: format!(
                                "{where_} › {}{project} · {}",
                                kind.label(),
                                container.image
                            ),
                            keywords: vec![
                                "container".into(),
                                runtime.runtime.as_str().into(),
                                container.image.clone(),
                                container.compose_project.clone().unwrap_or_default(),
                                where_.clone(),
                            ],
                            launch: EnvironmentLaunch::Open(Box::new(environment_entry(
                                host,
                                EnvironmentTarget::Container {
                                    runtime: runtime.runtime,
                                    container: container.name.clone(),
                                    shell: None,
                                },
                            ))),
                        });
                    }
                }
                HostEnvironment::Containerlab(labs) => {
                    for lab in &labs.labs {
                        items.push(EnvironmentLaunchItem {
                            id: format!("environment:{}:lab:{}", host.key, lab.name),
                            kind: EnvironmentKind::Containerlab,
                            label: lab.name.clone(),
                            detail: format!(
                                "{where_} › Containerlab lab · {} nodes",
                                lab.nodes.len()
                            ),
                            keywords: vec![
                                "containerlab".into(),
                                "lab".into(),
                                "topology".into(),
                                where_.clone(),
                            ],
                            launch: EnvironmentLaunch::ShowHost(Box::new(host.clone())),
                        });
                        for node in &lab.nodes {
                            if !is_running(&node.state) {
                                continue;
                            }
                            items.push(EnvironmentLaunchItem {
                                id: format!(
                                    "environment:{}:lab:{}:{}",
                                    host.key, lab.name, node.name
                                ),
                                kind: EnvironmentKind::Containerlab,
                                label: node.name.clone(),
                                detail: format!(
                                    "{where_} › {} · {}{}{}",
                                    lab.name,
                                    node.kind,
                                    node.ipv4
                                        .as_ref()
                                        .map(|ip| format!(" · {ip}"))
                                        .unwrap_or_default(),
                                    if node_uses_ssh(node) { " · SSH" } else { "" }
                                ),
                                keywords: vec![
                                    "containerlab".into(),
                                    "node".into(),
                                    lab.name.clone(),
                                    node.kind.clone(),
                                    node.ipv4.clone().unwrap_or_default(),
                                    where_.clone(),
                                ],
                                launch: EnvironmentLaunch::Open(Box::new(containerlab_node_entry(
                                    host, lab, node,
                                ))),
                            });
                        }
                    }
                }
                HostEnvironment::Kubernetes(kube) => {
                    for context in &kube.contexts {
                        let current = kube.current_context.as_deref() == Some(context.as_str());
                        items.push(EnvironmentLaunchItem {
                            id: format!("environment:{}:kubernetes:{context}", host.key),
                            kind: EnvironmentKind::Kubernetes,
                            label: context.clone(),
                            detail: format!(
                                "{where_} › Kubernetes context{}",
                                if current { " · current" } else { "" }
                            ),
                            keywords: vec![
                                "kubernetes".into(),
                                "k8s".into(),
                                "kubectl".into(),
                                "cluster".into(),
                                "pods".into(),
                                where_.clone(),
                            ],
                            launch: EnvironmentLaunch::ShowHost(Box::new(host.clone())),
                        });
                    }
                }
                HostEnvironment::Proxmox(pve) => {
                    for guest in &pve.guests {
                        if guest.status != "running" {
                            continue;
                        }
                        let qemu = guest.guest_type == ProxmoxGuestType::Qemu;
                        items.push(EnvironmentLaunchItem {
                            id: format!("environment:{}:proxmox:{}", host.key, guest.vmid),
                            kind: EnvironmentKind::Proxmox,
                            label: guest.name.clone(),
                            detail: format!(
                                "{where_} › Proxmox {} {} · {}",
                                if qemu { "VM" } else { "CT" },
                                guest.vmid,
                                if qemu { "serial console" } else { "pct enter" }
                            ),
                            keywords: vec![
                                "proxmox".into(),
                                "vm".into(),
                                "lxc".into(),
                                guest.vmid.to_string(),
                                where_.clone(),
                            ],
                            launch: EnvironmentLaunch::Open(Box::new(environment_entry(
                                host,
                                if qemu {
                                    EnvironmentTarget::ProxmoxSerial { vmid: guest.vmid }
                                } else {
                                    EnvironmentTarget::ProxmoxLxc { vmid: guest.vmid }
                                },
                            ))),
                        });
                    }
                }
                HostEnvironment::Libvirt(libvirt) => {
                    for domain in &libvirt.domains {
                        if domain.state != "running" {
                            continue;
                        }
                        let target = EnvironmentTarget::LibvirtConsole {
                            domain: domain.name.clone(),
                            uri: domain.uri,
                        };
                        items.push(EnvironmentLaunchItem {
                            id: format!(
                                "environment:{}:libvirt:{}:{}",
                                host.key,
                                domain.uri.map(LibvirtUri::as_str).unwrap_or(""),
                                domain.name
                            ),
                            kind: EnvironmentKind::Libvirt,
                            label: domain.name.clone(),
                            detail: format!(
                                "{where_} › libvirt VM{} · serial console",
                                if domain.uri == Some(LibvirtUri::Session) {
                                    " (user session)"
                                } else {
                                    ""
                                }
                            ),
                            keywords: vec![
                                "libvirt".into(),
                                "virsh".into(),
                                "kvm".into(),
                                "qemu".into(),
                                "vm".into(),
                                where_.clone(),
                            ],
                            launch: EnvironmentLaunch::Open(Box::new(environment_entry(
                                host, target,
                            ))),
                        });
                    }
                }
                HostEnvironment::Rex(rex) => {
                    kept_terminal_items(host, SessionServer::Rex, &rex.sessions, &mut items);
                }
                HostEnvironment::Tmux(tmux) => {
                    kept_terminal_items(host, SessionServer::Tmux, &tmux.sessions, &mut items);
                }
            }
        }
    }
    items
}

fn kept_kind(server: SessionServer) -> EnvironmentKind {
    match server {
        SessionServer::Rex => EnvironmentKind::Rex,
        SessionServer::Tmux => EnvironmentKind::Tmux,
    }
}

fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

/// " · program · directory", as far as each is known.
fn program_and_directory(process: &Option<String>, cwd: &Option<String>) -> String {
    [said(process), said(cwd)]
        .into_iter()
        .flatten()
        .map(|part| format!(" · {part}"))
        .collect()
}

/// Every terminal a server of a host read in this run keeps, each as its tab would be
/// titled.
fn kept_terminal_items(
    host: &EnvironmentHost,
    server: SessionServer,
    sessions: &[RexSession],
    items: &mut Vec<EnvironmentLaunchItem>,
) {
    let where_ = &host.label;
    for session in sessions {
        for terminal in rex_terminals(session) {
            let status = rex_status_label(terminal.status.as_ref())
                .map(|status| format!(" · {status}"))
                .unwrap_or_default();
            items.push(EnvironmentLaunchItem {
                id: format!(
                    "environment:{}:{}:{}:{}",
                    host.key,
                    server.as_str(),
                    session.id,
                    terminal.id
                ),
                kind: kept_kind(server),
                label: rex_tab_title(session, terminal),
                detail: format!(
                    "{where_} › {} session{}{status}",
                    server_name(server),
                    program_and_directory(&terminal.process, &terminal.cwd)
                ),
                keywords: vec![
                    server.as_str().into(),
                    "session".into(),
                    "terminal".into(),
                    session.label.clone(),
                    terminal.process.clone().unwrap_or_default(),
                    terminal.title.clone().unwrap_or_default(),
                    if terminal.named == Some(true) {
                        terminal.label.clone()
                    } else {
                        String::new()
                    },
                    where_.clone(),
                ],
                launch: EnvironmentLaunch::Kept(Box::new(RexRequest::Open {
                    host: host.clone(),
                    session: session.clone(),
                    terminal: Some(terminal.clone()),
                })),
            });
        }
    }
}

/// The Rex and tmux sessions remembered for hosts nothing has read in this run. A session
/// keeps running without a connection to its host, so it can be opened from the launcher
/// without one: opening it connects. Hosts read in this run are left to
/// [`environment_launch_items`], which knows their terminals as they are now
/// (`rememberedRexLaunchItems`).
pub fn remembered_rex_launch_items<'a>(
    records: impl IntoIterator<Item = &'a RexHostRecord>,
    entries: &[HostEnvironmentsEntry],
) -> Vec<EnvironmentLaunchItem> {
    let read: HashSet<&str> = entries
        .iter()
        .filter(|entry| {
            entry.environments.iter().any(|environment| {
                matches!(
                    environment,
                    HostEnvironment::Rex(_) | HostEnvironment::Tmux(_)
                )
            })
        })
        .map(|entry| entry.host.key.as_str())
        .collect();
    let mut items = Vec::new();
    for record in records {
        if record.hidden == Some(true) || read.contains(record.key.as_str()) {
            continue;
        }
        let host = rex_record_host(record);
        for session in &record.sessions {
            let terminals = rex_terminals(session);
            let what = match terminals.as_slice() {
                [only] => program_and_directory(&only.process, &only.cwd),
                _ => format!(" · {} terminals", terminals.len()),
            };
            let server = session.server();
            let mut keywords = vec![
                server.as_str().to_owned(),
                "session".into(),
                "terminal".into(),
                session.label.clone(),
                record.label.clone(),
            ];
            for terminal in &terminals {
                keywords.push(terminal.process.clone().unwrap_or_default());
                keywords.push(terminal.title.clone().unwrap_or_default());
            }
            items.push(EnvironmentLaunchItem {
                id: format!(
                    "environment:{}:{}:{}",
                    record.key,
                    server.as_str(),
                    session.id
                ),
                kind: kept_kind(server),
                label: session.label.clone(),
                detail: format!("{} › {} session{what}", record.label, server_name(server)),
                keywords,
                launch: EnvironmentLaunch::Kept(Box::new(RexRequest::OpenListed {
                    host: host.clone(),
                    session: session.clone(),
                })),
            });
        }
    }
    items
}
