//! Starting a tmux control client, and running tmux's commands with a host's probe runner
//! (`sshTmuxOpen`, `processTmuxOpen` and `localTmuxOpen` of `server/src/tmux/hosts.ts`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Arc;

use muxus_ssh::connection::ManagedConnection;
use muxus_ssh::connection::session::{SessionChannel, SessionRequest, open_session};
use muxus_tmux::{
    OpenFailure, ProbeRun, TmuxError, TmuxErrorCode, TmuxOpen, TmuxStream, process_client_args,
    ssh_client_command,
};
use russh::ChannelMsg;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::environments::probe::{Probe, ProbeResult, ProbeRunner};

/// How much of a client's stream waits in memory, each way. What does not fit waits in the
/// channel, or in the pipe: a client nobody reads from is held back, not buffered.
const STREAM_BUFFER: usize = 64 * 1024;

/// tmux's commands, run by the runner the host's other tools are run by.
pub fn tmux_probe_run(runner: ProbeRunner) -> ProbeRun {
    Arc::new(move |probes: Vec<muxus_tmux::Probe>| {
        let runner = runner.clone();
        Box::pin(async move {
            let asked = probes
                .into_iter()
                .map(|probe| Probe {
                    id: probe.id,
                    argv: probe.argv,
                })
                .collect();
            let answered = runner(asked).await?;
            Ok(answered
                .into_iter()
                .map(|(id, result)| {
                    let result = match result {
                        ProbeResult::Missing => muxus_tmux::ProbeResult::Missing,
                        ProbeResult::Ran {
                            exit_code,
                            stdout,
                            stderr,
                        } => muxus_tmux::ProbeResult::Ran {
                            exit_code,
                            stdout,
                            stderr,
                        },
                    };
                    (id, result)
                })
                .collect())
        })
    })
}

/// A control client on a host, over a channel of its SSH connection.
pub fn ssh_tmux_open(conn: Arc<ManagedConnection>) -> TmuxOpen {
    Arc::new(move |argv: Vec<String>| {
        let conn = conn.clone();
        Box::pin(async move {
            let request = SessionRequest {
                command: Some(ssh_client_command(&argv)),
                ..SessionRequest::default()
            };
            let session = open_session(conn.handle(), &request)
                .await
                .map_err(|error| OpenFailure::Other(error.to_string()))?;
            Ok(channel_stream(session))
        })
    })
}

/// An exec channel as the stream a control client speaks over. What the command prints on
/// stderr is let go: it is not the client's protocol.
fn channel_stream(session: SessionChannel) -> TmuxStream {
    let SessionChannel {
        channel,
        mut pending,
        ..
    } = session;
    let (mut from_host, to_host) = channel.split();
    let (reader, mut printed) = tokio::io::duplex(STREAM_BUFFER);
    let (writer, mut typed) = tokio::io::duplex(STREAM_BUFFER);
    tokio::spawn(async move {
        loop {
            let message = match pending.pop_front() {
                Some(message) => Some(message),
                None => from_host.wait().await,
            };
            match message {
                Some(ChannelMsg::Data { data }) => {
                    // Nobody reads any more: the client is let go.
                    if printed.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) | None => break,
                Some(_) => {}
            }
        }
    });
    tokio::spawn(async move {
        let mut buffer = vec![0u8; 16 * 1024];
        loop {
            match typed.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if to_host.data(&buffer[..count]).await.is_err() {
                        break;
                    }
                }
            }
        }
        // The client was let go, or the channel is gone: either way the command has no
        // input left, and the host ends it.
        let _ = to_host.eof().await;
        let _ = to_host.close().await;
    });
    TmuxStream::new(reader, writer)
}

/// A control client behind a program of this computer that runs an `sh`: its own, or one
/// inside something the program reaches into, as `wsl.exe` does. `args` end with that `sh`.
/// `env` is the environment the program starts in; `None` is this process's.
pub fn process_tmux_open(
    file: impl Into<OsString>,
    args: Vec<String>,
    env: Option<HashMap<String, String>>,
) -> TmuxOpen {
    let file: OsString = file.into();
    let env = Arc::new(env);
    Arc::new(move |argv: Vec<String>| {
        let file = file.clone();
        let args = args.clone();
        let env = env.clone();
        Box::pin(async move {
            let mut command = tokio::process::Command::new(&file);
            if let Some(env) = env.as_ref() {
                command.env_clear().envs(env);
            }
            command
                .args(process_client_args(&args, &argv))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                // Let go with its stream: the client ends when its input does, and the
                // shell around it is not left to be collected by nobody.
                .kill_on_drop(true);
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                command.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = command.spawn().map_err(|error| {
                TmuxError::new(
                    format!("Could not start tmux: {error}"),
                    TmuxErrorCode::Connection,
                )
            })?;
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                return Err(OpenFailure::Tmux(TmuxError::new(
                    "Could not start tmux: the program has no input or output.",
                    TmuxErrorCode::Connection,
                )));
            };
            Ok(TmuxStream::new(stdout, stdin).keeping(child))
        })
    })
}

/// A control client on this computer.
pub fn local_tmux_open(env: Option<HashMap<String, String>>) -> TmuxOpen {
    process_tmux_open("sh", Vec::new(), env)
}
