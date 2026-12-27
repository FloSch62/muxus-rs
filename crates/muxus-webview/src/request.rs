//! What may name a page's session, its route and its address (`KEY`, `PROXY`, `FORWARD_ID`
//! and `isWebUrl` in `electron/src/web-pages.ts`). They cross a process boundary, so the
//! page's process checks them again before it shows anything.

use serde_json::Value;

/// `opened` for a new window; `focused` when it was already open; `invalid` for a request that
/// cannot be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebWindowResult {
    Opened,
    Focused,
    Invalid,
}

/// `/^[A-Za-z0-9_-]{1,max}$/`.
fn is_token(value: &str, max: usize) -> bool {
    (1..=max).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `KEY`: a saved host ID.
pub fn is_window_key(value: &str) -> bool {
    is_token(value, 200)
}

/// `FORWARD_ID`.
pub fn is_forward_id(value: &str) -> bool {
    is_token(value, 64)
}

/// `PROXY`: `/^socks5:\/\/127\.0\.0\.1:\d{1,5}$/`.
pub fn is_proxy(value: &str) -> bool {
    value
        .strip_prefix("socks5://127.0.0.1:")
        .is_some_and(|port| {
            (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
        })
}

/// `socks5://127.0.0.1:<port>`: the proxy a page window sends everything through.
pub fn proxy_url(port: u16) -> String {
    format!("socks5://127.0.0.1:{port}")
}

/// The port of a [`proxy_url`]; `None` for anything else, or a port out of range.
pub fn proxy_port(proxy: &str) -> Option<u16> {
    if !is_proxy(proxy) {
        return None;
    }
    proxy
        .strip_prefix("socks5://127.0.0.1:")?
        .parse()
        .ok()
        .filter(|port| *port > 0)
}

/// `isWebUrl`: an address a browser window may show, `new URL(value)` with an `http:` or
/// `https:` protocol.
pub fn is_window_url(value: &str) -> bool {
    url::Url::parse(value).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
}

/// The forward a refused request named, so it can be stopped all the same (`muxus:web:open`
/// stops a valid-looking `forwardId` of a request it refuses).
pub fn refused_forward_id(value: &Value) -> Option<String> {
    value
        .get("forwardId")
        .and_then(Value::as_str)
        .filter(|id| is_forward_id(id))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn knows_the_names_of_sessions_and_forwards() {
        assert!(is_window_key("abc_1"));
        assert!(!is_window_key("a b"));
        assert!(!is_window_key(&"k".repeat(201)));
        assert!(is_forward_id("Ab3_-x9"));
        assert!(!is_forward_id("../../x"));
        assert!(is_window_url("HTTP://Router"));
        assert!(!is_window_url("file:///etc/passwd"));
        assert!(!is_window_url("http://[fe80::1%eth0]/"));
    }

    #[test]
    fn names_the_forward_of_a_refused_request() {
        let mut request = json!({ "key": "a b", "url": "file:///etc/passwd", "forwardId": "f1" });
        assert_eq!(refused_forward_id(&request).as_deref(), Some("f1"));
        request["forwardId"] = json!("../x");
        assert_eq!(refused_forward_id(&request), None);
    }

    #[test]
    fn builds_and_reads_proxy_addresses() {
        assert_eq!(proxy_url(50123), "socks5://127.0.0.1:50123");
        assert_eq!(proxy_port("socks5://127.0.0.1:50123"), Some(50123));
        assert_eq!(proxy_port("socks5://127.0.0.1:99999"), None);
        assert_eq!(proxy_port("socks5://127.0.0.1:0"), None);
        assert_eq!(proxy_port("socks5://localhost:1080"), None);
        assert!(!is_proxy("socks5://10.0.0.1:1080"));
    }
}
