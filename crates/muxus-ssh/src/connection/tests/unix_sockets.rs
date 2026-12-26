//! Channels to Unix sockets on the server (`direct-streamlocal@openssh.com`, `openUnix` of
//! server/src/ssh/engine.ts), the way Rex reaches its socket.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::connection::leases::ConnectionLeaseOwner;
use crate::connection::manager::{ConnectOptions, MuxedConnectionLease};
use crate::connection::profile::SshProfile;
use crate::testing::server::{ServerSpec, TestServer, start};

const PASSWORD: &str = "secret";

async fn connected(sandbox: &Sandbox, server: &TestServer) -> MuxedConnectionLease {
    let port = format!("  Port {}", server.port());
    sandbox.write_config(&[
        "Host lab",
        "  HostName 127.0.0.1",
        "  User tester",
        &port,
        "  StrictHostKeyChecking accept-new",
    ]);
    sandbox
        .manager()
        .connect(
            &SshProfile::new("lab"),
            TestIo::accepting(PASSWORD),
            ConnectionLeaseOwner::Terminal,
            ConnectOptions::default(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn opens_a_channel_to_a_unix_socket_on_the_server_and_carries_bytes_both_ways() {
    let server = start(ServerSpec::new().password(PASSWORD)).await;
    let sandbox = Sandbox::new();
    let socket = sandbox.dir.path().join("rex.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let echo = tokio::spawn(async move {
        let (mut peer, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 5];
        peer.read_exact(&mut request).await.unwrap();
        peer.write_all(b"pong:").await.unwrap();
        peer.write_all(&request).await.unwrap();
        peer.shutdown().await.unwrap();
    });

    let lease = connected(&sandbox, &server).await;
    let path = socket.to_string_lossy().into_owned();
    let channel = lease.connection().open_unix(&path).await.unwrap();
    let mut stream = channel.into_stream();
    stream.write_all(b"hello").await.unwrap();
    let mut answer = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut answer))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(answer, b"pong:hello");
    echo.await.unwrap();
    assert!(
        server
            .log
            .lock()
            .unwrap()
            .events
            .contains(&format!("direct-streamlocal {path}"))
    );
}

#[tokio::test]
async fn says_when_nothing_listens_on_the_socket_or_the_server_does_not_allow_it() {
    let server = start(ServerSpec::new().password(PASSWORD)).await;
    let sandbox = Sandbox::new();
    let lease = connected(&sandbox, &server).await;
    let missing = sandbox.dir.path().join("no-such.sock");
    let err = lease
        .connection()
        .open_unix(&missing.to_string_lossy())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed)
        ),
        "{err:?}"
    );

    let mut spec = ServerSpec::new().password(PASSWORD);
    spec.refuse_direct_streamlocal = true;
    let refusing = start(spec).await;
    let sandbox = Sandbox::new();
    let lease = connected(&sandbox, &refusing).await;
    let err = lease
        .connection()
        .open_unix("/run/rex.sock")
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::AdministrativelyProhibited)
        ),
        "{err:?}"
    );
}
