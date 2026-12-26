//! `tests/unit/client/listening-ports.test.ts`.

use muxus_core::api::{ForwardInfo, ForwardLifecycle, ForwardOrigin, ForwardStatus, ForwardType};
use muxus_core::environments::{
    ContainerInfo, ContainerPort, ContainerRuntime, ContainerRuntimeEnvironment,
    ContainerlabEnvironment, ContainerlabLabels, HostEnvironment, ListeningPort,
    is_loopback_only_port, listening_port_target,
};

use super::*;

fn port(number: u16, addresses: &[&str], process: Option<&str>) -> ListeningPort {
    ListeningPort {
        port: number,
        addresses: addresses
            .iter()
            .map(|address| address.to_string())
            .collect(),
        process: process.map(str::to_string),
        pid: None,
    }
}

// --- where a forward connects to ---

#[test]
fn uses_loopback_for_a_port_bound_to_every_address() {
    assert_eq!(listening_port_target(&port(80, &["*"], None)), "127.0.0.1");
    assert_eq!(
        listening_port_target(&port(22, &["0.0.0.0", "::"], None)),
        "127.0.0.1"
    );
}

#[test]
fn uses_the_loopback_address_the_port_is_bound_to() {
    assert_eq!(
        listening_port_target(&port(5432, &["127.0.0.1"], None)),
        "127.0.0.1"
    );
    assert_eq!(
        listening_port_target(&port(53, &["127.0.0.53"], None)),
        "127.0.0.53"
    );
    assert_eq!(listening_port_target(&port(6379, &["::1"], None)), "::1");
}

#[test]
fn uses_ipv6_loopback_for_a_port_that_only_listens_on_ipv6() {
    assert_eq!(listening_port_target(&port(8080, &["::"], None)), "::1");
}

#[test]
fn uses_the_one_address_a_port_is_bound_to_when_that_is_not_loopback() {
    assert_eq!(
        listening_port_target(&port(9100, &["10.0.0.4"], None)),
        "10.0.0.4"
    );
}

#[test]
fn tells_ports_only_the_host_itself_can_reach() {
    assert!(is_loopback_only_port(&port(
        5432,
        &["127.0.0.1", "::1"],
        None
    )));
    assert!(!is_loopback_only_port(&port(22, &["0.0.0.0"], None)));
    assert!(!is_loopback_only_port(&port(
        53,
        &["127.0.0.53", "10.0.0.4"],
        None
    )));
}

// --- the ports list ---

#[test]
fn words_who_can_reach_a_port() {
    assert_eq!(
        port_reach(&port(5432, &["127.0.0.1"], None)),
        "this host only"
    );
    assert_eq!(
        port_reach(&port(22, &["0.0.0.0", "::"], None)),
        "all addresses"
    );
    assert_eq!(port_reach(&port(80, &["*"], None)), "all addresses");
    assert_eq!(
        port_reach(&port(9100, &["10.0.0.4", "10.0.1.4"], None)),
        "10.0.0.4, 10.0.1.4"
    );
}

#[test]
fn filters_by_number_program_and_address() {
    let nginx = port(8080, &["10.0.0.4"], Some("nginx"));
    assert!(port_matches(&nginx, "", None));
    assert!(port_matches(&nginx, "80", None));
    assert!(port_matches(&nginx, "ngi", None));
    assert!(port_matches(&nginx, "10.0", None));
    assert!(!port_matches(&nginx, "postgres", None));
}

#[test]
fn counts_what_a_filter_leaves() {
    assert_eq!(port_count_label(1, 1), "1 port");
    assert_eq!(port_count_label(14, 14), "14 ports");
    assert_eq!(port_count_label(2, 14), "2 of 14 ports");
}

// --- finding the forward that already carries a port ---

fn forward() -> ForwardInfo {
    ForwardInfo {
        id: "f1".into(),
        conn_id: "c1".into(),
        kind: ForwardType::Local,
        bind_port: 8080,
        target_host: Some("127.0.0.1".into()),
        target_port: Some(8080),
        origin: ForwardOrigin::Manual,
        lifecycle: ForwardLifecycle::Session,
        status: ForwardStatus::Active,
        error: None,
        tunnel_id: None,
    }
}

#[test]
fn matches_a_running_local_forward_to_the_same_place_on_the_same_connection() {
    let nginx = port(8080, &["0.0.0.0"], Some("nginx"));
    assert_eq!(
        forward_for_port(&[forward()], Some("c1"), &nginx).map(|forward| forward.id.as_str()),
        Some("f1")
    );
}

#[test]
fn ignores_forwards_of_other_connections_kinds_targets_and_states() {
    let nginx = port(8080, &["0.0.0.0"], Some("nginx"));
    let others = [
        ForwardInfo {
            conn_id: "c2".into(),
            ..forward()
        },
        ForwardInfo {
            kind: ForwardType::Remote,
            ..forward()
        },
        ForwardInfo {
            target_port: Some(9090),
            ..forward()
        },
        ForwardInfo {
            target_host: Some("10.0.0.4".into()),
            ..forward()
        },
        ForwardInfo {
            status: ForwardStatus::Reconnecting,
            ..forward()
        },
    ];
    for other in others {
        assert_eq!(
            forward_for_port(std::slice::from_ref(&other), Some("c1"), &nginx),
            None,
            "{other:?}"
        );
    }
    assert_eq!(forward_for_port(&[forward()], None, &nginx), None);
}

// --- ports that containers publish ---

fn published(host_ip: &str, host_port: u16, container_port: u16, protocol: &str) -> ContainerPort {
    ContainerPort {
        host_ip: Some(host_ip.into()),
        host_port: Some(host_port),
        container_port,
        protocol: protocol.into(),
    }
}

fn exposed(container_port: u16) -> ContainerPort {
    ContainerPort {
        host_ip: None,
        host_port: None,
        container_port,
        protocol: "tcp".into(),
    }
}

fn node(lab: &str, name: &str) -> Option<ContainerlabLabels> {
    Some(ContainerlabLabels {
        lab: lab.into(),
        node: name.into(),
        kind: "linux".into(),
        topology_file: None,
        owner: None,
        internal: None,
        root_container: None,
    })
}

/// A lab host: its Grafana and Prometheus are lab nodes, the registry a plain container.
fn environments() -> Vec<HostEnvironment> {
    vec![
        HostEnvironment::Containers(ContainerRuntimeEnvironment {
            runtime: ContainerRuntime::Docker,
            version: None,
            containers: vec![
                ContainerInfo {
                    id: "be691ece964b".into(),
                    name: "grafana".into(),
                    image: "grafana/grafana:13.0.1".into(),
                    state: "running".into(),
                    status: "Up 12 days".into(),
                    ports: vec![published("0.0.0.0", 3000, 3000, "tcp")],
                    compose_project: None,
                    containerlab: node("st", "grafana"),
                },
                ContainerInfo {
                    id: "e1f43460da1a".into(),
                    name: "client2".into(),
                    image: "ghcr.io/srl-labs/network-multitool".into(),
                    state: "running".into(),
                    status: "Up 12 days".into(),
                    // Exposed by the image, published nowhere.
                    ports: vec![exposed(22), exposed(80)],
                    compose_project: None,
                    containerlab: node("st", "client2"),
                },
                ContainerInfo {
                    id: "0123456789ab".into(),
                    name: "registry".into(),
                    image: "registry:2".into(),
                    state: "running".into(),
                    status: "Up 2 hours".into(),
                    ports: vec![
                        published("127.0.0.1", 5000, 5000, "tcp"),
                        published("0.0.0.0", 5353, 53, "udp"),
                    ],
                    compose_project: None,
                    containerlab: None,
                },
            ],
        }),
        HostEnvironment::Containerlab(ContainerlabEnvironment { labs: Vec::new() }),
    ]
}

#[test]
fn finds_the_published_tcp_ports_of_one_container_lab_node_or_not() {
    let environments = environments();
    assert_eq!(
        published_container_ports(&environments, ContainerRuntime::Docker, "grafana"),
        vec![published("0.0.0.0", 3000, 3000, "tcp")]
    );
    assert_eq!(
        published_container_ports(&environments, ContainerRuntime::Docker, "client2"),
        vec![]
    );
    assert_eq!(
        published_container_ports(&environments, ContainerRuntime::Docker, "registry").len(),
        1
    );
    assert_eq!(
        published_container_ports(&environments, ContainerRuntime::Podman, "grafana"),
        vec![]
    );
    assert_eq!(
        published_container_ports(&environments, ContainerRuntime::Docker, "missing"),
        vec![]
    );
}

#[test]
fn names_the_container_behind_a_host_port_with_its_lab() {
    let publishers = port_publishers(&environments());
    assert_eq!(publishers.ports(), vec![3000, 5000]);
    assert_eq!(
        publishers.get(3000),
        Some(&PortPublisher {
            container: "grafana".into(),
            runtime: ContainerRuntime::Docker,
            container_port: 3000,
            host_ip: Some("0.0.0.0".into()),
            lab: Some("st".into()),
        })
    );
    let registry = publishers.get(5000).unwrap();
    assert_eq!(registry.container, "registry");
    assert_eq!(registry.host_ip.as_deref(), Some("127.0.0.1"));
    assert_eq!(registry.lab, None);
}

#[test]
fn lets_the_filter_find_a_port_by_its_container_which_the_host_only_knows_as_docker_proxy() {
    let proxied = port(3000, &["0.0.0.0", "::"], Some("docker-proxy"));
    assert!(!port_matches(&proxied, "graf", None));
    assert!(port_matches(&proxied, "graf", Some("grafana")));
    assert!(port_matches(&proxied, "docker", Some("grafana")));
}

#[test]
fn adds_published_ports_nothing_listens_on_as_on_an_engine_without_its_userland_proxy() {
    let publishers = port_publishers(&environments());
    let listening = vec![
        port(22, &["0.0.0.0"], Some("sshd")),
        port(3000, &["0.0.0.0"], Some("docker-proxy")),
        port(9100, &["*"], Some("node_exporter")),
    ];
    assert_eq!(
        with_published_ports(&listening, &publishers),
        vec![
            port(22, &["0.0.0.0"], Some("sshd")),
            port(3000, &["0.0.0.0"], Some("docker-proxy")),
            // Published on loopback only, so the forward goes to loopback.
            port(5000, &["127.0.0.1"], None),
            port(9100, &["*"], Some("node_exporter")),
        ]
    );
    assert_eq!(
        with_published_ports(&listening, &PortPublishers::default()),
        listening
    );
}
