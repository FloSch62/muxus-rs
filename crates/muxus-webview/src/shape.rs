//! What is left of a view when the app draws over parts of it. A view inside the app's window
//! is a window of the display server on top of everything the app draws, so where a menu, a
//! dialog or a notification of the app is to show, the view is cut out.

use crate::protocol::ViewBounds;

/// A rectangle of a view, from the view's own top left corner, in device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Piece {
    fn right(&self) -> i32 {
        self.x.saturating_add_unsigned(self.width)
    }

    fn bottom(&self) -> i32 {
        self.y.saturating_add_unsigned(self.height)
    }

    fn between(left: i32, top: i32, right: i32, bottom: i32) -> Option<Self> {
        (right > left && bottom > top).then(|| Self {
            x: left,
            y: top,
            width: right.abs_diff(left),
            height: bottom.abs_diff(top),
        })
    }

    /// What of this piece is not under `hole`: up to four pieces around it.
    fn without(self, hole: Piece, out: &mut Vec<Piece>) {
        let (left, top) = (hole.x.max(self.x), hole.y.max(self.y));
        let (right, bottom) = (
            hole.right().min(self.right()),
            hole.bottom().min(self.bottom()),
        );
        if right <= left || bottom <= top {
            out.push(self);
            return;
        }
        out.extend(Piece::between(self.x, self.y, self.right(), top));
        out.extend(Piece::between(self.x, top, left, bottom));
        out.extend(Piece::between(right, top, self.right(), bottom));
        out.extend(Piece::between(self.x, bottom, self.right(), self.bottom()));
    }
}

/// The pieces of a view at `bounds` that stay visible around `holes`; both are in the app
/// window's device pixels. `None` when nothing covers the view.
pub fn visible_pieces(bounds: ViewBounds, holes: &[ViewBounds]) -> Option<Vec<Piece>> {
    let whole = Piece {
        x: 0,
        y: 0,
        width: bounds.width,
        height: bounds.height,
    };
    let mut pieces = vec![whole];
    for hole in holes {
        let hole = Piece {
            x: hole.x.saturating_sub(bounds.x),
            y: hole.y.saturating_sub(bounds.y),
            width: hole.width,
            height: hole.height,
        };
        let mut next = Vec::with_capacity(pieces.len() + 3);
        for piece in pieces {
            piece.without(hole, &mut next);
        }
        pieces = next;
    }
    (pieces != [whole]).then_some(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(x: i32, y: i32, width: u32, height: u32) -> ViewBounds {
        ViewBounds {
            x,
            y,
            width,
            height,
        }
    }

    fn area(pieces: &[Piece]) -> u64 {
        pieces
            .iter()
            .map(|piece| u64::from(piece.width) * u64::from(piece.height))
            .sum()
    }

    #[test]
    fn a_view_nothing_covers_is_whole() {
        let view = bounds(300, 80, 800, 600);
        assert_eq!(visible_pieces(view, &[]), None);
        // A menu beside the view does not touch it.
        assert_eq!(visible_pieces(view, &[bounds(0, 0, 300, 700)]), None);
        assert_eq!(visible_pieces(view, &[bounds(300, 0, 800, 80)]), None);
    }

    #[test]
    fn a_menu_over_a_view_is_cut_out_of_it() {
        let view = bounds(300, 80, 800, 600);
        // A menu hanging from the tab bar into the page.
        let pieces = visible_pieces(view, &[bounds(350, 40, 200, 240)]).unwrap();
        assert_eq!(
            pieces,
            [
                Piece {
                    x: 0,
                    y: 0,
                    width: 50,
                    height: 200
                },
                Piece {
                    x: 250,
                    y: 0,
                    width: 550,
                    height: 200
                },
                Piece {
                    x: 0,
                    y: 200,
                    width: 800,
                    height: 400
                },
            ]
        );
        assert_eq!(area(&pieces), 800 * 600 - 200 * 200);
    }

    #[test]
    fn a_dialog_over_the_whole_window_hides_the_view() {
        let view = bounds(300, 80, 800, 600);
        assert_eq!(
            visible_pieces(view, &[bounds(0, 0, 1400, 900)]),
            Some(vec![])
        );
    }

    #[test]
    fn holes_that_overlap_are_cut_once() {
        let view = bounds(0, 0, 100, 100);
        let pieces =
            visible_pieces(view, &[bounds(10, 10, 40, 40), bounds(30, 30, 40, 40)]).unwrap();
        // 40×40 + 40×40 − the 20×20 they share.
        assert_eq!(area(&pieces), 100 * 100 - (1600 + 1600 - 400));
        for (index, a) in pieces.iter().enumerate() {
            for b in &pieces[index + 1..] {
                let apart =
                    a.right() <= b.x || b.right() <= a.x || a.bottom() <= b.y || b.bottom() <= a.y;
                assert!(apart, "{a:?} and {b:?} overlap");
            }
        }
    }
}
