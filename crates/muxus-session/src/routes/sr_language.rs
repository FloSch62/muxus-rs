//! Nokia SR config files: `server/src/routes/sr-language.ts` (what the settings show of the SR
//! language servers, and the models to remove) and `server/src/ws/sr-language-socket.ts` (one
//! socket per window, which carries its open files to the srpls language servers and their
//! answers back).

use std::sync::LazyLock;

use muxus_core::sr_language::{
    SrLanguageClientMessage, SrLanguageId, SrLanguageServerMessage, SrLanguageStatus,
};
use muxus_core::validate::Validate;
use regex::Regex;

use crate::Backend;
use crate::error::{ApiError, ApiResult};

/// A release, as the route takes it in its path.
static RELEASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[0-9]+\.[0-9]+(?:\.R?[0-9]+)?$").expect("a valid pattern"));

/// One window's connection to the SR language servers: the `/ws/sr-language` socket.
///
/// The window names its documents itself (`doc`); the backend gives srpls names of its own,
/// so two windows never see each other's files. On opening, the handle first receives the
/// `server` state of both languages. Dropping the handle, or [`SrLanguageSessionHandle::close`],
/// closes the window's documents as a closed socket did; a language server with no document
/// left stops after its idle time.
pub struct SrLanguageSessionHandle {
    input: async_channel::Sender<SrLanguageClientMessage>,
    /// What the backend tells the window, in order. Closed once the session is.
    pub events: async_channel::Receiver<SrLanguageServerMessage>,
}

impl std::fmt::Debug for SrLanguageSessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SrLanguageSessionHandle")
            .field("open", &!self.input.is_closed())
            .finish_non_exhaustive()
    }
}

impl SrLanguageSessionHandle {
    /// Send a message. Never blocks and can be called from any thread. A message past the
    /// socket's limits is dropped, as the socket dropped frames that failed its schema.
    pub fn send(&self, message: SrLanguageClientMessage) {
        let mut message = message;
        match message.validate() {
            Ok(()) => {
                let _ = self.input.try_send(message);
            }
            Err(error) => tracing::debug!(%error, "dropped an invalid SR language message"),
        }
    }

    /// What the backend tells the window (the same channel as the `events` field).
    pub fn events(&self) -> &async_channel::Receiver<SrLanguageServerMessage> {
        &self.events
    }

    /// The next message; `None` once the session is closed.
    pub async fn next_event(&self) -> Option<SrLanguageServerMessage> {
        self.events.recv().await.ok()
    }

    /// The next message if one is waiting.
    pub fn try_next_event(&self) -> Option<SrLanguageServerMessage> {
        self.events.try_recv().ok()
    }

    /// Close the session: the window's documents are closed. Messages sent before are still
    /// handled.
    pub fn close(&self) {
        self.input.close();
    }
}

impl Drop for SrLanguageSessionHandle {
    fn drop(&mut self) {
        self.close();
    }
}

impl Backend {
    /// Open a window's connection to the SR language servers (`/ws/sr-language`). Can be called
    /// from any thread; nothing is started or downloaded by it.
    pub fn open_sr_language_session(&self) -> SrLanguageSessionHandle {
        let (input, messages) = async_channel::unbounded::<SrLanguageClientMessage>();
        let (told, events) = async_channel::unbounded();
        let handle = SrLanguageSessionHandle { input, events };
        if self.is_closed() {
            // A backend that has shut down: the socket closes at once.
            handle.close();
            return handle;
        }
        let session = self.shared.sr_language.open_session(move |message| {
            let _ = told.try_send(message);
        });
        // The window's messages are handled one after the other on the backend runtime. When
        // the handle goes, or the runtime does, the session goes with this task.
        self.shared.runtime.spawn(async move {
            while let Ok(message) = messages.recv().await {
                session.handle(message);
            }
            session.close();
        });
        handle
    }

    /// The srpls program and the YANG models on this computer, for the settings
    /// (`GET /api/sr-language`).
    pub fn sr_language_status(
        &self,
    ) -> impl Future<Output = ApiResult<SrLanguageStatus>> + Send + 'static {
        self.run(|shared| async move { Ok(shared.sr_language.status().await) })
    }

    /// Remove the models of one release (`DELETE /api/sr-language/models/:language/:version`).
    /// `language` and `version` are the route's path parameters: anything but a language and a
    /// release is a 400 (`invalid release`), a release with no models here a 404
    /// (`no such models`).
    pub fn sr_language_remove_models(
        &self,
        language: &str,
        version: &str,
    ) -> impl Future<Output = ApiResult<()>> + Send + 'static {
        let parsed = SrLanguageId::parse(language)
            .filter(|_| RELEASE.is_match(version))
            .map(|language| (language, version.to_string()));
        self.run(|shared| async move {
            let Some((language, version)) = parsed else {
                return Err(ApiError::bad_request("invalid release"));
            };
            let removed = shared
                .sr_language
                .remove_models(language, &version)
                .await
                .map_err(|error| ApiError::internal(error.0))?;
            if !removed {
                return Err(ApiError::not_found("no such models"));
            }
            Ok(())
        })
    }
}
