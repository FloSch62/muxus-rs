//! `tests/unit/client/workload-groups.test.ts`.

use muxus_core::environments::{
    ContainerInfo, ContainerRuntime, ContainerRuntimeEnvironment, ContainerlabLabels,
    EnvironmentProblem, EnvironmentProvider, HostEnvironment, KubernetesEnvironment,
    KubernetesOwner, KubernetesPod, LibvirtDomain, LibvirtEnvironment, ProxmoxGuest,
    ProxmoxGuestType,
};

use super::super::model::{
    EnvironmentHost, EnvironmentKind, EnvironmentStatus, HostEnvironmentsEntry,
};
use super::*;

fn host(key: &str, environments: Vec<HostEnvironment>) -> HostEnvironmentsEntry {
    HostEnvironmentsEntry {
        host: EnvironmentHost {
            key: key.into(),
            label: key.into(),
            ..EnvironmentHost::default()
        },
        status: EnvironmentStatus::Ready,
        message: None,
        environments,
        problems: Vec::new(),
        sampled_at: None,
        automatic: true,
    }
}

fn container() -> ContainerInfo {
    ContainerInfo {
        id: "one".into(),
        name: "db".into(),
        image: "postgres".into(),
        ports: Vec::new(),
        status: "Exited (0)".into(),
        state: "exited".into(),
        compose_project: None,
        containerlab: None,
    }
}

fn runtime(runtime: ContainerRuntime, containers: Vec<ContainerInfo>) -> HostEnvironment {
    HostEnvironment::Containers(ContainerRuntimeEnvironment {
        runtime,
        version: None,
        containers,
    })
}

fn docker(containers: Vec<ContainerInfo>) -> HostEnvironment {
    runtime(ContainerRuntime::Docker, containers)
}

fn kubernetes(contexts: &[&str]) -> HostEnvironment {
    HostEnvironment::Kubernetes(KubernetesEnvironment {
        version: None,
        contexts: contexts.iter().map(|context| context.to_string()).collect(),
        current_context: None,
    })
}

fn tool(kind: EnvironmentKind) -> WorkloadTool {
    WorkloadTool::Kind(kind)
}

fn keys(hosts: &[&HostEnvironmentsEntry]) -> Vec<String> {
    hosts.iter().map(|host| host.key().to_string()).collect()
}

// --- Workloads navigation ---

#[test]
fn starts_on_a_populated_tool_and_respects_an_explicit_choice_including_the_index() {
    let hosts = vec![host("local", vec![docker(vec![]), kubernetes(&["dev"])])];
    let tools = workload_tools(&hosts);
    assert_eq!(
        workload_tool_view(&tools, &hosts, None),
        ToolView::Tool(tool(EnvironmentKind::Kubernetes))
    );
    assert_eq!(
        workload_tool_view(
            &tools,
            &hosts,
            Some(ToolView::Tool(tool(EnvironmentKind::Docker)))
        ),
        ToolView::Tool(tool(EnvironmentKind::Docker))
    );
    assert_eq!(
        workload_tool_view(&tools, &hosts, Some(ToolView::All)),
        ToolView::All
    );
}

#[test]
fn falls_back_to_an_available_tab_when_a_host_disconnects() {
    let hosts = vec![host("local", vec![docker(vec![])])];
    assert_eq!(
        workload_tool_view(
            &workload_tools(&hosts),
            &hosts,
            Some(ToolView::Tool(tool(EnvironmentKind::Rex)))
        ),
        ToolView::Tool(tool(EnvironmentKind::Docker))
    );
    assert_eq!(
        workload_tool_view(
            &[],
            &[],
            Some(ToolView::Tool(tool(EnvironmentKind::Docker)))
        ),
        ToolView::All
    );
}

#[test]
fn prefers_a_host_with_workloads_unless_a_host_was_chosen_explicitly() {
    let local = host("local", vec![docker(vec![])]);
    let web = host("web", vec![docker(vec![container()])]);
    let both = vec![local.clone(), web.clone()];
    assert_eq!(workload_host(&both, None), Some(&web));
    assert_eq!(workload_host(&both, Some("local")), Some(&local));
    let alone = vec![local.clone()];
    assert_eq!(workload_host(&alone, Some("web")), Some(&local));
    assert_eq!(workload_host(&[], None), None);
}

#[test]
fn keeps_stopped_containers_discoverable_and_counts_lab_nodes_only_under_containerlab() {
    assert!(!idle_tool(&docker(vec![container()])));
    let node = ContainerInfo {
        containerlab: Some(ContainerlabLabels {
            lab: "demo".into(),
            node: "r1".into(),
            kind: "linux".into(),
            topology_file: None,
            owner: None,
            internal: None,
            root_container: None,
        }),
        ..container()
    };
    assert!(idle_tool(&docker(vec![node])));
    assert!(!idle_tool(&kubernetes(&["cluster"])));
    assert!(idle_tool(&HostEnvironment::Libvirt(LibvirtEnvironment {
        version: None,
        domains: Vec::new(),
    })));
}

#[test]
fn offers_each_tool_once_and_keeps_discovery_errors_under_the_affected_tool() {
    let local = host("local", vec![kubernetes(&["dev"]), docker(vec![])]);
    let web = host(
        "web",
        vec![
            docker(vec![container()]),
            runtime(ContainerRuntime::Podman, vec![]),
        ],
    );
    let mut db = host("db", vec![]);
    db.problems.push(EnvironmentProblem {
        provider: EnvironmentProvider::Docker,
        message: "Access denied".into(),
    });
    let hosts = vec![local, web, db.clone()];
    assert_eq!(
        workload_tools(&hosts),
        vec![
            tool(EnvironmentKind::Docker),
            tool(EnvironmentKind::Podman),
            tool(EnvironmentKind::Kubernetes),
            WorkloadTool::Ports,
        ]
    );
    assert_eq!(
        workload_tools(&[db]),
        vec![tool(EnvironmentKind::Docker), WorkloadTool::Ports]
    );
    assert_eq!(
        keys(&hosts_for_tool(&hosts, tool(EnvironmentKind::Docker))),
        ["local", "web", "db"]
    );
    assert_eq!(
        keys(&hosts_for_tool(&hosts, tool(EnvironmentKind::Podman))),
        ["web"]
    );
    assert_eq!(
        keys(&hosts_for_tool(&hosts, tool(EnvironmentKind::Kubernetes))),
        ["local"]
    );
}

#[test]
fn keeps_ports_available_during_a_refresh_and_skips_hosts_never_read_or_offline() {
    let ready = host("ready", vec![]);
    let loading = HostEnvironmentsEntry {
        status: EnvironmentStatus::Loading,
        ..host("loading", vec![])
    };
    let refreshing = HostEnvironmentsEntry {
        sampled_at: Some(100),
        ..loading.clone()
    };
    let offline = HostEnvironmentsEntry {
        status: EnvironmentStatus::Offline,
        sampled_at: Some(100),
        ..ready.clone()
    };
    assert_eq!(workload_tools(&[loading.clone(), offline.clone()]), vec![]);
    let all = vec![ready.clone(), loading, refreshing.clone(), offline];
    assert_eq!(
        hosts_for_tool(&all, WorkloadTool::Ports),
        vec![&ready, &refreshing]
    );
}

// --- Inactive workload groups ---

#[test]
fn folds_ordinary_stops_and_keeps_failed_exits_and_transitions_visible() {
    assert_eq!(container_group(&container()), Some("Stopped containers"));
    assert_eq!(
        container_group(&ContainerInfo {
            state: "stopped".into(),
            ..container()
        }),
        Some("Stopped containers")
    );
    let failed = ContainerInfo {
        status: "Exited (137) 2 hours ago".into(),
        ..container()
    };
    assert!(container_failed(&failed));
    assert_eq!(container_group(&failed), None);
    for state in [
        "running",
        "paused",
        "restarting",
        "created",
        "dead",
        "unknown",
    ] {
        assert_eq!(
            container_group(&ContainerInfo {
                state: state.into(),
                ..container()
            }),
            None,
            "{state}"
        );
    }
}

#[test]
fn reads_the_exit_code_the_way_the_pattern_does() {
    let with = |status: &str| ContainerInfo {
        status: status.into(),
        ..container()
    };
    assert!(container_failed(&with("exited (1)")));
    assert!(container_failed(&with("EXITED (10) a minute ago")));
    assert!(!container_failed(&with("Exited (0) 2 weeks ago")));
    assert!(!container_failed(&with("Exited (01)")));
    assert!(!container_failed(&with("Exited (1")));
    assert!(!container_failed(&with("Exited ()")));
    assert!(!container_failed(&with("was Exited (1)")));
    assert!(!container_failed(&with("Up 3 days")));
}

#[test]
fn separates_completed_pods_by_namespace_and_leaves_failures_with_their_workload() {
    let pod = KubernetesPod {
        name: "backup-abc".into(),
        namespace: "prod".into(),
        phase: "Succeeded".into(),
        ready: "0/1".into(),
        restarts: 0,
        reason: None,
        owner: Some(KubernetesOwner {
            kind: "Job".into(),
            name: "backup".into(),
        }),
        containers: vec!["app".into()],
        node: None,
        created_at: None,
    };
    let failed = KubernetesPod {
        name: "backup-def".into(),
        phase: "Failed".into(),
        ..pod.clone()
    };
    let other = KubernetesPod {
        namespace: "test".into(),
        ..pod.clone()
    };
    let groups = pod_groups(&[pod.clone(), failed.clone(), other.clone()]);
    let seen: Vec<(&str, bool, &str, &[KubernetesPod])> = groups
        .iter()
        .map(|group| {
            (
                group.label.as_str(),
                group.completed,
                group.namespace.as_str(),
                group.pods.as_slice(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        vec![
            ("backup", false, "prod", &[failed][..]),
            ("Completed pods", true, "prod", &[pod][..]),
            ("Completed pods", true, "test", &[other][..]),
        ]
    );
    assert_eq!(groups[0].kind.as_deref(), Some("Job"));
    assert_eq!(groups[1].kind, None);
}

#[test]
fn names_pods_without_an_owner_standalone() {
    let pod = KubernetesPod {
        name: "debug".into(),
        namespace: "default".into(),
        phase: "Running".into(),
        ready: "1/1".into(),
        restarts: 0,
        reason: None,
        owner: None,
        containers: vec!["sh".into()],
        node: None,
        created_at: None,
    };
    let groups = pod_groups(&[pod]);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].label, "Standalone pods");
    assert_eq!(groups[0].kind, None);
}

#[test]
fn keeps_templates_separate_and_leaves_paused_or_crashed_machines_in_view() {
    let guest = ProxmoxGuest {
        vmid: 101,
        guest_type: ProxmoxGuestType::Qemu,
        name: "ubuntu".into(),
        status: "stopped".into(),
        node: None,
        cpu: None,
        maxcpu: None,
        mem: None,
        maxmem: None,
        uptime: None,
        template: None,
    };
    assert_eq!(guest_group(&guest), Some("Stopped guests"));
    assert_eq!(
        guest_group(&ProxmoxGuest {
            template: Some(true),
            ..guest.clone()
        }),
        Some("Templates")
    );
    assert_eq!(
        guest_group(&ProxmoxGuest {
            status: "paused".into(),
            ..guest
        }),
        None
    );
    let domain = |state: &str| LibvirtDomain {
        name: "db".into(),
        state: state.into(),
        id: None,
        uri: None,
    };
    assert_eq!(domain_group(&domain("shut off")), Some("Shut off VMs"));
    for state in ["running", "crashed", "paused", "in shutdown", "unknown"] {
        assert_eq!(domain_group(&domain(state)), None, "{state}");
    }
}
