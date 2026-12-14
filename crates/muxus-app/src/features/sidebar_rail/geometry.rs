//! `components/sidebar/flow-geometry.ts` and the carve of `RailItem.tsx`.
//!
//! The rail item, the connector and the card each draw part of one outline, so the
//! numbers they share live here. The card is a sheet like every pane, so its own
//! numbers are the theme's.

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
/// Space above the first item and below the last: the card's own inset, so the
/// rail's items start and end level with the card.
pub const RAIL_PADDING_TOP: f32 = CARD_INSET;
pub const RAIL_PADDING_BOTTOM: f32 = CARD_INSET;
/// Radius of the concave corners where the connector meets the card.
pub const CONNECTOR_FILLET: f32 = sheet::FILLET;
/// Distance from the window edge to an item, unpinned and pinned.
pub const RAIL_ITEM_INSET: f32 = 7.;
pub const RAIL_ITEM_INSET_PINNED: f32 = 6.;
/// The space an unpinned item leaves toward the panel.
pub const RAIL_ITEM_TRAILING: f32 = 5.;

/// Where the carved label's surface starts: past the neck that bends it out of the rail.
pub const CARVE_NECK: f32 = 18.;
/// How far the label's surface stands out above and below the item's row.
pub const CARVE_OUTSET: f32 = 6.5;
/// Corner radius of the label's far end.
pub const CARVE_RADIUS: f32 = 12.;

/// The rail's width.
pub fn rail_width(pinned: bool) -> f32 {
    if pinned {
        RAIL_PINNED_WIDTH
    } else {
        RAIL_WIDTH
    }
}

/// Top of the item at `index`, from the top of the rail.
pub fn rail_item_top(index: usize) -> f32 {
    RAIL_PADDING_TOP + index as f32 * (RAIL_ITEM_SIZE + RAIL_ITEM_GAP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_stand_level_with_the_card_and_a_row_apart() {
        assert_eq!(rail_item_top(0), CARD_INSET);
        assert_eq!(rail_item_top(3), 6. + 3. * 42.);
        assert_eq!(rail_width(false), 48.);
        assert_eq!(rail_width(true), 196.);
    }
}
