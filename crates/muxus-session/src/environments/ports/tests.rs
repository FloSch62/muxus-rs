//! `tests/unit/server/listening-ports.test.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use muxus_core::environments::{ListeningPort, ListeningPortsResponse, ListeningPortsTool};

use super::*;
use crate::environments::probe::{ProbeFuture, ProbeResults};

const SS: &str = r#"State  Recv-Q Send-Q   Local Address:Port    Peer Address:Port Process
LISTEN 0      4096     127.0.0.53%lo:53           0.0.0.0:*     users:(("systemd-resolve",pid=812,fd=15))
LISTEN 0      128            0.0.0.0:22           0.0.0.0:*     users:(("sshd",pid=1001,fd=3))
LISTEN 0      511                  *:80                 *:*     users:(("nginx",pid=1420,fd=6),("nginx",pid=1421,fd=6))
LISTEN 0      128               [::]:22              [::]:*     users:(("sshd",pid=1001,fd=4))
LISTEN 0      4096             [::1]:6379            [::]:*
LISTEN 0      4096   [::ffff:127.0.0.1]:9200            *:*     users:(("java",pid=2200,fd=311))
LISTEN 0      10     [fe80::1]%eth0:5355            [::]:*     users:(("my \"odd\" app",pid=7,fd=1))
"#;

fn listener(address: &str, port: u16, program: Option<(&str, u32)>) -> Listener {
    Listener {
        address: address.into(),
        port,
        process: program.map(|(name, _)| name.into()),
        pid: program.map(|(_, pid)| pid),
    }
}

fn service(port: u16, addresses: &[&str], program: Option<(&str, u32)>) -> ListeningPort {
    ListeningPort {
        port,
        addresses: addresses
            .iter()
            .map(|address| address.to_string())
            .collect(),
        process: program.map(|(name, _)| name.into()),
        pid: program.map(|(_, pid)| pid),
    }
}

#[test]
fn ss_reads_addresses_of_every_shape_skipping_the_header() {
    assert_eq!(
        parse_ss(SS),
        vec![
            listener("127.0.0.53", 53, Some(("systemd-resolve", 812))),
            listener("0.0.0.0", 22, Some(("sshd", 1001))),
            listener("*", 80, Some(("nginx", 1420))),
            listener("::", 22, Some(("sshd", 1001))),
            listener("::1", 6379, None),
            listener("127.0.0.1", 9200, Some(("java", 2200))),
            listener("fe80::1", 5355, Some(("my \"odd\" app", 7))),
        ]
    );
}

#[test]
fn ss_reads_the_list_without_a_header_as_ss_h_prints_it() {
    assert_eq!(
        parse_ss("LISTEN 0 128 0.0.0.0:22 0.0.0.0:*\n"),
        vec![listener("0.0.0.0", 22, None)]
    );
}

#[test]
fn ss_ignores_what_is_not_a_listening_socket() {
    assert_eq!(
        parse_ss("ESTAB 0 0 10.0.0.4:22 10.0.0.9:51234\nNetid State\n\n"),
        vec![]
    );
}

#[test]
fn netstat_reads_net_tools_and_busybox_output_with_programs_where_they_are_named() {
    let output = "Active Internet connections (only servers)
Proto Recv-Q Send-Q Local Address           Foreign Address         State       PID/Program name
tcp        0      0 0.0.0.0:22              0.0.0.0:*               LISTEN      1001/sshd
tcp        0      0 127.0.0.1:5432          0.0.0.0:*               LISTEN      -
tcp6       0      0 :::8080                 :::*                    LISTEN      2311/docker-proxy
tcp6       0      0 ::1:631                 :::*                    LISTEN      900/cupsd
udp        0      0 0.0.0.0:68              0.0.0.0:*                           -
";
    assert_eq!(
        parse_netstat(output),
        vec![
            listener("0.0.0.0", 22, Some(("sshd", 1001))),
            listener("127.0.0.1", 5432, None),
            listener("::", 8080, Some(("docker-proxy", 2311))),
            listener("::1", 631, Some(("cupsd", 900))),
        ]
    );
}

#[test]
fn netstat_reads_the_bsd_and_macos_form_where_a_dot_precedes_the_port() {
    let output = "Active Internet connections (including servers)
Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)
tcp4       0      0  *.22                   *.*                    LISTEN
tcp4       0      0  127.0.0.1.631          *.*                    LISTEN
tcp6       0      0  ::1.631                *.*                    LISTEN
tcp6       0      0  fe80::1%lo0.8021       *.*                    LISTEN
tcp4       0      0  10.0.0.4.22            10.0.0.9.51234         ESTABLISHED
";
    assert_eq!(
        parse_netstat(output),
        vec![
            listener("*", 22, None),
            listener("127.0.0.1", 631, None),
            listener("::1", 631, None),
            listener("fe80::1", 8021, None),
        ]
    );
}

#[test]
fn netstat_reads_the_windows_form() {
    let output = "
Active Connections

  Proto  Local Address          Foreign Address        State
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING
  TCP    [::]:445               [::]:0                 LISTENING
  TCP    192.168.1.20:49712     52.1.2.3:443           ESTABLISHED
";
    assert_eq!(
        parse_netstat(output),
        vec![listener("0.0.0.0", 135, None), listener("::", 445, None)]
    );
}

#[test]
fn lsof_reads_listening_sockets_with_their_programs() {
    let output = r"COMMAND     PID   USER   FD   TYPE             DEVICE SIZE/OFF NODE NAME
rapportd    612 alice    8u  IPv4 0x8a1b2c3d4e5f6071      0t0  TCP *:49152 (LISTEN)
rapportd    612 alice    9u  IPv6 0x8a1b2c3d4e5f6072      0t0  TCP *:49152 (LISTEN)
Code\x20Hel 990 alice   21u  IPv4 0x8a1b2c3d4e5f6073      0t0  TCP 127.0.0.1:3000 (LISTEN)
postgres   1200 alice    7u  IPv6 0x8a1b2c3d4e5f6074      0t0  TCP [::1]:5432 (LISTEN)
ssh        1300 alice    5u  IPv4 0x8a1b2c3d4e5f6075      0t0  TCP 10.0.0.4:51000->10.0.0.9:22 (ESTABLISHED)
";
    assert_eq!(
        parse_lsof(output),
        vec![
            listener("*", 49152, Some(("rapportd", 612))),
            listener("*", 49152, Some(("rapportd", 612))),
            listener("127.0.0.1", 3000, Some(("Code Hel", 990))),
            listener("::1", 5432, Some(("postgres", 1200))),
        ]
    );
}

#[test]
fn merging_makes_one_entry_of_a_service_on_ipv4_and_ipv6_ordered_by_port() {
    assert_eq!(
        merge_listeners(&parse_ss(SS)),
        vec![
            service(22, &["0.0.0.0", "::"], Some(("sshd", 1001))),
            service(53, &["127.0.0.53"], Some(("systemd-resolve", 812))),
            service(80, &["*"], Some(("nginx", 1420))),
            service(5355, &["fe80::1"], Some(("my \"odd\" app", 7))),
            service(6379, &["::1"], None),
            service(9200, &["127.0.0.1"], Some(("java", 2200))),
        ]
    );
}

#[test]
fn merging_folds_a_socket_whose_program_is_hidden_into_the_named_one_on_that_port() {
    assert_eq!(
        merge_listeners(&[
            listener("0.0.0.0", 443, Some(("nginx", 9))),
            listener("::", 443, None),
        ]),
        vec![service(443, &["0.0.0.0", "::"], Some(("nginx", 9)))]
    );
    // Also when the hidden socket was listed first.
    assert_eq!(
        merge_listeners(&[
            listener("::", 443, None),
            listener("0.0.0.0", 443, Some(("nginx", 9))),
        ]),
        vec![service(443, &["0.0.0.0", "::"], Some(("nginx", 9)))]
    );
}

#[test]
fn merging_keeps_two_programs_sharing_a_port_apart() {
    assert_eq!(
        merge_listeners(&[
            listener("10.0.0.1", 53, Some(("dnsmasq", 1))),
            listener("127.0.0.53", 53, Some(("systemd-resolve", 2))),
        ])
        .len(),
        2
    );
}

type Batches = Arc<Mutex<Vec<Vec<String>>>>;

/// A host that answers each probe id with a fixed result and records what it was asked.
fn host_with(results: &[(&str, ProbeResult)]) -> (ProbeRunner, Batches) {
    let results: HashMap<String, ProbeResult> = results
        .iter()
        .map(|(id, result)| (id.to_string(), result.clone()))
        .collect();
    let batches = Batches::default();
    let asked = batches.clone();
    let run: ProbeRunner = Arc::new(move |probes: Vec<Probe>| -> ProbeFuture {
        asked
            .lock()
            .unwrap()
            .push(probes.iter().map(|probe| probe.id.clone()).collect());
        let answers: ProbeResults = probes
            .into_iter()
            .map(|probe| {
                let result = results
                    .get(&probe.id)
                    .cloned()
                    .unwrap_or(ProbeResult::Missing);
                (probe.id, result)
            })
            .collect();
        Box::pin(async move { Ok(answers) })
    });
    (run, batches)
}

fn ok(tool: ListeningPortsTool, ports: Vec<ListeningPort>) -> ListeningPortsResponse {
    ListeningPortsResponse::Ok { tool, ports }
}

#[tokio::test]
async fn asks_ss_alone_on_a_host_that_has_it() {
    let (run, batches) = host_with(&[("ss", ProbeResult::ran(SS, 0, ""))]);
    let ListeningPortsResponse::Ok { tool, ports } = listening_ports(&run).await.unwrap() else {
        panic!("ok response");
    };
    assert_eq!(tool, ListeningPortsTool::Ss);
    assert_eq!(
        ports.iter().map(|port| port.port).collect::<Vec<_>>(),
        vec![22, 53, 80, 5355, 6379, 9200]
    );
    assert_eq!(*batches.lock().unwrap(), vec![vec!["ss".to_string()]]);
}

#[tokio::test]
async fn falls_back_to_netstat_with_program_names() {
    let (run, batches) = host_with(&[(
        "netstat-programs",
        ProbeResult::ran("tcp 0 0 0.0.0.0:22 0.0.0.0:* LISTEN 1001/sshd\n", 0, ""),
    )]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ok(
            ListeningPortsTool::Netstat,
            vec![service(22, &["0.0.0.0"], Some(("sshd", 1001)))]
        )
    );
    assert_eq!(batches.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn uses_lsof_where_netstat_names_no_programs_as_on_macos() {
    let (run, _) = host_with(&[
        (
            "netstat-programs",
            ProbeResult::ran("", 1, "netstat: option requires an argument -- p"),
        ),
        (
            "lsof",
            ProbeResult::ran("sshd 99 root 3u IPv4 0x1 0t0 TCP *:22 (LISTEN)\n", 0, ""),
        ),
        (
            "netstat-all",
            ProbeResult::ran("tcp4 0 0 *.22 *.* LISTEN\n", 0, ""),
        ),
    ]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ok(
            ListeningPortsTool::Lsof,
            vec![service(22, &["*"], Some(("sshd", 99)))]
        )
    );
}

#[tokio::test]
async fn reads_lsof_as_an_empty_list_when_nothing_listens_it_exits_1_then() {
    let (run, _) = host_with(&[("lsof", ProbeResult::ran("", 1, ""))]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ok(ListeningPortsTool::Lsof, vec![])
    );
}

#[tokio::test]
async fn settles_for_netstat_without_programs() {
    let (run, _) = host_with(&[
        (
            "netstat-programs",
            ProbeResult::ran("", 1, "netstat: invalid option -- p"),
        ),
        (
            "netstat",
            ProbeResult::ran("tcp 0 0 :::8080 :::* LISTEN\n", 0, ""),
        ),
    ]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ok(
            ListeningPortsTool::Netstat,
            vec![service(8080, &["::"], None)]
        )
    );
}

#[tokio::test]
async fn says_so_when_the_host_has_none_of_the_tools() {
    let (run, _) = host_with(&[]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ListeningPortsResponse::Unavailable {
            message: "The host has no ss, netstat or lsof to list ports with.".into()
        }
    );
}

#[tokio::test]
async fn passes_on_why_the_only_tool_there_failed() {
    let (run, _) = host_with(&[(
        "ss",
        ProbeResult::ran("", 255, "Cannot open netlink socket: Permission denied"),
    )]);
    assert_eq!(
        listening_ports(&run).await.unwrap(),
        ListeningPortsResponse::Unavailable {
            message: "Could not list ports: Cannot open netlink socket: Permission denied".into()
        }
    );
}
