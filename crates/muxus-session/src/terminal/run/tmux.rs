//! A terminal that outlives its tab: a pane a host's tmux keeps running, on this computer, in
//! one of its WSL distributions or on the far end of an SSH connection (the tmux half of
//! `server/src/ws/kept-terminal.ts`).
//!
//! No shell is started for the tab. Over SSH the connection is made as for any terminal,
//! prompts and all, and the pane is attached through the control client the host's tabs
//! share (`crate::tmux`). What tmux says of the pane meanwhile goes to the window as
//! `kept-session`, `terminal-size` and `terminal-cwd`.

use std::sync::{Arc, Mutex};

use muxus_core::api::SessionEndStatus;
use muxus_core::environments::{EnvironmentTarget, KeptTerminal};
use muxus_core::platform::Platform;
use muxus_core::protocol::{
    ConnectionHealth, DEFAULT_BREAK_DURATION_MS, ExitReason, KeptAttachment, LocalProfile,
    SshProfile, TerminalClientMessage, TerminalProfile, TerminalServerMessage,
};
use muxus_core::stream::TransportEvent;
use muxus_core::wsl::WslLaunch;
use muxus_local::wsl::distributions::WslSession;
use muxus_local::wsl::hosts::{WslTarget, wsl_host_key, wsl_target_of};
use muxus_ssh::connection::health::TransportHealth;
use muxus_ssh::connection::{ConnectOptions, ConnectionLeaseOwner, MuxedConnectionLease};
use muxus_tmux::{EndingReason, TmuxAttachError, TmuxTerminalNotice};

use super::wsl::wsl_info;
use super::{Finisher, LoggingControl, Session, lock};
use crate::logging::SessionRecorder;
use crate::terminal::connect_io::SessionConnectIo;
use crate::terminal::link::{TransportLink, TransportOutput};
use crate::tmux::terminal::{ATTACHING_STATUS, TRANSPORT_LOST, TmuxTarget};

/// Where the host of a kept pane is reached: over SSH, or on this computer, where the
/// profile's shell says whether that is a WSL distribution.
pub(super) enum KeptHost {
    Ssh(Box<SshProfile>),
    Local(Box<LocalProfile>),
}

/// The tmux pane a profile asks for, when it asks for one, and the profile that leads to
/// its host.
pub(super) fn tmux_target(profile: &TerminalProfile) -> Option<(KeptHost, KeptTerminal)> {
    match profile {
        TerminalProfile::Local(local) => match &local.environment {
            Some(EnvironmentTarget::Tmux(target)) => {
                Some((KeptHost::Local(Box::new(local.clone())), target.clone()))
            }
            _ => None,
        },
        TerminalProfile::Ssh(ssh) => match &ssh.environment {
            Some(EnvironmentTarget::Tmux(target)) => {
                Some((KeptHost::Ssh(Box::new(ssh.clone())), target.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

/// What tmux says of a pane, as the window is told it.
fn notice_message(notice: TmuxTerminalNotice) -> TerminalServerMessage {
    match notice {
        TmuxTerminalNotice::Renamed { name } => {
            TerminalServerMessage::KeptSession { name: Some(name) }
        }
        TmuxTerminalNotice::Changed => TerminalServerMessage::KeptSession { name: None },
        TmuxTerminalNotice::Size { cols, rows } => {
            TerminalServerMessage::TerminalSize { cols, rows }
        }
        TmuxTerminalNotice::Folder { path } => TerminalServerMessage::TerminalCwd { cwd: path },
    }
}

impl Session {
    /// Attach a pane a host's tmux keeps, locally, in WSL or over SSH.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn tmux(
        self: &Arc<Self>,
        host: KeptHost,
        target: KeptTerminal,
        fresh_transport: Option<String>,
        unattended: bool,
        cols: u32,
        rows: u32,
        recorder: SessionRecorder,
        handle_logging: LoggingControl,
    ) -> Result<(), String> {
        let shared = self.shared.clone();
        let (ssh, local) = match host {
            KeptHost::Ssh(ssh) => (Some(*ssh), None),
            KeptHost::Local(local) => (None, Some(*local)),
        };
        let lease = match &ssh {
            None => None,
            Some(ssh) => {
                let io = Arc::new(SessionConnectIo {
                    facade: self.facade.clone(),
                    control: self.control.clone(),
                    recorder: Some(recorder.clone()),
                });
                Some(
                    shared
                        .connections
                        .connect(
                            ssh,
                            io,
                            ConnectionLeaseOwner::Terminal,
                            ConnectOptions {
                                fresh_transport,
                                ..ConnectOptions::default()
                            },
                        )
                        .await
                        .map_err(|error| error.to_string())?,
                )
            }
        };
        let conn = lease.as_ref().map(|lease| lease.connection().clone());
        // Session forwards belong to the terminals using this transport; they stop when the
        // last of them leaves.
        let lease: Arc<Mutex<Option<MuxedConnectionLease>>> = Arc::new(Mutex::new(lease));
        let release = {
            let lease = lease.clone();
            let shared = shared.clone();
            let conn_id = conn.as_ref().map(|conn| conn.id.clone());
            move || {
                if lock(&lease).take().is_none() {
                    return;
                }
                if let Some(conn_id) = &conn_id
                    && shared
                        .connections
                        .lease_count(conn_id, Some(&[ConnectionLeaseOwner::Terminal]))
                        == 0
                {
                    shared.forwards.stop_session_for_connection(conn_id);
                }
            }
        };
        if self.facade.is_closed() {
            release();
            return Ok(());
        }
        self.facade.on_close(release);

        // A session a WSL distribution keeps: reached through wsl.exe, in a distribution that
        // runs. A stopped one is started for the tab, also for one that comes back with the
        // window, as a host is dialed again for its tab. Only the lists of sessions start
        // nothing.
        let asked = match &local {
            Some(local) if shared.platform() == Platform::Windows => wsl_target_of(
                local.shell.as_deref(),
                local.args.as_deref().unwrap_or_default(),
            ),
            _ => None,
        };
        let mut in_wsl: Option<(WslTarget, Option<WslSession>)> = None;
        if let Some(asked) = asked {
            let distribution = shared.wsl.resolve(asked.distribution.as_deref()).await?;
            if self.facade.is_closed() {
                return Ok(());
            }
            let wsl_target = WslTarget {
                distribution: distribution.clone(),
                user: asked.user,
            };
            let mut options = vec!["-d".to_string(), distribution.clone()];
            if let Some(user) = &wsl_target.user {
                options.extend(["-u".to_string(), user.clone()]);
            }
            let launch = WslLaunch {
                distribution: Some(distribution.clone()),
                options,
                command: true,
            };
            let session = self
                .start_wsl(&recorder, &distribution, launch, None)
                .await?;
            if self.facade.is_closed() {
                return Ok(());
            }
            // While the tab is attached the distribution runs anyway, and its lists are
            // read live.
            self.use_wsl(&distribution);
            in_wsl = Some((wsl_target, session));
        }

        let tmux_host = match (&conn, &in_wsl) {
            (Some(conn), _) => {
                shared.tmux.watch(conn);
                shared.tmux.ssh_host(conn)
            }
            (None, Some((wsl_target, _))) => shared.wsl.tmux_host(wsl_target),
            (None, None) => {
                let environment = shared.local_environment_when_read().await;
                shared.tmux.local_host(Some(environment.vars))
            }
        };
        self.status(&recorder, ATTACHING_STATUS);
        // A tab nobody asked for just now attaches to what is there and starts nothing.
        let wanted = TmuxTarget::from(&target).wanted(unattended, cols, rows);
        let attachment = match shared.tmux.attach(&tmux_host, &wanted).await {
            Ok(attachment) => attachment,
            Err(TmuxAttachError::Gone(gone)) => {
                // Not a failed connection: the session ended while nothing showed it.
                recorder.end(SessionEndStatus::Completed);
                self.facade.send_message(TerminalServerMessage::Exit {
                    code: None,
                    message: Some(gone.message),
                    reason: ExitReason::Completed,
                    unanswered: None,
                });
                self.facade.close();
                return Ok(());
            }
            Err(error) => return Err(error.to_string()),
        };
        let terminal = attachment.terminal().clone();
        if self.facade.is_closed() {
            terminal.close();
            return Ok(());
        }
        // The session is to outlive this tab, and Muxus: its distribution is kept running
        // for it.
        if let Some((wsl_target, _)) = &in_wsl {
            shared.wsl.session_started(&wsl_target.distribution).await;
        }

        if let Some(conn) = &conn {
            // Reaching tmux took a command on the host, so its other tools may be asked too.
            conn.note_ran_command();
            let facade = self.facade.clone();
            let mut health = conn.subscribe_health();
            let watching = tokio::spawn(async move {
                let state = |health: TransportHealth| match health {
                    TransportHealth::Healthy => ConnectionHealth::Healthy,
                    TransportHealth::Suspect => ConnectionHealth::Suspect,
                };
                if *health.borrow_and_update() == TransportHealth::Suspect {
                    facade.send_message(TerminalServerMessage::ConnectionHealth {
                        state: ConnectionHealth::Suspect,
                    });
                }
                while health.changed().await.is_ok() {
                    let current = *health.borrow_and_update();
                    facade.send_message(TerminalServerMessage::ConnectionHealth {
                        state: state(current),
                    });
                }
            });
            // The connection going away ends the tab as disconnected, which offers to come
            // back; the pane itself runs on.
            let lost = {
                let conn = conn.clone();
                let terminal = terminal.clone();
                tokio::spawn(async move {
                    let reason = conn.closed().await;
                    terminal.lost(
                        reason
                            .as_deref()
                            .filter(|reason| !reason.is_empty())
                            .unwrap_or(TRANSPORT_LOST),
                    );
                })
            };
            self.facade.on_close(move || {
                watching.abort();
                lost.abort();
            });
        }

        let conn_id = match &conn {
            Some(conn) => conn.id.clone(),
            None => format!("local-{}", std::process::id()),
        };
        // The window knows which pane it shows before it is told anything of it: the pane's
        // size and folder, which tmux has had since the tab attached, follow `ready`.
        self.facade.send_message(TerminalServerMessage::Ready {
            conn_id,
            host: conn.as_ref().map(|conn| conn.host.clone()),
            user: conn.as_ref().map(|conn| conn.user.clone()),
            sftp_available: conn.as_ref().map(|conn| conn.sftp_available),
            system_open_ssh: None,
            summary: None,
            kept: Some(KeptAttachment {
                session: attachment.session().to_string(),
                block: attachment.block().to_string(),
                name: attachment.name(),
            }),
            wsl: in_wsl
                .as_ref()
                .and_then(|(_, session)| session.as_ref())
                .map(|session| wsl_info(session, &session.home)),
        });
        let channels = {
            let facade = self.facade.clone();
            attachment.transport(muxus_ssh::shell::DEFAULT_CHANNEL_CAPACITY, move |notice| {
                facade.send_message(notice_message(notice));
            })
        };
        let (link, events) = TransportLink::new(channels);
        self.set_link_writers(&link, true);
        {
            let link = link.clone();
            let terminal = terminal.clone();
            self.control.set_on_message(move |message| {
                if handle_logging(&message) {
                    return;
                }
                match message {
                    TerminalClientMessage::Resize { cols, rows } => link.resize(cols, rows),
                    // tmux answers a program that asks for the colors itself, with these.
                    TerminalClientMessage::Colors(colors) => terminal
                        .set_colors(colors.foreground.as_deref(), colors.background.as_deref()),
                    // Answered as failed: tmux has no BREAK to send.
                    TerminalClientMessage::SendBreak => link.send_break(DEFAULT_BREAK_DURATION_MS),
                    _ => {}
                }
            });
        }
        self.answer_breaks(&link);
        let label = match (&conn, &in_wsl) {
            (Some(conn), _) => format!("tmux {}", conn.host),
            (None, Some((wsl_target, _))) => format!("tmux {}", wsl_host_key(wsl_target)),
            (None, None) => "tmux local".to_string(),
        };
        let finisher = Finisher::new(self.facade.clone(), recorder.clone(), label);
        let pacer = lock(&self.io).pacer.clone();
        let pump = {
            let facade = self.facade.clone();
            let terminal = terminal.clone();
            async move {
                let mut events = TransportOutput::new(events);
                let mut failed = None;
                while let Some(event) = events.next().await {
                    match event {
                        TransportEvent::Data(data) => {
                            recorder.output(&data);
                            if let Some(pacer) = &pacer {
                                pacer.output(&data);
                            }
                            facade.send_data(data);
                            facade.wait_for_room().await;
                            recorder.history_caught_up().await;
                        }
                        TransportEvent::Exit { .. } => break,
                        TransportEvent::Error(message) => {
                            failed = Some(message);
                            break;
                        }
                    }
                }
                // The pane's tab is over; the pane says how. Without a word of its own it
                // completed, or failed with what the transport said.
                match terminal.ending() {
                    Some(ending) => {
                        *lock(&finisher.exit_code) = ending.code;
                        finisher.finish(
                            match ending.reason {
                                EndingReason::Completed => ExitReason::Completed,
                                EndingReason::Failed => ExitReason::Failed,
                                EndingReason::Disconnected => ExitReason::Disconnected,
                            },
                            ending.message,
                        );
                    }
                    None => match failed {
                        Some(message) => finisher.finish(ExitReason::Failed, Some(message)),
                        None => finisher.finish(ExitReason::Completed, None),
                    },
                }
            }
        };
        {
            let link = link.clone();
            // The attachment goes with the tab; the pane stays with tmux.
            self.facade.on_close(move || {
                link.close();
                attachment.terminal().close();
            });
        }
        tokio::spawn(pump);
        tracing::info!(
            host = conn
                .as_ref()
                .map(|conn| conn.host.as_str())
                .unwrap_or("local"),
            session = terminal.session_id(),
            block = terminal.block_id(),
            "tmux pane attached"
        );
        if let Some(ssh) = &ssh {
            if ssh.profile_id.is_some() {
                self.record_saved_host(ssh.profile_id.clone()).await;
            } else if let Some(alias) = conn.as_ref().and_then(|conn| conn.metadata_alias.clone())
                && let Err(error) = self
                    .db(move |db| db.record_open_ssh_connection(&alias).map(drop))
                    .await
            {
                tracing::warn!(%error, "could not record recent connection");
            }
        }
        Ok(())
    }
}
