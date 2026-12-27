//! Links that lead to the host a terminal runs on (port of
//! `client/src/terminal/host-links.ts`). A server started in a terminal prints where it listens
//! as the host sees it: `http://localhost:3000`, `http://0.0.0.0:8001`. On a far host that
//! address leads nowhere on this computer until the port is forwarded here.

use muxus_core::protocol::ProfileKind;
use url::Url;

/// The address a forward reaches on the host for the name a link gives it, or `None` for a link
/// that leads elsewhere. `0.0.0.0` and `[::]` are what a server prints that listens on every
/// address: the loopback one is among them.
pub fn host_target_of(hostname: &str) -> Option<&'static str> {
    let name = hostname.to_lowercase();
    if name == "localhost" || name.ends_with(".localhost") {
        return Some("localhost");
    }
    match name.as_str() {
        "127.0.0.1" | "0.0.0.0" => Some("127.0.0.1"),
        "[::1]" | "[::]" => Some("::1"),
        _ => None,
    }
}

fn is_web(link: &Url) -> bool {
    matches!(link.scheme(), "http" | "https")
}

/// The port of the host itself a link leads to, when it names the host as one of the above.
pub fn link_host_port(link: &Url) -> Option<u16> {
    if !is_web(link) || host_target_of(link.host_str()?).is_none() {
        return None;
    }
    link.port_or_known_default()
}

/// The link as it opens on this computer once the host's port answers on `local_port` here. A
/// forward listens on this computer's IPv4 loopback, which `localhost` and the names beneath it
/// lead to; any other name for the host becomes that address.
pub fn link_through_forward(link: &Url, local_port: u16) -> Url {
    let mut opened = link.clone();
    let _ = opened.set_port(Some(local_port));
    if opened.host_str().and_then(host_target_of) != Some("localhost") {
        let _ = opened.set_host(Some("127.0.0.1"));
    }
    opened
}

/// Where a terminal's session runs, as far as a link to "the host" goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkEnvironment {
    /// A shell on the host itself.
    Host,
    /// A terminal that Rex or tmux keeps on the host (`isKeptTarget`): still a shell on it.
    Kept,
    /// A container, a pod or a guest: `localhost` is not the host there.
    Inside,
}

/// The SSH connection that carries a forward for a link in a tab's terminal, when the terminal
/// is a shell on the host the connection reaches: an SSH tab, or a terminal Rex or tmux keeps on
/// an SSH host. In a container, a pod or a guest, `localhost` is not that host, and on this
/// computer nothing needs forwarding.
pub fn link_connection_of(
    profile_kind: Option<ProfileKind>,
    environment: LinkEnvironment,
    conn_id: Option<&str>,
) -> Option<&str> {
    let conn_id = conn_id.filter(|id| !id.is_empty())?;
    if profile_kind != Some(ProfileKind::Ssh) || environment == LinkEnvironment::Inside {
        return None;
    }
    Some(conn_id)
}

/// What opening a web link in a terminal comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebLinkOpening {
    /// The link opens as it is.
    Direct(Url),
    /// The link leads to a port of the far host: forward `port` of `target` over the connection
    /// first (on the same number where that is free here), and open the link where the forward
    /// answers ([`link_through_forward`]).
    Forward {
        link: Url,
        conn_id: String,
        target: &'static str,
        port: u16,
    },
}

/// Decide how a web link opens (`openTerminalWebLink` after the gesture matched). `None` for
/// anything but http and https. `host_connection` names the SSH connection of a terminal that is
/// a shell on a far host; it is asked only for a link that leads to the host itself.
pub fn web_link_opening(
    uri: &str,
    host_connection: impl FnOnce() -> Option<String>,
) -> Option<WebLinkOpening> {
    let link = Url::parse(uri).ok().filter(is_web)?;
    let forward = link_host_port(&link)
        .zip(link.host_str().and_then(host_target_of))
        .and_then(|(port, target)| Some((port, target, host_connection()?)));
    Some(match forward {
        Some((port, target, conn_id)) => WebLinkOpening::Forward {
            link,
            conn_id,
            target,
            port,
        },
        None => WebLinkOpening::Direct(link),
    })
}

/// What the toast says when the port could not be forwarded: its message and its detail
/// (`openThroughForward`). The link then opens as it stands.
pub fn forward_failed_notice(port: u16, reason: &str) -> (String, String) {
    (
        format!("Port {port} of the host could not be forwarded."),
        format!("{reason} The link opens as it is."),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn names_the_host_as_localhost_as_its_loopback_address_or_as_every_address() {
        assert_eq!(host_target_of("localhost"), Some("localhost"));
        assert_eq!(host_target_of("docs.localhost"), Some("localhost"));
        assert_eq!(host_target_of("127.0.0.1"), Some("127.0.0.1"));
        // What a server prints that listens on every address.
        assert_eq!(host_target_of("0.0.0.0"), Some("127.0.0.1"));
        assert_eq!(host_target_of("[::1]"), Some("::1"));
        assert_eq!(host_target_of("[::]"), Some("::1"));
        for elsewhere in [
            "example.test",
            "build-01",
            "10.0.0.7",
            "192.168.1.20",
            "localhost.example.test",
            "notlocalhost",
        ] {
            assert_eq!(host_target_of(elsewhere), None, "{elsewhere}");
        }
    }

    #[test]
    fn has_the_port_the_link_names_or_the_one_of_its_kind() {
        let port = |text: &str| link_host_port(&url(text));
        assert_eq!(port("http://0.0.0.0:8001"), Some(8001));
        assert_eq!(port("http://localhost:3000/app"), Some(3000));
        assert_eq!(port("http://127.0.0.1/"), Some(80));
        assert_eq!(port("https://[::1]/"), Some(443));
        assert_eq!(port("http://[::]:8080/"), Some(8080));
        assert_eq!(port("https://example.test:8443/"), None);
        assert_eq!(port("ftp://localhost:21/"), None);
    }

    #[test]
    fn opens_where_the_forward_answers_on_this_computer_with_everything_else_of_the_link_kept() {
        let through = |text: &str, port: u16| link_through_forward(&url(text), port).to_string();
        assert_eq!(
            through("http://0.0.0.0:8001", 8001),
            "http://127.0.0.1:8001/"
        );
        assert_eq!(
            through("http://0.0.0.0:8001/guide/?q=a#install", 41234),
            "http://127.0.0.1:41234/guide/?q=a#install"
        );
        assert_eq!(
            through("http://localhost:3000/app", 3000),
            "http://localhost:3000/app"
        );
        // A name beneath localhost may be how the server tells its sites apart.
        assert_eq!(
            through("http://docs.localhost:3000/", 3001),
            "http://docs.localhost:3001/"
        );
        assert_eq!(
            through("https://[::1]:8443/", 8443),
            "https://127.0.0.1:8443/"
        );
        assert_eq!(
            through("http://localhost/", 50080),
            "http://localhost:50080/"
        );
    }

    #[test]
    fn is_forwarded_over_the_connection_of_a_shell_on_a_far_host_only() {
        let ssh = Some(ProfileKind::Ssh);
        let conn = Some("conn-1");
        assert_eq!(link_connection_of(ssh, LinkEnvironment::Host, conn), conn);
        assert_eq!(link_connection_of(ssh, LinkEnvironment::Kept, conn), conn);
        // In a container localhost is the container, not the host the connection reaches.
        assert_eq!(link_connection_of(ssh, LinkEnvironment::Inside, conn), None);
        // Not connected, or not any more.
        assert_eq!(link_connection_of(ssh, LinkEnvironment::Host, None), None);
        // On this computer the link leads where it says.
        let local = Some(ProfileKind::Local);
        assert_eq!(link_connection_of(local, LinkEnvironment::Host, conn), None);
        assert_eq!(link_connection_of(local, LinkEnvironment::Kept, conn), None);
        assert_eq!(link_connection_of(None, LinkEnvironment::Host, None), None);
    }

    fn far() -> Option<String> {
        Some("conn-1".into())
    }

    fn forward(link: &str, target: &'static str, port: u16) -> Option<WebLinkOpening> {
        Some(WebLinkOpening::Forward {
            link: url(link),
            conn_id: "conn-1".into(),
            target,
            port,
        })
    }

    #[test]
    fn forwards_the_port_a_server_on_the_host_printed() {
        assert_eq!(
            web_link_opening("http://0.0.0.0:8001", far),
            forward("http://0.0.0.0:8001", "127.0.0.1", 8001)
        );
        assert_eq!(
            web_link_opening("http://localhost:5173/app?tab=2#top", far),
            forward("http://localhost:5173/app?tab=2#top", "localhost", 5173)
        );
        assert_eq!(
            web_link_opening("http://[::]:8001/docs/", far),
            forward("http://[::]:8001/docs/", "::1", 8001)
        );
    }

    #[test]
    fn opens_a_link_that_leads_elsewhere_as_it_is_and_forwards_nothing() {
        for link in ["https://example.test:8443/a", "http://build-01:8001/"] {
            assert_eq!(
                web_link_opening(link, far),
                Some(WebLinkOpening::Direct(url(link)))
            );
        }
    }

    #[test]
    fn opens_a_link_in_a_terminal_on_this_computer_or_in_a_container_as_it_is() {
        assert_eq!(
            web_link_opening("http://0.0.0.0:8001", || None),
            Some(WebLinkOpening::Direct(url("http://0.0.0.0:8001/")))
        );
    }

    #[test]
    fn asks_for_the_connection_only_for_a_link_to_the_host() {
        let asked = Cell::new(0);
        let connection = || {
            asked.set(asked.get() + 1);
            far()
        };
        web_link_opening("https://example.test/", connection);
        assert_eq!(asked.get(), 0);
        web_link_opening("javascript:alert(1)", connection);
        assert_eq!(asked.get(), 0);
        web_link_opening("http://localhost:3000/", connection);
        assert_eq!(asked.get(), 1);
        // Anything but a web link is not opened at all.
        assert_eq!(web_link_opening("file:///etc/passwd", far), None);
        assert_eq!(web_link_opening("not a URL", far), None);
    }

    #[test]
    fn says_so_when_the_port_cannot_be_forwarded() {
        assert_eq!(
            forward_failed_notice(8001, "Opening ports is not available with system OpenSSH."),
            (
                "Port 8001 of the host could not be forwarded.".to_string(),
                "Opening ports is not available with system OpenSSH. The link opens as it is."
                    .to_string()
            )
        );
    }
}
