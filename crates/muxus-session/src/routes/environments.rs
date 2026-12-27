//! Containers, clusters, labs and VMs (`server/src/routes/environments.ts`): on the computer
//! running Muxus ([`EnvironmentSource::Local`]), on the far end of a live SSH connection
//! ([`EnvironmentSource::Ssh`]) or in one of the computer's WSL distributions
//! ([`EnvironmentSource::Wsl`]). Each request runs the host's own tools over one exec channel of
//! that connection, or through `wsl.exe`; nothing is installed.
//!
//! Automatic discovery (`auto`) skips a connection whose server never ran a command, the way
//! the shell probe tells: some network devices drop the whole connection when a second channel
//! asks to exec. A system OpenSSH session is read over the login its terminal shares, once the
//! host has shown it runs commands.

use std::sync::{Arc, Mutex};

use muxus_core::api::{ForwardRequest, ForwardStatus, ForwardType};
use muxus_core::environments::{
    ContainerRuntime, ContainerlabTopologyResponse, EnvironmentAction, EnvironmentActionResponse,
    EnvironmentAddressesResponse, EnvironmentPortRequest, EnvironmentPortResponse,
    EnvironmentProblem, EnvironmentProvider, EnvironmentsResponse, HostEnvironment,
    KUBE_CONTEXT_PATTERN, KUBE_NAME_PATTERN, KubernetesNamespacesResponse, KubernetesPodsResponse,
    LIBVIRT_DOMAIN_PATTERN, LibvirtDisplayResponse, LibvirtUri, ListeningPortsResponse,
    PROXMOX_MAX_VMID, PROXMOX_MIN_VMID, ProxmoxGuestType, is_kube_context, is_kube_name,
    is_libvirt_domain,
};
use muxus_core::rex::RexReadingResponse;
use muxus_core::validate::Validate;
use muxus_rex::RexHost;
use muxus_ssh::connection::ConnectionLeaseOwner;
use muxus_ssh::connection::manager::ConnectionLease;
use muxus_ssh::system_openssh::SystemOpenSshLease;

use crate::adapters::ConnectionCommand;
use crate::backend::{Backend, Shared};
use crate::environments::discovery::{
    RexReader, containerlab_topology, discover_environments_with, kubernetes_namespaces,
    kubernetes_pods, libvirt_addresses, libvirt_display, proxmox_addresses, run_environment_action,
};
use crate::environments::ports::listening_ports;
use crate::environments::probe::{ProbeRunner, remote_probe_runner, script_probe_runner};
use crate::environments::{EnvironmentSource, kubus_available};
use crate::error::{ApiError, ApiResult};
use crate::wsl::{WslKept, WslReached};

/// What keeps a runner's connection while it runs.
enum RunnerLease {
    Ssh(ConnectionLease),
    System(SystemOpenSshLease),
}

/// A runner for `source`, with the lease that keeps its connection while it runs.
struct Runner {
    run: ProbeRunner,
    lease: Option<RunnerLease>,
}

impl Runner {
    /// Whether automatic discovery may ask this host: a built-in connection whose server ran
    /// the shell probe, a system OpenSSH session whose host answered the command probe.
    async fn runs_commands(&self) -> bool {
        match &self.lease {
            None => true,
            Some(RunnerLease::Ssh(lease)) => lease.connection().ran_command(),
            Some(RunnerLease::System(lease)) => {
                lease.connection().runs_commands().await.unwrap_or(false)
            }
        }
    }

    /// The host's Rex server, reached the way its commands are run: its socket is opened on
    /// this computer, or through a channel of Muxus's own SSH connection, which a system
    /// OpenSSH session does not have.
    fn rex_host(&self, shared: &Shared, source: &EnvironmentSource) -> RexHost {
        match (&self.lease, source) {
            (Some(RunnerLease::Ssh(lease)), _) => {
                shared.rex.watch(lease.connection());
                crate::rex::ssh_rex_host(lease.connection())
            }
            (Some(RunnerLease::System(_)), EnvironmentSource::Ssh { conn_id }) => {
                crate::rex::command_rex_host(conn_id, self.run.clone())
            }
            _ => crate::rex::local_rex_host(shared),
        }
    }

    fn release(self) {
        match self.lease {
            None => {}
            Some(RunnerLease::Ssh(lease)) => lease.release(),
            Some(RunnerLease::System(lease)) => lease.release(),
        }
    }
}

fn runner(shared: &Shared, source: &EnvironmentSource) -> ApiResult<Runner> {
    match source {
        EnvironmentSource::Local => Ok(Runner {
            run: crate::rex::local_probes(shared),
            lease: None,
        }),
        // A distribution is asked through `crate::wsl::WslHosts`, which first sees that it runs.
        EnvironmentSource::Wsl { .. } => Err(ApiError::internal(
            "a WSL distribution has a runner of its own",
        )),
        EnvironmentSource::Ssh { conn_id } => {
            if let Some(lease) = shared.connections.system_sessions().acquire(conn_id) {
                let session = lease.connection().clone();
                return Ok(Runner {
                    run: script_probe_runner(move |script| {
                        let session = session.clone();
                        async move { session.run_script(&script).await }
                    }),
                    lease: Some(RunnerLease::System(lease)),
                });
            }
            let lease = shared
                .connections
                .acquire(conn_id, ConnectionLeaseOwner::Environments)
                .ok_or_else(|| ApiError::not_found("connection not found"))?;
            let command = ConnectionCommand(lease.connection().clone());
            Ok(Runner {
                run: remote_probe_runner(Arc::new(command)),
                lease: Some(RunnerLease::Ssh(lease)),
            })
        }
    }
}

fn pattern_error(field: &str, pattern: &str) -> ApiError {
    ApiError::bad_request(format!(
        "Invalid string: must match pattern {pattern} at {field}"
    ))
}

fn check_context(context: Option<&str>) -> ApiResult<()> {
    match context {
        Some(context) if !is_kube_context(context) => {
            Err(pattern_error("context", KUBE_CONTEXT_PATTERN))
        }
        _ => Ok(()),
    }
}

fn check_domain(domain: &str) -> ApiResult<()> {
    if is_libvirt_domain(domain) {
        Ok(())
    } else {
        Err(pattern_error("domain", LIBVIRT_DOMAIN_PATTERN))
    }
}

/// What a discovery found of tmux in a WSL distribution, for the distribution's keeper: how
/// many sessions, or `None` for a tmux that is there and could not be read.
fn tmux_sessions_found(
    environments: &[HostEnvironment],
    problems: &[EnvironmentProblem],
) -> Option<usize> {
    let sessions = environments
        .iter()
        .find_map(|environment| match environment {
            HostEnvironment::Tmux(tmux) => Some(tmux.sessions.len()),
            _ => None,
        })
        .unwrap_or(0);
    let unread = problems
        .iter()
        .any(|problem| problem.provider == EnvironmentProvider::Tmux);
    (sessions > 0 || !unread).then_some(sessions)
}

/// What a WSL distribution runs, and word to its keeper of the sessions found in it.
async fn discover_in_wsl(shared: &Shared, reached: WslReached) -> ApiResult<EnvironmentsResponse> {
    let run = shared.wsl.probe_runner(&reached.target);
    // Rex is read with the rest, as on any host: over a relay to its socket.
    let rex = crate::rex::wsl_rex_host(&shared.wsl, &reached.target);
    let hosts = shared.rex.hosts.clone();
    let rex_read: Arc<Mutex<Option<RexReadingResponse>>> = Arc::default();
    let read_rex: RexReader = {
        let rex_read = rex_read.clone();
        Box::new(move |status| {
            Box::pin(async move {
                let status = crate::rex::command_result(status);
                let reading = hosts
                    .read(&rex, Some(&status))
                    .await
                    .map_err(|error| error.message)?;
                *rex_read.lock().unwrap_or_else(|held| held.into_inner()) = Some(reading.clone());
                Ok(reading)
            })
        })
    };
    let found = discover_environments_with(&run, Some(read_rex))
        .await
        .map_err(ApiError::internal)?;
    let rex_read = rex_read
        .lock()
        .unwrap_or_else(|held| held.into_inner())
        .take();
    shared
        .wsl
        .note_kept(
            &reached,
            WslKept::Rex,
            // A distribution without Rex keeps no session of it.
            rex_read
                .as_ref()
                .map_or(Some(0), crate::rex::rex_sessions_found),
        )
        .await;
    shared
        .wsl
        .note_kept(
            &reached,
            WslKept::Tmux,
            tmux_sessions_found(&found.environments, &found.problems),
        )
        .await;
    Ok(EnvironmentsResponse::Ok {
        sampled_at: chrono::Utc::now().timestamp_millis().max(0) as u64,
        environments: found.environments,
        problems: found.problems,
    })
}

/// Ports below this need privileges to listen on.
const FIRST_UNPRIVILEGED_PORT: u16 = 1024;

/// Whether nothing listens on a loopback port yet.
async fn local_port_free(port: u16) -> bool {
    tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .is_ok()
}

/// A free loopback port for a new listener.
async fn free_local_port() -> ApiResult<u16> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

impl Backend {
    /// Run `work` with a runner for `source` on the backend runtime.
    async fn with_environment_runner<T, F, Fut>(
        &self,
        source: EnvironmentSource,
        work: F,
    ) -> ApiResult<T>
    where
        T: Send + 'static,
        F: FnOnce(ProbeRunner) -> Fut + Send + 'static,
        Fut: Future<Output = ApiResult<T>> + Send + 'static,
    {
        self.run(move |shared| async move {
            if let EnvironmentSource::Wsl { distribution } = &source {
                // Nothing is started for a question: a stopped distribution says it is.
                return shared
                    .wsl
                    .within(&shared, distribution, false, |reached| {
                        work(shared.wsl.probe_runner(&reached.target))
                    })
                    .await;
            }
            let runner = runner(&shared, &source)?;
            let result = work(runner.run.clone()).await;
            runner.release();
            result
        })
        .await
    }

    /// `GET /api/environments/local`, `/api/environments/ssh/:connId` and
    /// `/api/environments/wsl/:distribution`. Requests for the same host and mode share one
    /// reading. A WSL distribution that nothing of Muxus keeps running is read seldom by the
    /// lists that ask by themselves (`auto`), and now when a person asks.
    pub async fn environments(
        &self,
        source: EnvironmentSource,
        auto: bool,
    ) -> ApiResult<EnvironmentsResponse> {
        self.run(move |shared| async move {
            let reading = shared.environments.read(&source, auto, || {
                let shared = shared.clone();
                let source = source.clone();
                async move {
                    if let EnvironmentSource::Wsl { distribution } = &source {
                        return shared
                            .wsl
                            .polled(&shared, distribution, "environments", !auto, |reached| {
                                discover_in_wsl(&shared, reached)
                            })
                            .await;
                    }
                    let runner = runner(&shared, &source)?;
                    if auto && !runner.runs_commands().await {
                        runner.release();
                        return Ok(EnvironmentsResponse::Unsupported {
                            message: "The host does not run commands.".into(),
                        });
                    }
                    // Rex is read with the rest: the batch has asked the host's `rex` where
                    // its server listens, and the sessions come over that socket.
                    let rex = runner.rex_host(&shared, &source);
                    let hosts = shared.rex.hosts.clone();
                    let read_rex: RexReader = Box::new(move |status| {
                        Box::pin(async move {
                            let status = crate::rex::command_result(status);
                            hosts
                                .read(&rex, Some(&status))
                                .await
                                .map_err(|error| error.message)
                        })
                    });
                    let result = discover_environments_with(&runner.run, Some(read_rex)).await;
                    runner.release();
                    let found = result.map_err(ApiError::internal)?;
                    Ok(EnvironmentsResponse::Ok {
                        sampled_at: chrono::Utc::now().timestamp_millis().max(0) as u64,
                        environments: found.environments,
                        problems: found.problems,
                    })
                }
            });
            reading.await
        })
        .await
    }

    /// `GET …/kubernetes/namespaces`.
    pub async fn environment_namespaces(
        &self,
        source: EnvironmentSource,
        context: Option<String>,
    ) -> ApiResult<KubernetesNamespacesResponse> {
        check_context(context.as_deref())?;
        self.with_environment_runner(source, move |run| async move {
            Ok(KubernetesNamespacesResponse {
                namespaces: kubernetes_namespaces(&run, context.as_deref()).await?,
            })
        })
        .await
    }

    /// `GET …/kubernetes/pods`: `namespace` `None` lists every namespace.
    pub async fn environment_pods(
        &self,
        source: EnvironmentSource,
        context: Option<String>,
        namespace: Option<String>,
    ) -> ApiResult<KubernetesPodsResponse> {
        check_context(context.as_deref())?;
        if let Some(namespace) = &namespace
            && !is_kube_name(namespace)
        {
            return Err(pattern_error("namespace", KUBE_NAME_PATTERN));
        }
        self.with_environment_runner(source, move |run| async move {
            Ok(KubernetesPodsResponse {
                pods: kubernetes_pods(&run, context.as_deref(), namespace.as_deref()).await?,
            })
        })
        .await
    }

    /// `GET …/containerlab/topology`.
    pub async fn environment_topology(
        &self,
        source: EnvironmentSource,
        runtime: ContainerRuntime,
        lab: String,
    ) -> ApiResult<ContainerlabTopologyResponse> {
        if lab.is_empty() || lab.len() > 128 {
            return Err(ApiError::bad_request("invalid lab name"));
        }
        self.with_environment_runner(source, move |run| async move {
            containerlab_topology(&run, runtime, &lab).await
        })
        .await
    }

    /// `GET …/libvirt/addresses`.
    pub async fn environment_libvirt_addresses(
        &self,
        source: EnvironmentSource,
        uri: Option<LibvirtUri>,
        domain: String,
    ) -> ApiResult<EnvironmentAddressesResponse> {
        check_domain(&domain)?;
        self.with_environment_runner(source, move |run| async move {
            Ok(EnvironmentAddressesResponse {
                addresses: libvirt_addresses(&run, uri, &domain).await?,
            })
        })
        .await
    }

    /// `GET …/libvirt/display`.
    pub async fn environment_libvirt_display(
        &self,
        source: EnvironmentSource,
        uri: Option<LibvirtUri>,
        domain: String,
    ) -> ApiResult<LibvirtDisplayResponse> {
        check_domain(&domain)?;
        self.with_environment_runner(source, move |run| async move {
            Ok(LibvirtDisplayResponse {
                vnc: libvirt_display(&run, uri, &domain).await?,
            })
        })
        .await
    }

    /// `GET …/proxmox/addresses`.
    pub async fn environment_proxmox_addresses(
        &self,
        source: EnvironmentSource,
        guest_type: ProxmoxGuestType,
        vmid: u32,
    ) -> ApiResult<EnvironmentAddressesResponse> {
        if !(PROXMOX_MIN_VMID..=PROXMOX_MAX_VMID).contains(&vmid) {
            return Err(ApiError::bad_request("invalid vmid"));
        }
        self.with_environment_runner(source, move |run| async move {
            Ok(EnvironmentAddressesResponse {
                addresses: proxmox_addresses(&run, guest_type, vmid).await?,
            })
        })
        .await
    }

    /// `GET …/ports`: the TCP ports the host listens on, with the program behind each where
    /// the host tells.
    pub async fn environment_listening_ports(
        &self,
        source: EnvironmentSource,
    ) -> ApiResult<ListeningPortsResponse> {
        self.with_environment_runner(source, move |run| async move {
            listening_ports(&run).await.map_err(ApiError::internal)
        })
        .await
    }

    /// `POST …/actions`: a power or lifecycle action.
    pub async fn environment_action(
        &self,
        source: EnvironmentSource,
        action: EnvironmentAction,
    ) -> ApiResult<EnvironmentActionResponse> {
        let mut action = action;
        action.validate().map_err(ApiError::invalid)?;
        self.with_environment_runner(source, move |run| async move {
            run_environment_action(&run, &action).await
        })
        .await
    }

    /// `POST /api/environments/ssh/:connId/ports`: open a port on the far side of an SSH host
    /// on this computer (a published container port, a hypervisor's web interface, a guest's
    /// service, a port the host listens on). An existing forward to the same place is reused.
    /// `samePort` asks for the same number here when nothing listens on it yet.
    pub async fn environment_port(
        &self,
        conn_id: &str,
        request: EnvironmentPortRequest,
    ) -> ApiResult<EnvironmentPortResponse> {
        let mut request = request;
        request.validate().map_err(ApiError::invalid)?;
        let conn_id = conn_id.to_string();
        self.run(move |shared| async move {
            if let Some(system) = shared.connections.system_sessions().acquire(&conn_id) {
                system.release();
                return Err(ApiError::bad_request(
                    "Opening ports is not available with system OpenSSH.",
                ));
            }
            let existing = shared
                .forwards
                .list(Some(&conn_id))
                .into_iter()
                .find(|forward| {
                    forward.kind == ForwardType::Local
                        && forward.status == ForwardStatus::Active
                        && forward.target_host.as_deref() == Some(request.host.as_str())
                        && forward.target_port == Some(request.port)
                });
            if let Some(existing) = existing {
                return Ok(EnvironmentPortResponse {
                    forward_id: existing.id,
                    local_port: existing.bind_port,
                });
            }
            let forward = |bind_port: u16| ForwardRequest {
                conn_id: conn_id.clone(),
                kind: ForwardType::Local,
                bind_port,
                target_host: Some(request.host.clone()),
                target_port: Some(request.port),
                tunnel_id: None,
                independent: None,
            };
            if request.same_port == Some(true)
                && request.port >= FIRST_UNPRIVILEGED_PORT
                && local_port_free(request.port).await
            {
                match shared.forwards.start(forward(request.port)).await {
                    Ok(info) => {
                        return Ok(EnvironmentPortResponse {
                            forward_id: info.id,
                            local_port: info.bind_port,
                        });
                    }
                    Err(error) => {
                        // Someone took the number meanwhile: any free one will do.
                        let error = ApiError::from(error);
                        if error.status != 400 {
                            return Err(error);
                        }
                    }
                }
            }
            let info = shared
                .forwards
                .start(forward(free_local_port().await?))
                .await?;
            Ok(EnvironmentPortResponse {
                forward_id: info.id,
                local_port: info.bind_port,
            })
        })
        .await
    }

    /// Whether the Kubus desktop app is installed (`muxus:kubus:available`).
    pub async fn kubus_available(&self) -> bool {
        self.run(|_| async { Ok(kubus_available().await) })
            .await
            .unwrap_or(false)
    }
}
