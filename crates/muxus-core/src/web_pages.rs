//! What the app's windows and the page windows say to each other about saved web pages
//! shown in tabs (`shared/src/web-pages.ts`).

use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;

/// The route a tab sets for a page's session before it shows the page.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageRoute {
    /// Saved host ID: one session and one cookie jar per host.
    pub key: String,
    /// `socks5://127.0.0.1:<port>` through an SSH gateway; absent connects directly.
    pub proxy: Option<String>,
    /// The forward behind `proxy`; the session stops it when its last view closes.
    pub forward_id: Option<String>,
    /// The gateway the route goes through, as the person knows it.
    pub gateway: Option<String>,
}

/// A page session in use, as a tab that joins it sees it.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageSession {
    /// The partition the page's view must name to be let in.
    pub partition: String,
    pub proxy: Option<String>,
    pub forward_id: Option<String>,
    pub gateway: Option<String>,
}

/// A key pressed inside a page that belongs to one of the app's shortcuts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageKey {
    /// The view the key was pressed in.
    pub view_id: u64,
    pub key: String,
    pub code: String,
    pub ctrl_key: bool,
    pub alt_key: bool,
    pub shift_key: bool,
    pub meta_key: bool,
    pub repeat: bool,
}

impl WebPageKey {
    /// The chord's lookup key, as the app's bindings name it (`eventSignature` in
    /// `shared/src/key-chords.ts`): the modifiers, then the key by the character printed on
    /// it (letters, digits and the punctuation that means the same key on every layout), or
    /// by its position. The app's own copy is `keymap::chords::event_signature`; the page
    /// window, which cannot reach it, decides with this one which keys a page must not
    /// swallow.
    pub fn signature(&self) -> String {
        let code = printed_key_code(&self.key).unwrap_or_else(|| self.code.clone());
        format!(
            "{}{}{}{}:{code}",
            if self.ctrl_key { "C" } else { "" },
            if self.alt_key { "A" } else { "" },
            if self.shift_key { "S" } else { "" },
            if self.meta_key { "M" } else { "" },
        )
    }
}

/// `printedKeyCode`: the code of a key named by the one character it produces.
fn printed_key_code(key: &str) -> Option<String> {
    let mut chars = key.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return None;
    };
    if ch.len_utf16() != 1 {
        return None;
    }
    let lower = ch.to_ascii_lowercase();
    if lower.is_ascii_lowercase() {
        return Some(format!("Key{}", lower.to_ascii_uppercase()));
    }
    if lower.is_ascii_digit() {
        return Some(format!("Digit{lower}"));
    }
    Some(
        match ch {
            '-' | '_' => "Minus",
            '=' | '+' => "Equal",
            '/' | '?' => "Slash",
            ',' => "Comma",
            '.' => "Period",
            '[' => "BracketLeft",
            ']' => "BracketRight",
            _ => return None,
        }
        .to_owned(),
    )
}

/// The browsers of this computer a page can be opened in.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageBrowsers {
    /// Short name of the default browser when it is a known one: "Chrome", "Firefox".
    pub default_name: Option<String>,
    /// The browser a page behind an SSH gateway opens in, with a profile of its own. Absent
    /// when no installed browser can be given a proxy.
    pub gateway_name: Option<String>,
    /// A browser Muxus started for this page is still open.
    pub running: bool,
}

/// A page to open in a browser of this computer.
#[skip_serializing_none]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebPageBrowserRequest {
    pub key: String,
    pub url: String,
    /// Through this proxy, in the page's own browser profile; absent opens the default
    /// browser.
    pub proxy: Option<String>,
    /// The forward behind `proxy`; the browser stops it when it closes.
    pub forward_id: Option<String>,
    /// Hand the address to the browser already open for this page.
    pub reuse: Option<bool>,
}

/// Why a page could not be opened in a browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WebPageBrowserFailure {
    Invalid,
    NoBrowser,
    NotRunning,
    Failed,
}

/// `WebPageBrowserResult`: `{ ok: true, browser? }` or `{ ok: false, reason, message }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebPageBrowserResult {
    /// The page is on its way; `browser` names the one Muxus started, when it started one.
    Opened { browser: Option<String> },
    Refused {
        reason: WebPageBrowserFailure,
        message: String,
    },
}

impl WebPageBrowserResult {
    pub fn is_ok(&self) -> bool {
        matches!(self, WebPageBrowserResult::Opened { .. })
    }

    /// A refusal with its words.
    pub fn refused(reason: WebPageBrowserFailure, message: impl Into<String>) -> Self {
        WebPageBrowserResult::Refused {
            reason,
            message: message.into(),
        }
    }
}

#[skip_serializing_none]
#[derive(Serialize, Deserialize)]
struct BrowserResultJson {
    ok: bool,
    browser: Option<String>,
    reason: Option<WebPageBrowserFailure>,
    message: Option<String>,
}

impl Serialize for WebPageBrowserResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            WebPageBrowserResult::Opened { browser } => BrowserResultJson {
                ok: true,
                browser: browser.clone(),
                reason: None,
                message: None,
            },
            WebPageBrowserResult::Refused { reason, message } => BrowserResultJson {
                ok: false,
                browser: None,
                reason: Some(*reason),
                message: Some(message.clone()),
            },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WebPageBrowserResult {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json = BrowserResultJson::deserialize(deserializer)?;
        if json.ok {
            return Ok(WebPageBrowserResult::Opened {
                browser: json.browser,
            });
        }
        let reason = json
            .reason
            .ok_or_else(|| serde::de::Error::missing_field("reason"))?;
        Ok(WebPageBrowserResult::Refused {
            reason,
            message: json.message.unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_route_and_a_session_leave_out_what_a_direct_page_does_not_have() {
        let direct = WebPageRoute {
            key: "abc_1".into(),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&direct).unwrap(),
            json!({ "key": "abc_1" })
        );
        let through = json!({
            "key": "abc_1",
            "proxy": "socks5://127.0.0.1:50123",
            "forwardId": "Ab3_-x9",
            "gateway": "bastion-a",
        });
        let route: WebPageRoute = serde_json::from_value(through.clone()).unwrap();
        assert_eq!(route.forward_id.as_deref(), Some("Ab3_-x9"));
        assert_eq!(serde_json::to_value(&route).unwrap(), through);
        let session = WebPageSession {
            partition: "persist:muxus-web-abc_1".into(),
            gateway: Some("bastion-a".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&session).unwrap(),
            json!({ "partition": "persist:muxus-web-abc_1", "gateway": "bastion-a" })
        );
    }

    #[test]
    fn a_key_is_written_as_the_page_reports_it() {
        let key = WebPageKey {
            view_id: 7,
            key: "T".into(),
            code: "KeyT".into(),
            ctrl_key: true,
            shift_key: true,
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&key).unwrap(),
            json!({
                "viewId": 7, "key": "T", "code": "KeyT", "ctrlKey": true, "altKey": false,
                "shiftKey": true, "metaKey": false, "repeat": false,
            })
        );
    }

    #[test]
    fn a_key_names_its_chord_by_what_is_printed_on_it() {
        let key =
            |key: &str, code: &str, ctrl: bool, alt: bool, shift: bool, meta: bool| WebPageKey {
                key: key.into(),
                code: code.into(),
                ctrl_key: ctrl,
                alt_key: alt,
                shift_key: shift,
                meta_key: meta,
                ..Default::default()
            };
        assert_eq!(
            key("T", "KeyT", true, false, true, false).signature(),
            "CS:KeyT"
        );
        assert_eq!(
            key("PageDown", "PageDown", true, false, false, false).signature(),
            "C:PageDown"
        );
        assert_eq!(
            key(",", "Comma", true, false, false, false).signature(),
            "C:Comma"
        );
        // The key labelled Z on a German keyboard sits where QWERTY has Y.
        assert_eq!(
            key("z", "KeyY", true, false, false, false).signature(),
            "C:KeyZ"
        );
        assert_eq!(
            key("ArrowLeft", "ArrowLeft", false, true, false, false).signature(),
            "A:ArrowLeft"
        );
        // Option+1 on macOS produces another character: the position names the key.
        assert_eq!(
            key("¡", "Digit1", false, true, false, true).signature(),
            "AM:Digit1"
        );
        assert_eq!(
            key("?", "Minus", true, false, true, false).signature(),
            "CS:Slash"
        );
    }

    #[test]
    fn the_browsers_and_a_request_are_written_as_the_desktop_bridge_names_them() {
        let browsers = WebPageBrowsers {
            default_name: Some("Chrome".into()),
            gateway_name: None,
            running: false,
        };
        assert_eq!(
            serde_json::to_value(&browsers).unwrap(),
            json!({ "defaultName": "Chrome", "running": false })
        );
        let request = WebPageBrowserRequest {
            key: "p1".into(),
            url: "https://ilo.lab/".into(),
            proxy: Some("socks5://127.0.0.1:50123".into()),
            forward_id: Some("f1".into()),
            reuse: None,
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({
                "key": "p1", "url": "https://ilo.lab/", "proxy": "socks5://127.0.0.1:50123",
                "forwardId": "f1",
            })
        );
    }

    #[test]
    fn a_result_says_which_browser_opened_or_why_none_did() {
        let opened = WebPageBrowserResult::Opened {
            browser: Some("Edge".into()),
        };
        assert_eq!(
            serde_json::to_value(&opened).unwrap(),
            json!({ "ok": true, "browser": "Edge" })
        );
        assert_eq!(
            serde_json::to_value(WebPageBrowserResult::Opened { browser: None }).unwrap(),
            json!({ "ok": true })
        );
        let refused = WebPageBrowserResult::refused(
            WebPageBrowserFailure::NoBrowser,
            "No browser that can be given a proxy was found.",
        );
        let value = serde_json::to_value(&refused).unwrap();
        assert_eq!(
            value,
            json!({
                "ok": false, "reason": "no-browser",
                "message": "No browser that can be given a proxy was found.",
            })
        );
        assert_eq!(
            serde_json::from_value::<WebPageBrowserResult>(value).unwrap(),
            refused
        );
        assert!(opened.is_ok() && !refused.is_ok());
        assert_eq!(
            serde_json::to_value(WebPageBrowserFailure::NotRunning).unwrap(),
            json!("not-running")
        );
    }
}
