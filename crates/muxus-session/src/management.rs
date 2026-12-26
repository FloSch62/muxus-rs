//! NETCONF and gNMI sessions on the backend, and the saved request library
//! (the `AppContext` side of `server/src/management/management-socket.ts`,
//! `server/src/remote-desktop/desktop-passwords.ts` and
//! `server/src/routes/management-requests.ts`).
//!
//! The session itself is `muxus_mgmt::session::ManagementSession`; what it
//! needs from the rest of the app comes in through [`BackendManagementEnv`]:
//! saved hosts and recent connections from the database, pinned device
//! certificates, the password vault (with its unlock and create prompts) and
//! SSH connections from the shared connection manager, so a NETCONF session
//! or a gNMI gateway multiplexes onto a live transport like a terminal does.

use std::sync::Arc;

use muxus_core::api::saved_host_hop;
use muxus_core::management::{ManagementProtocol, SavedManagementRequest};
use muxus_core::protocol::{
    AuthPromptInfo, AuthPromptResponse, HostKeyChallenge, ManagementClientMessage,
    ManagementProfile, ManagementServerMessage, NetconfProfile, SavedHostSessionProfile,
    SshGateway, SshProfile,
};
use muxus_mgmt::dial::DialError;
use muxus_mgmt::library::{self, LibraryError, ManagementRequestStore};
use muxus_mgmt::netconf::BoxedChannel;
use muxus_mgmt::session::{
    BoxFuture as MgmtFuture, BoxedStream, ManagementEnv, ManagementSession, PasswordRef,
    PasswordVault as MgmtPasswordVault, SessionIo, SshLease, SubsystemError, TrustedIdentity,
};
use muxus_ssh::connection::{
    BoxFuture, Cancelled, ConnectIo, ConnectOptions, ConnectionLeaseOwner, MuxedConnectionLease,
    SshConnectionManager,
};
use muxus_store::Database;
use muxus_store::vault::PasswordVault;

use muxus_rdp::passwords::{DesktopPasswords, DesktopPrompts, DesktopVault, VaultPasswordRef};

use crate::desktop::StoreDesktopVault;
use crate::{ApiError, ApiResult, Backend};

/// The two ends of a management session: messages in, messages out.
pub struct ManagementChannels {
    pub input: async_channel::Sender<ManagementClientMessage>,
    pub output: async_channel::Receiver<ManagementServerMessage>,
}

impl Backend {
    /// Start a NETCONF or gNMI session on the backend runtime (the `/ws/management`
    /// socket). Send `connect` first; the session ends when `input` closes, the
    /// device goes away or no `connect` arrives within 30 seconds, and then
    /// closes `output`.
    pub fn open_management_session(&self) -> ManagementChannels {
        let env = Arc::new(BackendManagementEnv {
            database: self.database().clone(),
            vault: self.vault().clone(),
            password_managers: self.password_managers().clone(),
            connections: self.connections().clone(),
        });
        let _runtime = self.runtime().enter();
        let (input, output) = ManagementSession::start(env);
        ManagementChannels { input, output }
    }

    /// `GET /api/management/requests?protocol=…&profileId=…`: the requests saved
    /// for this host and for every host of the protocol.
    pub fn management_requests(
        &self,
        protocol: ManagementProtocol,
        profile_id: Option<String>,
    ) -> impl Future<Output = ApiResult<Vec<SavedManagementRequest>>> + Send + 'static {
        let database = self.database().clone();
        self.blocking(move |_| {
            library::list_requests(
                &RequestStore(&database),
                Some(protocol.as_str()),
                profile_id.as_deref(),
            )
            .map_err(library_error)
        })
    }

    /// `GET /api/management/requests/all`: every saved request of every host and
    /// protocol, as a backup needs them.
    pub fn all_management_requests(
        &self,
    ) -> impl Future<Output = ApiResult<Vec<SavedManagementRequest>>> + Send + 'static {
        self.blocking(|shared| Ok(shared.database.list_all_management_requests()?))
    }

    /// `PUT /api/management/requests`: create or replace a saved request
    /// (`{ id?, protocol, profileId?, name, request }`).
    pub fn save_management_request(
        &self,
        body: serde_json::Value,
    ) -> impl Future<Output = ApiResult<SavedManagementRequest>> + Send + 'static {
        let database = self.database().clone();
        self.blocking(move |_| {
            library::save_request(&RequestStore(&database), body).map_err(library_error)
        })
    }

    /// `DELETE /api/management/requests/:id`: whether a request was deleted.
    pub fn delete_management_request(
        &self,
        id: String,
    ) -> impl Future<Output = ApiResult<bool>> + Send + 'static {
        let database = self.database().clone();
        self.blocking(move |_| {
            library::delete_request(&RequestStore(&database), &id).map_err(library_error)
        })
    }
}

fn library_error(error: LibraryError) -> ApiError {
    ApiError::new(error.status(), error.to_string())
}

/// The database's saved requests, as the library route uses them.
struct RequestStore<'a>(&'a Database);

impl ManagementRequestStore for RequestStore<'_> {
    fn list(
        &self,
        protocol: ManagementProtocol,
        profile_id: Option<&str>,
    ) -> Result<Vec<SavedManagementRequest>, String> {
        self.0
            .list_management_requests(protocol, profile_id)
            .map_err(|error| error.to_string())
    }

    fn save(
        &self,
        input: muxus_core::management::SavedManagementRequestInput,
    ) -> Result<SavedManagementRequest, String> {
        self.0
            .save_management_request(&input)
            .map_err(|error| error.to_string())
    }

    fn delete(&self, id: &str) -> Result<bool, String> {
        self.0
            .delete_management_request(id)
            .map_err(|error| error.to_string())
    }
}

/// What a management session gets from the backend.
pub struct BackendManagementEnv {
    database: Arc<Database>,
    vault: Arc<PasswordVault>,
    password_managers: Arc<muxus_passwords::PasswordManagers>,
    connections: SshConnectionManager,
}

impl ManagementEnv for BackendManagementEnv {
    fn saved_profile(&self, profile_id: &str) -> Option<ManagementProfile> {
        let saved = self
            .database
            .saved_host_profile(profile_id)
            .ok()
            .flatten()?;
        match saved.profile {
            SavedHostSessionProfile::Gnmi(profile) => Some(ManagementProfile::Gnmi(profile)),
            SavedHostSessionProfile::Netconf(profile) => Some(ManagementProfile::Netconf(profile)),
            _ => None,
        }
    }

    fn saved_host_name(&self, profile_id: &str) -> Option<String> {
        crate::desktop::saved_host_name(&self.database, profile_id)
    }

    fn record_connection(&self, profile_id: &str) {
        if let Err(error) = self.database.record_saved_host_connection(profile_id) {
            tracing::warn!(%error, "could not record recent connection");
        }
    }

    fn trusted_identity(&self, host: &str, port: u16, gateway: &str) -> Option<String> {
        self.database
            .trusted_desktop_identity(host, port, gateway)
            .ok()
            .flatten()
            .map(|identity| identity.fingerprint)
    }

    fn trust_identity(&self, identity: TrustedIdentity) {
        if let Err(error) = self.database.trust_desktop_identity(
            &identity.host,
            identity.port,
            &identity.gateway,
            &identity.fingerprint,
            &identity.subject,
        ) {
            tracing::warn!(%error, "could not pin the device certificate");
        }
    }

    fn passwords(&self) -> Option<Arc<dyn MgmtPasswordVault>> {
        Some(Arc::new(ManagementPasswords {
            vault: StoreDesktopVault(self.vault.clone()),
        }))
    }

    fn linked_password<'a>(
        &'a self,
        profile_id: &'a str,
        io: &'a SessionIo,
    ) -> MgmtFuture<'a, Option<String>> {
        Box::pin(async move {
            let prompts = SessionPrompts(io.clone());
            crate::adapters::linked_host_password(
                &self.password_managers,
                &self.database,
                Some(profile_id),
                &prompts,
            )
            .await
        })
    }

    fn connect_ssh_gateway<'a>(
        &'a self,
        gateway: &'a SshGateway,
        io: SessionIo,
    ) -> MgmtFuture<'a, Result<Arc<dyn SshLease>, String>> {
        Box::pin(async move {
            let profile = SshProfile {
                profile_id: gateway.profile_id.clone(),
                ..SshProfile::new(gateway.target.clone())
            };
            self.connect(&profile, io, None).await
        })
    }

    fn connect_netconf<'a>(
        &'a self,
        profile: &'a NetconfProfile,
        io: SessionIo,
    ) -> MgmtFuture<'a, Result<Arc<dyn SshLease>, String>> {
        Box::pin(async move {
            // The device's own SSH is dialled as a host of no saved SSH profile, so the
            // questions of its jump hosts take the name from the saved NETCONF host.
            let destination = profile
                .profile_id
                .as_deref()
                .and_then(|id| self.saved_host_name(id));
            self.connect(&netconf_ssh_profile(profile), io, destination)
                .await
        })
    }
}

/// The SSH profile a NETCONF server is dialed with: `ssh -s host netconf`,
/// with the profile's port and user and its gateway as the jump host.
pub fn netconf_ssh_profile(profile: &NetconfProfile) -> SshProfile {
    let user = profile
        .username
        .as_deref()
        .map(muxus_core::js::js_trim)
        .filter(|user| !user.is_empty())
        .map(str::to_owned);
    let hop = |gateway: &SshGateway| match &gateway.profile_id {
        Some(id) => saved_host_hop(id),
        None => gateway.target.clone(),
    };
    SshProfile {
        port: Some(profile.port),
        user,
        proxy_jump: profile
            .ssh_gateway
            .as_ref()
            .map(|gateway| vec![hop(gateway)]),
        // Fallback gateways become fallback jump routes: the SSH dial tries them in order.
        proxy_jump_fallbacks: profile
            .ssh_gateway
            .as_ref()
            .and(profile.ssh_gateway_fallbacks.as_ref())
            .filter(|fallbacks| !fallbacks.is_empty())
            .map(|fallbacks| fallbacks.iter().map(|gateway| vec![hop(gateway)]).collect()),
        ..SshProfile::new(profile.host.clone())
    }
}

impl BackendManagementEnv {
    /// `destination` is what the person calls the target, when the SSH profile does not say.
    async fn connect(
        &self,
        profile: &SshProfile,
        io: SessionIo,
        destination: Option<String>,
    ) -> Result<Arc<dyn SshLease>, String> {
        let lease = self
            .connections
            .connect(
                profile,
                Arc::new(ManagementConnectIo { io }),
                ConnectionLeaseOwner::Management,
                ConnectOptions {
                    destination,
                    ..ConnectOptions::default()
                },
            )
            .await
            .map_err(|error| error.to_string())?;
        lease.connection().wait_for_post_auth().await;
        Ok(Arc::new(Lease(lease)))
    }
}

/// The SSH connection's prompts over the management session.
struct ManagementConnectIo {
    io: SessionIo,
}

impl ConnectIo for ManagementConnectIo {
    fn status(&self, message: &str, transient: bool) {
        self.io.status(message, transient);
    }

    fn prompt(&self, info: AuthPromptInfo) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>> {
        Box::pin(async move { self.io.prompt(info).await.map_err(|_| Cancelled) })
    }

    fn host_key(&self, challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>> {
        Box::pin(async move { self.io.host_key(challenge).await.map_err(|_| Cancelled) })
    }
}

/// A management session's hold on an SSH transport; released when the session drops it.
struct Lease(MuxedConnectionLease);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl SshLease for Lease {
    fn open_direct_tcpip<'a>(
        &'a self,
        host: &'a str,
        port: u16,
    ) -> MgmtFuture<'a, Result<BoxedStream, DialError>> {
        Box::pin(async move {
            let channel = self
                .0
                .connection()
                .open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
                .await
                .map_err(|error| {
                    let prohibited = matches!(
                        error,
                        russh::Error::ChannelOpenFailure(
                            russh::ChannelOpenFailure::AdministrativelyProhibited
                        )
                    );
                    DialError::from_channel_open(&error.to_string(), prohibited)
                })?;
            Ok(Box::new(channel.into_stream()) as BoxedStream)
        })
    }

    fn open_subsystem<'a>(
        &'a self,
        name: &'a str,
    ) -> MgmtFuture<'a, Result<BoxedChannel, SubsystemError>> {
        Box::pin(async move {
            let mut channel = self
                .0
                .connection()
                .handle()
                .channel_open_session()
                .await
                .map_err(|error| error.to_string())?;
            channel
                .request_subsystem(true, name)
                .await
                .map_err(|error| error.to_string())?;
            // The server says whether it has the subsystem; a device without NETCONF answers
            // with a failure and leaves the channel open, where a client would wait for a
            // hello that never comes.
            loop {
                match channel.wait().await {
                    Some(russh::ChannelMsg::Success) => break,
                    Some(russh::ChannelMsg::Failure) => {
                        let _ = channel.close().await;
                        return Err(SubsystemError::Refused);
                    }
                    Some(russh::ChannelMsg::Close) | None => {
                        return Err(SubsystemError::Failed("connection closed".into()));
                    }
                    Some(_) => {}
                }
            }
            Ok(Box::new(channel.into_stream()) as BoxedChannel)
        })
    }

    fn address(&self) -> String {
        self.0.target.label()
    }

    fn closed(&self) -> MgmtFuture<'static, Option<String>> {
        let connection = self.0.connection().clone();
        Box::pin(async move { connection.closed().await })
    }
}

/// Saved gNMI passwords in the password vault: the desktop logon's
/// [`DesktopPasswords`] (one class in TypeScript for both), so the unlock and
/// create prompts go through the management session.
struct ManagementPasswords {
    vault: StoreDesktopVault,
}

/// The management session's status lines and prompts, as the desktop
/// passwords ask them.
struct SessionPrompts(SessionIo);

impl DesktopPrompts for SessionPrompts {
    fn status(&self, message: &str, transient: bool) {
        self.0.status(message, transient);
    }

    fn prompt(&self, info: AuthPromptInfo) -> muxus_rdp::BoxFuture<'static, AuthPromptResponse> {
        let io = self.0.clone();
        Box::pin(async move {
            // A withdrawn prompt reads as skipped; the closing session ends the login anyway.
            io.prompt(info)
                .await
                .unwrap_or_else(|_| AuthPromptResponse {
                    skipped: Some(true),
                    ..AuthPromptResponse::default()
                })
        })
    }
}

fn vault_reference(reference: &PasswordRef) -> VaultPasswordRef {
    VaultPasswordRef {
        account: reference.account.clone(),
        label: reference.label.clone(),
    }
}

impl MgmtPasswordVault for ManagementPasswords {
    fn has(&self, account: &str) -> bool {
        self.vault.has_password(account)
    }

    fn read<'a>(
        &'a self,
        reference: &'a PasswordRef,
        io: &'a SessionIo,
    ) -> MgmtFuture<'a, Result<Option<String>, String>> {
        Box::pin(async move {
            let prompts = SessionPrompts(io.clone());
            DesktopPasswords::new(Some(&self.vault), &prompts)
                .read(&vault_reference(reference))
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn remember<'a>(
        &'a self,
        reference: &'a PasswordRef,
        password: &'a str,
        io: &'a SessionIo,
    ) -> MgmtFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let prompts = SessionPrompts(io.clone());
            DesktopPasswords::new(Some(&self.vault), &prompts)
                .remember(&vault_reference(reference), password)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dials_netconf_like_ssh_dash_s() {
        let profile = NetconfProfile {
            profile_id: None,
            host: "router1".into(),
            port: 830,
            username: Some("  admin ".into()),
            ssh_gateway: Some(SshGateway {
                target: "bastion".into(),
                profile_id: None,
            }),
            ssh_gateway_fallbacks: None,
        };
        let ssh = netconf_ssh_profile(&profile);
        assert_eq!(ssh.target, "router1");
        assert_eq!(ssh.port, Some(830));
        assert_eq!(ssh.user.as_deref(), Some("admin"));
        assert_eq!(ssh.proxy_jump, Some(vec!["bastion".to_owned()]));
        let saved = NetconfProfile {
            username: Some(" ".into()),
            ssh_gateway: Some(SshGateway {
                target: "bastion".into(),
                profile_id: Some("p1".into()),
            }),
            ..profile
        };
        let ssh = netconf_ssh_profile(&saved);
        assert_eq!(ssh.user, None);
        assert_eq!(ssh.proxy_jump, Some(vec![saved_host_hop("p1")]));
        assert_eq!(ssh.proxy_jump_fallbacks, None);
    }

    #[test]
    fn turns_fallback_gateways_into_fallback_jump_routes() {
        let gateway = |target: &str, profile_id: Option<&str>| SshGateway {
            target: target.into(),
            profile_id: profile_id.map(str::to_owned),
        };
        let profile = NetconfProfile {
            profile_id: None,
            host: "router1".into(),
            port: 830,
            username: None,
            ssh_gateway: Some(gateway("bastion-a", None)),
            ssh_gateway_fallbacks: Some(vec![
                gateway("bastion-b", None),
                gateway("bastion-c", Some("p2")),
            ]),
        };
        let ssh = netconf_ssh_profile(&profile);
        assert_eq!(ssh.proxy_jump, Some(vec!["bastion-a".to_owned()]));
        assert_eq!(
            ssh.proxy_jump_fallbacks,
            Some(vec![
                vec!["bastion-b".to_owned()],
                vec![saved_host_hop("p2")]
            ])
        );
        // Fallbacks without a first gateway mean nothing.
        let direct = NetconfProfile {
            ssh_gateway: None,
            ..profile
        };
        assert_eq!(netconf_ssh_profile(&direct).proxy_jump_fallbacks, None);
    }

    async fn sandbox() -> (tempfile::TempDir, Backend) {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let mut options = crate::BackendOptions::sandbox(dir.path().join("data"), home);
        options.runtime = crate::RuntimeChoice::Own { worker_threads: 2 };
        let backend = Backend::start(options).await.unwrap();
        (dir, backend)
    }

    #[tokio::test]
    async fn keeps_the_request_library() {
        let (_dir, backend) = sandbox().await;
        let saved = backend
            .save_management_request(serde_json::json!({
                "protocol": "gnmi",
                "name": "  Counters ",
                "request": { "protocol": "gnmi", "operation": "get" },
            }))
            .await
            .unwrap();
        assert_eq!(saved.name, "Counters");
        let own = backend
            .save_management_request(serde_json::json!({
                "protocol": "gnmi",
                "profileId": "p1",
                "name": "Mine",
                "request": {},
            }))
            .await
            .unwrap();
        let listed = backend
            .management_requests(ManagementProtocol::Gnmi, Some("p1".into()))
            .await
            .unwrap();
        assert_eq!(listed.len(), 2);
        let shared = backend
            .management_requests(ManagementProtocol::Gnmi, None)
            .await
            .unwrap();
        assert_eq!(shared.len(), 1);
        let invalid = backend
            .save_management_request(
                serde_json::json!({ "protocol": "x", "name": "a", "request": {} }),
            )
            .await
            .unwrap_err();
        assert_eq!(invalid.status, 400);
        assert!(backend.delete_management_request(own.id).await.unwrap());
        assert!(
            !backend
                .delete_management_request("missing".into())
                .await
                .unwrap()
        );
        backend.shutdown().await;
    }

    fn names(requests: &[SavedManagementRequest]) -> Vec<&str> {
        requests.iter().map(|saved| saved.name.as_str()).collect()
    }

    #[tokio::test]
    async fn lists_the_requests_of_one_host_and_all_of_them_for_a_backup() {
        let (_dir, backend) = sandbox().await;
        for body in [
            serde_json::json!({
                "protocol": "gnmi", "profileId": "leaf-1", "name": "Counters",
                "request": { "operation": "subscribe" },
            }),
            serde_json::json!({
                "protocol": "gnmi", "profileId": "leaf-2", "name": "Neighbors",
                "request": { "operation": "get" },
            }),
            serde_json::json!({ "protocol": "gnmi", "name": "System", "request": {} }),
            serde_json::json!({ "protocol": "netconf", "name": "Running", "request": {} }),
        ] {
            backend.save_management_request(body).await.unwrap();
        }

        // One host sees its own and the shared ones of its protocol.
        let own = backend
            .management_requests(ManagementProtocol::Gnmi, Some("leaf-1".into()))
            .await
            .unwrap();
        assert_eq!(names(&own), ["Counters", "System"]);
        let all = backend.all_management_requests().await.unwrap();
        assert_eq!(names(&all), ["Counters", "Neighbors", "System", "Running"]);
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn puts_a_request_back_under_the_id_a_restore_gives() {
        let (_dir, backend) = sandbox().await;
        let saved = backend
            .save_management_request(serde_json::json!({
                "id": "from-a-backup", "protocol": "netconf", "name": "Running",
                "request": { "operation": "get-config" },
            }))
            .await
            .unwrap();
        assert_eq!(saved.id, "from-a-backup");
        assert_eq!(saved.protocol, ManagementProtocol::Netconf);
        assert_eq!(saved.name, "Running");

        backend
            .save_management_request(serde_json::json!({
                "id": "from-a-backup", "protocol": "netconf", "name": "Candidate",
                "request": { "operation": "get-config", "source": "candidate" },
            }))
            .await
            .unwrap();
        let all = backend.all_management_requests().await.unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, "from-a-backup");
        assert_eq!(all[0].name, "Candidate");
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn reports_a_device_that_cannot_be_reached() {
        let (_dir, backend) = sandbox().await;
        // A port nothing listens on.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let channels = backend.open_management_session();
        let profile: ManagementProfile = serde_json::from_value(serde_json::json!({
            "kind": "gnmi",
            "host": "127.0.0.1",
            "port": port,
            "tls": "plaintext",
        }))
        .unwrap();
        channels
            .input
            .send(ManagementClientMessage::Connect { profile })
            .await
            .unwrap();
        let mut exit = None;
        while let Ok(message) = channels.output.recv().await {
            if let ManagementServerMessage::Exit { message, .. } = message {
                exit = message;
            }
        }
        assert!(exit.unwrap_or_default().contains("refused"));
        backend.shutdown().await;
    }

    /// One question a session asked on its way: who asked, and where they said it leads.
    #[derive(Debug, PartialEq)]
    struct Asked {
        host: String,
        destination: Option<String>,
    }

    /// Connect, accept every host key and answer every password with what `password` gives
    /// for the question; the questions and how the session ended.
    async fn sign_in(
        backend: &Backend,
        profile: serde_json::Value,
        password: impl Fn(&AuthPromptInfo) -> &'static str,
    ) -> (Vec<Asked>, String) {
        let channels = backend.open_management_session();
        let profile: ManagementProfile = serde_json::from_value(profile).unwrap();
        channels
            .input
            .send(ManagementClientMessage::Connect { profile })
            .await
            .unwrap();
        let mut asked = Vec::new();
        let ended = async {
            while let Ok(message) = channels.output.recv().await {
                match message {
                    ManagementServerMessage::HostKey(challenge) => {
                        asked.push(Asked {
                            host: challenge.host.clone(),
                            destination: challenge.destination.clone(),
                        });
                        let accept = ManagementClientMessage::HostKeyResponse { accept: true };
                        channels.input.send(accept).await.unwrap();
                    }
                    ManagementServerMessage::AuthPrompt(info) => {
                        asked.push(Asked {
                            host: info.host.clone().unwrap_or_default(),
                            destination: info.destination.clone(),
                        });
                        let answer = ManagementClientMessage::AuthResponse(AuthPromptResponse {
                            answers: vec![password(&info).to_owned()],
                            ..AuthPromptResponse::default()
                        });
                        channels.input.send(answer).await.unwrap();
                    }
                    ManagementServerMessage::Exit { message, .. } => {
                        return message.unwrap_or_default();
                    }
                    ManagementServerMessage::Ready { .. } => return "connected".to_owned(),
                    _ => {}
                }
            }
            "the session closed without a word".to_owned()
        };
        let ended = tokio::time::timeout(std::time::Duration::from_secs(30), ended)
            .await
            .expect("the session ends in time");
        (asked, ended)
    }

    const NO_SUBSYSTEM: &str = "The SSH server has no NETCONF subsystem. Check that NETCONF is enabled on the device and the port is right (usually 830).";

    #[tokio::test]
    async fn explains_an_ssh_server_that_refuses_the_netconf_subsystem() {
        use muxus_ssh::testing::server::{ServerSpec, start};
        // The test server has SFTP at most: it answers the request for `netconf` with a
        // failure and keeps the channel, as sshd does.
        let sshd = start(
            ServerSpec::new()
                .password("pw")
                .methods(&[russh::MethodKind::Password]),
        )
        .await;
        let (_dir, backend) = sandbox().await;
        let (asked, ended) = sign_in(
            &backend,
            serde_json::json!({
                "kind": "netconf", "host": "127.0.0.1", "port": sshd.port(), "username": "admin",
            }),
            |_| "pw",
        )
        .await;
        assert_eq!(ended, NO_SUBSYSTEM);
        assert!(
            sshd.events().contains(&"subsystem netconf".to_owned()),
            "{:?}",
            sshd.events()
        );
        // Nobody is a jump host here: no question names a destination.
        assert!(
            asked.iter().all(|asked| asked.destination.is_none()),
            "{asked:?}"
        );
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn a_jump_hosts_questions_name_the_saved_netconf_host() {
        use muxus_ssh::testing::server::{ServerSpec, start};
        let server = |password: &str| {
            start(
                ServerSpec::new()
                    .password(password)
                    .methods(&[russh::MethodKind::Password]),
            )
        };
        let jump = server("jump-pw").await;
        let device = server("device-pw").await;
        let (dir, backend) = sandbox().await;
        let ssh = dir.path().join("home").join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(
            ssh.join("config"),
            format!(
                "Host lab\n  HostName 127.0.0.1\n  User tester\n  Port {}\n",
                jump.port()
            ),
        )
        .unwrap();
        let saved = backend
            .save_saved_host(
                serde_json::from_value(serde_json::json!({
                    "name": "core-router",
                    "profile": {
                        "kind": "netconf", "host": "127.0.0.1", "port": device.port(),
                        "username": "admin", "sshGateway": { "target": "lab" },
                    },
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        let (asked, ended) = sign_in(
            &backend,
            serde_json::json!({
                "kind": "netconf", "host": "127.0.0.1", "port": device.port(),
                "profileId": saved.id,
            }),
            |info| {
                if info.destination.is_some() {
                    "jump-pw"
                } else {
                    "device-pw"
                }
            },
        )
        .await;
        // Both servers were signed in to, and the device has no NETCONF either.
        assert_eq!(ended, NO_SUBSYSTEM, "{asked:?}");
        let (through, at): (Vec<_>, Vec<_>) =
            asked.iter().partition(|asked| asked.destination.is_some());
        // The jump host's key and its password say where the connection leads, in the name
        // the sidebar has for the device; the device's own questions name nobody.
        assert_eq!(through.len(), 2, "{asked:?}");
        assert!(
            through
                .iter()
                .all(|asked| asked.destination.as_deref() == Some("core-router")),
            "{asked:?}"
        );
        assert_eq!(at.len(), 2, "{asked:?}");
        backend.shutdown().await;
    }
}
