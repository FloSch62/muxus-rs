//! Links a program in a Rex terminal asks to have opened where the person sits (port of
//! `client/src/rex-open.tsx` without its dialog): `rex open`, which a Rex terminal also sets
//! as `$BROWSER`, so the sign-in of a command-line tool on a far host ends up in the browser
//! here.
//!
//! [`RexOpenGate::decide`] says what a request comes to under the setting: refused with what
//! the program is told, asked about with the words of the question, or opened right away.
//! Whoever holds the window shows the question, forwards the ports a [`LinkForwarding`]
//! names one after the other, opens the link and sends the program its answer.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use muxus_core::protocol::TerminalClientMessage;
use muxus_store::prefs::state::RexOpenLinks;
use muxus_term::host_links::{host_target_of, link_host_port, link_through_forward};
use url::Url;

/// What the program that asked is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexOpenResult {
    /// The link was opened, or is with the person.
    Ok,
    /// It was not, and why.
    Refused(String),
}

impl RexOpenResult {
    /// The answer as the terminal's session takes it, for the request `id`.
    pub fn message(self, id: impl Into<String>) -> TerminalClientMessage {
        let (ok, message) = match self {
            RexOpenResult::Ok => (true, None),
            RexOpenResult::Refused(message) => (false, Some(message)),
        };
        TerminalClientMessage::RexOpenResult {
            id: id.into(),
            ok,
            message,
        }
    }
}

/// The tab whose terminal a request came from.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RexOpenContext {
    pub tab_id: String,
    /// What the tab is called, for the question.
    pub title: String,
    /// The terminal is on another host: `localhost` in a link means that host.
    pub remote: bool,
    /// The SSH connection the terminal is reached over, which carries forwarded ports.
    pub conn_id: Option<String>,
}

/// Ports forwarded for one link at most.
pub const MAX_LINK_PORTS: usize = 3;
/// Links opened for one tab without a question, within [`BURST`].
pub const BURST_LIMIT: usize = 5;
pub const BURST: Duration = Duration::from_millis(10_000);

/// What the program is told when opening links for programs is turned off.
pub const TURNED_OFF: &str = "Opening links for programs is turned off in the Muxus settings.";
/// What it is told while the question about an earlier link of its tab is on screen.
pub const STILL_ASKING: &str = "Muxus is still asking about the link before this one.";
/// What it is told when it opens one page after another.
pub const TOO_MANY: &str =
    "Muxus opened several links for this terminal just now. Try again in a moment.";
/// Why a port is not forwarded for a tab that has no connection.
pub const TAB_NOT_CONNECTED: &str = "the tab is not connected";

/// The link as a browser takes it, or why Muxus does not open it.
pub fn rex_openable_link(url: &str) -> Result<Url, String> {
    let Ok(link) = Url::parse(url) else {
        return Err("Muxus could not read the link.".into());
    };
    match link.scheme() {
        "http" | "https" => {}
        "file" => return Err("Muxus opens web links, not files of the host.".into()),
        other => {
            return Err(format!(
                "Muxus opens http and https links only, not {other}://"
            ));
        }
    }
    if !link.username().is_empty() || link.password().is_some_and(|password| !password.is_empty()) {
        return Err("Muxus does not open links that carry a user name.".into());
    }
    Ok(link)
}

/// The ports of the host a link needs: its own when the link is to the host itself, as
/// `localhost` or as `0.0.0.0`, and those it tells a page to send the browser back to, as a
/// sign-in does (`redirect_uri=http://localhost:8976/callback`). On a far host they have to be
/// forwarded to this computer, or the browser here finds nothing there.
pub fn rex_link_host_ports(link: &Url) -> Vec<u16> {
    let mut ports: Vec<u16> = Vec::new();
    let mut add = |port: Option<u16>| {
        if let Some(port) = port.filter(|port| !ports.contains(port)) {
            ports.push(port);
        }
    };
    add(link_host_port(link));
    for (_, value) in link.query_pairs() {
        let lower = value.to_ascii_lowercase();
        if !lower.starts_with("http://") && !lower.starts_with("https://") {
            continue;
        }
        // Not a link after all, where it does not parse.
        if let Ok(back) = Url::parse(&value) {
            add(link_host_port(&back));
        }
    }
    ports.truncate(MAX_LINK_PORTS);
    ports
}

/// The host of a link as its address bar shows it, with the port where the link names one.
fn link_host(link: &Url) -> String {
    let host = link.host_str().unwrap_or_default();
    match link.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    }
}

/// The question a link is put before the person with: the words of the dialog, as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexOpenQuestion {
    pub title: &'static str,
    /// What comes before the host of the link, which the dialog sets in bold.
    pub before_host: String,
    pub host: String,
    /// What follows it: the end of the sentence, and which ports are forwarded for the link.
    pub after_host: String,
    /// The whole link, shown beneath in a box of its own that wraps and scrolls.
    pub link: String,
    pub confirm_label: &'static str,
    /// The box beneath: ticked, links open without a question from then on.
    pub checkbox_label: &'static str,
}

impl RexOpenQuestion {
    /// What the setting becomes when the box is ticked.
    pub const TICKED: RexOpenLinks = RexOpenLinks::Open;

    fn new(link: &Url, ports: &[u16], context: &RexOpenContext) -> Self {
        let forwarded = match ports {
            [] => String::new(),
            [port] => format!(" Port {port} of the host is forwarded to this computer for it."),
            ports => {
                let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
                format!(
                    " Ports {} of the host are forwarded to this computer for it.",
                    ports.join(" and ")
                )
            }
        };
        Self {
            title: "Open this link?",
            before_host: format!("A program in {} asks to open a page on ", context.title),
            host: link_host(link),
            after_host: format!(" in your browser.{forwarded}"),
            link: link.to_string(),
            confirm_label: "Open",
            checkbox_label: "Open links from Rex terminals without asking",
        }
    }

    /// The sentence of the question in one piece.
    pub fn text(&self) -> String {
        format!("{}{}{}", self.before_host, self.host, self.after_host)
    }
}

/// A notice beside a link that opens all the same: a warning with its detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkNotice {
    pub message: String,
    pub details: String,
}

/// One port of the host to forward for a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkForward {
    /// The address the forward reaches on the host. The link's own port is reached the way
    /// the link names the host; another one as localhost.
    pub target: &'static str,
    pub port: u16,
}

/// Forwarding the host's ports a link needs, one after the other, towards the link as it
/// opens here. A port that got another number on this computer changes the link when it is
/// the link's own. A port a page is to come back to cannot be changed without breaking the
/// sign-in, so that is said instead.
///
/// Each port [`LinkForwarding::next`] names is forwarded over the tab's connection, on the
/// same number here where that is free, and what became of it is handed to
/// [`LinkForwarding::forwarded`]; a tab without a connection fails each with
/// [`TAB_NOT_CONNECTED`]. With no port left, [`LinkForwarding::link`] is what opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkForwarding {
    /// The link as the program gave it.
    asked: Url,
    /// The link as it opens here, with the forwards so far.
    link: Url,
    own: Option<u16>,
    ports: Vec<u16>,
    done: usize,
}

impl LinkForwarding {
    pub fn new(link: Url, ports: &[u16]) -> Self {
        Self {
            asked: link.clone(),
            own: link_host_port(&link),
            link,
            ports: ports.to_vec(),
            done: 0,
        }
    }

    /// The next port to forward, or nothing when every port has been.
    pub fn next(&self) -> Option<LinkForward> {
        let port = *self.ports.get(self.done)?;
        let named = (Some(port) == self.own)
            .then(|| self.asked.host_str().and_then(host_target_of))
            .flatten();
        Some(LinkForward {
            target: named.unwrap_or("localhost"),
            port,
        })
    }

    /// What became of forwarding the port [`LinkForwarding::next`] named: the port it answers
    /// on here, or why it could not be forwarded. A notice is for the person, as a warning.
    /// An error ends it: the link's own port leads nowhere, the link is not opened, and the
    /// error says why.
    pub fn forwarded(
        &mut self,
        outcome: Result<u16, String>,
    ) -> Result<Option<LinkNotice>, String> {
        let Some(port) = self.ports.get(self.done).copied() else {
            return Ok(None);
        };
        self.done += 1;
        let own = Some(port) == self.own;
        match outcome {
            Ok(local_port) if own => {
                self.link = link_through_forward(&self.asked, local_port);
                Ok(None)
            }
            Ok(local_port) if local_port != port => Ok(Some(LinkNotice {
                message: format!("Port {port} is taken on this computer."),
                details: format!(
                    "The page may not find its way back to the program: the host's port {port} answers on {local_port} here."
                ),
            })),
            Ok(_) => Ok(None),
            Err(why) if own => {
                self.done = self.ports.len();
                Err(format!(
                    "Muxus could not forward port {port} of the host: {why}"
                ))
            }
            Err(why) => Ok(Some(LinkNotice {
                message: format!("Port {port} of the host could not be forwarded."),
                details: why,
            })),
        }
    }

    /// The link as it opens on this computer.
    pub fn link(&self) -> &Url {
        &self.link
    }
}

/// What a request to open a link comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RexOpenDecision {
    /// Nothing opens, and the program is told why.
    Refuse(String),
    /// The person is asked. A question does not keep the program waiting, as the server gives
    /// up on it after seconds: it is told at once that the link is with the person
    /// ([`RexOpenResult::Ok`]). The answer goes to [`RexOpenGate::answered`]; a link that
    /// cannot be opened after all is an error shown to the person.
    Ask(RexOpenQuestion),
    /// The link opens right away, once its ports are forwarded. The program is told when it
    /// has: [`RexOpenResult::Ok`], or the error of the forwarding.
    Open(LinkForwarding),
}

impl RexOpenDecision {
    /// What the program is told before anything else happens, where it is.
    pub fn told_at_once(&self) -> Option<RexOpenResult> {
        match self {
            RexOpenDecision::Refuse(message) => Some(RexOpenResult::Refused(message.clone())),
            RexOpenDecision::Ask(_) => Some(RexOpenResult::Ok),
            RexOpenDecision::Open(_) => None,
        }
    }
}

/// What a window remembers of the links programs asked for: the tabs with a question on
/// screen, and when links were last opened for a tab without one.
#[derive(Debug, Clone, Default)]
pub struct RexOpenGate {
    /// Tabs with a question on screen, and the link each is about: a program that asks again
    /// meanwhile is told to wait.
    asking: HashMap<String, LinkForwarding>,
    /// When links were last opened for a tab without a question.
    bursts: HashMap<String, Vec<Instant>>,
}

impl RexOpenGate {
    fn burst_allows(&mut self, tab_id: &str, now: Instant) -> bool {
        let recent = self.bursts.entry(tab_id.to_owned()).or_default();
        recent.retain(|at| now.saturating_duration_since(*at) < BURST);
        if recent.len() >= BURST_LIMIT {
            return false;
        }
        recent.push(now);
        true
    }

    /// Open a link a program asked for, as the setting says: after a question, right away, or
    /// not at all.
    pub fn decide(
        &mut self,
        url: &str,
        context: &RexOpenContext,
        mode: RexOpenLinks,
        now: Instant,
    ) -> RexOpenDecision {
        let link = match rex_openable_link(url) {
            Ok(link) => link,
            Err(refused) => return RexOpenDecision::Refuse(refused),
        };
        if mode == RexOpenLinks::Never {
            return RexOpenDecision::Refuse(TURNED_OFF.into());
        }
        let ports = if context.remote {
            rex_link_host_ports(&link)
        } else {
            Vec::new()
        };
        if mode == RexOpenLinks::Ask {
            if self.asking.contains_key(&context.tab_id) {
                return RexOpenDecision::Refuse(STILL_ASKING.into());
            }
            let question = RexOpenQuestion::new(&link, &ports, context);
            self.asking
                .insert(context.tab_id.clone(), LinkForwarding::new(link, &ports));
            return RexOpenDecision::Ask(question);
        }
        if !self.burst_allows(&context.tab_id, now) {
            return RexOpenDecision::Refuse(TOO_MANY.into());
        }
        RexOpenDecision::Open(LinkForwarding::new(link, &ports))
    }

    /// Whether a question about a link of this tab is on screen.
    pub fn is_asking(&self, tab_id: &str) -> bool {
        self.asking.contains_key(tab_id)
    }

    /// The question of a tab is over. Confirmed, this is the link to open, with the ports to
    /// forward first: nothing is forwarded before the person agreed. Declined or dismissed,
    /// nothing opens.
    pub fn answered(&mut self, tab_id: &str, confirmed: bool) -> Option<LinkForwarding> {
        self.asking.remove(tab_id).filter(|_| confirmed)
    }
}
