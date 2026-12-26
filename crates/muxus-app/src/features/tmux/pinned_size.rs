//! A terminal drawn at the size its server gives it (`client/src/terminal/pinned-size.ts`).

/// A terminal's size in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalCells {
    pub cols: u32,
    pub rows: u32,
}

/// Whether a terminal that is drawn at the size its server gives it, where that is not the
/// size of its pane, says so. One that is larger does: part of it is beyond the pane's edge.
/// One that is a few cells short does not. Panes that share a tmux window are fitted to
/// each other, and each pane here has a strip of tabs of its own, so a pane beside two that
/// are stacked always has a few lines more room than they have together.
pub fn pinned_size_noted(pinned: TerminalCells, fits: Option<TerminalCells>) -> bool {
    let Some(fits) = fits else {
        return true;
    };
    if pinned.cols > fits.cols || pinned.rows > fits.rows {
        return true;
    }
    let short = |room: u32, has: u32| {
        // `Math.round(room * 0.15)`, which rounds a half up.
        let slack = ((f64::from(room) * 0.15) + 0.5).floor() as u32;
        room - has > slack.max(4)
    };
    short(fits.cols, pinned.cols) || short(fits.rows, pinned.rows)
}
