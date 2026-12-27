//! The two outlines the sidebar's rail draws by hand, as paths: the label carved out of the
//! rail beside an item (`CarveHalf` of `client/src/components/sidebar/RailItem.tsx`) and the
//! connector that joins the chosen item to the panel's card (`FlowConnector` of
//! `client/src/layout/Sidebar.tsx`). The client builds each from fixed curved pieces and a
//! box that stretches; here each is one outline, filled and then stroked along the same line.
//!
//! All numbers are CSS pixels. The connector is laid out from the rail's top left corner for
//! a rail on the left; the carve from the top left corner of its item's button. A rail on the
//! right draws both mirrored.

use super::flow_geometry::{
    CONNECTOR_FILLET, RAIL_ITEM_SIZE, rail_item_inset, rail_item_top, rail_width,
};
use super::sidebar_rail::RailCarveEnd;

/// One step of an outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    /// A quadratic curve.
    Quad {
        ctrl: (f32, f32),
        to: (f32, f32),
    },
    /// A quarter of a circle whose two tangents meet at `corner`.
    Quarter {
        corner: (f32, f32),
        to: (f32, f32),
    },
}

impl Seg {
    /// Where the step ends.
    pub fn end(self) -> (f32, f32) {
        match self {
            Seg::Move(x, y) | Seg::Line(x, y) => (x, y),
            Seg::Quad { to, .. } | Seg::Quarter { to, .. } => to,
        }
    }

    fn map(self, map: impl Fn((f32, f32)) -> (f32, f32)) -> Seg {
        match self {
            Seg::Move(x, y) => {
                let (x, y) = map((x, y));
                Seg::Move(x, y)
            }
            Seg::Line(x, y) => {
                let (x, y) = map((x, y));
                Seg::Line(x, y)
            }
            Seg::Quad { ctrl, to } => Seg::Quad {
                ctrl: map(ctrl),
                to: map(to),
            },
            Seg::Quarter { corner, to } => Seg::Quarter {
                corner: map(corner),
                to: map(to),
            },
        }
    }
}

/// An outline: the line that is stroked, and how the shape it bounds is closed to be filled
/// (the steps that follow the line's end back to its start).
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub line: Vec<Seg>,
    pub closing: Vec<Seg>,
}

impl Outline {
    /// The shape to fill: the line, then its closing.
    pub fn shape(&self) -> Vec<Seg> {
        self.line.iter().chain(&self.closing).copied().collect()
    }

    fn map(&self, map: impl Fn((f32, f32)) -> (f32, f32) + Copy) -> Outline {
        Outline {
            line: self.line.iter().map(|seg| seg.map(map)).collect(),
            closing: self.closing.iter().map(|seg| seg.map(map)).collect(),
        }
    }

    /// The outline turned over about the horizontal line at `y` (`scaleY(-1)`).
    pub fn flipped(&self, y: f32) -> Outline {
        self.map(|(px, py)| (px, 2. * y - py))
    }

    /// The outline mirrored in a box `width` px wide (`scaleX(-1)`).
    pub fn mirrored(&self, width: f32) -> Outline {
        self.map(|(px, py)| (width - px, py))
    }
}

/// Where the label's surface starts: past the neck that bends it out of the rail.
pub const CARVE_NECK: f32 = 18.;
/// How far the label's surface stands out above and below the item's row.
pub const CARVE_OUTSET: f32 = 6.5;
/// Corner radius of the label's far end.
pub const CARVE_RADIUS: f32 = 12.;
/// How far the label's far edge lies past the end of the button.
pub const CARVE_END: f32 = 5.5;
/// The rail's edge, from the item's own: 4.5px past the item.
pub const CARVE_RAIL_EDGE: f32 = 4.5;
const HALF_ITEM: f32 = RAIL_ITEM_SIZE / 2.;

/// The upper half of the carved label's surface around a button `width` px wide, down to
/// the item's middle, where the lower half (the same drawing [`Outline::flipped`] about the
/// middle) takes over.
pub fn carve_half(end: RailCarveEnd, width: f32) -> Outline {
    let item = RAIL_ITEM_SIZE;
    let far = width + CARVE_END;
    // The shape reaches half a pixel past the middle, so the two halves leave no seam.
    let closing = vec![
        Seg::Line(far, HALF_ITEM + 0.5),
        Seg::Line(item, HALF_ITEM + 0.5),
    ];
    match end {
        // The rail's edge bends out around the label and runs on to its far end.
        RailCarveEnd::Shoulder => {
            let top = -CARVE_OUTSET + 0.5;
            let edge = item + CARVE_RAIL_EDGE;
            Outline {
                line: vec![
                    Seg::Move(edge, -CARVE_NECK),
                    Seg::Quad {
                        ctrl: (edge, top),
                        to: (item + CARVE_NECK, top),
                    },
                    Seg::Line(far - (CARVE_RADIUS - 0.5), top),
                    Seg::Quarter {
                        corner: (far, top),
                        to: (far, top + CARVE_RADIUS - 0.5),
                    },
                    Seg::Line(far, HALF_ITEM),
                ],
                closing: [closing, vec![Seg::Line(item, -CARVE_NECK)]].concat(),
            }
        }
        // From the end of the joined item's own edge, straight on; over the corner that item
        // would otherwise turn into the panel with.
        RailCarveEnd::Flat => {
            let top = -CARVE_OUTSET;
            Outline {
                line: vec![
                    Seg::Move(item - 5.5, top),
                    Seg::Line(far - (CARVE_RADIUS - 0.5), top),
                    Seg::Quarter {
                        corner: (far, top),
                        to: (far, top + CARVE_RADIUS - 0.5),
                    },
                    Seg::Line(far, HALF_ITEM),
                ],
                closing: [
                    closing,
                    vec![
                        Seg::Line(item, 4.5),
                        Seg::Line(item - 6., 4.5),
                        Seg::Line(item - 6., top),
                    ],
                ]
                .concat(),
            }
        }
        // Over the sheet's corner and the start of its top edge: the corner moves to the far
        // side of the label, where the sheet's top edge comes down into the label's far edge.
        RailCarveEnd::Open => Outline {
            line: vec![
                Seg::Move(far + CARVE_RADIUS, 0.5),
                Seg::Quarter {
                    corner: (far, 0.5),
                    to: (far, CARVE_RADIUS + 0.5),
                },
                Seg::Line(far, HALF_ITEM),
            ],
            closing: [
                closing,
                vec![Seg::Line(item, 0.), Seg::Line(far + CARVE_RADIUS, 0.)],
            ]
            .concat(),
        },
    }
}

/// The tab the open panel grows out of: the row of the item at `index` in the card's color,
/// joined to the card by two concave corners. The first item has only the lower one: it
/// stands at the card's top edge, which is its own.
pub fn connector(index: usize, pinned: bool) -> Outline {
    let fillet = CONNECTOR_FILLET;
    let top = rail_item_top(index);
    let bottom = top + RAIL_ITEM_SIZE;
    let left = rail_item_inset(pinned) + 0.5;
    // Half a pixel past the rail's edge, where the card's hairline is centered.
    let edge = rail_width(pinned) - 0.5;
    let past = edge + 2.;
    let neck = edge - fillet;
    // The item's own corners (`9px 0 0 9px`, along the middle of its hairline).
    let corner = 8.5;
    let mut line = if index == 0 {
        // Straight on into the card's top edge.
        vec![Seg::Move(past, top + 0.5)]
    } else {
        // Up into the card's side.
        vec![
            Seg::Move(edge, top + 0.5 - fillet),
            Seg::Quarter {
                corner: (edge, top + 0.5),
                to: (neck, top + 0.5),
            },
        ]
    };
    line.extend([
        Seg::Line(left + corner, top + 0.5),
        Seg::Quarter {
            corner: (left, top + 0.5),
            to: (left, top + 0.5 + corner),
        },
        Seg::Line(left, bottom - 0.5 - corner),
        Seg::Quarter {
            corner: (left, bottom - 0.5),
            to: (left + corner, bottom - 0.5),
        },
        Seg::Line(neck, bottom - 0.5),
        Seg::Quarter {
            corner: (edge, bottom - 0.5),
            to: (edge, bottom - 0.5 + fillet),
        },
    ]);
    let start = line[0].end();
    Outline {
        line,
        closing: vec![
            Seg::Line(past, bottom - 0.5 + fillet),
            Seg::Line(past, start.1),
        ],
    }
}

/// The hairline around the panel's card, along its middle: a card `width` by `height` px
/// with its corners rounded by `radii` (top left, top right, bottom right, bottom left; a
/// corner of 0 is square, as the one the first rail item runs straight into).
pub fn card_edge(width: f32, height: f32, radii: [f32; 4]) -> Vec<Seg> {
    let (left, top, right, bottom) = (0.5, 0.5, width - 0.5, height - 0.5);
    let [tl, tr, br, bl] = radii.map(|radius| (radius - 0.5).max(0.));
    vec![
        Seg::Move(left + tl, top),
        Seg::Line(right - tr, top),
        Seg::Quarter {
            corner: (right, top),
            to: (right, top + tr),
        },
        Seg::Line(right, bottom - br),
        Seg::Quarter {
            corner: (right, bottom),
            to: (right - br, bottom),
        },
        Seg::Line(left + bl, bottom),
        Seg::Quarter {
            corner: (left, bottom),
            to: (left, bottom - bl),
        },
        Seg::Line(left, top + tl),
        Seg::Quarter {
            corner: (left, top),
            to: (left + tl, top),
        },
    ]
}

/// What lies outside each rounded corner of that card: the canvas shows there, whatever the
/// card's content paints into its corners.
pub fn card_corners(width: f32, height: f32, radii: [f32; 4]) -> Vec<Vec<Seg>> {
    let [tl, tr, br, bl] = radii;
    [
        (0., 0., 1., 1., tl),
        (width, 0., -1., 1., tr),
        (width, height, -1., -1., br),
        (0., height, 1., -1., bl),
    ]
    .into_iter()
    .filter(|corner| corner.4 > 0.)
    .map(|(x, y, dx, dy, radius)| {
        vec![
            Seg::Move(x, y),
            Seg::Line(x + dx * radius, y),
            Seg::Quarter {
                corner: (x, y),
                to: (x, y + dy * radius),
            },
        ]
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ends(outline: &Outline) -> Vec<(f32, f32)> {
        outline.line.iter().map(|seg| seg.end()).collect()
    }

    #[test]
    fn a_shoulder_leaves_the_rails_edge_and_rounds_the_labels_far_end() {
        // A button 126px wide: the icon and a label.
        let outline = carve_half(RailCarveEnd::Shoulder, 126.);
        assert_eq!(
            ends(&outline),
            [
                // `M4.5 0Q4.5 12 18 12` in a box 36px right of and 18px above the item.
                (40.5, -18.),
                (54., -6.),
                (120., -6.),
                (131.5, 5.5),
                (131.5, 18.),
            ]
        );
        assert_eq!(
            outline.line[1],
            Seg::Quad {
                ctrl: (40.5, -6.),
                to: (54., -6.)
            }
        );
    }

    #[test]
    fn beside_the_joined_item_the_label_ends_flat_on_that_items_edge() {
        let outline = carve_half(RailCarveEnd::Flat, 126.);
        // `M-5.5 11.5H20`: one line with the joined item's edge.
        assert_eq!(outline.line[0], Seg::Move(30.5, -6.5));
        assert_eq!(outline.line[1], Seg::Line(120., -6.5));
        assert_eq!(outline.line.last().unwrap().end(), (131.5, 18.));
        // The shape covers the corner the joined item turns into the panel with.
        assert!(outline.closing.contains(&Seg::Line(30., 4.5)));
    }

    #[test]
    fn at_the_end_of_the_sheet_its_corner_steps_aside() {
        let outline = carve_half(RailCarveEnd::Open, 126.);
        // `M0 12.5A12 12 0 0 1 12 .5`, 5.5px past the button, drawn from the sheet's edge.
        assert_eq!(
            outline.line[..2],
            [
                Seg::Move(143.5, 0.5),
                Seg::Quarter {
                    corner: (131.5, 0.5),
                    to: (131.5, 12.5)
                }
            ]
        );
    }

    #[test]
    fn the_lower_half_is_the_upper_turned_over_and_a_rail_on_the_right_mirrors_it() {
        let upper = carve_half(RailCarveEnd::Shoulder, 126.);
        let lower = upper.flipped(18.);
        assert_eq!(lower.line[0], Seg::Move(40.5, 54.));
        assert_eq!(lower.line.last().unwrap().end(), (131.5, 18.));
        let right = upper.mirrored(126.);
        assert_eq!(right.line[0], Seg::Move(85.5, -18.));
        assert_eq!(right.line.last().unwrap().end(), (-5.5, 18.));
    }

    #[test]
    fn the_connector_joins_the_item_to_the_card_by_two_concave_corners() {
        // Workloads, the fourth view of five: its row starts 132px down the rail.
        let outline = connector(3, false);
        assert_eq!(
            ends(&outline),
            [
                // `M0 10.5A10 10 0 0 0 10 .5`, from the card's side down to the item's top.
                (47.5, 122.5),
                (37.5, 132.5),
                (16., 132.5),
                (7.5, 141.),
                (7.5, 159.),
                (16., 167.5),
                (37.5, 167.5),
                // `M10 55.5A10 10 0 0 0 0 45.5`.
                (47.5, 177.5),
            ]
        );
        // Closed half a pixel past the card's hairline, so the card's own edge is covered.
        assert_eq!(outline.closing[0], Seg::Line(49.5, 177.5));
    }

    #[test]
    fn the_first_items_top_edge_runs_straight_into_the_cards() {
        let outline = connector(0, false);
        assert_eq!(outline.line[0], Seg::Move(49.5, 6.5));
        assert_eq!(outline.line[1], Seg::Line(16., 6.5));
        // Pinned, the rail is wider and its items start a pixel earlier.
        let pinned = connector(0, true);
        assert_eq!(pinned.line[0], Seg::Move(197.5, 6.5));
        assert_eq!(pinned.line[1], Seg::Line(15., 6.5));
        assert_eq!(pinned.line.last().unwrap().end(), (195.5, 51.5));
    }

    #[test]
    fn the_cards_hairline_rounds_every_corner_but_the_one_the_first_item_joins() {
        // The hosts in front: the card's top left corner is the rail item's own.
        let edge = card_edge(280., 790., [0., 10., 10., 10.]);
        assert_eq!(edge[0], Seg::Move(0.5, 0.5));
        assert_eq!(edge[1], Seg::Line(270., 0.5));
        assert_eq!(
            edge[2],
            Seg::Quarter {
                corner: (279.5, 0.5),
                to: (279.5, 10.)
            }
        );
        assert_eq!(edge.last().unwrap().end(), (0.5, 0.5));
        let corners = card_corners(280., 790., [0., 10., 10., 10.]);
        assert_eq!(corners.len(), 3);
        assert_eq!(
            corners[0],
            [
                Seg::Move(280., 0.),
                Seg::Line(270., 0.),
                Seg::Quarter {
                    corner: (280., 0.),
                    to: (280., 10.)
                }
            ]
        );
    }
}
