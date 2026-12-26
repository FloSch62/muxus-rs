//! Carrying bytes between an SSH channel and a local stream, as a port forward does
//! (`engine/src/channel.rs`).

use std::time::Duration;

use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// A tunnel whose local end takes nothing for this long is closed: it would otherwise hold up
/// every other channel of the connection.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(10);

/// Carry bytes between a fresh channel and a local stream until either side is done.
pub async fn tunnel<S>(channel: Channel<Msg>, stream: S)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tunnel_within(channel, stream, STALL_TIMEOUT).await;
}

async fn tunnel_within<S>(channel: Channel<Msg>, stream: S, stall: Duration)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut remote_read, remote_write) = channel.split();
    let (mut local_read, mut local_write) = tokio::io::split(stream);
    let to_local = async {
        loop {
            match remote_read.wait().await {
                Some(ChannelMsg::Data { data }) => {
                    write_or_stall(&mut local_write, &data, stall).await?;
                }
                Some(ChannelMsg::Eof) => {
                    let _ = local_write.shutdown().await;
                }
                Some(ChannelMsg::Close) | None => return Ok::<(), std::io::Error>(()),
                Some(_) => {}
            }
        }
    };
    let to_remote = async {
        let mut writer = Box::pin(remote_write.make_writer());
        let mut buffer = vec![0u8; 32 * 1024];
        loop {
            let read = local_read.read(&mut buffer).await?;
            if read == 0 {
                let _ = remote_write.eof().await;
                return Ok::<(), std::io::Error>(());
            }
            writer.write_all(&buffer[..read]).await?;
        }
    };
    run_both(to_local, to_remote).await;
    let _ = remote_write.close().await;
}

async fn write_or_stall<W: AsyncWrite + Unpin>(
    writer: &mut W,
    data: &[u8],
    stall: Duration,
) -> std::io::Result<()> {
    match tokio::time::timeout(stall, writer.write_all(data)).await {
        Ok(result) => result,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "the local end stopped reading",
        )),
    }
}

/// Run both directions of a tunnel. The remote side ending, or either side failing, ends it;
/// the local side merely finishing leaves the remote side to send what it still has.
async fn run_both(
    to_local: impl Future<Output = std::io::Result<()>>,
    to_remote: impl Future<Output = std::io::Result<()>>,
) {
    tokio::pin!(to_local, to_remote);
    let mut local_finished = false;
    loop {
        tokio::select! {
            _ = &mut to_local => break,
            result = &mut to_remote, if !local_finished => {
                if result.is_err() {
                    break;
                }
                local_finished = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use russh::MethodKind;
    use tokio::net::{TcpListener, TcpStream};

    use super::*;
    use crate::connection::leases::ConnectionLeaseOwner;
    use crate::connection::manager::ConnectOptions;
    use crate::connection::profile::SshProfile;
    use crate::connection::tests::{Sandbox, TestIo};
    use crate::testing::server::{ServerSpec, start};

    /// A target that sends without end, and a local end that never reads: the tunnel is closed
    /// instead of holding the connection's other channels up.
    #[tokio::test]
    async fn closes_a_tunnel_whose_local_end_takes_nothing() {
        let flood = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let flood_port = flood.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = flood.accept().await.unwrap();
            let chunk = vec![7u8; 64 * 1024];
            while socket.write_all(&chunk).await.is_ok() {}
        });
        let server = start(
            ServerSpec::new()
                .password("secret")
                .methods(&[MethodKind::Password]),
        )
        .await;
        let sandbox = Sandbox::new();
        sandbox.write_config(&[
            "Host box",
            "  HostName 127.0.0.1",
            "  User tester",
            &format!("  Port {}", server.port()),
            "  StrictHostKeyChecking accept-new",
        ]);
        let lease = sandbox
            .manager()
            .connect(
                &SshProfile::new("box"),
                TestIo::accepting("secret"),
                ConnectionLeaseOwner::Forward,
                ConnectOptions::default(),
            )
            .await
            .unwrap();
        let channel = lease
            .connection()
            .open_direct_tcpip("127.0.0.1", u32::from(flood_port), "127.0.0.1", 0)
            .await
            .unwrap();

        // The local end: a socket nobody reads from.
        let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unread = TcpStream::connect(local.local_addr().unwrap())
            .await
            .unwrap();
        let (socket, _) = local.accept().await.unwrap();
        let pump = tokio::spawn(tunnel_within(channel, socket, Duration::from_millis(300)));

        tokio::time::timeout(Duration::from_secs(20), pump)
            .await
            .expect("the tunnel ends")
            .unwrap();
        // The connection lives, and its other channels are served.
        assert!(!lease.connection().is_closed());
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = echo.accept().await.unwrap();
            let _ = socket.write_all(b"still here").await;
        });
        let other = lease
            .connection()
            .open_direct_tcpip("127.0.0.1", u32::from(echo_port), "127.0.0.1", 0)
            .await
            .unwrap();
        let mut answer = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            other.into_stream().read_to_end(&mut answer),
        )
        .await
        .expect("another channel answers")
        .unwrap();
        assert_eq!(answer, b"still here");
        drop(unread);
    }
}
