//! The named pipe an ssh-agent listens on in Windows (`engine/src/stream.rs`). On its own, with
//! nothing of the crate in it, so `hack/cross-check.sh` compiles it for Windows.

use std::borrow::Cow;

/// Windows reads `/` as a separator in a device path, and Pageant's `--openssh-config` writes
/// its pipe as `//./pipe/NAME`. Give those the backslash form a named pipe is opened by.
/// Everything else comes back as it was: a backslash pipe, the socket file of a Cygwin or MSYS
/// program, a Unix path.
pub fn normalize_pipe_path(endpoint: &str) -> Cow<'_, str> {
    let lower = endpoint.to_ascii_lowercase();
    if lower.starts_with("//./pipe/") || lower.starts_with("//?/pipe/") {
        Cow::Owned(endpoint.replace('/', "\\"))
    } else {
        Cow::Borrowed(endpoint)
    }
}

/// Opens the agent's pipe, however its path is written.
#[cfg(windows)]
pub fn open(endpoint: &str) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    let path = normalize_pipe_path(endpoint);
    tokio::net::windows::named_pipe::ClientOptions::new().open(&*path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pageant_pipe_with_forward_slashes_gets_backslashes() {
        let name = "pageant.user.0123abcd";
        assert_eq!(
            normalize_pipe_path(&format!("//./pipe/{name}")),
            format!(r"\\.\pipe\{name}")
        );
        assert_eq!(
            normalize_pipe_path(&format!("//?/PIPE/{name}")),
            format!(r"\\?\PIPE\{name}")
        );
    }

    #[test]
    fn other_endpoints_are_left_alone() {
        for endpoint in [
            r"\\.\pipe\openssh-ssh-agent",
            r"\\?\pipe\openssh-ssh-agent",
            "pageant",
            "C:/Users/me/.ssh/agent.sock",
            "//server/share/agent.sock",
            "/tmp/agent.sock",
            "",
        ] {
            assert!(
                matches!(normalize_pipe_path(endpoint), Cow::Borrowed(same) if same == endpoint)
            );
        }
    }
}
