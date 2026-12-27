//! Geometry of the sidebar rail and the card that grows out of it
//! (`client/src/components/sidebar/flow-geometry.ts`). The rail item, the connector and the
//! card each draw part of one outline, so the numbers they share live here rather than in
//! three files. The card is a sheet like every pane, so its own numbers are the theme's.

use muxus_ui::theme::sheet;

/// Rail width with icons only, and with its labels pinned open.
pub const RAIL_WIDTH: f32 = 48.;
pub const RAIL_PINNED_WIDTH: f32 = 196.;
/// A rail item is a square of this size; its row is as tall.
pub const RAIL_ITEM_SIZE: f32 = 36.;
pub const RAIL_ITEM_GAP: f32 = 6.;
/// Gap between the card and the window chrome around it.
pub const CARD_INSET: f32 = sheet::GAP;
pub const CARD_RADIUS: f32 = sheet::RADIUS;
/// Space above the first item and below the last: the card's own inset, so the rail's items
/// start and end level with the card. Joined to the card, the first item's top edge is the
/// card's, and the card gives up its corner there.
pub const RAIL_PADDING_TOP: f32 = CARD_INSET;
pub const RAIL_PADDING_BOTTOM: f32 = CARD_INSET;
/// Radius of the concave corners where the connector meets the card.
pub const CONNECTOR_FILLET: f32 = sheet::FILLET;
/// Distance from the window edge to an item, unpinned and pinned.
pub const RAIL_ITEM_INSET: f32 = 7.;
pub const RAIL_ITEM_INSET_PINNED: f32 = 6.;

/// `RAIL_MOTION`: how long the rail's items take to change (160ms, eased with
/// `cubic-bezier(0.4, 0, 0.2, 1)`).
pub const RAIL_MOTION_MS: u64 = 160;

/// The rail's width, with icons only or with its labels pinned open.
pub fn rail_width(pinned: bool) -> f32 {
    if pinned {
        RAIL_PINNED_WIDTH
    } else {
        RAIL_WIDTH
    }
}

/// Distance from the window edge to an item.
pub fn rail_item_inset(pinned: bool) -> f32 {
    if pinned {
        RAIL_ITEM_INSET_PINNED
    } else {
        RAIL_ITEM_INSET
    }
}

/// Height of a rail with this many items, the least space between its two groups included.
pub fn rail_height(items: usize) -> f32 {
    RAIL_PADDING_TOP
        + items as f32 * (RAIL_ITEM_SIZE + RAIL_ITEM_GAP)
        + RAIL_ITEM_GAP
        + RAIL_PADDING_BOTTOM
}

/// How many of a rail's items have to go for the rest to fit into `height`.
pub fn rail_items_over(height: f32, items: usize) -> usize {
    let over = ((rail_height(items) - height) / (RAIL_ITEM_SIZE + RAIL_ITEM_GAP)).ceil();
    // `Math.max(0, …)`; a rail that is not measured yet (an infinite height) leaves nothing out.
    if over > 0. { over as usize } else { 0 }
}

/// Top of the item at `index`, from the top of the rail.
pub fn rail_item_top(index: usize) -> f32 {
    RAIL_PADDING_TOP + index as f32 * (RAIL_ITEM_SIZE + RAIL_ITEM_GAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_are_the_clients() {
        assert_eq!((RAIL_WIDTH, RAIL_PINNED_WIDTH), (48., 196.));
        assert_eq!((RAIL_ITEM_SIZE, RAIL_ITEM_GAP), (36., 6.));
        assert_eq!((CARD_INSET, CARD_RADIUS, CONNECTOR_FILLET), (6., 10., 10.));
        assert_eq!((RAIL_ITEM_INSET, RAIL_ITEM_INSET_PINNED), (7., 6.));
        assert_eq!(rail_item_top(0), 6.);
        assert_eq!(rail_item_top(4), 174.);
        assert_eq!(rail_height(11), 480.);
    }
}
