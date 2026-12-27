//! A terminal that outlives its tab: one a Rex server keeps running, on this computer, in one
//! of its WSL distributions or on the far end of an SSH connection (the Rex half of
//! `server/src/ws/kept-terminal.ts`).

use std::sync::{Arc, Mutex};

use muxus_core::api::SessionEndStatus;
use muxus_core::environments::EnvironmentTarget;
use muxus_core::platform::Platform;
use muxus_core::protocol::{
    ConnectionHealth, ExitReason, KeptAttachment, LocalProfile, SshProfile, TerminalClientMessage,
    TerminalProfile, TerminalServerMessage,
};
use muxus_core::rex::KeptTerminal;
use muxus_core::stream::TransportEvent;
use muxus_core::wsl::WslLaunch;
use muxus_local::wsl::distributions::WslSession;
use muxus_local::wsl::hosts::{WslTarget, wsl_host_key, wsl_target_of};
use muxus_rex::{
    RexAttachError, RexColors, RexDialOptions, RexTerminal, RexTerminalNotice, RexTerminalOptions,
    TerminalEndReason,
};
use muxus_ssh::connection::health::TransportHealth;
use muxus_ssh::connection::{ConnectOptions, ConnectionLeaseOwner, MuxedConnectionLease};

use super::wsl::wsl_info;
use super::{Finisher, LoggingControl, Session, lock, short_id};
use crate::logging::SessionRecorder;
use crate::rex::{local_rex_host, ssh_rex_host, wsl_rex_host};
use crate::terminal::connect_io::SessionConnectIo;
use crate::terminal::link::TransportLink;

/// The host a kept terminal is on: over SSH, or on this computer, where the profile's shell
/// says whether that is a WSL distribution.
pub(super) enum KeptProfile {
    Local(Box<LocalProfile>),
    Ssh(Box<SshProfile>),
}

/// The Rex terminal a profile asks for, when it asks for one.
pub(super) fn rex_target(profile: &TerminalProfile) -> Option<(KeptProfile, KeptTerminal)> {
    match profile {
        TerminalProfile::Local(local) => match &local.environment {
            Some(EnvironmentTarget::Rex(target)) => {
                Some((KeptProfile::Local(Box::new(local.clone())), target.clone()))
            }
            _ => None,
        },
        TerminalProfile::Ssh(ssh) => match &ssh.environment {
            Some(EnvironmentTarget::Rex(target)) => {
                Some((KeptProfile::Ssh(Box::new(ssh.clone())), target.clone()))
            }
            _ => None,
        },
        _ => None,
    }
}

impl Session {
    /// Attach a terminal a Rex server keeps, locally, in WSL or over SSH.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn rex(
        self: &Arc<Self>,
        profile: KeptProfile,
        target: KeptTerminal,
        fresh_transport: Option<String>,
        unattended: bool,
        cols: u32,
        rows: u32,
        recorder: SessionRecorder,
        handle_logging: LoggingControl,
    ) -> Result<(), String> {
        let shared = self.shared.clone();
        let lease = match &profile {
            KeptProfile::Local(_) => None,
            KeptProfile::Ssh(ssh) => {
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
        let asked = match &profile {
            KeptProfile::Local(local) if shared.platform() == Platform::Windows => wsl_target_of(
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

        // A tab that asked for a session of its own: one key for every try, so they make one.
        let start_key =
            (target.start_new == Some(true) && target.session.is_none()).then(|| short_id(21));
        let host = match (&conn, &in_wsl) {
            (Some(conn), _) => {
                shared.rex.watch(conn);
                ssh_rex_host(conn)
            }
            (None, Some((wsl_target, _))) => wsl_rex_host(&shared.wsl, wsl_target),
            (None, None) => local_rex_host(&shared),
        };
        self.status(&recorder, "Attaching to the Rex terminal …");
        let hosts = shared.rex.hosts.clone();
        let attach = async |fresh: bool| -> Result<RexTerminal, RexAttachError> {
            // A tab that wants a terminal there starts a server that is not running.
            let dial = hosts
                .dial(&host, RexDialOptions { start: true, fresh })
                .await?;
            RexTerminal::attach(RexTerminalOptions {
                dial,
                client: hosts.client().clone(),
                session_id: target.session.clone(),
                session_name: target.name.clone(),
                start_key: start_key.clone(),
                block_id: target.block.clone(),
                // A tab nobody asked for just now attaches to what is there and starts nothing.
                create: !unattended,
                cols,
                rows,
                exclusive: Some(hosts.exclusive(&host.key)),
            })
            .await
        };
        let attached = match attach(false).await {
            // What was remembered about the server may be out of date: ask the host again.
            Err(RexAttachError::Failed(error))
                if error.is_connection() && !self.facade.is_closed() =>
            {
                attach(true).await
            }
            other => other,
        };
        let terminal = match attached {
            Ok(terminal) => Arc::new(terminal),
            Err(RexAttachError::Gone(gone)) => {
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
            Err(RexAttachError::Failed(error)) => return Err(error.message),
        };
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
            let lost = {
                let conn = conn.clone();
                let terminal = terminal.clone();
                tokio::spawn(async move {
                    let reason = conn.closed().await;
                    terminal.lost(
                        reason.unwrap_or_else(|| "The SSH transport closed unexpectedly.".into()),
                    );
                })
            };
            self.facade.on_close(move || {
                watching.abort();
                lost.abort();
            });
        }

        // What the server says of the session meanwhile: a new name, a change the lists show,
        // a link a program wants opened where the person sits.
        if let Some(notices) = terminal.take_notices() {
            let facade = self.facade.clone();
            let terminal = terminal.clone();
            let hearing = tokio::spawn(async move {
                while let Ok(notice) = notices.recv().await {
                    match notice {
                        RexTerminalNotice::Renamed { name } => facade
                            .send_message(TerminalServerMessage::KeptSession { name: Some(name) }),
                        RexTerminalNotice::Changed => {
                            facade.send_message(TerminalServerMessage::KeptSession { name: None })
                        }
                        RexTerminalNotice::Open { id, url } => {
                            if facade.is_closed() {
                                terminal.answer_open(
                                    &id,
                                    Err(Some("No Muxus window shows this terminal.".into())),
                                );
                            } else {
                                facade.send_message(TerminalServerMessage::RexOpen { id, url });
                            }
                        }
                    }
                }
            });
            self.facade.on_close(move || hearing.abort());
        }

        let conn_id = match &conn {
            Some(conn) => conn.id.clone(),
            None => format!("local-{}", std::process::id()),
        };
        let (link, events) = TransportLink::new(terminal.channels());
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
                    TerminalClientMessage::Colors(colors) => terminal.set_colors(RexColors {
                        foreground: colors.foreground,
                        background: colors.background,
                        cursor: colors.cursor,
                        palette: colors
                            .palette
                            .unwrap_or_default()
                            .into_iter()
                            // The message's check keeps an index to 0..=255.
                            .filter_map(|entry| {
                                Some((u8::try_from(entry.index).ok()?, entry.color))
                            })
                            .collect(),
                    }),
                    TerminalClientMessage::SendBreak => {
                        link.send_break(muxus_core::protocol::DEFAULT_BREAK_DURATION_MS)
                    }
                    TerminalClientMessage::RexOpenResult { id, ok, message } => {
                        terminal.answer_open(&id, if ok { Ok(()) } else { Err(message) })
                    }
                    _ => {}
                }
            });
        }
        self.answer_breaks(&link);
        let label = match (&conn, &in_wsl) {
            (Some(conn), _) => format!("rex {}", conn.host),
            (None, Some((wsl_target, _))) => format!("rex {}", wsl_host_key(wsl_target)),
            (None, None) => "rex local".to_string(),
        };
        let finisher = Finisher::new(self.facade.clone(), recorder.clone(), label);
        let pacer = lock(&self.io).pacer.clone();
        let pump = {
            let facade = self.facade.clone();
            let terminal = terminal.clone();
            async move {
                while let Ok(event) = events.recv().await {
                    match event {
                        TransportEvent::Data(data) => {
                            recorder.output(&data);
                            if let Some(pacer) = &pacer {
                                pacer.output(&data);
                            }
                            facade.send_data(data);
                            facade.wait_for_room().await;
                        }
                        TransportEvent::Exit { .. } => break,
                        TransportEvent::Error(message) => {
                            finisher.finish(ExitReason::Failed, Some(message));
                            return;
                        }
                    }
                }
                // The terminal is over; it says how. Without a word of its own it completed.
                match terminal.ending() {
                    Some(ending) => {
                        *lock(&finisher.exit_code) = ending.code;
                        finisher.finish(
                            match ending.reason {
                                TerminalEndReason::Completed => ExitReason::Completed,
                                TerminalEndReason::Failed => ExitReason::Failed,
                                TerminalEndReason::Disconnected => ExitReason::Disconnected,
                            },
                            ending.message,
                        );
                    }
                    None => finisher.finish(ExitReason::Completed, None),
                }
            }
        };
        {
            let link = link.clone();
            let terminal = terminal.clone();
            self.facade.on_close(move || {
                link.close();
                terminal.close();
            });
        }
        self.facade.send_message(TerminalServerMessage::Ready {
            conn_id,
            host: conn.as_ref().map(|conn| conn.host.clone()),
            user: conn.as_ref().map(|conn| conn.user.clone()),
            sftp_available: conn.as_ref().map(|conn| conn.sftp_available),
            system_open_ssh: None,
            summary: None,
            kept: Some(KeptAttachment {
                session: terminal.session_id().to_string(),
                block: terminal.block_id().to_string(),
                name: terminal.session_name(),
            }),
            // A kept session starts in the home folder of its distribution.
            wsl: in_wsl
                .as_ref()
                .and_then(|(_, session)| session.as_ref())
                .map(|session| wsl_info(session, &session.home)),
        });
        tokio::spawn(pump);
        tracing::info!(
            host = conn
                .as_ref()
                .map(|conn| conn.host.as_str())
                .unwrap_or("local"),
            session = terminal.session_id(),
            block = terminal.block_id(),
            "rex terminal attached"
        );
        if let KeptProfile::Ssh(ssh) = &profile {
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
