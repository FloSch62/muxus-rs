//! TCP ports a host listens on, with the program behind each where the host
//! says (`server/src/environments/ports.ts`). `ss` answers on any current
//! Linux; hosts without it are asked with netstat (net-tools, BusyBox) and
//! lsof (macOS, the BSDs).

use std::collections::HashMap;
use std::sync::LazyLock;

use muxus_core::collate::locale_compare;
use muxus_core::environments::{ListeningPort, ListeningPortsResponse, ListeningPortsTool};
use muxus_core::js::js_trim;
use regex::Regex;

use super::probe::{Probe, ProbeResult, ProbeRunner, probe_failure, probe_output};

/// No `-H`: iproute2 before 4.12 (CentOS 7) refuses it, and the header is easy to skip.
fn ss_probe() -> Probe {
    Probe::new("ss", &["ss", "-tlnp"])
}

fn fallback_probes() -> Vec<Probe> {
    vec![
        // -p names the program on Linux; BusyBox builds without it, and macOS reads it differently.
        Probe::new("netstat-programs", &["netstat", "-tlnp"]),
        Probe::new("lsof", &["lsof", "-nP", "-iTCP", "-sTCP:LISTEN"]),
        Probe::new("netstat", &["netstat", "-tln"]),
        Probe::new("netstat-all", &["netstat", "-an"]),
    ]
}

/// One listening socket, before sockets of one service are merged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub address: String,
    pub port: u16,
    pub process: Option<String>,
    pub pid: Option<u32>,
}

impl Listener {
    fn at(address: String, port: u16) -> Self {
        Self {
            address,
            port,
            process: None,
            pid: None,
        }
    }
}

static MAPPED_IPV4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^::ffff:(\d+\.\d+\.\d+\.\d+)$").expect("mapped pattern"));

/// Zone names and brackets off, the two "every address" spellings told apart by family.
fn clean_address(raw: &str) -> String {
    // ss writes the zone after the bracket: `[fe80::1]%eth0`.
    let mut address = match raw.rfind('%') {
        Some(at) if !raw[at..].contains(']') => &raw[..at],
        _ => raw,
    };
    if let Some(inner) = address
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        address = inner;
    }
    if let Some(at) = address.find('%') {
        address = &address[..at];
    }
    if address.is_empty() || address == "*" {
        return "*".into();
    }
    // An IPv4 listener seen through a dual-stack socket.
    MAPPED_IPV4.replace(address, "$1").into_owned()
}

/// `addr:port`, `[addr]:port`, `[addr]%zone:port` and BSD's `addr.port`.
fn split_endpoint(endpoint: &str, separator: char) -> Option<(String, u16)> {
    let at = endpoint.rfind(separator)?;
    let digits = &endpoint[at + 1..];
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = digits.parse().ok().filter(|port| *port >= 1)?;
    Some((clean_address(&endpoint[..at]), port))
}

fn fields(line: &str) -> Vec<&str> {
    js_trim(line).split_whitespace().collect()
}

static SS_USER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"users:\(\("((?:[^"\\]|\\.)*)",pid=(\d+)"#).expect("ss user pattern")
});
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(.)").expect("escape pattern"));

/// `ss -tlnp`: State Recv-Q Send-Q Local Peer [Process]. The process column
/// is `users:(("nginx",pid=812,fd=6),…)` and missing for sockets of other
/// users unless ss runs as root.
pub fn parse_ss(output: &str) -> Vec<Listener> {
    let mut listeners = Vec::new();
    for line in output.split('\n') {
        let fields = fields(line);
        if fields.first() != Some(&"LISTEN") || fields.len() < 5 {
            continue;
        }
        let Some((address, port)) = split_endpoint(fields[3], ':') else {
            continue;
        };
        let mut listener = Listener::at(address, port);
        if let Some(user) = SS_USER.captures(line) {
            listener.process = Some(ESCAPED.replace_all(&user[1], "$1").into_owned());
            listener.pid = user[2].parse().ok();
        }
        listeners.push(listener);
    }
    listeners
}

static NETSTAT_PROGRAM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)/(.+)$").expect("program pattern"));

/// netstat, as net-tools and BusyBox print it (`tcp 0 0 0.0.0.0:22 0.0.0.0:*
/// LISTEN 812/sshd`), as the BSDs and macOS do (`tcp4 0 0 *.22 *.* LISTEN`)
/// and as Windows does (`TCP 0.0.0.0:135 0.0.0.0:0 LISTENING`).
pub fn parse_netstat(output: &str) -> Vec<Listener> {
    let mut listeners = Vec::new();
    for line in output.split('\n') {
        let fields = fields(line);
        let tcp = fields.first().is_some_and(|first| {
            first
                .get(..3)
                .is_some_and(|p| p.eq_ignore_ascii_case("tcp"))
        });
        if !tcp {
            continue;
        }
        // Windows writes LISTENING, and has no queue columns before the addresses.
        let Some(state) = fields
            .iter()
            .position(|field| *field == "LISTEN" || *field == "LISTENING")
        else {
            continue;
        };
        if state < 2 {
            continue;
        }
        let local = fields[state - 2];
        // Linux and Windows put a colon before the port, the BSDs a dot.
        let bsd = local.rfind('.').is_some_and(|at| {
            let tail = &local[at + 1..];
            !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())
        });
        let Some((address, port)) = split_endpoint(local, if bsd { '.' } else { ':' }) else {
            continue;
        };
        let mut listener = Listener::at(address, port);
        let rest = fields[state + 1..].join(" ");
        if let Some(program) = NETSTAT_PROGRAM.captures(&rest) {
            listener.process = Some(js_trim(&program[2]).to_string());
            listener.pid = program[1].parse().ok();
        }
        listeners.push(listener);
    }
    listeners
}

static LSOF_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\S+)\s+(\d+)\s.*\sTCP\s+(\S+)\s+\(LISTEN\)\s*$").expect("lsof pattern")
});
static LSOF_HEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\x([0-9a-f]{2})").expect("hex pattern"));

/// `lsof -nP -iTCP -sTCP:LISTEN`: COMMAND PID USER FD TYPE DEVICE SIZE/OFF NODE NAME (LISTEN).
pub fn parse_lsof(output: &str) -> Vec<Listener> {
    let mut listeners = Vec::new();
    for line in output.split('\n') {
        let Some(found) = LSOF_LINE.captures(line) else {
            continue;
        };
        let Some((address, port)) = split_endpoint(&found[3], ':') else {
            continue;
        };
        // lsof writes a space in a program name as \x20.
        let process = LSOF_HEX.replace_all(&found[1], |hex: &regex::Captures| {
            u8::from_str_radix(&hex[1], 16)
                .map(|code| char::from(code).to_string())
                .unwrap_or_default()
        });
        listeners.push(Listener {
            address,
            port,
            process: Some(process.into_owned()),
            pid: found[2].parse().ok(),
        });
    }
    listeners
}

fn address_order(address: &str) -> u8 {
    match address {
        "*" | "0.0.0.0" => 0,
        "::" => 1,
        _ if address.contains(':') => 3,
        _ => 2,
    }
}

/// One entry per port and program: a service listening on IPv4 and IPv6, or
/// on several addresses, is still one service.
pub fn merge_listeners(listeners: &[Listener]) -> Vec<ListeningPort> {
    let mut ports: Vec<ListeningPort> = Vec::new();
    let mut index: HashMap<(u16, String), usize> = HashMap::new();
    for listener in listeners {
        let key = (listener.port, listener.process.clone().unwrap_or_default());
        if let Some(&at) = index.get(&key) {
            let known = &mut ports[at];
            if !known.addresses.contains(&listener.address) {
                known.addresses.push(listener.address.clone());
            }
            if known.pid.is_none() {
                known.pid = listener.pid;
            }
            continue;
        }
        index.insert(key, ports.len());
        ports.push(ListeningPort {
            port: listener.port,
            addresses: vec![listener.address.clone()],
            process: listener.process.clone().filter(|p| !p.is_empty()),
            pid: listener.pid,
        });
    }
    // A socket whose program is hidden is the same service as a named one on that port.
    let mut merged: Vec<ListeningPort> = Vec::new();
    for entry in ports.iter() {
        if entry.process.is_none()
            && ports
                .iter()
                .any(|other| other.port == entry.port && other.process.is_some())
        {
            continue;
        }
        merged.push(entry.clone());
    }
    for entry in ports.iter().filter(|entry| entry.process.is_none()) {
        let Some(named) = merged
            .iter_mut()
            .find(|other| other.port == entry.port && other.process.is_some())
        else {
            continue;
        };
        for address in &entry.addresses {
            if !named.addresses.contains(address) {
                named.addresses.push(address.clone());
            }
        }
    }
    for entry in &mut merged {
        entry.addresses.sort_by(|a, b| {
            address_order(a)
                .cmp(&address_order(b))
                .then_with(|| locale_compare(a, b))
        });
    }
    merged.sort_by(|a, b| {
        a.port.cmp(&b.port).then_with(|| {
            locale_compare(
                a.process.as_deref().unwrap_or(""),
                b.process.as_deref().unwrap_or(""),
            )
        })
    });
    merged
}

fn ok(tool: ListeningPortsTool, listeners: &[Listener]) -> ListeningPortsResponse {
    ListeningPortsResponse::Ok {
        tool,
        ports: merge_listeners(listeners),
    }
}

/// The listening TCP ports of the host behind `runner`, from the first tool that answers.
pub async fn listening_ports(runner: &ProbeRunner) -> Result<ListeningPortsResponse, String> {
    let first = runner(vec![ss_probe()]).await?;
    if let Some(ss) = probe_output(first.get("ss")) {
        return Ok(ok(ListeningPortsTool::Ss, &parse_ss(ss)));
    }

    let probes = fallback_probes();
    let ids: Vec<String> = probes.iter().map(|probe| probe.id.clone()).collect();
    let results = runner(probes).await?;
    if let Some(programs) = probe_output(results.get("netstat-programs")) {
        return Ok(ok(ListeningPortsTool::Netstat, &parse_netstat(programs)));
    }
    if let Some(ProbeResult::Ran {
        exit_code, stdout, ..
    }) = results.get("lsof")
    {
        let listeners = parse_lsof(stdout);
        // lsof exits 1 when nothing listens, and also beside a full list it had a warning about.
        if !listeners.is_empty() || *exit_code == 0 || js_trim(stdout).is_empty() {
            return Ok(ok(ListeningPortsTool::Lsof, &listeners));
        }
    }
    for id in ["netstat", "netstat-all"] {
        if let Some(plain) = probe_output(results.get(id)) {
            return Ok(ok(ListeningPortsTool::Netstat, &parse_netstat(plain)));
        }
    }
    let reason = probe_failure(first.get("ss")).or_else(|| {
        ids.iter()
            .find_map(|id| probe_failure(results.get(id)).filter(|reason| !reason.is_empty()))
    });
    Ok(ListeningPortsResponse::Unavailable {
        message: match reason {
            Some(reason) => format!("Could not list ports: {reason}"),
            None => "The host has no ss, netstat or lsof to list ports with.".into(),
        },
    })
}
