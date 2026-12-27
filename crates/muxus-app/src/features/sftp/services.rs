//! What the file browser shares across views and windows: the backend, the
//! app's notifications, listings by connection (React Query's `sftp-list`
//! cache), the file transfers under way (`state/file-transfers.ts`) and the
//! remote files opened with local programs (`state/local-copies.ts`).
//!
//! The app installs these once with [`init`]; every view reads them through
//! [`services`].

use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use muxus_core::api::SftpListResponse;
use muxus_session::{ApiError, Backend};
use muxus_ssh::sftp::CancelSignal;
use muxus_ui::gpui_kit::{App, AppContext, Context, Entity, Global, SharedString};
use muxus_ui::theme::Status;

use super::transfer::TransferProgressState;

/// Shows a notification (`showToast`): severity, message and optional details.
pub type Notify = Rc<dyn Fn(Status, SharedString, Option<SharedString>, &mut App)>;

/// The shared services, a GPUI global.
#[derive(Clone)]
pub struct SftpServices {
    pub backend: Backend,
    pub notify: Notify,
    pub listings: Entity<SftpListings>,
    /// The file transfers under way, which outlive the file browser they were started in.
    /// Files dropped onto a terminal are among them.
    pub transfers: Entity<super::file_transfers::FileTransfers>,
    pub local_copies: Entity<super::local_copies::LocalCopies>,
    /// Whose files the second side of the file browser shows: the window's, whatever tab
    /// is in front.
    pub side: Entity<super::file_side::FileSideStore>,
    /// What downloads that stopped early received, so that the next download of the file
    /// asks only for the rest.
    pub downloads: super::download::SharedInterruptedDownloads,
}

impl Global for SftpServices {}

/// Install the services for the whole app. Call once, after `muxus_ui::init`. The editors
/// learn to show a file as itself with it.
pub fn init(backend: Backend, notify: Notify, cx: &mut App) {
    super::preview_tab::register_preview_tabs(cx);
    let listings = cx.new(|_| SftpListings::default());
    let transfers = cx.new(|_| super::file_transfers::FileTransfers::default());
    let local_copies = cx.new(|_| super::local_copies::LocalCopies::default());
    let side = cx.new(|_| super::file_side::FileSideStore::default());
    cx.set_global(SftpServices {
        backend,
        notify,
        listings,
        transfers,
        local_copies,
        side,
        downloads: Default::default(),
    });
}

/// The installed services.
pub fn services(cx: &App) -> SftpServices {
    cx.global::<SftpServices>().clone()
}

/// `showToast`.
pub fn notify(status: Status, message: impl Into<SharedString>, cx: &mut App) {
    let notify = cx.global::<SftpServices>().notify.clone();
    notify(status, message.into(), None, cx);
}

/// `showToast` with details, such as the items a download skipped.
pub fn notify_with_details(
    status: Status,
    message: impl Into<SharedString>,
    details: Option<String>,
    cx: &mut App,
) {
    let notify = cx.global::<SftpServices>().notify.clone();
    notify(status, message.into(), details.map(Into::into), cx);
}

/// `errorDetails`: the status and body of a failed call, when they say more
/// than the message.
pub fn error_details(error: &ApiError) -> Option<String> {
    let mut parts = Vec::new();
    if error.status > 0 {
        parts.push(format!("HTTP {}", error.status));
    }
    if let Ok(body) = serde_json::to_string_pretty(&error.body()) {
        parts.push(body);
    }
    let text = parts.join("\n");
    (!text.is_empty() && text != error.message).then_some(text)
}

/// `showErrorToast`.
pub fn notify_error(error: &ApiError, cx: &mut App) {
    let notify = cx.global::<SftpServices>().notify.clone();
    notify(
        Status::Error,
        error.message.clone().into(),
        error_details(error).map(Into::into),
        cx,
    );
}

/// How long a listing counts as fresh (the client's `staleTime`).
pub const LISTING_STALE_AFTER: Duration = Duration::from_secs(15);

/// One fetched listing.
#[derive(Clone, Debug)]
pub struct CachedListing {
    pub response: SftpListResponse,
    pub fetched_at: Instant,
    /// The connection's refresh generation it was fetched in.
    pub generation: u64,
}

/// Listings by connection and requested path, and a refresh counter per
/// connection: `refresh` (`invalidateQueries(['sftp-list', connId])`) makes
/// every browser of the connection fetch again.
#[derive(Default)]
pub struct SftpListings {
    cache: HashMap<(String, String), CachedListing>,
    generations: HashMap<String, u64>,
}

impl SftpListings {
    pub fn generation(&self, conn_id: &str) -> u64 {
        self.generations.get(conn_id).copied().unwrap_or(0)
    }

    pub fn get(&self, conn_id: &str, path: &str) -> Option<&CachedListing> {
        self.cache.get(&(conn_id.to_string(), path.to_string()))
    }

    /// Cached, from this generation and younger than the stale time.
    pub fn is_fresh(&self, conn_id: &str, path: &str) -> bool {
        self.get(conn_id, path).is_some_and(|listing| {
            listing.generation == self.generation(conn_id)
                && listing.fetched_at.elapsed() < LISTING_STALE_AFTER
        })
    }

    pub fn store(
        &mut self,
        conn_id: &str,
        path: &str,
        response: SftpListResponse,
        generation: u64,
    ) {
        self.cache.insert(
            (conn_id.to_string(), path.to_string()),
            CachedListing {
                response,
                fetched_at: Instant::now(),
                generation,
            },
        );
    }

    /// Re-read every listing of the connection.
    pub fn refresh(&mut self, conn_id: &str, cx: &mut Context<Self>) {
        *self.generations.entry(conn_id.to_string()).or_default() += 1;
        cx.notify();
    }

    /// Forget a connection that closed.
    pub fn forget(&mut self, conn_id: &str) {
        self.cache.retain(|(conn, _), _| conn != conn_id);
    }
}

/// Files dropped onto an SSH terminal, on their way to the session's host
/// (`TerminalUpload`).
#[derive(Clone, Debug)]
pub struct TerminalUpload {
    /// Distinguishes uploads so a finished one clears only itself.
    pub id: u64,
    pub conn_id: String,
    /// The tab's title, to say where the files go.
    pub host: Option<String>,
    pub transfer: TransferProgressState,
    pub cancel: CancelSignal,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_name_the_status_and_body() {
        let error = ApiError::new(404, "connection not found");
        let details = error_details(&error).unwrap();
        assert!(details.starts_with("HTTP 404\n{"));
        assert!(details.contains("\"message\": \"connection not found\""));
    }
}
