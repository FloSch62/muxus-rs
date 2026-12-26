//! Nokia SR OS and SR Linux config files, checked by the srpls language server
//! (github.com/srl-labs/srpls): `server/src/sr-language` of the TypeScript server.
//!
//! The backend downloads srpls and the YANG models a file needs, only after a window asks for
//! it (`setup`), runs one srpls process per language shared by every window, and carries each
//! window's documents and questions to it. The messages are `muxus_core::sr_language`; a
//! window's socket is [`crate::Backend::open_sr_language_session`].
//!
//! | TypeScript | Module |
//! |---|---|
//! | `release.ts` | [`release`]: the pinned srpls release and its digests |
//! | `install.ts` | [`install`]: download, digest check, the releases on disk |
//! | `tar.ts` | [`tar`]: unpacking a model archive |
//! | `models.ts` | [`models`]: Nokia's releases with models, and those on disk |
//! | `lsp-process.ts` | [`lsp_process`]: a language server on stdin and stdout |
//! | `process-memory.ts` | [`process_memory`]: the memory a program holds |
//! | `service.ts` | [`service`]: the service and a window's session |
//! | `fetch` | [`http`]: what the service asks of the network |
//!
//! # Threading
//!
//! The TypeScript service lives on Node's one thread: between two `await`s nothing else runs.
//! Here its state sits behind one mutex that is never held across an `await`, so every stretch
//! of the TypeScript between two awaits is one locked stretch here. Work the TypeScript started
//! without waiting for it (`void promise`) is a task on the backend runtime, and a promise
//! several callers share is a [`Promise`]: it runs to its end whether or not anyone waits.

pub mod http;
pub mod install;
pub mod lsp_process;
pub mod models;
pub mod process_memory;
pub mod release;
pub mod service;
pub mod tar;

use std::future::Future;
use std::pin::Pin;

use futures_util::FutureExt as _;

pub use http::{ByteSource, HyperSrHttp, SrHttp, SrHttpResponse};
pub use lsp_process::{LspCommand, LspProcess};
pub use models::{ModelCatalog, ModelCatalogOptions};
pub use release::{SRPLS_VERSION, SrplsAsset, srpls_asset};
pub use service::{SrLanguageService, SrLanguageServiceOptions, SrLanguageSession};

/// Why something failed, in words a person reads (`Error.message` in the TypeScript): the text
/// reaches the window as a language's message or a call's error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrError(pub String);

impl SrError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for SrError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SrError {}

impl From<std::io::Error> for SrError {
    fn from(error: std::io::Error) -> Self {
        // A failure of the unpacker travels through the gzip reader as an I/O error.
        match error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<SrError>())
        {
            Some(inner) => inner.clone(),
            None => Self(error.to_string()),
        }
    }
}

impl From<String> for SrError {
    fn from(message: String) -> Self {
        Self(message)
    }
}

impl From<&str> for SrError {
    fn from(message: &str) -> Self {
        Self(message.to_string())
    }
}

/// What `AbortSignal.timeout` says when a request takes too long.
pub(crate) const TIMED_OUT: &str = "The operation was aborted due to timeout";

/// A JavaScript promise: the work runs to its end on the runtime whether or not anyone waits
/// for it, and everyone who does gets its result.
pub(crate) type Promise<T> = futures_util::future::Shared<Pin<Box<dyn Future<Output = T> + Send>>>;

pub(crate) fn promise<T>(
    runtime: &tokio::runtime::Handle,
    work: impl Future<Output = T> + Send + 'static,
) -> Promise<T>
where
    T: Clone + Send + Sync + 'static,
{
    let task = runtime.spawn(work);
    let waiting: Pin<Box<dyn Future<Output = T> + Send>> = Box::pin(async move {
        match task.await {
            Ok(value) => value,
            Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
            // The runtime is shutting down: whoever waits goes with it.
            Err(_) => std::future::pending().await,
        }
    });
    waiting.shared()
}

/// A promise that is already settled.
pub(crate) fn resolved<T: Clone + Send + Sync + 'static>(value: T) -> Promise<T> {
    let ready: Pin<Box<dyn Future<Output = T> + Send>> = Box::pin(std::future::ready(value));
    ready.shared()
}

/// Twelve hexadecimal digits for the name of a file or folder that is still being written
/// (`randomBytes(6).toString('hex')`).
pub(crate) fn staging_suffix() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}
