//! The three kinds of forward on one connection: local (-L) and dynamic (-D) listeners on
//! 127.0.0.1, and remote (-R) listeners the server opens for us.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::Channel;
use russh::client::Msg;
use tokio::net::{TcpListener, TcpStream};
use tokio::task::AbortHandle;

use super::socks::{self, SocksRequest};
use crate::Problem;
use crate::connection::ManagedConnection;
use crate::connection::transport::ServerChannelSink;

/// All listeners bind 127.0.0.1 only — Muxus is a local single-user tool.
const LOOPBACK: &str = "127.0.0.1";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A forwarding rule as one bind brings it up.
#[derive(Debug, Clone)]
pub(crate) struct Rule {
    /// The forward id, for logs.
    pub id: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
}

/// What the engine says of a channel the server did not open, or of a request that found
/// the connection gone (`engine/src/error.rs`).
pub(crate) fn engine_error(err: &russh::Error) -> String {
    use russh::ChannelOpenFailure as Failure;
    match err {
        russh::Error::ChannelOpenFailure(reason) => {
            let text = match reason {
                Failure::AdministrativelyProhibited => "administratively prohibited".to_string(),
                Failure::ConnectFailed => "connect failed".to_string(),
                Failure::UnknownChannelType => "unknown channel type".to_string(),
                Failure::ResourceShortage => "resource shortage".to_string(),
                other => format!("{other:?}"),
            };
            format!("Channel open failure: {text}")
        }
        russh::Error::SendError | russh::Error::Disconnect | russh::Error::HUP => {
            NOT_CONNECTED.to_string()
        }
        russh::Error::KeepaliveTimeout => "Keepalive timeout".to_string(),
        other => other.to_string(),
    }
}

/// What a forward asked of a connection that is gone is told.
const NOT_CONNECTED: &str = "Not connected";

/// Listen on 127.0.0.1, with the port the listener got: the one asked for, or the one the
/// system picked for port 0 (a web host's private proxy).
///
/// `listenProblem`: a listener that could not be bound is the request's fault; a lost
/// connection is not.
async fn listen(conn: &ManagedConnection, port: u16) -> Result<(TcpListener, u16), Problem> {
    if conn.is_closed() {
        return Err(Problem::internal(NOT_CONNECTED));
    }
    let listener = TcpListener::bind((LOOPBACK, port)).await.map_err(|err| {
        Problem::bad_request(format!("could not listen on {LOOPBACK}:{port}: {err}"))
    })?;
    let bound = listener.local_addr().map_or(port, |addr| addr.port());
    Ok((listener, bound))
}

/// Accepts until aborted. Dropping the task closes the listener; connections already accepted
/// keep running until either side ends them, as with Node's `server.close()`.
fn serve<F, Fut>(listener: TcpListener, rule: Rule, mut on_socket: F) -> AbortHandle
where
    F: FnMut(TcpStream) -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((socket, _)) => {
                    let _ = socket.set_nodelay(true);
                    tokio::spawn(on_socket(socket));
                }
                Err(err) => {
                    // Out of descriptors and the like: wait a little instead of spinning.
                    tracing::warn!(
                        %err, forward = %rule.id,
                        "forward listener could not accept a connection"
                    );
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    })
    .abort_handle()
}

/// -L: listen locally; each client gets a direct-tcpip channel to the target. Returns the
/// listener and the port it is bound to.
pub(crate) async fn start_local(
    conn: Arc<ManagedConnection>,
    rule: Rule,
) -> Result<(AbortHandle, u16), Problem> {
    let (listener, port) = listen(&conn, rule.bind_port).await?;
    let target = rule.clone();
    let handle = serve(listener, rule, move |socket| {
        let conn = conn.clone();
        let target = target.clone();
        async move {
            let (address, port) = match socket.local_addr() {
                Ok(addr) => (addr.ip().to_string(), u32::from(addr.port())),
                Err(_) => (LOOPBACK.to_string(), 0),
            };
            match conn
                .open_direct_tcpip(
                    &target.target_host,
                    u32::from(target.target_port),
                    &address,
                    port,
                )
                .await
            {
                Ok(channel) => {
                    super::tunnel::tunnel(channel, socket).await;
                }
                // A client whose channel the server refuses is dropped; say why.
                Err(err) => {
                    tracing::warn!(
                        err = %engine_error(&err), forward = %target.id,
                        "forwardOut failed"
                    );
                }
            }
        }
    });
    Ok((handle, port))
}

/// -D: minimal SOCKS5 (no auth, CONNECT only) tunneling through the connection. Returns the
/// listener and the port it is bound to.
pub(crate) async fn start_dynamic(
    conn: Arc<ManagedConnection>,
    rule: Rule,
) -> Result<(AbortHandle, u16), Problem> {
    let (listener, port) = listen(&conn, rule.bind_port).await?;
    let handle = serve(listener, rule, move |mut socket| {
        let conn = conn.clone();
        async move {
            let Ok(SocksRequest::Connect { host, port }) = socks::read_request(&mut socket).await
            else {
                return;
            };
            let (address, peer_port) = match socket.peer_addr() {
                Ok(addr) => (addr.ip().to_string(), u32::from(addr.port())),
                Err(_) => (LOOPBACK.to_string(), 0),
            };
            match conn
                .open_direct_tcpip(&host, u32::from(port), &address, peer_port)
                .await
            {
                Ok(channel) => {
                    if socks::reply(&mut socket, socks::REPLY_SUCCEEDED)
                        .await
                        .is_err()
                    {
                        let _ = channel.close().await;
                        return;
                    }
                    super::tunnel::tunnel(channel, socket).await;
                }
                Err(err) => {
                    tracing::debug!(%err, %host, port, "SOCKS connect through the forward failed");
                    let _ = socks::reply(&mut socket, socks::REPLY_CONNECTION_REFUSED).await;
                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut socket).await;
                }
            }
        }
    });
    Ok((handle, port))
}

/// Remote forwards of one connection by their server-side port: the connection's single
/// receiver for `forwarded-tcpip` channels.
#[derive(Default)]
pub(crate) struct RemoteDispatch {
    routes: Mutex<HashMap<u32, (String, u16)>>,
}

impl ServerChannelSink for RemoteDispatch {
    fn accepts_forwarded_tcpip(&self, _connected_address: &str, connected_port: u32) -> bool {
        lock(&self.routes).contains_key(&connected_port)
    }

    fn forwarded_tcpip(
        &self,
        channel: Channel<Msg>,
        _connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
    ) {
        let Some((host, port)) = lock(&self.routes).get(&connected_port).cloned() else {
            return;
        };
        tokio::spawn(async move {
            match TcpStream::connect((host.as_str(), port)).await {
                Ok(socket) => {
                    let _ = socket.set_nodelay(true);
                    super::tunnel::tunnel(channel, socket).await;
                }
                Err(err) => {
                    tracing::debug!(
                        %err, %host, port,
                        "remote forward could not reach its local target"
                    );
                    let _ = channel.close().await;
                }
            }
        });
    }
}

/// Every connection's [`RemoteDispatch`], by connection id.
pub(crate) type RemoteDispatchers = Arc<Mutex<HashMap<String, Arc<RemoteDispatch>>>>;

/// A remote forward that is up. Dropping it stops routing its channels and asks the server to
/// close the listener.
pub(crate) struct RemoteRoute {
    dispatchers: RemoteDispatchers,
    dispatch: Arc<RemoteDispatch>,
    conn: Arc<ManagedConnection>,
    port: u32,
}

impl RemoteRoute {
    /// The port the server listens on: the one it picked when asked for any.
    pub(crate) fn port(&self) -> Option<u16> {
        u16::try_from(self.port).ok()
    }
}

/// -R: ask the server to listen; its connections are carried to the local target.
pub(crate) async fn start_remote(
    dispatchers: &RemoteDispatchers,
    conn: Arc<ManagedConnection>,
    rule: Rule,
) -> Result<RemoteRoute, Problem> {
    let requested = u32::from(rule.bind_port);
    let allocated = conn
        .handle()
        .tcpip_forward(LOOPBACK, requested)
        .await
        .map_err(|err| {
            // The engine's words for a server that says no, which the client shows.
            let why = match err {
                russh::Error::RequestDenied => {
                    format!("the server refused to listen on {LOOPBACK}:{requested}")
                }
                other => engine_error(&other),
            };
            Problem::bad_request(format!("remote bind failed: {why}"))
        })?;
    // The server names the port it picked only when asked for any port.
    let port = if allocated != 0 { allocated } else { requested };
    let dispatch = {
        let mut all = lock(dispatchers);
        let dispatch = all
            .entry(conn.id.clone())
            .or_insert_with(|| {
                let dispatch = Arc::new(RemoteDispatch::default());
                conn.transport.add_channel_sink(dispatch.clone());
                dispatch
            })
            .clone();
        lock(&dispatch.routes).insert(port, (rule.target_host, rule.target_port));
        dispatch
    };
    Ok(RemoteRoute {
        dispatchers: dispatchers.clone(),
        dispatch,
        conn,
        port,
    })
}

impl Drop for RemoteRoute {
    fn drop(&mut self) {
        {
            let mut all = lock(&self.dispatchers);
            let empty = {
                let mut routes = lock(&self.dispatch.routes);
                routes.remove(&self.port);
                routes.is_empty()
            };
            if empty {
                if all
                    .get(&self.conn.id)
                    .is_some_and(|d| Arc::ptr_eq(d, &self.dispatch))
                {
                    all.remove(&self.conn.id);
                }
                let sink: Arc<dyn ServerChannelSink> = self.dispatch.clone();
                self.conn.transport.remove_channel_sink(&sink);
            }
        }
        // The connection may already be gone, and the server's listener with it.
        if self.conn.is_closed() {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let conn = self.conn.clone();
            let port = self.port;
            runtime.spawn(async move {
                let _ = conn.handle().cancel_tcpip_forward(LOOPBACK, port).await;
            });
        }
    }
}
