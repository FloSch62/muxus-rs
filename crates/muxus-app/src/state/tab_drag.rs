//! Where on a tab a drop tiles: the pure part of `client/src/tab-drag.ts`.

/// The part of a tab, in its middle, where a drop tiles the two. Either side of it changes
/// the order.
pub const TILE_ZONE: f64 = 1.0 / 3.0;

/// Whether `x` is in the middle third of a tab that starts at `left` and is `width` wide.
pub fn in_tile_zone(x: f64, left: f64, width: f64) -> bool {
    (x - left - width / 2.0).abs() < (width * TILE_ZONE) / 2.0
}

/// The tab a drag started with (`activeTabTransfer`). `group` is set where the label of a
/// group is dragged, which takes every tab of the group along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabDragSource {
    pub tab_id: String,
    pub transfer_id: String,
    pub group: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    // tests/unit/client/tab-drag.test.ts: where on a tab a drop tiles

    #[test]
    fn is_its_middle_third() {
        assert!(in_tile_zone(151.0, 100.0, 150.0));
        assert!(in_tile_zone(175.0, 100.0, 150.0));
        assert!(in_tile_zone(199.0, 100.0, 150.0));
    }

    #[test]
    fn leaves_the_outer_thirds_to_the_order_of_the_tabs() {
        assert!(!in_tile_zone(101.0, 100.0, 150.0));
        assert!(!in_tile_zone(149.0, 100.0, 150.0));
        assert!(!in_tile_zone(201.0, 100.0, 150.0));
        assert!(!in_tile_zone(249.0, 100.0, 150.0));
    }
}
