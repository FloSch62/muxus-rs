//! A terminal drawn at the size its server gives it (port of
//! `client/src/terminal/pinned-size.ts`).

/// A terminal's size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalCells {
    pub cols: usize,
    pub rows: usize,
}

/// Whether a terminal that is drawn at the size its server gives it, where that is not the size
/// of its pane, says so. One that is larger does: part of it is beyond the pane's edge. One that
/// is a few cells short does not. Panes that share a tmux window are fitted to each other, and
/// each pane here has a strip of tabs of its own, so a pane beside two that are stacked always
/// has a few lines more room than they have together.
pub fn pinned_size_noted(pinned: TerminalCells, fits: Option<TerminalCells>) -> bool {
    let Some(fits) = fits else {
        return true;
    };
    if pinned.cols > fits.cols || pinned.rows > fits.rows {
        return true;
    }
    let short = |room: usize, has: usize| {
        // `Math.round`
        (room - has) as f64 > f64::max(4.0, (room as f64 * 0.15 + 0.5).floor())
    };
    short(fits.cols, pinned.cols) || short(fits.rows, pinned.rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(cols: usize, rows: usize) -> TerminalCells {
        TerminalCells { cols, rows }
    }

    const FITS: Option<TerminalCells> = Some(TerminalCells {
        cols: 120,
        rows: 40,
    });

    #[test]
    fn says_so_when_it_is_larger_than_its_pane_in_either_direction() {
        assert!(pinned_size_noted(cells(121, 40), FITS));
        assert!(pinned_size_noted(cells(80, 41), FITS));
        // Before the pane was measured, nothing says the size is close.
        assert!(pinned_size_noted(cells(80, 24), None));
    }

    #[test]
    fn says_nothing_when_it_is_a_few_cells_short_as_a_pane_beside_two_stacked_ones_is() {
        assert!(!pinned_size_noted(cells(120, 36), FITS));
        assert!(!pinned_size_noted(cells(117, 40), FITS));
        assert!(!pinned_size_noted(cells(120, 34), FITS));
        // In a small pane four cells are the most that goes without saying.
        assert!(!pinned_size_noted(cells(20, 6), Some(cells(20, 10))));
        assert!(pinned_size_noted(cells(20, 5), Some(cells(20, 10))));
    }

    #[test]
    fn says_so_when_it_leaves_much_of_its_pane_empty() {
        assert!(pinned_size_noted(cells(120, 33), FITS));
        assert!(pinned_size_noted(cells(80, 40), FITS));
    }
}
