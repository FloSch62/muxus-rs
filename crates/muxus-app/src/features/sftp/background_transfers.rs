//! Progress of the transfers no file browser on screen shows (port of
//! `client/src/components/BackgroundTransferProgress.tsx`): one whose tab is not in front or
//! was closed, and files dropped onto a terminal. They are in the corner where uploads of
//! locally opened files show. A file browser on the same files reports the transfer itself.
//!
//! [`corner`] says what is there; [`BackgroundTransferProgress`] is the view the window
//! mounts once, over everything else.

use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, Styled, Subscription, Window, div, px,
};
use muxus_ui::theme::{ActiveTheme, fonts};
use muxus_ui::widgets::button::elevation;

use super::file_transfers::{FileTransfer, FileTransfers, cancel_file_transfer};
use super::services::{SftpServices, services};
use super::transfer::TransferProgress;

/// From the window's left edge, and from its bottom.
pub const INSET: f32 = 16.;
/// From the window's bottom while the card of a local copy being uploaded back sits there.
pub const ABOVE_LOCAL_COPY: f32 = 104.;
pub const WIDTH: f32 = 360.;
/// Between two cards (`spacing={1}`).
const GAP: f32 = 8.;

/// What the corner of the window shows.
#[derive(Clone, Debug)]
pub struct Corner {
    /// From the window's bottom.
    pub bottom: f32,
    pub transfers: Vec<FileTransfer>,
}

/// The transfers no file browser on screen shows, and where their cards sit. `None` while
/// there are none.
pub fn corner(transfers: &FileTransfers, beside_local_copy: bool) -> Option<Corner> {
    let unseen: Vec<FileTransfer> = transfers.unseen().cloned().collect();
    (!unseen.is_empty()).then_some(Corner {
        bottom: if beside_local_copy {
            ABOVE_LOCAL_COPY
        } else {
            INSET
        },
        transfers: unseen,
    })
}

/// The cards, placed in the bottom left corner of what they are drawn in. Nothing without
/// transfers to show, and in a window without the backend.
pub fn background_transfer_cards(cx: &App) -> Option<AnyElement> {
    let services = cx.try_global::<SftpServices>()?;
    let corner = corner(
        services.transfers.read(cx),
        services.local_copies.read(cx).upload.is_some(),
    )?;
    let theme = *cx.theme();
    let p = theme.palette;
    let mut stack = div()
        .id("background-transfers")
        .w(px(WIDTH))
        .flex()
        .flex_col()
        .gap(px(GAP))
        .font_family(fonts::UI)
        .text_color(p.text.primary)
        // Presses stay on the cards instead of reaching what is below.
        .occlude();
    for transfer in corner.transfers {
        let (slot, id) = (transfer.slot.clone(), transfer.id);
        let mut bar = TransferProgress::new(
            SharedString::from(format!("background-transfer-{}", transfer.slot)),
            transfer.state.clone(),
        )
        .borderless()
        .on_cancel(move |_, _, cx| cancel_file_transfer(&slot, id, cx));
        if let Some(host) = &transfer.host {
            bar = bar.host(host.clone());
        }
        stack = stack.child(
            div()
                .rounded(px(theme.radius * 1.5))
                .bg(p.background_paper)
                .shadow(elevation(6, &theme))
                .child(bar),
        );
    }
    // As wide as its cards, and never wider than there is room (`calc(100vw - 32px)`).
    Some(
        div()
            .absolute()
            .left(px(INSET))
            .right(px(INSET))
            .bottom(px(corner.bottom))
            .flex()
            .child(stack)
            .into_any_element(),
    )
}

/// The view of the cards: it draws itself again as transfers move on.
pub struct BackgroundTransferProgress {
    _subscriptions: Vec<Subscription>,
}

impl BackgroundTransferProgress {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let SftpServices {
            transfers,
            local_copies,
            ..
        } = services(cx);
        Self {
            _subscriptions: vec![
                cx.observe(&transfers, |_, _, cx| cx.notify()),
                cx.observe(&local_copies, |_, _, cx| cx.notify()),
            ],
        }
    }
}

impl Render for BackgroundTransferProgress {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Over all of what it is drawn in, so the cards sit in that corner. Only the cards
        // take presses.
        div()
            .absolute()
            .inset_0()
            .children(background_transfer_cards(cx))
    }
}

/// The view, for the window to draw over its content (`<BackgroundTransferProgress />`).
pub fn background_transfer_progress(cx: &mut App) -> Entity<BackgroundTransferProgress> {
    cx.new(BackgroundTransferProgress::new)
}

#[cfg(test)]
mod tests {
    use super::super::file_transfers::{PaneSide, pane_slot, terminal_slot};
    use super::super::transfer::{TransferDirection, TransferProgressState};
    use super::*;

    fn upload(name: &str) -> TransferProgressState {
        TransferProgressState::starting(TransferDirection::Upload, name.to_string(), None)
    }

    #[test]
    fn shows_nothing_while_every_transfer_has_a_file_browser_on_screen() {
        let mut transfers = FileTransfers::default();
        assert!(corner(&transfers, false).is_none());
        let slot = pane_slot("conn-1", PaneSide::Session);
        transfers.attach(&slot);
        transfers.start(&slot, upload("a.txt"), None);
        assert!(corner(&transfers, false).is_none());
    }

    #[test]
    fn shows_the_transfer_of_a_tab_that_is_not_in_front_or_was_closed() {
        let mut transfers = FileTransfers::default();
        let slot = pane_slot("conn-1", PaneSide::Session);
        transfers.attach(&slot);
        transfers.start(&slot, upload("a.txt"), Some("web-01".into()));
        transfers.detach(&slot);
        let shown = corner(&transfers, false).unwrap();
        assert_eq!(shown.bottom, INSET);
        assert_eq!(shown.transfers.len(), 1);
        assert_eq!(shown.transfers[0].slot, slot);
        assert_eq!(shown.transfers[0].host.as_deref(), Some("web-01"));
        // The next file browser on these files reports it itself.
        transfers.attach(&slot);
        assert!(corner(&transfers, false).is_none());
    }

    #[test]
    fn shows_files_dropped_onto_a_terminal_beside_the_others() {
        let mut transfers = FileTransfers::default();
        transfers.start(
            &pane_slot("conn-1", PaneSide::Beside),
            upload("a.txt"),
            None,
        );
        transfers.start(&terminal_slot("conn-2"), upload("files"), None);
        let shown = corner(&transfers, false).unwrap();
        let slots: Vec<&str> = shown
            .transfers
            .iter()
            .map(|transfer| transfer.slot.as_str())
            .collect();
        assert_eq!(slots, ["beside:conn-1", "terminal:conn-2"]);
    }

    #[test]
    fn sits_above_the_card_of_a_local_copy_being_uploaded_back() {
        let mut transfers = FileTransfers::default();
        transfers.start(&terminal_slot("conn-1"), upload("files"), None);
        assert_eq!(corner(&transfers, true).unwrap().bottom, ABOVE_LOCAL_COPY);
    }
}
