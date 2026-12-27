//! A page that did not load, in words (`loadFailureText` in `client/src/web-hosts.ts`).

use super::routes::web_address;

/// A page that did not load, as Chromium reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadFailure {
    pub code: i32,
    pub description: String,
    pub url: String,
}

/// Chromium's "the load was replaced by another one", which is not a failure.
pub const LOAD_ABORTED: i32 = -3;

/// What went wrong with a page, in words; the code stays beside it for searching.
pub fn load_failure_text(failure: &LoadFailure, gateway: Option<&str>) -> String {
    let host = web_address(&failure.url)
        .map(|address| address.host)
        .unwrap_or_else(|| failure.url.clone());
    let gateway = gateway.filter(|gateway| !gateway.is_empty());
    let via = gateway
        .map(|gateway| format!(" through {gateway}"))
        .unwrap_or_default();
    match failure.code {
        // ERR_NAME_NOT_RESOLVED, ERR_NAME_RESOLUTION_FAILED
        -105 | -137 => format!("The name {host} could not be found{via}."),
        // ERR_CONNECTION_REFUSED
        -102 => format!("{host} refused the connection{via}."),
        // ERR_TIMED_OUT, ERR_CONNECTION_TIMED_OUT
        -7 | -118 => format!("{host} did not answer{via}."),
        // ERR_INTERNET_DISCONNECTED, ERR_ADDRESS_UNREACHABLE
        -106 | -109 => format!("{host} cannot be reached{via}."),
        // ERR_SOCKS_CONNECTION_FAILED
        -120 => match gateway {
            Some(gateway) => format!("The SSH gateway {gateway} could not connect to {host}."),
            None => format!("{host} cannot be reached."),
        },
        // ERR_PROXY_CONNECTION_FAILED
        -130 => match gateway {
            Some(gateway) => format!("The route through {gateway} is no longer there."),
            None => format!("{host} cannot be reached."),
        },
        code if code <= -200 && code > -300 => {
            format!("The certificate of {host} was not accepted.")
        }
        _ => format!("{host} could not be loaded."),
    }
}
