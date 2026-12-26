//! Port forwards through a real OpenSSH server (ported from tests/openssh/forwards.test.ts).
//! The server is the container of hack/e2e/containers/openssh, which is upstream's own, and
//! the tests are ignored unless asked for:
//!
//! ```bash
//! eval "$(hack/e2e/openssh.sh up)"
//! hack/cargo-gate.sh test -p muxus-ssh --lib forwards::tests::openssh -- --ignored
//! hack/e2e/openssh.sh down
//! ```
//!
//! The sixth case of that file, a tunnel whose client stops reading, is in the connection
//! layer's suite (`connection::tests::openssh`).

use std::path::PathBuf;
use std::process::Command;

use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;
use crate::connection::ConnectionLeaseOwner;
use crate::connection::manager::{ConnectOptions, MuxedConnectionLease};
use crate::connection::tests::{Sandbox, TestIo};

/// Where the container's sshd answers, and what it made at its start.
struct Server {
    /// The container's name, for docker exec.
    container: String,
    /// Port on 127.0.0.1 that reaches the container's sshd.
    port: u16,
    /// The keys and certificates the container made; see its entrypoint.
    fixtures: PathBuf,
}

fn server() -> Server {
    let var = |name: &str| {
        std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set: see the module docs"))
    };
    Server {
        container: var("MUXUS_OPENSSH_CONTAINER"),
        port: var("MUXUS_OPENSSH_PORT").parse().expect("a port"),
        fixtures: PathBuf::from(var("MUXUS_OPENSSH_FIXTURES")),
    }
}

/// Run a command in the container, as root.
fn in_container(command: &[&str]) -> String {
    let output = Command::new("docker")
        .arg("exec")
        .arg(server().container)
        .args(command)
        .output()
        .expect("docker runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// One test at a time: sshd drops logins that come many at once (MaxStartups).
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A home of its own whose ssh config has `Host box`: the container, as `user`, with the one
/// key the container made for its accounts.
fn home(user: &str) -> Sandbox {
    let sandbox = Sandbox::new();
    let server = server();
    sandbox.write_config(&[
        "Host box",
        "  HostName 127.0.0.1",
        &format!("  Port {}", server.port),
        &format!("  User {user}"),
        "  IdentitiesOnly yes",
        &format!(
            "  IdentityFile {}",
            server.fixtures.join("id_ed25519").display()
        ),
    ]);
    sandbox
}

/// A connection to the container and a forward manager on it. The home goes with the first
/// of the three, so it is held for as long as the test runs.
async fn connected(user: &str) -> (Sandbox, MuxedConnectionLease, ForwardManager) {
    let sandbox = home(user);
    let manager = sandbox.manager();
    let forwards = ForwardManager::new(manager.clone(), ForwardManagerOptions::default());
    // The key lets the account in; the only question is about the host key, which is new.
    let io = TestIo::default();
    *io.accept_host_keys.lock().unwrap() = true;
    let lease = manager
        .connect(
            &SshProfile::new("box"),
            Arc::new(io),
            ConnectionLeaseOwner::Terminal,
            ConnectOptions::default(),
        )
        .await
        .unwrap();
    (sandbox, lease, forwards)
}

/// A local forward on a port the system picks, to the web server only the container reaches.
async fn to_the_web_server(forwards: &ForwardManager, lease: &MuxedConnectionLease) -> ForwardInfo {
    forwards
        .start(ForwardRequest::to(
            &lease.connection().id,
            ForwardType::Local,
            0,
            "127.0.0.1",
            8080,
        ))
        .await
        .unwrap()
}

/// The body of a page fetched over HTTP/1.0 from a port of this computer.
async fn get(port: u16, path: &str) -> std::io::Result<Vec<u8>> {
    let mut socket = TcpStream::connect(("127.0.0.1", port)).await?;
    socket
        .write_all(format!("GET {path} HTTP/1.0\r\n\r\n").as_bytes())
        .await?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).await?;
    let body = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("no page"))?;
    Ok(answer.split_off(body + 4))
}

/// Fetch a page through a SOCKS5 proxy, naming the host for the far side to resolve.
async fn get_through_socks(proxy_port: u16, host: &str, port: u16) -> Result<String, String> {
    let io = |err: std::io::Error| err.to_string();
    let mut socket = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .map_err(io)?;
    socket.write_all(&[5, 1, 0]).await.map_err(io)?;
    let mut greeting = [0u8; 2];
    socket.read_exact(&mut greeting).await.map_err(io)?;
    let mut request = vec![5, 1, 0, 3, host.len() as u8];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    socket.write_all(&request).await.map_err(io)?;
    let mut reply = [0u8; 10];
    socket.read_exact(&mut reply).await.map_err(io)?;
    if reply[1] != 0 {
        return Err(format!("SOCKS reply {}", reply[1]));
    }
    socket
        .write_all(b"GET / HTTP/1.0\r\n\r\n")
        .await
        .map_err(io)?;
    let mut page = Vec::new();
    socket.read_to_end(&mut page).await.map_err(io)?;
    let page = String::from_utf8_lossy(&page).into_owned();
    Ok(page
        .split_once("\r\n\r\n")
        .map(|(_, body)| body.to_string())
        .unwrap_or_default())
}

/// What a command prints when run on the container through the connection.
async fn run(lease: &MuxedConnectionLease, command: &str) -> String {
    let output = lease
        .connection()
        .exec(command, Duration::from_secs(20))
        .await
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn carries_a_local_forward_to_a_service_only_the_server_can_reach() {
    let _serial = SERIAL.lock().await;
    let (_home, lease, forwards) = connected("alice").await;
    let info = to_the_web_server(&forwards, &lease).await;
    assert!(info.bind_port > 0);
    assert_eq!(
        get(info.bind_port, "/").await.unwrap(),
        b"muxus-openssh-web-ok\n"
    );

    // Stopped, nothing listens there any more.
    forwards.stop(&info.id);
    settle().await;
    assert!(get(info.bind_port, "/").await.is_err());
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn carries_a_large_download_through_a_local_forward_intact() {
    let _serial = SERIAL.lock().await;
    // A file of this suite's own: the connection layer's suite keeps one too.
    in_container(&[
        "sh",
        "-c",
        "head -c 40000000 /dev/urandom > /srv/www/large-forward.bin",
    ]);
    let expected = in_container(&["sha256sum", "/srv/www/large-forward.bin"]);
    let expected = expected.split(' ').next().unwrap();
    let (_home, lease, forwards) = connected("alice").await;
    let info = to_the_web_server(&forwards, &lease).await;

    let body = get(info.bind_port, "/large-forward.bin").await.unwrap();

    assert_eq!(body.len(), 40_000_000);
    let digest: String = Sha256::digest(&body)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(digest, expected);
    forwards.stop_all();
    in_container(&["rm", "-f", "/srv/www/large-forward.bin"]);
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn serves_socks5_on_a_dynamic_forward_with_names_resolved_on_the_far_side() {
    let _serial = SERIAL.lock().await;
    let (_home, lease, forwards) = connected("alice").await;
    let info = forwards
        .start(ForwardRequest::dynamic(&lease.connection().id, 0))
        .await
        .unwrap();

    assert_eq!(
        get_through_socks(info.bind_port, "localhost", 8080).await,
        Ok("muxus-openssh-web-ok\n".to_string())
    );
    // A target nobody listens on is refused in SOCKS terms, not left hanging.
    assert_eq!(
        get_through_socks(info.bind_port, "localhost", 1).await,
        Err("SOCKS reply 5".to_string())
    );
    forwards.stop_all();
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn carries_a_remote_forward_back_to_a_service_on_this_side() {
    let _serial = SERIAL.lock().await;
    let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_port = local.local_addr().unwrap().port();
    let serving = tokio::spawn(async move {
        while let Ok((mut socket, _)) = local.accept().await {
            tokio::spawn(async move {
                let mut request = [0u8; 1024];
                let _ = socket.read(&mut request).await;
                let _ = socket
                    .write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 14\r\n\r\nfrom-this-side")
                    .await;
                let _ = socket.shutdown().await;
            });
        }
    });
    let (_home, lease, forwards) = connected("alice").await;

    let info = forwards
        .start(ForwardRequest::to(
            &lease.connection().id,
            ForwardType::Remote,
            0,
            "127.0.0.1",
            local_port,
        ))
        .await
        .unwrap();
    // The server picked the port, and the forward says which.
    assert!(info.bind_port > 0);
    let port = info.bind_port;
    assert_eq!(
        run(&lease, &format!("curl -s http://127.0.0.1:{port}/")).await,
        "from-this-side"
    );

    forwards.stop(&info.id);
    // The server's listener goes once it has heard of it.
    let refused = |text: &str| {
        text.rsplit_once("code ")
            .is_some_and(|(_, code)| code.trim() != "0")
    };
    let mut after = String::new();
    for _ in 0..40 {
        let command = format!("curl -s -m 2 http://127.0.0.1:{port}/; echo \"code $?\"");
        after = run(&lease, &command).await;
        if refused(&after) {
            break;
        }
        tokio::time::sleep(ms(250)).await;
    }
    assert!(refused(&after), "{after}");
    serving.abort();
}

#[tokio::test]
#[ignore = "needs the OpenSSH container: see the module docs"]
async fn drops_the_clients_of_a_forward_the_server_will_not_carry_and_refuses_a_remote_one() {
    let _serial = SERIAL.lock().await;
    let warnings = Warnings::collect();
    let (_home, lease, forwards) = connected("nofwd").await;
    let info = to_the_web_server(&forwards, &lease).await;

    assert!(get(info.bind_port, "/").await.is_err());
    let said = warnings.of("forwardOut failed");
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].get("forward"), Some(&info.id));
    assert!(
        said[0]["err"].contains("administratively prohibited"),
        "{said:?}"
    );

    let remote = forwards
        .start(ForwardRequest::to(
            &lease.connection().id,
            ForwardType::Remote,
            0,
            "127.0.0.1",
            9,
        ))
        .await
        .unwrap_err();
    assert_eq!(remote.status, 400);
    assert!(
        remote.message.starts_with("remote bind failed: "),
        "{}",
        remote.message
    );
    forwards.stop_all();
}
