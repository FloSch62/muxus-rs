//! TCP ports a host listens on, with the program behind each where the host
//! says (`server/src/environments/ports.ts`). `ss` answers on any current Linux; hosts
//! without it are asked with netstat (net-tools, BusyBox) and lsof (macOS, the BSDs).

use std::sync::LazyLock;

use muxus_core::collate::locale_compare;
use muxus_core::environments::{ListeningPort, ListeningPortsResponse, ListeningPortsTool};
use muxus_core::js::{js_trim, number_from_text};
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

/// One socket a tool listed: an address, its port, and the program when the host told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub address: String,
    pub port: u16,
    pub process: Option<String>,
    pub pid: Option<u32>,
}

static ZONE_AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%[^\]]*$").expect("zone"));
static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[(.*)\]$").expect("brackets"));
static ZONE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%.*$").expect("zone"));
static MAPPED_IPV4: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^::ffff:(\d+\.\d+\.\d+\.\d+)$").expect("mapped address"));

/// Zone names and brackets off, the two "every address" spellings told apart by family.
fn clean_address(raw: &str) -> String {
    // ss writes the zone after the bracket: `[fe80::1]%eth0`.
    let address = ZONE_AFTER.replace(raw, "");
    let address = BRACKETS.replace(&address, "$1");
    let address = ZONE.replace(&address, "");
    if address.is_empty() || address == "*" {
        return "*".into();
    }
    // An IPv4 listener seen through a dual-stack socket.
    MAPPED_IPV4.replace(&address, "$1").into_owned()
}

/// `addr:port`, `[addr]:port`, `[addr]%zone:port` and BSD's `addr.port`.
fn split_endpoint(endpoint: &str, separator: char) -> Option<(String, u16)> {
    let at = endpoint.rfind(separator)?;
    let port = number_from_text(&endpoint[at + separator.len_utf8()..]);
    if port.fract() != 0. || !(1. ..=65535.).contains(&port) {
        return None;
    }
    Some((clean_address(&endpoint[..at]), port as u16))
}

/// A line's columns (`line.trim().split(/s+/)`): a blank line is one empty column.
fn fields(line: &str) -> Vec<&str> {
    let line = js_trim(line);
    if line.is_empty() {
        return vec![""];
    }
    line.split(muxus_core::js::is_js_whitespace)
        .filter(|field| !field.is_empty())
        .collect()
}

static SS_USER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"users:\(\("((?:[^"\\]|\\.)*)",pid=(\d+)"#).expect("ss process column")
});
static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\(.)").expect("escape"));

/// `ss -tlnp`: State Recv-Q Send-Q Local Peer [Process]. The process column
/// is `users:(("nginx",pid=812,fd=6),…)` and missing for sockets of other
/// users unless ss runs as root.
pub fn parse_ss(output: &str) -> Vec<Listener> {
    let mut listeners = Vec::new();
    for line in output.split('\n') {
        let fields = fields(line);
        if fields[0] != "LISTEN" || fields.len() < 5 {
            continue;
        }
        let Some((address, port)) = split_endpoint(fields[3], ':') else {
            continue;
        };
        let user = SS_USER.captures(line);
        listeners.push(Listener {
            address,
            port,
            process: user
                .as_ref()
                .map(|user| ESCAPED.replace_all(&user[1], "$1").into_owned()),
            pid: user.as_ref().and_then(|user| user[2].parse().ok()),
        });
    }
    listeners
}

static BSD_PORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.\d+$").expect("bsd port"));
static PROGRAM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+)/(.+)$").expect("program"));

/// netstat, as net-tools and BusyBox print it (`tcp 0 0 0.0.0.0:22 0.0.0.0:* LISTEN 812/sshd`),
/// as the BSDs and macOS do (`tcp4 0 0 *.22 *.* LISTEN`) and as Windows does
/// (`TCP 0.0.0.0:135 0.0.0.0:0 LISTENING`).
pub fn parse_netstat(output: &str) -> Vec<Listener> {
    let mut listeners = Vec::new();
    for line in output.split('\n') {
        let fields = fields(line);
        if !fields[0]
            .get(..3)
            .is_some_and(|start| start.eq_ignore_ascii_case("tcp"))
        {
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
        let separator = if BSD_PORT.is_match(local) { '.' } else { ':' };
        let Some((address, port)) = split_endpoint(local, separator) else {
            continue;
        };
        let rest = fields[state + 1..].join(" ");
        let program = PROGRAM.captures(&rest);
        listeners.push(Listener {
            address,
            port,
            process: program
                .as_ref()
                .map(|program| js_trim(&program[2]).to_string()),
            pid: program.as_ref().and_then(|program| program[1].parse().ok()),
        });
    }
    listeners
}

static LSOF_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\S+)\s+(\d+)\s.*\sTCP\s+(\S+)\s+\(LISTEN\)\s*$").expect("lsof line")
});
static HEX_ESCAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\\x([0-9a-f]{2})").expect("hex escape"));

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
        let process = HEX_ESCAPE.replace_all(&found[1], |hex: &regex::Captures<'_>| {
            let code = u8::from_str_radix(&hex[1], 16).unwrap_or(b'?');
            char::from(code).to_string()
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
    if address == "*" || address == "0.0.0.0" {
        0
    } else if address == "::" {
        1
    } else if address.contains(':') {
        3
    } else {
        2
    }
}

/// One entry per port and program: a service listening on IPv4 and IPv6, or
/// on several addresses, is still one service.
pub fn merge_listeners(listeners: &[Listener]) -> Vec<ListeningPort> {
    // In the order they were first seen, as the TypeScript's Map keeps them.
    let mut ports: Vec<ListeningPort> = Vec::new();
    for listener in listeners {
        // A program without a name is no program (`listener.process ? … : {}`).
        let process = listener.process.as_deref().filter(|name| !name.is_empty());
        let known = ports
            .iter_mut()
            .find(|known| known.port == listener.port && known.process.as_deref() == process);
        match known {
            Some(known) => {
                if !known.addresses.contains(&listener.address) {
                    known.addresses.push(listener.address.clone());
                }
                known.pid = known.pid.or(listener.pid);
            }
            None => ports.push(ListeningPort {
                port: listener.port,
                addresses: vec![listener.address.clone()],
                process: process.map(str::to_string),
                pid: listener.pid,
            }),
        }
    }
    // A socket whose program is hidden is the same service as a named one on that port.
    let mut index = 0;
    while index < ports.len() {
        let named = ports[index].process.is_none().then(|| {
            ports
                .iter()
                .position(|other| other.port == ports[index].port && other.process.is_some())
        });
        let Some(Some(named)) = named else {
            index += 1;
            continue;
        };
        let hidden = ports.remove(index);
        let named = if named > index { named - 1 } else { named };
        for address in hidden.addresses {
            if !ports[named].addresses.contains(&address) {
                ports[named].addresses.push(address);
            }
        }
    }
    for entry in &mut ports {
        entry.addresses.sort_by(|a, b| {
            address_order(a)
                .cmp(&address_order(b))
                .then_with(|| locale_compare(a, b))
        });
    }
    ports.sort_by(|a, b| {
        a.port.cmp(&b.port).then_with(|| {
            locale_compare(
                a.process.as_deref().unwrap_or(""),
                b.process.as_deref().unwrap_or(""),
            )
        })
    });
    ports
}

fn listed(tool: ListeningPortsTool, listeners: &[Listener]) -> ListeningPortsResponse {
    ListeningPortsResponse::Ok {
        tool,
        ports: merge_listeners(listeners),
    }
}

/// The listening TCP ports of the host behind `run`, from the first tool that answers.
pub async fn listening_ports(run: &ProbeRunner) -> Result<ListeningPortsResponse, String> {
    let first = run(vec![ss_probe()]).await?;
    if let Some(ss) = probe_output(first.get("ss")) {
        return Ok(listed(ListeningPortsTool::Ss, &parse_ss(ss)));
    }

    let probes = fallback_probes();
    let results = run(probes.clone()).await?;
    if let Some(programs) = probe_output(results.get("netstat-programs")) {
        return Ok(listed(
            ListeningPortsTool::Netstat,
            &parse_netstat(programs),
        ));
    }
    if let Some(ProbeResult::Ran {
        exit_code, stdout, ..
    }) = results.get("lsof")
    {
        let listeners = parse_lsof(stdout);
        // lsof exits 1 when nothing listens, and also beside a full list it had a warning about.
        if !listeners.is_empty() || *exit_code == 0 || js_trim(stdout).is_empty() {
            return Ok(listed(ListeningPortsTool::Lsof, &listeners));
        }
    }
    for id in ["netstat", "netstat-all"] {
        if let Some(plain) = probe_output(results.get(id)) {
            return Ok(listed(ListeningPortsTool::Netstat, &parse_netstat(plain)));
        }
    }
    let reason = probe_failure(first.get("ss")).or_else(|| {
        probes
            .iter()
            .find_map(|probe| probe_failure(results.get(&probe.id)))
    });
    Ok(ListeningPortsResponse::Unavailable {
        message: match reason {
            Some(reason) => format!("Could not list ports: {reason}"),
            None => "The host has no ss, netstat or lsof to list ports with.".into(),
        },
    })
}

#[cfg(test)]
mod tests;
