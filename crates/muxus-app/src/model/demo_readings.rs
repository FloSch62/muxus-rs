//! Invented readings for the documentation scenes (`hack/capture-fakes.mjs`): the status bar's
//! and the host monitor's statistics, what each demo host runs and the ports it listens on.
//! [`crate::model::demo_shell::DemoSource`] serves them in place of the backend, so a scene
//! never shows the hostname, containers or open ports of the computer it runs on.
//!
//! Hosts are named as the capture names them: `local` for this computer, the dialled alias
//! for the rest.

use muxus_core::api::HostStatsSample;
use muxus_core::environments::{EnvironmentsResponse, ListeningPortsResponse};
use serde_json::json;

const GIB: f64 = 1024. * 1024. * 1024.;

/// The name of this computer in the readings.
pub const LOCAL: &str = "local";

/// Seconds since the epoch the scenes read at: a fixed moment, so every capture shows the
/// same uptimes and rates. Its time of day (15:24 UTC) gives the uptimes the documentation
/// screenshots show.
pub const DEMO_CLOCK_SECONDS: f64 = 1_765_000_000. - (1_765_000_000 % 86_400) as f64 + 55_440.;

/// How often the host monitor reads, and the gap between the two readings a rate needs.
pub const DEMO_INTERVAL_SECONDS: f64 = 5.;

struct Machine {
    os: &'static str,
    kernel: &'static str,
    cores: u32,
    cpu: f64,
    load: [f64; 3],
    /// Total and used GiB.
    mem: [f64; 2],
    disk: [f64; 2],
    /// Bytes per second received and sent.
    rx: f64,
    tx: f64,
    users: &'static [&'static str],
    days: f64,
}

/// `MACHINES`: what each host claims to be.
fn machine(name: &str) -> Machine {
    let m =
        |os, kernel, cores, cpu, load, mem, disk, rx, tx, users: &'static [&'static str], days| {
            Machine {
                os,
                kernel,
                cores,
                cpu,
                load,
                mem,
                disk,
                rx,
                tx,
                users,
                days,
            }
        };
    match name {
        LOCAL => m(
            "Ubuntu 24.04.1 LTS",
            "Linux 6.8.0-49-generic",
            12,
            0.09,
            [0.62, 0.71, 0.66],
            [32., 19.4],
            [512., 231.],
            48_000.,
            12_000.,
            &["ops"],
            3.2,
        ),
        "web-01" => m(
            "Debian GNU/Linux 12 (bookworm)",
            "Linux 6.1.0-27-amd64",
            4,
            0.21,
            [0.31, 0.28, 0.22],
            [8., 4.9],
            [80., 37.],
            1_840_000.,
            2_610_000.,
            &["deploy"],
            12.4,
        ),
        "cache-01" => m(
            "Ubuntu 22.04.5 LTS",
            "Linux 5.15.0-125-generic",
            2,
            0.06,
            [0.08, 0.05, 0.04],
            [4., 1.1],
            [40., 11.],
            420_000.,
            610_000.,
            &["deploy"],
            41.7,
        ),
        "bastion" => m(
            "Alpine Linux v3.20",
            "Linux 6.6.58-0-virt",
            1,
            0.02,
            [0.01, 0.02, 0.0],
            [1., 0.72],
            [10., 2.1],
            9_000.,
            7_000.,
            &["jump", "jump"],
            88.1,
        ),
        "db-01" => m(
            "Rocky Linux 9.4 (Blue Onyx)",
            "Linux 5.14.0-427.42.1.el9_4.x86_64",
            8,
            0.34,
            [2.1, 1.88, 1.7],
            [64., 21.6],
            [1024., 702.],
            3_100_000.,
            1_200_000.,
            &["postgres"],
            27.9,
        ),
        "build-01" => m(
            "Ubuntu 24.04.1 LTS",
            "Linux 6.8.0-49-generic",
            16,
            0.58,
            [7.9, 6.4, 5.1],
            [64., 30.2],
            [960., 512.],
            6_400_000.,
            880_000.,
            &["ci"],
            5.6,
        ),
        // `MACHINES['web-02']` is also what an unknown host claims.
        _ => m(
            "Debian GNU/Linux 12 (bookworm)",
            "Linux 6.1.0-27-amd64",
            4,
            0.17,
            [0.24, 0.26, 0.2],
            [8., 5.3],
            [80., 35.],
            1_520_000.,
            2_190_000.,
            &["deploy"],
            12.4,
        ),
    }
}

/// `sampleFor`: the host's counters at `t` seconds since the epoch.
pub fn demo_host_stats(name: &str, t: f64) -> HostStatsSample {
    let m = machine(name);
    let cores = f64::from(m.cores);
    // Counters only ever grow; a slow wobble in the idle time makes successive CPU shares
    // differ the way real ones do, within ±15% of the base share.
    let ticks = t * 100. * cores;
    let wobble = 0.15 * m.cpu * 100. * cores * 7. * (t / 7. + name.len() as f64).sin();
    let sample = json!({
        "hostname": if name == LOCAL { "workstation" } else { name },
        "os": m.os,
        "kernel": m.kernel,
        "uptimeSeconds": (m.days * 86_400. + t % 86_400.).round(),
        "cpuTime": { "total": ticks, "idle": ticks * (1. - m.cpu) - wobble },
        "cores": m.cores,
        "loadAverage": m.load,
        "memory": {
            "totalBytes": (m.mem[0] * GIB) as u64,
            "availableBytes": ((m.mem[0] - m.mem[1]) * GIB) as u64,
            "swapTotalBytes": (2. * GIB) as u64,
            "swapFreeBytes": (1.8 * GIB) as u64,
        },
        "network": {
            "interface": "eth0",
            "receivedBytes": (t * m.rx).round() as u64,
            "sentBytes": (t * m.tx).round() as u64,
        },
        "users": m.users,
        "disk": {
            "mount": "/",
            "totalBytes": (m.disk[0] * GIB) as u64,
            "usedBytes": (m.disk[1] * GIB) as u64,
            "availableBytes": ((m.disk[0] - m.disk[1]) * GIB) as u64,
        },
        "diskIo": {
            "readBytes": (t * m.rx * 0.6).round() as u64,
            "writtenBytes": (t * m.tx * 0.9).round() as u64,
        },
    });
    serde_json::from_value(sample).expect("the demo sample is well formed")
}

/// The host monitor's latency for a host, in milliseconds (none for this computer).
pub fn demo_latency_ms(name: &str) -> Option<u64> {
    (name != LOCAL).then(|| 14 + (name.len() as u64 * 7) % 40)
}

/// What a host runs: the web servers' compose project (`WEB_CONTAINERS`), nothing elsewhere.
pub fn demo_environments(name: &str, sampled_at_ms: u64) -> EnvironmentsResponse {
    let environments = if name.starts_with("web-") {
        let port = |host_ip: &str, port: u16| json!({ "hostIp": host_ip, "hostPort": port, "containerPort": port, "protocol": "tcp" });
        let container = |id: &str, container: &str, image: &str, ports: Vec<serde_json::Value>| {
            json!({
                "id": format!("{name}{id}"),
                "name": container,
                "image": image,
                "state": "running",
                "status": "Up 12 days",
                "composeProject": "edge",
                "ports": ports,
            })
        };
        json!([{
            "kind": "containers",
            "runtime": "docker",
            "version": "27.3.1",
            "containers": [
                container("a1", "edge", "registry.internal/edge:2.14.1", vec![port("127.0.0.1", 8080)]),
                container("b2", "nginx", "nginx:1.27-alpine", vec![port("0.0.0.0", 443), port("0.0.0.0", 80)]),
                container("c3", "node-exporter", "prom/node-exporter:v1.8.2", vec![port("0.0.0.0", 9100)]),
            ],
        }])
    } else {
        json!([])
    };
    serde_json::from_value(json!({
        "status": "ok",
        "sampledAt": sampled_at_ms,
        "problems": [],
        "environments": environments,
    }))
    .expect("the demo environments are well formed")
}

/// The ports a host listens on (`PORTS`; sshd alone on the hosts it does not name).
pub fn demo_listening_ports(name: &str) -> ListeningPortsResponse {
    let port = |port: u16, addresses: &[&str], process: &str| json!({ "port": port, "addresses": addresses, "process": process });
    let ports = match name {
        "web-01" => vec![
            port(22, &["0.0.0.0", "::"], "sshd"),
            port(80, &["0.0.0.0"], "docker-proxy"),
            port(443, &["0.0.0.0"], "docker-proxy"),
            port(8080, &["127.0.0.1"], "docker-proxy"),
            port(9100, &["0.0.0.0"], "docker-proxy"),
        ],
        LOCAL => vec![
            port(631, &["127.0.0.1", "::1"], "cupsd"),
            port(5432, &["127.0.0.1"], "postgres"),
        ],
        _ => vec![port(22, &["0.0.0.0", "::"], "sshd")],
    };
    serde_json::from_value(json!({ "status": "ok", "tool": "ss", "ports": ports }))
        .expect("the demo ports are well formed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::environments::HostEnvironment;

    #[test]
    fn reads_the_uptimes_the_screenshots_show() {
        let uptime = |name| {
            let seconds = demo_host_stats(name, DEMO_CLOCK_SECONDS)
                .uptime_seconds
                .unwrap();
            let hours = (seconds / 3600.).floor() as u64;
            (hours / 24, hours % 24)
        };
        assert_eq!(uptime(LOCAL), (3, 20));
        assert_eq!(uptime("build-01"), (6, 5));
        assert_eq!(uptime("cache-01"), (42, 8));
        assert_eq!(uptime("web-01"), (13, 1));
    }

    #[test]
    fn names_this_computer_workstation_and_unknown_hosts_like_web_02() {
        let local = demo_host_stats(LOCAL, DEMO_CLOCK_SECONDS);
        assert_eq!(local.hostname.as_deref(), Some("workstation"));
        let other = demo_host_stats("lab-leaf-01", DEMO_CLOCK_SECONDS);
        assert_eq!(other.hostname.as_deref(), Some("lab-leaf-01"));
        assert_eq!(other.cores, Some(4));
        assert_eq!(demo_latency_ms("web-01"), Some(16));
        assert_eq!(demo_latency_ms("cache-01"), Some(30));
        assert_eq!(demo_latency_ms(LOCAL), None);
    }

    #[test]
    fn gives_the_web_servers_their_compose_project() {
        let EnvironmentsResponse::Ok { environments, .. } = demo_environments("web-01", 0) else {
            panic!("expected a reading");
        };
        let [HostEnvironment::Containers(docker)] = environments.as_slice() else {
            panic!("expected one container runtime");
        };
        let names: Vec<_> = docker.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["edge", "nginx", "node-exporter"]);
        assert!(matches!(
            demo_environments(LOCAL, 0),
            EnvironmentsResponse::Ok { environments, .. } if environments.is_empty()
        ));
        let ListeningPortsResponse::Ok { ports, .. } = demo_listening_ports("web-01") else {
            panic!("expected ports");
        };
        assert_eq!(ports.len(), 5);
    }
}
