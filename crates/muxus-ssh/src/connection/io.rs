//! What a connection attempt needs from the UI and from the password vault. Both are async
//! callback traits the session layer implements; this crate never blocks on a user.

use std::future::Future;
use std::pin::Pin;

/// A boxed, sendable future (the callback traits are object safe).
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

use std::sync::Arc;

pub use muxus_core::api::ExternalPasswordRef;
pub use muxus_core::protocol::{
    AuthPromptField as PromptField, AuthPromptInfo, AuthPromptPurpose, AuthPromptResponse,
    HostKeyChallenge, RememberPasswordOffer, TrustState as HostKeyState,
};

/// A response with these answers.
pub fn answers<I: IntoIterator<Item = S>, S: Into<String>>(answers: I) -> AuthPromptResponse {
    AuthPromptResponse {
        answers: answers.into_iter().map(Into::into).collect(),
        remember_password: None,
        skipped: None,
    }
}

/// The user dismissed a prompt; the login is cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("authentication cancelled")]
pub struct Cancelled;

/// Interactive hooks a connection attempt needs from the UI.
pub trait ConnectIo: Send + Sync {
    /// A progress or warning line for the terminal; transient lines may be replaced by the next.
    fn status(&self, message: &str, transient: bool);
    /// Ask the user to answer auth prompts (password, 2FA, key passphrase).
    fn prompt(&self, info: AuthPromptInfo) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>>;
    /// Ask the user to accept a new or changed host key.
    fn host_key(&self, challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>>;
    /// Set by a connection nobody asked for. Called where the login would need the person
    /// without a prompt to answer (a security key to touch); `true` leaves that step out.
    fn unattended(&self) -> bool {
        false
    }
    /// Resolves once whoever asked for the connection has given it up (`signal`). An attempt is
    /// given up as well when the future that makes it is dropped.
    fn cancelled(&self) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
    /// Whether whoever asked for the connection has let it go already (`signal.aborted`),
    /// answered at once and from any thread. The attempt itself hears of it a moment later,
    /// through [`cancelled`](Self::cancelled) or a question that fails; until then its dial
    /// still runs, and nobody else may take it for one that somebody waits for.
    fn given_up(&self) -> bool {
        false
    }
}

/// `io` for the sign-in to a jump host, whose questions name where the connection is going
/// (`jumpHostIo`).
pub fn jump_host_io(io: Arc<dyn ConnectIo>, destination: &str) -> Arc<dyn ConnectIo> {
    Arc::new(JumpHostIo {
        io,
        destination: destination.to_string(),
    })
}

struct JumpHostIo {
    io: Arc<dyn ConnectIo>,
    destination: String,
}

impl ConnectIo for JumpHostIo {
    fn status(&self, message: &str, transient: bool) {
        self.io.status(message, transient);
    }

    fn prompt(
        &self,
        mut info: AuthPromptInfo,
    ) -> BoxFuture<'_, Result<AuthPromptResponse, Cancelled>> {
        // A question without a host, such as the vault's, is not the jump host's.
        if info.host.is_some() {
            info.destination = Some(self.destination.clone());
        }
        self.io.prompt(info)
    }

    fn host_key(&self, mut challenge: HostKeyChallenge) -> BoxFuture<'_, Result<bool, Cancelled>> {
        challenge.destination = Some(self.destination.clone());
        self.io.host_key(challenge)
    }

    fn unattended(&self) -> bool {
        self.io.unattended()
    }

    fn cancelled(&self) -> BoxFuture<'_, ()> {
        self.io.cancelled()
    }

    fn given_up(&self) -> bool {
        self.io.given_up()
    }
}

/// The external password managers linked entries are read from (KeePass, 1Password,
/// Bitwarden, …). The session layer implements it over the managers connected in Settings.
pub trait LinkedPasswords: Send + Sync {
    /// The entry's password for a login in progress. A locked manager is unlocked through
    /// `io`'s own prompt; anything else that goes wrong is said through `io` and gives
    /// `None`, so the login falls back to the next saved password or to asking.
    fn password_for<'a>(
        &'a self,
        entry: &'a ExternalPasswordRef,
        io: Arc<dyn ConnectIo>,
    ) -> BoxFuture<'a, Result<Option<String>, Cancelled>>;
}

/// Lock state of the password vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VaultStatus {
    pub configured: bool,
    pub locked: bool,
}

/// Failures the vault reports, mirroring the TypeScript error classes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("{0}")]
    InvalidMasterPassword(String),
    #[error("{0}")]
    InvalidMasterPasswordFormat(String),
    #[error("the saved credential is damaged")]
    CredentialVaultCorrupt,
    #[error("the OS credential store is unavailable")]
    KeyStoreUnavailable,
    #[error("the password vault is already configured")]
    AlreadyConfigured,
    #[error("{0}")]
    Other(String),
}

/// The encrypted password vault (implemented by the store layer).
pub trait PasswordVault: Send + Sync {
    fn status(&self) -> VaultStatus;
    fn has_ssh_password(&self, account: &str) -> bool;
    /// The saved password; `master_password` unlocks a locked vault for this operation.
    fn ssh_password<'a>(
        &'a self,
        account: &'a str,
        master_password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<String, VaultError>>;
    fn remember_ssh_password<'a>(
        &'a self,
        account: &'a str,
        label: &'a str,
        password: &'a str,
        master_password: Option<&'a str>,
    ) -> BoxFuture<'a, Result<(), VaultError>>;
    /// Creates the vault with the default unlock policy.
    fn create<'a>(&'a self, master_password: &'a str) -> BoxFuture<'a, Result<(), VaultError>>;
}
