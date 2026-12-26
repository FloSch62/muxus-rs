//! A forward rule as the forms hold it (`client/src/forward-rule.ts`) and the words
//! `ForwardRuleForm.tsx` puts around it: labels, placeholders, the two errors of a port
//! field and the sentence under the diagram.

use muxus_core::api::{ConfigForward, ForwardType};
use muxus_core::js::{js_trim, number_from_text};

use crate::features::environments::sessions::{forwarded_port_url, port_scheme};

/// `ForwardDraft`: the three fields as typed, and the kind of forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardDraft {
    pub kind: ForwardType,
    pub bind_port: String,
    pub target_host: String,
    pub target_port: String,
}

impl Default for ForwardDraft {
    fn default() -> Self {
        forward_draft(None)
    }
}

/// `forwardDraft`: the form's fields for a rule, or for the next one to add.
pub fn forward_draft(rule: Option<&ConfigForward>) -> ForwardDraft {
    ForwardDraft {
        kind: rule.map_or(ForwardType::Local, |rule| rule.kind),
        bind_port: rule
            .map(|rule| rule.bind_port.to_string())
            .unwrap_or_default(),
        target_host: rule
            .and_then(|rule| rule.target_host.clone())
            .unwrap_or_else(|| "localhost".to_owned()),
        target_port: rule
            .and_then(|rule| rule.target_port)
            .map(|port| port.to_string())
            .unwrap_or_default(),
    }
}

/// `forwardTyped`: only ports count as typed. A destination host is always filled in,
/// also right after a rule was added.
pub fn forward_typed(draft: &ForwardDraft) -> bool {
    !draft.bind_port.is_empty()
        || (draft.kind != ForwardType::Dynamic && !draft.target_port.is_empty())
}

/// `Number(value)` when it is a whole number.
fn integer(value: &str) -> Option<f64> {
    let number = number_from_text(value);
    (number.is_finite() && number.fract() == 0.).then_some(number)
}

/// `portOk`: a whole number from 1 to 65535.
pub fn port_ok(value: &str) -> bool {
    integer(value).is_some_and(|port| port > 0. && port < 65_536.)
}

/// `Number(value)` of a port that [`port_ok`] accepts.
pub fn to_port(value: &str) -> Option<u16> {
    integer(value)
        .filter(|port| *port > 0. && *port < 65_536.)
        .map(|port| port as u16)
}

/// `forwardRule`: the rule the fields spell, once they do. A SOCKS proxy has no fixed
/// destination, even if one was filled in before.
pub fn forward_rule(draft: &ForwardDraft) -> Option<ConfigForward> {
    let bind_port = to_port(&draft.bind_port)?;
    if draft.kind == ForwardType::Dynamic {
        return Some(ConfigForward {
            kind: draft.kind,
            bind_port,
            target_host: None,
            target_port: None,
        });
    }
    let target_host = js_trim(&draft.target_host);
    if target_host.is_empty() {
        return None;
    }
    Some(ConfigForward {
        kind: draft.kind,
        bind_port,
        target_host: Some(target_host.to_owned()),
        target_port: Some(to_port(&draft.target_port)?),
    })
}

/// `forwardAddress`: where a forward listens, on this computer or for a remote one on
/// the server, as one types it.
pub fn forward_address(bind_port: u16) -> String {
    format!("127.0.0.1:{bind_port}")
}

/// `describeForward`.
pub fn describe_forward(forward: &ConfigForward) -> String {
    let target = || {
        format!(
            "{}:{}",
            forward.target_host.as_deref().unwrap_or("undefined"),
            forward
                .target_port
                .map_or_else(|| "undefined".to_owned(), |port| port.to_string())
        )
    };
    match forward.kind {
        ForwardType::Dynamic => format!("SOCKS5 on {}", forward_address(forward.bind_port)),
        ForwardType::Local => format!("{} → {}", forward_address(forward.bind_port), target()),
        ForwardType::Remote => format!("remote :{} → {}", forward.bind_port, target()),
    }
}

/// `FORWARD_FLAG`.
pub fn forward_flag(kind: ForwardType) -> &'static str {
    match kind {
        ForwardType::Local => "-L",
        ForwardType::Remote => "-R",
        ForwardType::Dynamic => "-D",
    }
}

/// `forwardUrl` (`environment-sessions.ts`): the page a local forward opens, at the port it
/// listens on and with the scheme the page behind it asks for. Other forwards have none.
pub fn forward_url(kind: ForwardType, bind_port: u16, target_port: Option<u16>) -> Option<String> {
    (kind == ForwardType::Local)
        .then(|| forwarded_port_url(port_scheme(target_port.unwrap_or(bind_port)), bind_port))
}

/// `portError`: what a port field says under itself.
pub fn port_error(value: &str, show_required: bool) -> Option<&'static str> {
    if value.is_empty() {
        show_required.then_some("Required")
    } else if port_ok(value) {
        None
    } else {
        Some("1–65535")
    }
}

/// `value.replace(/\D/g, '')`: what a port field keeps of a keystroke.
pub fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

/// The label of the listening port's field.
pub fn listener_label(kind: ForwardType) -> &'static str {
    match kind {
        ForwardType::Remote => "Server port",
        ForwardType::Dynamic => "SOCKS5 port",
        ForwardType::Local => "Local port",
    }
}

/// The placeholder of the listening port's field.
pub fn listener_placeholder(kind: ForwardType) -> &'static str {
    if kind == ForwardType::Dynamic {
        "1080"
    } else {
        "8080"
    }
}

/// The three choices of the form, in order, with the words on their buttons.
pub const FORWARD_KINDS: [(ForwardType, &str); 3] = [
    (ForwardType::Local, "Local"),
    (ForwardType::Remote, "Remote"),
    (ForwardType::Dynamic, "SOCKS proxy"),
];

/// What a destination field says when it is empty and errors show.
pub const DESTINATION_HOST_ERROR: &str = "Enter a host";
/// In place of the destination fields of a SOCKS proxy.
pub const SOCKS_DESTINATION: &str = "Your app chooses the host and port.";

/// The names in the diagram: who talks, through what, to whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagramNames {
    /// The application that opens the connection, and the machine it runs on.
    pub app: &'static str,
    pub near: String,
    /// The machine the tunnel comes out of, and what it reaches.
    pub far: String,
    pub destination: &'static str,
}

/// `sshHost`: the server's name in the diagram.
fn ssh_host(server: &str) -> String {
    if server.is_empty() {
        "SSH server".to_owned()
    } else {
        server.to_owned()
    }
}

/// The four labels of the diagram for a kind of forward.
pub fn diagram_names(kind: ForwardType, server: &str) -> DiagramNames {
    let remote = kind == ForwardType::Remote;
    let this = "This computer".to_owned();
    DiagramNames {
        app: if remote { "Remote app" } else { "Local app" },
        near: if remote {
            ssh_host(server)
        } else {
            this.clone()
        },
        far: if remote { this } else { ssh_host(server) },
        destination: if kind == ForwardType::Dynamic {
            "Any host"
        } else {
            "Destination"
        },
    }
}

/// The port over each arrow of the diagram (`:8080`), once it is one.
pub fn hop_port(value: &str) -> Option<String> {
    port_ok(value).then(|| format!(":{value}"))
}

/// The sentence under the diagram.
pub fn summary(kind: ForwardType, draft: &ForwardDraft, server: &str) -> String {
    let address = port_ok(&draft.bind_port).then(|| format!("127.0.0.1:{}", draft.bind_port));
    let destination = js_trim(&draft.target_host);
    let loopback = matches!(
        destination.to_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1" | "[::1]"
    );
    let host = if server.is_empty() {
        "the SSH server"
    } else {
        server
    };
    let target_port = port_ok(&draft.target_port).then_some(draft.target_port.as_str());
    let describe_target = |via: &str| {
        if loopback {
            format!(
                "{} on {via}",
                target_port.map_or_else(|| "a service".to_owned(), |port| format!("port {port}"))
            )
        } else {
            format!(
                "{}{} via {via}",
                if destination.is_empty() {
                    "the destination"
                } else {
                    destination
                },
                target_port.map_or_else(String::new, |port| format!(" on port {port}"))
            )
        }
    };
    match kind {
        ForwardType::Local => format!(
            "Apps on this computer use {} to reach {}.",
            address.as_deref().unwrap_or("the local port"),
            describe_target(host)
        ),
        ForwardType::Remote => format!(
            "Apps on {host} use {} to reach {}.",
            address.as_deref().unwrap_or("the server port"),
            describe_target("this computer")
        ),
        ForwardType::Dynamic => format!(
            "Set your app’s SOCKS5 proxy to {} to reach any host through {host}.",
            address.as_deref().unwrap_or("the local port")
        ),
    }
}

#[cfg(test)]
mod tests {
    //! `tests/unit/client/forward-rule.test.ts`, and the words of the form.

    use super::*;

    fn draft() -> ForwardDraft {
        ForwardDraft {
            kind: ForwardType::Local,
            bind_port: "8888".into(),
            target_host: " db.test ".into(),
            target_port: "5432".into(),
        }
    }

    #[test]
    fn keeps_the_listener_and_destination_distinct_for_local_and_remote_forwards() {
        for kind in [ForwardType::Local, ForwardType::Remote] {
            assert_eq!(
                forward_rule(&ForwardDraft { kind, ..draft() }),
                Some(ConfigForward {
                    kind,
                    bind_port: 8888,
                    target_host: Some("db.test".into()),
                    target_port: Some(5432),
                })
            );
            assert_eq!(
                forward_rule(&ForwardDraft {
                    kind,
                    target_host: " ".into(),
                    ..draft()
                }),
                None
            );
            assert_eq!(
                forward_rule(&ForwardDraft {
                    kind,
                    target_port: String::new(),
                    ..draft()
                }),
                None
            );
        }
    }

    #[test]
    fn omits_a_previous_destination_when_switching_to_socks_even_if_it_is_incomplete() {
        for target_port in ["5432", "", "65536"] {
            let rule = forward_rule(&ForwardDraft {
                kind: ForwardType::Dynamic,
                target_port: target_port.into(),
                ..draft()
            })
            .unwrap();
            // `toStrictEqual`: no destination at all, as the saved rule is written.
            assert_eq!(
                serde_json::to_value(&rule).unwrap(),
                serde_json::json!({ "type": "dynamic", "bindPort": 8888 })
            );
        }
    }

    #[test]
    fn accepts_only_usable_ports_on_each_end() {
        let rule = forward_rule(&ForwardDraft {
            bind_port: "1".into(),
            target_port: "65535".into(),
            ..draft()
        })
        .unwrap();
        assert_eq!((rule.bind_port, rule.target_port), (1, Some(65535)));
        for port in ["", "0", "-1", "1.5", "65536"] {
            assert_eq!(
                forward_rule(&ForwardDraft {
                    bind_port: port.into(),
                    ..draft()
                }),
                None,
                "{port:?}"
            );
            assert_eq!(
                forward_rule(&ForwardDraft {
                    kind: ForwardType::Dynamic,
                    bind_port: port.into(),
                    ..draft()
                }),
                None,
                "{port:?}"
            );
            assert_eq!(
                forward_rule(&ForwardDraft {
                    target_port: port.into(),
                    ..draft()
                }),
                None,
                "{port:?}"
            );
        }
    }

    #[test]
    fn opens_a_local_forward_at_the_port_it_listens_on_as_the_page_behind_it_asks_for() {
        assert_eq!(
            forward_url(ForwardType::Local, 43117, Some(3000)).as_deref(),
            Some("http://127.0.0.1:43117/")
        );
        assert_eq!(
            forward_url(ForwardType::Local, 43117, Some(8443)).as_deref(),
            Some("https://127.0.0.1:43117/")
        );
        assert_eq!(forward_url(ForwardType::Remote, 43117, Some(3000)), None);
        assert_eq!(forward_url(ForwardType::Dynamic, 1080, None), None);
    }

    #[test]
    fn starts_the_text_of_a_local_forward_with_the_address_to_type() {
        let local = ConfigForward {
            kind: ForwardType::Local,
            bind_port: 3000,
            target_host: Some("db.test".into()),
            target_port: Some(5432),
        };
        assert_eq!(forward_address(local.bind_port), "127.0.0.1:3000");
        assert_eq!(describe_forward(&local), "127.0.0.1:3000 → db.test:5432");
        assert_eq!(
            describe_forward(&ConfigForward {
                kind: ForwardType::Remote,
                ..local.clone()
            }),
            "remote :3000 → db.test:5432"
        );
        assert_eq!(
            describe_forward(&ConfigForward {
                kind: ForwardType::Dynamic,
                target_host: None,
                target_port: None,
                ..local
            }),
            "SOCKS5 on 127.0.0.1:3000"
        );
        assert_eq!(
            [
                ForwardType::Local,
                ForwardType::Remote,
                ForwardType::Dynamic
            ]
            .map(forward_flag),
            ["-L", "-R", "-D"]
        );
    }

    #[test]
    fn counts_a_form_as_typed_once_it_has_a_port_that_shows() {
        let blank = forward_draft(None);
        assert_eq!(
            blank,
            ForwardDraft {
                kind: ForwardType::Local,
                bind_port: String::new(),
                target_host: "localhost".into(),
                target_port: String::new(),
            }
        );
        assert!(!forward_typed(&blank));
        assert!(!forward_typed(&ForwardDraft {
            target_host: "db.test".into(),
            ..blank.clone()
        }));
        assert!(forward_typed(&ForwardDraft {
            bind_port: "8888".into(),
            ..blank.clone()
        }));
        assert!(forward_typed(&ForwardDraft {
            target_port: "5432".into(),
            ..blank.clone()
        }));
        assert!(!forward_typed(&ForwardDraft {
            kind: ForwardType::Dynamic,
            target_port: "5432".into(),
            ..blank
        }));
    }

    #[test]
    fn opens_the_form_on_a_saved_rule() {
        let socks = ConfigForward {
            kind: ForwardType::Dynamic,
            bind_port: 1080,
            target_host: None,
            target_port: None,
        };
        assert_eq!(
            forward_draft(Some(&socks)),
            ForwardDraft {
                kind: ForwardType::Dynamic,
                bind_port: "1080".into(),
                target_host: "localhost".into(),
                target_port: String::new(),
            }
        );
        let local = forward_rule(&draft()).unwrap();
        assert_eq!(forward_rule(&forward_draft(Some(&local))), Some(local));
    }

    #[test]
    fn says_what_is_wrong_with_a_port() {
        assert_eq!(port_error("", false), None);
        assert_eq!(port_error("", true), Some("Required"));
        assert_eq!(port_error("0", false), Some("1–65535"));
        assert_eq!(port_error("70000", true), Some("1–65535"));
        assert_eq!(port_error("8080", true), None);
        assert_eq!(digits_only("80a8 0"), "8080");
        assert_eq!(hop_port("8080").as_deref(), Some(":8080"));
        assert_eq!(hop_port(""), None);
        assert_eq!(hop_port("0"), None);
    }

    #[test]
    fn names_the_ends_of_each_kind_of_forward() {
        let names = diagram_names(ForwardType::Local, "db-primary");
        assert_eq!(
            (
                names.app,
                names.near.as_str(),
                names.far.as_str(),
                names.destination
            ),
            ("Local app", "This computer", "db-primary", "Destination")
        );
        let names = diagram_names(ForwardType::Remote, "");
        assert_eq!(
            (
                names.app,
                names.near.as_str(),
                names.far.as_str(),
                names.destination
            ),
            ("Remote app", "SSH server", "This computer", "Destination")
        );
        let names = diagram_names(ForwardType::Dynamic, "web-01");
        assert_eq!(
            (
                names.app,
                names.near.as_str(),
                names.far.as_str(),
                names.destination
            ),
            ("Local app", "This computer", "web-01", "Any host")
        );
        assert_eq!(
            [
                ForwardType::Local,
                ForwardType::Remote,
                ForwardType::Dynamic
            ]
            .map(listener_label),
            ["Local port", "Server port", "SOCKS5 port"]
        );
        assert_eq!(listener_placeholder(ForwardType::Dynamic), "1080");
        assert_eq!(listener_placeholder(ForwardType::Remote), "8080");
    }

    #[test]
    fn says_in_a_sentence_what_the_rule_does() {
        let blank = forward_draft(None);
        assert_eq!(
            summary(ForwardType::Local, &blank, "db-primary"),
            "Apps on this computer use the local port to reach a service on db-primary."
        );
        assert_eq!(
            summary(ForwardType::Remote, &blank, ""),
            "Apps on the SSH server use the server port to reach a service on this computer."
        );
        assert_eq!(
            summary(ForwardType::Dynamic, &blank, ""),
            "Set your app’s SOCKS5 proxy to the local port to reach any host through the SSH server."
        );
        let typed = ForwardDraft {
            bind_port: "15432".into(),
            target_host: " LocalHost ".into(),
            target_port: "5432".into(),
            ..blank.clone()
        };
        assert_eq!(
            summary(ForwardType::Local, &typed, "bastion"),
            "Apps on this computer use 127.0.0.1:15432 to reach port 5432 on bastion."
        );
        assert_eq!(
            summary(ForwardType::Remote, &typed, "bastion"),
            "Apps on bastion use 127.0.0.1:15432 to reach port 5432 on this computer."
        );
        assert_eq!(
            summary(ForwardType::Dynamic, &typed, "bastion"),
            "Set your app’s SOCKS5 proxy to 127.0.0.1:15432 to reach any host through bastion."
        );
        let far = ForwardDraft {
            target_host: "db-01.prod.internal".into(),
            ..typed.clone()
        };
        assert_eq!(
            summary(ForwardType::Local, &far, "bastion"),
            "Apps on this computer use 127.0.0.1:15432 to reach db-01.prod.internal on port 5432 via bastion."
        );
        let unfinished = ForwardDraft {
            target_host: " ".into(),
            target_port: String::new(),
            ..typed
        };
        assert_eq!(
            summary(ForwardType::Remote, &unfinished, ""),
            "Apps on the SSH server use 127.0.0.1:15432 to reach the destination via this computer."
        );
    }
}
