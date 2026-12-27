//! tests/unit/client/sidebar-rail-height.test.ts

use crate::state::flow_geometry::{rail_height, rail_items_over};

// describe: items a short sidebar rail leaves out

#[test]
fn is_none_while_all_of_them_fit_to_the_pixel() {
    assert_eq!(rail_items_over(rail_height(11), 11), 0);
    assert_eq!(rail_items_over(900., 11), 0);
    assert_eq!(rail_items_over(f32::INFINITY, 11), 0);
}

#[test]
fn is_as_many_as_it_takes_for_the_rest_to_fit_and_no_more() {
    let full = rail_height(11) as usize;
    for height in 100..full {
        let height = height as f32;
        let over = rail_items_over(height, 11);
        assert!(rail_height(11 - over) <= height, "{height}");
        assert!(rail_height(11 - over + 1) > height, "{height}");
    }
}
