//! A page that did not load, by Chromium's numbers. The client words its failures by them
//! (`loadFailureText` in `client/src/web-hosts.ts`), so an engine that names its failures
//! otherwise has them translated here.

/// What an engine says went wrong, as far as the words for it differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadFailureKind {
    /// The load was replaced by another one, or stopped: not a failure.
    Aborted,
    NameNotFound,
    ConnectionRefused,
    TimedOut,
    Unreachable,
    /// The proxy answered, and could not take the connection to the page.
    ProxyFailed,
    Certificate,
    Other,
}

/// `ERR_ABORTED`.
pub const ABORTED: i32 = -3;
/// `ERR_CERT_AUTHORITY_INVALID`: a certificate the person did not accept.
pub const CERTIFICATE_NOT_ACCEPTED: i32 = -202;

/// Chromium's number for a failure. `through_proxy` is whether the page goes through a SOCKS
/// proxy, and `message` what the engine said: a refused connection that the proxy reported
/// is the page's, any other is the proxy itself that is gone.
pub fn chromium_code(kind: LoadFailureKind, through_proxy: bool, message: &str) -> i32 {
    let by_proxy = message.to_lowercase().contains("socks");
    match kind {
        LoadFailureKind::Aborted => ABORTED,
        // ERR_NAME_NOT_RESOLVED
        LoadFailureKind::NameNotFound => -105,
        // ERR_PROXY_CONNECTION_FAILED, ERR_CONNECTION_REFUSED
        LoadFailureKind::ConnectionRefused if through_proxy && !by_proxy => -130,
        LoadFailureKind::ConnectionRefused => -102,
        // ERR_CONNECTION_TIMED_OUT
        LoadFailureKind::TimedOut => -118,
        // ERR_ADDRESS_UNREACHABLE
        LoadFailureKind::Unreachable => -109,
        // ERR_SOCKS_CONNECTION_FAILED
        LoadFailureKind::ProxyFailed => -120,
        LoadFailureKind::Certificate => CERTIFICATE_NOT_ACCEPTED,
        // ERR_FAILED
        LoadFailureKind::Other => -2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_a_failure_the_number_chromium_has_for_it() {
        assert_eq!(
            chromium_code(
                LoadFailureKind::NameNotFound,
                false,
                "Error resolving “ilo.lab”"
            ),
            -105
        );
        assert_eq!(
            chromium_code(
                LoadFailureKind::ConnectionRefused,
                false,
                "Connection refused"
            ),
            -102
        );
        assert_eq!(
            chromium_code(LoadFailureKind::TimedOut, true, "Timed out"),
            -118
        );
        assert_eq!(
            chromium_code(LoadFailureKind::Unreachable, false, "Network unreachable"),
            -109
        );
        assert_eq!(chromium_code(LoadFailureKind::Certificate, false, ""), -202);
        assert_eq!(
            chromium_code(LoadFailureKind::Aborted, false, "Load request cancelled"),
            -3
        );
        assert_eq!(chromium_code(LoadFailureKind::Other, false, "?"), -2);
    }

    #[test]
    fn tells_a_page_that_refused_through_the_gateway_from_a_route_that_is_gone() {
        // The gateway's proxy said the page refused.
        assert_eq!(
            chromium_code(
                LoadFailureKind::ConnectionRefused,
                true,
                "Connection refused through SOCKSv5 proxy."
            ),
            -102
        );
        // Nothing listens where the proxy was.
        assert_eq!(
            chromium_code(
                LoadFailureKind::ConnectionRefused,
                true,
                "Could not connect to 127.0.0.1: Connection refused"
            ),
            -130
        );
        assert_eq!(
            chromium_code(
                LoadFailureKind::ProxyFailed,
                true,
                "Internal SOCKSv5 proxy server error."
            ),
            -120
        );
    }
}
