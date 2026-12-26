//! Saved web pages (`client/src/components/host-editor/web-draft.ts`).

use muxus_core::api::{OpenSshMetadataPatch, SavedHostProfile, SavedHostProfileInput};
use muxus_core::js::js_trim;
use muxus_core::protocol::{SavedHostSessionProfile, SshGateway, WebProfile};

use super::desktop_draft::saved_gateway_fallbacks;
use super::native_draft::{group_patch, optional_patch};

/// Form state for a saved web page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebHostDraft {
    pub name: String,
    pub url: String,
    pub group: String,
    pub color: Option<String>,
    pub icon: Option<String>,
    /// SSH host whose SOCKS5 proxy carries the page; `None` connects directly.
    pub ssh_gateway: Option<SshGateway>,
    /// Gateways tried in order when the one before cannot be reached.
    pub ssh_gateway_fallbacks: Vec<SshGateway>,
    /// Try the address from this computer before any gateway.
    pub direct_first: bool,
    /// Opening the page starts a browser instead of a tab.
    pub open_in_browser: bool,
}

/// `blankWebDraft(prefillTarget, group, sshGateway)`.
pub fn blank_web_draft(
    prefill_target: &str,
    group: &str,
    ssh_gateway: Option<SshGateway>,
) -> WebHostDraft {
    let target = js_trim(prefill_target);
    WebHostDraft {
        name: String::new(),
        url: if target.is_empty() {
            String::new()
        } else {
            normalize_web_url(target)
        },
        group: group.to_owned(),
        color: None,
        icon: None,
        ssh_gateway,
        ssh_gateway_fallbacks: Vec::new(),
        direct_first: false,
        open_in_browser: false,
    }
}

/// `webDraftFromProfile`; `None` for other kinds (the TypeScript throws).
pub fn web_draft_from_profile(saved: &SavedHostProfile, duplicate: bool) -> Option<WebHostDraft> {
    let SavedHostSessionProfile::Web(profile) = &saved.profile else {
        return None;
    };
    Some(WebHostDraft {
        name: if duplicate {
            format!("{} copy", saved.name)
        } else {
            saved.name.clone()
        },
        url: profile.url.clone(),
        group: saved.metadata.group.clone().unwrap_or_default(),
        color: saved.metadata.color.clone(),
        icon: saved.metadata.icon.clone(),
        ssh_gateway: profile.ssh_gateway.clone(),
        ssh_gateway_fallbacks: profile.ssh_gateway_fallbacks.clone().unwrap_or_default(),
        direct_first: profile.direct_first == Some(true),
        open_in_browser: profile.open_in_browser == Some(true),
    })
}

/// The browsers of this computer a page can open in (`WebPageBrowsers` of `web-pages.ts`),
/// as the web pages feature finds them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebBrowsers {
    /// Short name of the default browser when it is a known one: "Chrome", "Firefox".
    pub default_name: Option<String>,
    /// The browser a page behind an SSH gateway opens in; `None` when no installed browser
    /// can be given a proxy.
    pub gateway_name: Option<String>,
}

/// `webBrowserOffer` in the desktop app: the label of the offer to open the page in a
/// browser, `None` when no browser of this computer can take it (or none was looked up yet
/// for a page behind a gateway).
pub fn web_browser_offer(draft: &WebHostDraft, browsers: Option<&WebBrowsers>) -> Option<String> {
    let named = |name: Option<&String>| match name {
        Some(name) if !name.is_empty() => format!("Open in {name}"),
        _ => "Open in browser".to_owned(),
    };
    if draft.ssh_gateway.is_none() {
        return Some(named(browsers.and_then(|b| b.default_name.as_ref())));
    }
    let browsers = browsers?;
    let has = |name: &Option<String>| name.as_ref().is_some_and(|name| !name.is_empty());
    if draft.direct_first {
        // Which browser it will be depends on the route that answers.
        return (has(&browsers.gateway_name) || has(&browsers.default_name))
            .then(|| "Open in browser".to_owned());
    }
    has(&browsers.gateway_name).then(|| named(browsers.gateway_name.as_ref()))
}

/// `browserName`: "Open in Chrome" → "Chrome"; a browser that is not a known one is
/// "your browser".
pub fn browser_name(label: Option<&str>) -> String {
    match label.map(|label| label.strip_prefix("Open in ").unwrap_or(label)) {
        Some(name) if !name.is_empty() && name != "browser" => name.to_owned(),
        _ => "your browser".to_owned(),
    }
}

/// The caption of "Open in the browser instead of a tab".
pub fn open_in_browser_help(draft: &WebHostDraft, browsers: Option<&WebBrowsers>) -> String {
    let offer = web_browser_offer(draft, browsers);
    if draft.open_in_browser && browsers.is_some() && offer.is_none() {
        return "No browser on this computer can open a page through a gateway, so it opens in a tab here.".to_owned();
    }
    format!(
        "Opening the page starts {}. It still opens in Muxus when you drag it into a pane or choose Open in tab in its menu.",
        browser_name(offer.as_deref())
    )
}

/// `intranet:8080/app` → `http://intranet:8080/app`; an explicit scheme
/// (`/^[a-z][a-z0-9+.-]*:\/\//i`) is kept.
pub fn normalize_web_url(value: &str) -> String {
    let text = js_trim(value);
    let has_scheme = text.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if text.is_empty() || has_scheme {
        text.to_owned()
    } else {
        format!("http://{text}")
    }
}

/// `webDraftProblem`: why the page cannot be saved yet.
pub fn web_draft_problem(draft: &WebHostDraft) -> Option<String> {
    if js_trim(&draft.name).is_empty() {
        return Some("A name is required — it labels this page in Muxus.".into());
    }
    let url = normalize_web_url(&draft.url);
    if url.is_empty() {
        return Some("Enter the address of the page.".into());
    }
    let Ok(parsed) = url::Url::parse(&url) else {
        return Some("This is not a valid address.".into());
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return Some("Only http:// and https:// addresses can be opened.".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Some("The address needs a host name.".into());
    }
    None
}

/// `webDraftToInput`.
pub fn web_draft_to_input(
    draft: &WebHostDraft,
    existing_id: Option<&str>,
) -> SavedHostProfileInput {
    let fallbacks =
        saved_gateway_fallbacks(draft.ssh_gateway.as_ref(), &draft.ssh_gateway_fallbacks);
    SavedHostProfileInput {
        id: existing_id.map(str::to_owned),
        name: js_trim(&draft.name).to_owned(),
        profile: SavedHostSessionProfile::Web(WebProfile {
            profile_id: None,
            url: normalize_web_url(&draft.url),
            ssh_gateway: draft.ssh_gateway.clone(),
            // Without a gateway every connection is direct; the choice means nothing.
            direct_first: (draft.ssh_gateway.is_some() && draft.direct_first).then_some(true),
            open_in_browser: draft.open_in_browser.then_some(true),
            ssh_gateway_fallbacks: fallbacks,
        }),
    }
}

/// `webDraftMetadataPatch`: Muxus-only metadata written right after the page saves.
pub fn web_draft_metadata_patch(draft: &WebHostDraft) -> OpenSshMetadataPatch {
    OpenSshMetadataPatch {
        group: group_patch(&draft.group),
        color: optional_patch(&draft.color),
        icon: optional_patch(&draft.icon),
        ..OpenSshMetadataPatch::default()
    }
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/web-host-draft.test.ts.

    use muxus_core::api::{OpenSshProfileMetadata, SavedHostKind};

    use super::*;

    #[test]
    fn adds_http_to_an_address_without_a_scheme() {
        assert_eq!(
            normalize_web_url("grafana.internal:3000/d/x"),
            "http://grafana.internal:3000/d/x"
        );
        assert_eq!(normalize_web_url("https://ilo.lab"), "https://ilo.lab");
        assert_eq!(normalize_web_url("  "), "");
    }

    #[test]
    fn needs_a_name_and_an_http_s_address() {
        let draft = WebHostDraft {
            name: "Grafana".into(),
            url: "grafana.internal".into(),
            ..blank_web_draft("", "", None)
        };
        assert_eq!(web_draft_problem(&draft), None);
        let problem = |draft: WebHostDraft| web_draft_problem(&draft).unwrap();
        assert!(
            problem(WebHostDraft {
                name: " ".into(),
                ..draft.clone()
            })
            .contains("name")
        );
        assert!(
            problem(WebHostDraft {
                url: String::new(),
                ..draft.clone()
            })
            .contains("address")
        );
        assert!(
            problem(WebHostDraft {
                url: "ftp://files.lab".into(),
                ..draft.clone()
            })
            .contains("http")
        );
        assert_eq!(
            problem(WebHostDraft {
                url: "http://exa mple".into(),
                ..draft
            }),
            "This is not a valid address."
        );
    }

    #[test]
    fn saves_the_gateway_with_a_normalized_address() {
        let input = web_draft_to_input(
            &WebHostDraft {
                name: " Grafana ".into(),
                url: "grafana.internal:3000".into(),
                ssh_gateway: Some(SshGateway {
                    target: "bastion-a".into(),
                    profile_id: None,
                }),
                ..blank_web_draft("", "", None)
            },
            None,
        );
        assert_eq!(
            serde_json::to_value(&input).unwrap(),
            serde_json::json!({
                "name": "Grafana",
                "profile": {
                    "kind": "web",
                    "url": "http://grafana.internal:3000",
                    "sshGateway": { "target": "bastion-a" },
                },
            })
        );
    }

    #[test]
    fn round_trips_a_saved_page() {
        let profile = SavedHostSessionProfile::Web(WebProfile {
            profile_id: None,
            url: "https://grafana.internal".into(),
            ssh_gateway: Some(SshGateway {
                target: "bastion-a".into(),
                profile_id: Some("p2".into()),
            }),
            direct_first: None,
            open_in_browser: None,
            ssh_gateway_fallbacks: None,
        });
        let saved = SavedHostProfile {
            id: "w1".into(),
            kind: SavedHostKind::Web,
            name: "Grafana".into(),
            profile: profile.clone(),
            metadata: OpenSshProfileMetadata {
                group: Some("Monitoring".into()),
                ..Default::default()
            },
            created_at: String::new(),
            updated_at: String::new(),
        };
        let draft = web_draft_from_profile(&saved, true).unwrap();
        assert_eq!(draft.name, "Grafana copy");
        assert_eq!(draft.group, "Monitoring");
        assert_eq!(web_draft_to_input(&draft, Some("w1")).profile, profile);
    }

    fn page(profile: SavedHostSessionProfile) -> SavedHostProfile {
        SavedHostProfile {
            id: "w1".into(),
            kind: SavedHostKind::Web,
            name: "Grafana".into(),
            profile,
            metadata: OpenSshProfileMetadata::default(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn gateway(target: &str) -> SshGateway {
        SshGateway {
            target: target.into(),
            profile_id: None,
        }
    }

    #[test]
    fn saves_fallback_gateways_and_the_direct_first_choice() {
        let draft = WebHostDraft {
            name: "Grafana".into(),
            url: "https://grafana.internal".into(),
            ssh_gateway: Some(gateway("bastion-a")),
            // A row left empty in the form is not a gateway.
            ssh_gateway_fallbacks: vec![gateway("bastion-b"), gateway("")],
            direct_first: true,
            ..blank_web_draft("", "", None)
        };
        let profile = web_draft_to_input(&draft, None).profile;
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            serde_json::json!({
                "kind": "web",
                "url": "https://grafana.internal",
                "sshGateway": { "target": "bastion-a" },
                "sshGatewayFallbacks": [{ "target": "bastion-b" }],
                "directFirst": true,
            })
        );
        let draft = web_draft_from_profile(&page(profile), false).unwrap();
        assert_eq!(draft.ssh_gateway_fallbacks, vec![gateway("bastion-b")]);
        assert!(draft.direct_first);
    }

    #[test]
    fn saves_the_choice_to_open_in_the_browser_and_leaves_it_out_when_it_is_off() {
        let draft = WebHostDraft {
            name: "Grafana".into(),
            url: "https://grafana.internal".into(),
            open_in_browser: true,
            ..blank_web_draft("", "", None)
        };
        let profile = web_draft_to_input(&draft, None).profile;
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            serde_json::json!({ "kind": "web", "url": "https://grafana.internal", "openInBrowser": true })
        );
        assert!(
            web_draft_from_profile(&page(profile), false)
                .unwrap()
                .open_in_browser
        );
        assert!(!blank_web_draft("", "", None).open_in_browser);
        let off = WebHostDraft {
            open_in_browser: false,
            ..draft
        };
        assert_eq!(
            serde_json::to_value(web_draft_to_input(&off, None).profile).unwrap(),
            serde_json::json!({ "kind": "web", "url": "https://grafana.internal" })
        );
    }

    #[test]
    fn drops_fallbacks_and_direct_first_when_there_is_no_gateway_to_fall_back_to() {
        let profile = web_draft_to_input(
            &WebHostDraft {
                name: "Grafana".into(),
                url: "https://grafana.internal".into(),
                ssh_gateway_fallbacks: vec![gateway("bastion-b")],
                direct_first: true,
                ..blank_web_draft("", "", None)
            },
            None,
        )
        .profile;
        assert_eq!(
            serde_json::to_value(&profile).unwrap(),
            serde_json::json!({ "kind": "web", "url": "https://grafana.internal" })
        );
    }

    #[test]
    fn starts_from_a_typed_address_and_a_gateway() {
        let gateway = SshGateway {
            target: "bastion-a".into(),
            profile_id: None,
        };
        let draft = blank_web_draft(" intranet:8080 ", "Lab", Some(gateway.clone()));
        assert_eq!(draft.url, "http://intranet:8080");
        assert_eq!(draft.group, "Lab");
        assert_eq!(draft.ssh_gateway, Some(gateway));
    }

    fn bastion() -> Option<SshGateway> {
        Some(SshGateway {
            target: "bastion".into(),
            profile_id: None,
        })
    }

    #[test]
    fn names_the_browser_a_page_opens_in() {
        let direct = WebHostDraft::default();
        assert_eq!(
            web_browser_offer(&direct, None).as_deref(),
            Some("Open in browser")
        );
        let found = WebBrowsers {
            default_name: Some("Firefox".into()),
            gateway_name: Some("Chrome".into()),
        };
        assert_eq!(
            web_browser_offer(&direct, Some(&found)).as_deref(),
            Some("Open in Firefox")
        );
        let behind = WebHostDraft {
            ssh_gateway: bastion(),
            ..WebHostDraft::default()
        };
        // Not looked up yet: nothing is promised for a page behind a gateway.
        assert_eq!(web_browser_offer(&behind, None), None);
        assert_eq!(
            web_browser_offer(&behind, Some(&found)).as_deref(),
            Some("Open in Chrome")
        );
        let either = WebHostDraft {
            direct_first: true,
            ..behind.clone()
        };
        assert_eq!(
            web_browser_offer(&either, Some(&found)).as_deref(),
            Some("Open in browser")
        );
        let none = WebBrowsers::default();
        assert_eq!(web_browser_offer(&behind, Some(&none)), None);
        assert_eq!(web_browser_offer(&either, Some(&none)), None);
    }

    #[test]
    fn says_what_opening_in_the_browser_starts() {
        assert_eq!(browser_name(Some("Open in Chrome")), "Chrome");
        assert_eq!(browser_name(Some("Open in browser")), "your browser");
        assert_eq!(browser_name(None), "your browser");
        let behind = WebHostDraft {
            ssh_gateway: bastion(),
            open_in_browser: true,
            ..WebHostDraft::default()
        };
        assert_eq!(
            open_in_browser_help(&behind, None),
            "Opening the page starts your browser. It still opens in Muxus when you drag it into a pane or choose Open in tab in its menu."
        );
        assert_eq!(
            open_in_browser_help(&behind, Some(&WebBrowsers::default())),
            "No browser on this computer can open a page through a gateway, so it opens in a tab here."
        );
        let found = WebBrowsers {
            default_name: None,
            gateway_name: Some("Chrome".into()),
        };
        assert_eq!(
            open_in_browser_help(&behind, Some(&found)),
            "Opening the page starts Chrome. It still opens in Muxus when you drag it into a pane or choose Open in tab in its menu."
        );
    }
}
