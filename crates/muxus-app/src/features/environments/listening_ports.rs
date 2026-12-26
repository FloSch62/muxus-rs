//! The ports list of the Workloads panel (`client/src/listening-ports.ts`),
//! kept free of views so it can be tested: how a port's reach is worded,
//! which container publishes it, which running forward already carries it,
//! and what the filter matches.

use muxus_core::api::{ForwardInfo, ForwardStatus, ForwardType};
use muxus_core::environments::{
    ContainerPort, ContainerRuntime, HostEnvironment, ListeningPort, is_loopback_only_port,
    listening_port_target,
};

/// The TCP ports a container publishes on its host, as discovery read them
/// (`publishedContainerPorts`).
pub fn published_container_ports(
    environments: &[HostEnvironment],
    runtime: ContainerRuntime,
    container: &str,
) -> Vec<ContainerPort> {
    for environment in environments {
        let HostEnvironment::Containers(found) = environment else {
            continue;
        };
        if found.runtime != runtime {
            continue;
        }
        if let Some(found) = found
            .containers
            .iter()
            .find(|candidate| candidate.name == container)
        {
            return found
                .ports
                .iter()
                .filter(|port| published_tcp(port).is_some())
                .cloned()
                .collect();
        }
    }
    Vec::new()
}

/// The host port of a published TCP port. Port 0 is no port.
fn published_tcp(port: &ContainerPort) -> Option<u16> {
    port.host_port
        .filter(|&host_port| host_port != 0 && port.protocol == "tcp")
}

/// The container behind a port of its host (`PortPublisher`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortPublisher {
    pub container: String,
    pub runtime: ContainerRuntime,
    /// The port inside the container the host's port leads to.
    pub container_port: u16,
    /// Address the port is published on.
    pub host_ip: Option<String>,
    /// The Containerlab lab the container is a node of.
    pub lab: Option<String>,
}

/// Host ports that containers publish, by number, in the order they were
/// found. On the host such a port belongs to `docker-proxy`, or to no program
/// at all when the engine forwards it in the kernel, so the container is what
/// tells the user which service it is (`portPublishers`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortPublishers(Vec<(u16, PortPublisher)>);

impl PortPublishers {
    pub fn get(&self, port: u16) -> Option<&PortPublisher> {
        self.0
            .iter()
            .find(|(candidate, _)| *candidate == port)
            .map(|(_, publisher)| publisher)
    }

    pub fn iter(&self) -> impl Iterator<Item = (u16, &PortPublisher)> {
        self.0.iter().map(|(port, publisher)| (*port, publisher))
    }

    pub fn ports(&self) -> Vec<u16> {
        self.0.iter().map(|(port, _)| *port).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub fn port_publishers(environments: &[HostEnvironment]) -> PortPublishers {
    let mut publishers = PortPublishers::default();
    for environment in environments {
        let HostEnvironment::Containers(runtime) = environment else {
            continue;
        };
        for container in &runtime.containers {
            for port in &container.ports {
                let Some(host_port) = published_tcp(port) else {
                    continue;
                };
                if publishers.get(host_port).is_some() {
                    continue;
                }
                publishers.0.push((
                    host_port,
                    PortPublisher {
                        container: container.name.clone(),
                        runtime: runtime.runtime,
                        container_port: port.container_port,
                        host_ip: port.host_ip.clone().filter(|ip| !ip.is_empty()),
                        lab: container
                            .containerlab
                            .as_ref()
                            .map(|labels| labels.lab.clone()),
                    },
                ));
            }
        }
    }
    publishers
}

/// The host's listening ports plus the published container ports that nothing
/// listens on: an engine without its userland proxy forwards those in the
/// kernel, where `ss` does not see them (`withPublishedPorts`).
pub fn with_published_ports(
    ports: &[ListeningPort],
    publishers: &PortPublishers,
) -> Vec<ListeningPort> {
    let mut all = ports.to_vec();
    let before = all.len();
    for (port, publisher) in publishers.iter() {
        if !ports.iter().any(|listening| listening.port == port) {
            all.push(ListeningPort {
                port,
                addresses: vec![
                    publisher
                        .host_ip
                        .clone()
                        .unwrap_or_else(|| "0.0.0.0".into()),
                ],
                process: None,
                pid: None,
            });
        }
    }
    if all.len() != before {
        all.sort_by_key(|port| port.port);
    }
    all
}

fn any_address(address: &str) -> bool {
    matches!(address, "*" | "0.0.0.0" | "::")
}

/// Who can reach the port, in a few words (`portReach`).
pub fn port_reach(port: &ListeningPort) -> String {
    if is_loopback_only_port(port) {
        return "this host only".into();
    }
    if port.addresses.iter().any(|address| any_address(address)) {
        return "all addresses".into();
    }
    port.addresses.join(", ")
}

/// Lower-cased `filter` against the port number, its program, its container
/// and its addresses (`portMatches`).
pub fn port_matches(port: &ListeningPort, filter: &str, container: Option<&str>) -> bool {
    if filter.is_empty() {
        return true;
    }
    let has = |value: &str| value.to_lowercase().contains(filter);
    port.port.to_string().contains(filter)
        || port.process.as_deref().is_some_and(has)
        || container.is_some_and(has)
        || port.addresses.iter().any(|address| has(address))
}

/// The running local forward that already carries a port of this connection
/// (`forwardForPort`).
pub fn forward_for_port<'a>(
    forwards: &'a [ForwardInfo],
    conn_id: Option<&str>,
    port: &ListeningPort,
) -> Option<&'a ForwardInfo> {
    let conn_id = conn_id.filter(|conn_id| !conn_id.is_empty())?;
    let target = listening_port_target(port);
    forwards.iter().find(|forward| {
        forward.conn_id == conn_id
            && forward.kind == ForwardType::Local
            && forward.status == ForwardStatus::Active
            && forward.target_port == Some(port.port)
            && forward.target_host.as_deref() == Some(target.as_str())
    })
}

/// `3 ports`, or `2 of 14 ports` while a filter hides some (`portCountLabel`).
pub fn port_count_label(shown: usize, total: usize) -> String {
    let noun = if total == 1 { "port" } else { "ports" };
    if shown == total {
        format!("{total} {noun}")
    } else {
        format!("{shown} of {total} {noun}")
    }
}

#[cfg(test)]
mod tests;
