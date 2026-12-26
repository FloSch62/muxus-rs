//! The file transfers under way (port of `client/src/state/file-transfers.ts`).
//!
//! A transfer belongs to the window and not to the file browser it was started in, so it goes
//! on while another tab's files are on show, and whatever shows its slot next finds it again.
//! [`FileTransfers`] holds the rules; [`start_file_transfer`] runs them in the app, where a
//! transfer also holds on to the connections it uses.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ui::gpui_kit::{App, Entity, Task};

use super::services::services;
use super::transfer::{StopReason, TransferPhase, TransferProgressState, TransferStop};

/// A file transfer under way.
#[derive(Clone, Debug)]
pub struct FileTransfer {
    /// Distinguishes transfers so a finished one clears only itself.
    pub id: u64,
    /// Where it shows: [`pane_slot`] or [`terminal_slot`].
    pub slot: String,
    /// The far end's name, to say where the files go.
    pub host: Option<String>,
    pub state: TransferProgressState,
    stop: TransferStop,
}

impl FileTransfer {
    /// A transfer that brings its own id and stop, as files dropped onto a terminal do.
    pub fn new(
        id: u64,
        slot: String,
        host: Option<String>,
        state: TransferProgressState,
        stop: TransferStop,
    ) -> Self {
        Self {
            id,
            slot,
            host,
            state,
            stop,
        }
    }

    /// Stopped by Cancel with [`StopReason::Cancelled`], by a lost connection with
    /// [`StopReason::ConnectionLost`].
    pub fn stop(&self) -> &TransferStop {
        &self.stop
    }

    /// A finished transfer only lingers on screen.
    pub fn busy(&self) -> bool {
        self.state.phase != TransferPhase::Complete
    }
}

/// Which pane of the file browser a transfer belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaneSide {
    /// The pane that shows a session's files.
    Session,
    /// The second side beside it.
    Beside,
}

/// The slot of what a pane of the file browser transfers. Panes come and go with the tab in
/// front, and the next one on the same files takes the slot over.
pub fn pane_slot(conn_id: &str, side: PaneSide) -> String {
    match side {
        PaneSide::Session => format!("session:{conn_id}"),
        PaneSide::Beside => format!("beside:{conn_id}"),
    }
}

/// The slot of files dropped onto a terminal, which every file browser of its connection
/// shows.
pub fn terminal_slot(conn_id: &str) -> String {
    format!("terminal:{conn_id}")
}

/// The connections a transfer holds on to: each one once, and not this computer, whose files
/// need no connection.
pub fn connections_to_hold<'a>(conn_ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut held: Vec<String> = Vec::new();
    for conn_id in conn_ids {
        if conn_id != LOCAL_FILES_CONNECTION && !held.iter().any(|held| held == conn_id) {
            held.push(conn_id.to_string());
        }
    }
    held
}

/// `useFileTransfersStore`: at most one transfer per slot, and how many file browsers on
/// screen show each slot.
#[derive(Default)]
pub struct FileTransfers {
    /// In the order they took their slots.
    transfers: Vec<FileTransfer>,
    shown: HashMap<String, usize>,
    last_id: u64,
}

impl FileTransfers {
    pub fn get(&self, slot: &str) -> Option<&FileTransfer> {
        self.transfers.iter().find(|transfer| transfer.slot == slot)
    }

    fn get_mut(&mut self, slot: &str, id: u64) -> Option<&mut FileTransfer> {
        self.transfers
            .iter_mut()
            .find(|transfer| transfer.slot == slot && transfer.id == id)
    }

    /// Whether the slot has a transfer that is not over yet.
    pub fn busy(&self, slot: &str) -> bool {
        self.get(slot).is_some_and(FileTransfer::busy)
    }

    pub fn is_empty(&self) -> bool {
        self.transfers.is_empty()
    }

    /// Starts a transfer in `slot`, which it takes over from one that only lingers there.
    pub fn start(
        &mut self,
        slot: &str,
        first: TransferProgressState,
        host: Option<String>,
    ) -> FileTransfer {
        self.last_id += 1;
        let transfer = FileTransfer {
            id: self.last_id,
            slot: slot.to_string(),
            host,
            state: first,
            stop: TransferStop::new(),
        };
        self.show(transfer.clone());
        transfer
    }

    /// Shows `transfer` in its slot, in place of what was there.
    pub fn show(&mut self, transfer: FileTransfer) {
        let shown = self
            .transfers
            .iter_mut()
            .find(|shown| shown.slot == transfer.slot);
        match shown {
            Some(shown) => *shown = transfer,
            None => self.transfers.push(transfer),
        }
    }

    /// Shows how far the transfer `id` is. Once it is stopping, that stays on screen until it
    /// has stopped, and a slot shows one transfer: what took it over is not written over.
    /// Says whether anything changed.
    pub fn progress(&mut self, slot: &str, id: u64, state: TransferProgressState) -> bool {
        match self.get_mut(slot, id) {
            Some(transfer) if !transfer.stop.is_stopped() => {
                transfer.state = state;
                true
            }
            _ => false,
        }
    }

    /// The bar's Cancel: shows the transfer as stopping and stops it.
    pub fn cancel(&mut self, slot: &str, id: u64) -> bool {
        match self.get_mut(slot, id) {
            Some(transfer) if !transfer.stop.is_stopped() => {
                transfer.state.phase = TransferPhase::Cancelling;
                transfer.state.bytes_per_second = 0.;
                transfer.stop.stop(StopReason::Cancelled);
                true
            }
            _ => false,
        }
    }

    /// Clears the slot if its transfer is still `id`.
    pub fn clear(&mut self, slot: &str, id: u64) -> bool {
        let before = self.transfers.len();
        self.transfers
            .retain(|transfer| !(transfer.slot == slot && transfer.id == id));
        self.transfers.len() != before
    }

    /// A file browser that shows the slot came on screen.
    pub fn attach(&mut self, slot: &str) {
        *self.shown.entry(slot.to_string()).or_default() += 1;
    }

    /// It went away again.
    pub fn detach(&mut self, slot: &str) {
        if let Some(count) = self.shown.get_mut(slot) {
            *count -= 1;
            if *count == 0 {
                self.shown.remove(slot);
            }
        }
    }

    /// File browsers on screen that show the slot.
    pub fn shown(&self, slot: &str) -> usize {
        self.shown.get(slot).copied().unwrap_or(0)
    }

    /// The transfers no file browser on screen shows: a corner of the window shows them.
    pub fn unseen(&self) -> impl Iterator<Item = &FileTransfer> {
        self.transfers
            .iter()
            .filter(|transfer| self.shown(&transfer.slot) == 0)
    }
}

/// How long a finished transfer stays on screen as complete.
pub const SETTLE: Duration = Duration::from_millis(1_200);

/// A transfer as the code carrying it out holds it (`FileTransferRun`).
pub struct FileTransferRun {
    id: u64,
    slot: String,
    stop: TransferStop,
    store: Entity<FileTransfers>,
    /// What holds its connections, and stops it when one of them is lost.
    holds: RefCell<Vec<Task<()>>>,
}

impl FileTransferRun {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// Stopped with [`StopReason::Cancelled`] by Cancel, with [`StopReason::ConnectionLost`]
    /// when a connection goes.
    pub fn stop(&self) -> &TransferStop {
        &self.stop
    }

    /// Shows how far it is.
    pub fn show(&self, progress: TransferProgressState, cx: &mut App) {
        let (slot, id) = (self.slot.clone(), self.id);
        self.store.update(cx, |transfers, cx| {
            if transfers.progress(&slot, id, progress) {
                cx.notify();
            }
        });
    }

    /// It is over. Finished, it stays on screen for a moment as complete.
    pub fn end(&self, finished: bool, cx: &mut App) {
        self.holds.borrow_mut().clear();
        let (id, slot, store) = (self.id, self.slot.clone(), self.store.clone());
        let clear = move |cx: &mut App| {
            store.update(cx, |transfers, cx| {
                if transfers.clear(&slot, id) {
                    cx.notify();
                }
            });
        };
        if !finished {
            clear(cx);
            return;
        }
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SETTLE).await;
            cx.update(clear);
        })
        .detach();
    }
}

/// Starts a transfer in `slot` (`startFileTransfer`). Until it ends it holds on to the
/// connections it uses, so closing their tabs does not cut it short, and it stops when one of
/// them is lost.
pub fn start_file_transfer(
    slot: &str,
    first: TransferProgressState,
    host: Option<String>,
    conn_ids: &[&str],
    cx: &mut App,
) -> FileTransferRun {
    let services = services(cx);
    let store = services.transfers.clone();
    let transfer = store.update(cx, |transfers, cx| {
        cx.notify();
        transfers.start(slot, first, host)
    });
    let stop = transfer.stop.clone();
    let mut holds = Vec::new();
    for conn_id in connections_to_hold(conn_ids.iter().copied()) {
        match services.backend.hold_sftp_window(&conn_id) {
            Ok(lease) => {
                let stop = stop.clone();
                holds.push(cx.spawn(async move |_| {
                    lease.closed().await;
                    stop.stop(StopReason::ConnectionLost);
                }));
            }
            // Gone already.
            Err(_) => stop.stop(StopReason::ConnectionLost),
        }
    }
    FileTransferRun {
        id: transfer.id,
        slot: transfer.slot,
        stop,
        store,
        holds: RefCell::new(holds),
    }
}

/// The bar's Cancel for the transfer `id` in `slot`.
pub fn cancel_file_transfer(slot: &str, id: u64, cx: &mut App) {
    let store = services(cx).transfers;
    store.update(cx, |transfers, cx| {
        if transfers.cancel(slot, id) {
            cx.notify();
        }
    });
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/file-transfers.test.ts. Holding the connections and the
    //! moment a finished transfer lingers are the app's, in [`start_file_transfer`].

    use super::super::transfer::TransferDirection;
    use super::*;

    fn slot() -> String {
        pane_slot("conn-1", PaneSide::Session)
    }

    fn progress(
        name: &str,
        loaded: u64,
        speed: f64,
        phase: TransferPhase,
    ) -> TransferProgressState {
        TransferProgressState {
            direction: TransferDirection::Upload,
            name: name.into(),
            loaded,
            total: Some(100),
            bytes_per_second: speed,
            phase,
            file_index: None,
            file_count: None,
        }
    }

    fn first(name: &str) -> TransferProgressState {
        progress(name, 0, 0., TransferPhase::Preparing)
    }

    #[test]
    fn tells_a_sessions_pane_the_second_side_and_a_terminals_drops_apart() {
        let slots = [
            pane_slot("conn-1", PaneSide::Session),
            pane_slot("conn-1", PaneSide::Beside),
            terminal_slot("conn-1"),
        ];
        assert_eq!(
            slots,
            ["session:conn-1", "beside:conn-1", "terminal:conn-1"]
        );
        assert_ne!(pane_slot("conn-2", PaneSide::Session), slots[0]);
    }

    #[test]
    fn counts_the_file_browsers_showing_a_slot() {
        let mut transfers = FileTransfers::default();
        transfers.attach(&slot());
        transfers.attach(&slot());
        assert_eq!(transfers.shown(&slot()), 2);
        transfers.detach(&slot());
        assert_eq!(transfers.shown(&slot()), 1);
        transfers.detach(&slot());
        assert_eq!(transfers.shown(&slot()), 0);
        assert!(transfers.shown.is_empty());
        // One that was never there takes nothing away.
        transfers.detach(&slot());
        assert!(transfers.shown.is_empty());
    }

    #[test]
    fn shows_a_transfer_with_no_file_browser_there_to_show_it_until_it_ends() {
        let mut transfers = FileTransfers::default();
        let run = transfers.start(&slot(), first("a.bin"), Some("web-01".into()));
        // No pane is on screen: the transfer is the window's.
        assert_eq!(transfers.unseen().count(), 1);
        let shown = transfers.get(&slot()).unwrap();
        assert_eq!(
            (
                shown.state.name.as_str(),
                shown.state.phase,
                shown.host.as_deref()
            ),
            ("a.bin", TransferPhase::Preparing, Some("web-01"))
        );

        transfers.progress(
            &slot(),
            run.id,
            progress("a.bin", 40, 10., TransferPhase::Transferring),
        );
        let shown = transfers.get(&slot()).unwrap();
        assert_eq!(
            (shown.state.loaded, shown.state.phase, shown.host.as_deref()),
            (40, TransferPhase::Transferring, Some("web-01"))
        );
        assert!(!run.stop().is_stopped());
        assert!(transfers.busy(&slot()));

        transfers.progress(
            &slot(),
            run.id,
            progress("a.bin", 100, 0., TransferPhase::Complete),
        );
        // Finished, it stays for a moment as complete, and the slot is free for the next.
        assert_eq!(
            transfers.get(&slot()).unwrap().state.phase,
            TransferPhase::Complete
        );
        assert!(!transfers.busy(&slot()));
        transfers.clear(&slot(), run.id);
        assert!(transfers.is_empty());
    }

    #[test]
    fn is_shown_by_the_file_browser_on_its_slot_instead_of_the_corner() {
        let mut transfers = FileTransfers::default();
        transfers.start(&slot(), first("a.bin"), None);
        transfers.start(&terminal_slot("conn-1"), first("b.bin"), None);
        transfers.attach(&slot());
        let unseen: Vec<&str> = transfers
            .unseen()
            .map(|transfer| transfer.slot.as_str())
            .collect();
        assert_eq!(unseen, ["terminal:conn-1"]);
        transfers.detach(&slot());
        assert_eq!(transfers.unseen().count(), 2);
    }

    #[test]
    fn holds_on_to_each_connection_it_uses_but_not_to_this_computer() {
        assert_eq!(
            connections_to_hold(["conn-1", "conn-2", "conn-1", LOCAL_FILES_CONNECTION]),
            ["conn-1", "conn-2"]
        );
    }

    #[test]
    fn stops_when_a_connection_it_uses_is_lost_and_says_which_way_it_stopped() {
        let mut transfers = FileTransfers::default();
        let run = transfers.start(&slot(), first("a.bin"), None);
        run.stop().stop(StopReason::ConnectionLost);
        assert_eq!(
            transfers.get(&slot()).unwrap().stop().reason(),
            Some(StopReason::ConnectionLost)
        );
    }

    #[test]
    fn is_cancelled_from_wherever_it_shows_and_reads_as_cancelling_until_it_has_stopped() {
        let mut transfers = FileTransfers::default();
        let run = transfers.start(&slot(), first("a.bin"), None);
        transfers.progress(
            &slot(),
            run.id,
            progress("a.bin", 40, 10., TransferPhase::Transferring),
        );

        assert!(transfers.cancel(&slot(), run.id));
        assert_eq!(run.stop().reason(), Some(StopReason::Cancelled));
        let shown = &transfers.get(&slot()).unwrap().state;
        assert_eq!(
            (shown.phase, shown.bytes_per_second, shown.loaded),
            (TransferPhase::Cancelling, 0., 40)
        );

        // Progress still on its way does not bring the bar back.
        assert!(!transfers.progress(
            &slot(),
            run.id,
            progress("a.bin", 60, 10., TransferPhase::Transferring),
        ));
        let shown = &transfers.get(&slot()).unwrap().state;
        assert_eq!((shown.phase, shown.loaded), (TransferPhase::Cancelling, 40));

        // A connection lost after Cancel does not change why it stopped.
        run.stop().stop(StopReason::ConnectionLost);
        assert_eq!(run.stop().reason(), Some(StopReason::Cancelled));
        transfers.clear(&slot(), run.id);
        assert!(transfers.is_empty());
    }

    #[test]
    fn leaves_the_slot_to_the_transfer_that_took_it_over() {
        let mut transfers = FileTransfers::default();
        let first_run = transfers.start(
            &slot(),
            progress("first.bin", 100, 0., TransferPhase::Complete),
            None,
        );
        // The first only lingers as complete when the next one starts.
        let second = transfers.start(&slot(), first("second.bin"), None);
        assert!(!transfers.progress(
            &slot(),
            first_run.id,
            progress("first.bin", 100, 0., TransferPhase::Complete),
        ));
        assert!(!transfers.clear(&slot(), first_run.id));
        let shown = &transfers.get(&slot()).unwrap().state;
        assert_eq!(
            (shown.name.as_str(), shown.phase),
            ("second.bin", TransferPhase::Preparing)
        );

        // Neither does a Cancel of the one that is gone reach the one on show.
        assert!(!transfers.cancel(&slot(), first_run.id));
        assert!(!second.stop().is_stopped());
        transfers.clear(&slot(), second.id);
        assert!(transfers.is_empty());
    }

    #[test]
    fn runs_one_transfer_per_slot_each_slot_by_itself() {
        let mut transfers = FileTransfers::default();
        let beside = pane_slot("conn-1", PaneSide::Beside);
        let one = transfers.start(&slot(), first("one.bin"), None);
        let two = transfers.start(&beside, first("two.bin"), None);
        transfers.cancel(&slot(), one.id);
        assert!(one.stop().is_stopped());
        assert!(!two.stop().is_stopped());
        transfers.clear(&slot(), one.id);
        let left: Vec<&str> = transfers
            .unseen()
            .map(|transfer| transfer.slot.as_str())
            .collect();
        assert_eq!(left, [beside.as_str()]);
    }
}
