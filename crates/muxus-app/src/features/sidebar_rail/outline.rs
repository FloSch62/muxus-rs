//! The outlines CSS draws with SVG and clipped boxes in `RailItem.tsx` and
//! `Sidebar.tsx`: the label carved out of the rail on hover, and the connector that
//! joins the open panel's card to its rail item. GPUI has neither `clip-path` nor
//! SVG paths in layout, so the window paints these as paths.
//!
//! Every outline is laid out for a rail on the left, in CSS pixels; [`mirror_x`]
//! turns one around for a rail on the right. Hairlines sit on half pixels, as the
//! SVG strokes do, so they cover whole device pixels.

use super::geometry::rail_item_top;
use super::geometry::{CARVE_NECK, CARVE_OUTSET, CARVE_RADIUS, CONNECTOR_FILLET, RAIL_ITEM_SIZE};
use super::views::CarveEnd;

/// One step of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move(f32, f32),
    Line(f32, f32),
    /// A quadratic curve through `ctrl`.
    Quad {
        ctrl: (f32, f32),
        to: (f32, f32),
    },
    /// A circular arc of radius `r`; `sweep` as SVG's flag (clockwise on screen).
    Arc {
        r: f32,
        sweep: bool,
        to: (f32, f32),
    },
    Close,
}

/// Which of the sidebar's colors a shape takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// The canvas the rail is part of.
    Canvas,
    /// The panel's sheet.
    Sheet,
    /// The sheet's edge.
    Edge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    Fill,
    /// A 1px line.
    Stroke,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub paint: Paint,
    pub ink: Ink,
    pub segs: Vec<Seg>,
}

impl Shape {
    fn fill(ink: Ink, segs: Vec<Seg>) -> Self {
        Self {
            paint: Paint::Fill,
            ink,
            segs,
        }
    }

    fn stroke(segs: Vec<Seg>) -> Self {
        Self {
            paint: Paint::Stroke,
            ink: Ink::Edge,
            segs,
        }
    }

    /// The shape with every point moved by `f`. A reflection reverses the direction
    /// arcs turn in, so `reflects` flips their sweep.
    fn map(&self, f: impl Fn(f32, f32) -> (f32, f32), reflects: bool) -> Self {
        let point = |(x, y): (f32, f32)| f(x, y);
        let segs = self
            .segs
            .iter()
            .map(|seg| match *seg {
                Seg::Move(x, y) => {
                    let (x, y) = f(x, y);
                    Seg::Move(x, y)
                }
                Seg::Line(x, y) => {
                    let (x, y) = f(x, y);
                    Seg::Line(x, y)
                }
                Seg::Quad { ctrl, to } => Seg::Quad {
                    ctrl: point(ctrl),
                    to: point(to),
                },
                Seg::Arc { r, sweep, to } => Seg::Arc {
                    r,
                    sweep: sweep != reflects,
                    to: point(to),
                },
                Seg::Close => Seg::Close,
            })
            .collect();
        Self {
            paint: self.paint,
            ink: self.ink,
            segs,
        }
    }
}

/// The outlines turned around the vertical line at `width / 2`.
pub fn mirror_x(shapes: &[Shape], width: f32) -> Vec<Shape> {
    shapes
        .iter()
        .map(|shape| shape.map(|x, y| (width - x, y), true))
        .collect()
}

use Seg::{Arc, Close, Line, Move, Quad};

/// The upper half of the carved label's surface, down to the item's middle, laid out
/// from the item's top edge with the rail's edge 4.5px past the item (`CarveHalf`).
/// `width` is the item's width with its label.
fn carve_half(width: f32, end: CarveEnd) -> Vec<Shape> {
    let neck = RAIL_ITEM_SIZE;
    let body = neck + CARVE_NECK;
    let half = RAIL_ITEM_SIZE / 2.;
    let far = width + 6.;
    let mut shapes = match end {
        CarveEnd::Shoulder => vec![
            Shape::fill(
                Ink::Canvas,
                vec![
                    Move(neck, -CARVE_NECK),
                    Line(neck + 4.5, -CARVE_NECK),
                    Quad {
                        ctrl: (neck + 4.5, -6.),
                        to: (body, -6.),
                    },
                    Line(body, half),
                    Line(neck, half),
                    Close,
                ],
            ),
            Shape::stroke(vec![
                Move(neck + 4.5, -CARVE_NECK),
                Quad {
                    ctrl: (neck + 4.5, -6.),
                    to: (body, -6.),
                },
                Line(body + 2., -6.),
            ]),
        ],
        // From the end of the joined item's own edge, straight on; over the corner
        // that item would otherwise turn into the panel with.
        CarveEnd::Flat => vec![
            Shape::fill(
                Ink::Canvas,
                vec![
                    Move(neck - 6., -6.5),
                    Line(body, -6.5),
                    Line(body, half),
                    Line(neck, half),
                    Line(neck, 4.5),
                    Line(neck - 6., 4.5),
                    Close,
                ],
            ),
            Shape::stroke(vec![Move(neck - 5.5, -6.5), Line(body + 2., -6.5)]),
        ],
        // Over the sheet's corner and the start of its top edge.
        CarveEnd::Open => vec![Shape::fill(
            Ink::Canvas,
            vec![
                Move(neck, 0.),
                Line(body, 0.),
                Line(body, half),
                Line(neck, half),
                Close,
            ],
        )],
    };
    match end {
        CarveEnd::Open => {
            shapes.push(Shape::fill(
                Ink::Canvas,
                vec![
                    Move(body, 0.),
                    Line(far, 0.),
                    Line(far, half),
                    Line(body, half),
                    Close,
                ],
            ));
            shapes.push(Shape::stroke(vec![
                Move(far - 0.5, CARVE_RADIUS),
                Line(far - 0.5, half),
            ]));
            // The sheet's corner, moved to the far side of the label: its top edge
            // comes down into the label's far edge.
            let x = width + 5.5;
            let corner = Arc {
                r: CARVE_RADIUS,
                sweep: true,
                to: (x + CARVE_RADIUS, 0.5),
            };
            shapes.push(Shape::fill(
                Ink::Canvas,
                vec![
                    Move(x, CARVE_RADIUS + 0.5),
                    corner,
                    Line(x + CARVE_RADIUS, 0.),
                    Line(x, 0.),
                    Close,
                ],
            ));
            shapes.push(Shape::stroke(vec![Move(x, CARVE_RADIUS + 0.5), corner]));
        }
        _ => {
            let top = if end == CarveEnd::Flat {
                -CARVE_OUTSET - 0.5
            } else {
                -CARVE_OUTSET
            };
            shapes.push(Shape::fill(
                Ink::Canvas,
                vec![
                    Move(body, half),
                    Line(body, top),
                    Line(far - CARVE_RADIUS, top),
                    Arc {
                        r: CARVE_RADIUS,
                        sweep: true,
                        to: (far, top + CARVE_RADIUS),
                    },
                    Line(far, half),
                    Close,
                ],
            ));
            shapes.push(Shape::stroke(vec![
                Move(body, top + 0.5),
                Line(far - CARVE_RADIUS, top + 0.5),
                Arc {
                    r: CARVE_RADIUS - 0.5,
                    sweep: true,
                    to: (far - 0.5, top + CARVE_RADIUS),
                },
                Line(far - 0.5, half),
            ]));
        }
    }
    shapes
}

/// The surface of a label carved out of the rail beside an item `width` wide (its
/// icon and label), from the item's top-left corner. The lower half is the upper
/// one turned over.
pub fn carve(width: f32, above: CarveEnd, below: CarveEnd) -> Vec<Shape> {
    let mut shapes = carve_half(width, above);
    shapes.extend(
        carve_half(width, below)
            .iter()
            .map(|shape| shape.map(|x, y| (x, RAIL_ITEM_SIZE - y), true)),
    );
    shapes
}

/// The tab the open panel grows out of (`FlowConnector`): the item's row at `index`
/// in the sheet's color, joined to the card by two concave corners, from the rail's
/// top-left corner. The first item has only the lower corner: it stands at the
/// card's top edge, which is its own.
pub fn connector(rail_width: f32, inset: f32, index: usize) -> Vec<Shape> {
    let top = rail_item_top(index);
    let bottom = top + RAIL_ITEM_SIZE;
    let fillet = CONNECTOR_FILLET;
    // Where the item's row meets the fillets, half a pixel past the rail's edge where
    // the card's hairline is centered.
    let x = rail_width + 1.5 - 12.;
    let y = top - fillet;
    let radius = 9.;
    let first = index == 0;
    let mut shapes = vec![
        Shape::fill(
            Ink::Sheet,
            vec![
                Move(x, top),
                Line(inset + radius, top),
                Arc {
                    r: radius,
                    sweep: false,
                    to: (inset, top + radius),
                },
                Line(inset, bottom - radius),
                Arc {
                    r: radius,
                    sweep: false,
                    to: (inset + radius, bottom),
                },
                Line(x, bottom),
                Close,
            ],
        ),
        Shape::stroke(vec![
            Move(x, top + 0.5),
            Line(inset + radius, top + 0.5),
            Arc {
                r: radius - 0.5,
                sweep: false,
                to: (inset + 0.5, top + radius),
            },
            Line(inset + 0.5, bottom - radius),
            Arc {
                r: radius - 0.5,
                sweep: false,
                to: (inset + radius, bottom - 0.5),
            },
            Line(x, bottom - 0.5),
        ]),
    ];
    // Where the item's top edge goes from the rail to the card: straight on into the
    // card's top edge, or up into its side by a concave corner.
    let upper = if first {
        vec![Line(x + 12., y + 10.5)]
    } else {
        vec![Arc {
            r: fillet,
            sweep: false,
            to: (x + 10., y + 0.5),
        }]
    };
    let lower = Arc {
        r: fillet,
        sweep: false,
        to: (x, y + 45.5),
    };
    let mut fill = vec![Move(x, y + 10.5)];
    fill.extend(upper.iter().copied());
    if !first {
        fill.push(Line(x + 12., y + 0.5));
    }
    fill.extend([
        Line(x + 12., y + 55.5),
        Line(x + 10., y + 55.5),
        lower,
        Close,
    ]);
    shapes.push(Shape::fill(Ink::Sheet, fill));
    let mut stroke = vec![Move(x, y + 10.5)];
    stroke.extend(upper);
    stroke.extend([Move(x + 10., y + 55.5), lower]);
    shapes.push(Shape::stroke(stroke));
    shapes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(shapes: &[Shape]) -> Vec<(f32, f32)> {
        shapes
            .iter()
            .flat_map(|shape| shape.segs.iter())
            .filter_map(|seg| match *seg {
                Seg::Move(x, y) | Seg::Line(x, y) => Some((x, y)),
                Seg::Quad { to, .. } | Seg::Arc { to, .. } => Some(to),
                Seg::Close => None,
            })
            .collect()
    }

    #[test]
    fn the_carve_stands_out_above_and_below_the_item_and_reaches_past_its_label() {
        let shapes = carve(120., CarveEnd::Shoulder, CarveEnd::Shoulder);
        let ys: Vec<f32> = points(&shapes).iter().map(|point| point.1).collect();
        let xs: Vec<f32> = points(&shapes).iter().map(|point| point.0).collect();
        assert_eq!(ys.iter().copied().fold(f32::MAX, f32::min), -CARVE_NECK);
        assert_eq!(
            ys.iter().copied().fold(f32::MIN, f32::max),
            RAIL_ITEM_SIZE + CARVE_NECK
        );
        assert_eq!(xs.iter().copied().fold(f32::MIN, f32::max), 126.);
    }

    #[test]
    fn the_lower_half_turns_the_other_way() {
        let shapes = carve(100., CarveEnd::Shoulder, CarveEnd::Shoulder);
        let sweeps: Vec<bool> = shapes
            .iter()
            .flat_map(|shape| shape.segs.iter())
            .filter_map(|seg| match seg {
                Seg::Arc { sweep, .. } => Some(*sweep),
                _ => None,
            })
            .collect();
        assert_eq!(sweeps, [true, true, false, false]);
    }

    #[test]
    fn mirroring_keeps_the_shape_inside_the_same_width() {
        let shapes = connector(48., 7., 2);
        let mirrored = mirror_x(&shapes, 48.);
        for ((x, y), (mx, my)) in points(&shapes).into_iter().zip(points(&mirrored)) {
            assert_eq!(mx, 48. - x);
            assert_eq!(my, y);
        }
    }

    #[test]
    fn the_connector_reaches_half_a_pixel_past_the_rail_and_spans_the_fillets() {
        let shapes = connector(48., 7., 1);
        let all = points(&shapes);
        let max_x = all.iter().map(|point| point.0).fold(f32::MIN, f32::max);
        assert_eq!(max_x, 49.5);
        let top = rail_item_top(1);
        let min_y = all.iter().map(|point| point.1).fold(f32::MAX, f32::min);
        let max_y = all.iter().map(|point| point.1).fold(f32::MIN, f32::max);
        assert_eq!(min_y, top - CONNECTOR_FILLET + 0.5);
        assert_eq!(max_y, top + RAIL_ITEM_SIZE + CONNECTOR_FILLET - 0.5);
    }

    #[test]
    fn the_first_item_runs_straight_into_the_cards_top_edge() {
        let first = connector(48., 7., 0);
        assert!(matches!(first[3].segs[1], Seg::Line(..)));
        let second = connector(48., 7., 1);
        assert!(matches!(second[3].segs[1], Seg::Arc { .. }));
    }
}
