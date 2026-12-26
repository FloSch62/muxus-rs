//! The widths of the table's columns. Upstream lays the table out as a CSS grid:
//! `minmax(180px, 1.6fr)` for the host, `max-content` for a column of numbers,
//! `minmax(120px, 1fr)` for the operating system and the kernel, `max-content` for the
//! row's buttons, and `min-width: max-content` on the whole. GPUI has no such grid, so
//! the same sizes are worked out here and given to the cells.

/// The host column never gets narrower than this.
pub const HOST_MIN_WIDTH: f32 = 180.;
/// The host column's share of the width that is left (`1.6fr`).
pub const HOST_SHARE: f32 = 1.6;
/// A column of text never gets narrower than this.
pub const TEXT_MIN_WIDTH: f32 = 120.;

/// How one column takes its width.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Track {
    /// `max-content`: as wide as its widest cell.
    Content(f32),
    /// `minmax(120px, 1fr)`: a share of what is left. `content` is its widest cell, which
    /// only counts for how narrow the whole table may get.
    Share { content: f32 },
}

/// The table's columns, laid out.
#[derive(Debug, Clone, PartialEq)]
pub struct TableTracks {
    pub host: f32,
    /// One width per column, in the order given.
    pub columns: Vec<f32>,
    pub actions: f32,
    /// The table's own width: its container's, or more where it does not fit and scrolls.
    pub width: f32,
}

impl TableTracks {
    /// What scrolls sideways between the host and the buttons.
    pub fn middle(&self) -> f32 {
        self.columns.iter().sum()
    }

    /// Where column `index` starts and ends within the part that scrolls.
    pub fn span(&self, index: usize) -> (f32, f32) {
        let start: f32 = self.columns.iter().take(index).sum();
        (
            start,
            start + self.columns.get(index).copied().unwrap_or(0.),
        )
    }
}

/// Lay the columns out in a container `container` px wide.
pub fn table_tracks(container: f32, columns: &[Track], actions: f32) -> TableTracks {
    let fixed: f32 = actions
        + columns
            .iter()
            .map(|track| match track {
                Track::Content(width) => *width,
                Track::Share { .. } => 0.,
            })
            .sum::<f32>();
    let shares = columns
        .iter()
        .filter(|track| matches!(track, Track::Share { .. }))
        .count() as f32;
    let lay = |host: f32, share: f32, width: f32| TableTracks {
        host,
        columns: columns
            .iter()
            .map(|track| match track {
                Track::Content(width) => *width,
                Track::Share { .. } => share,
            })
            .collect(),
        actions,
        width,
    };

    // The narrowest the table gets (its max-content width): one fr is what the widest
    // column of text needs, and the host has 1.6 of them. The host's own name counts for
    // nothing, a long one is cut.
    let fraction = columns
        .iter()
        .filter_map(|track| match track {
            Track::Content(_) => None,
            Track::Share { content } => Some(content.max(TEXT_MIN_WIDTH)),
        })
        .fold(HOST_MIN_WIDTH / HOST_SHARE, f32::max);
    let narrowest_host = HOST_MIN_WIDTH.max(HOST_SHARE * fraction);
    let narrowest = fixed + narrowest_host + shares * fraction;
    if container <= narrowest {
        return lay(narrowest_host, fraction, narrowest);
    }

    // It fits: the width that is left is shared out, and a column whose share would be
    // less than its minimum has that instead.
    let (mut host_shares, mut text_shares) = (true, shares > 0.);
    loop {
        let taken = fixed
            + if host_shares { 0. } else { HOST_MIN_WIDTH }
            + if text_shares {
                0.
            } else {
                shares * TEXT_MIN_WIDTH
            };
        let factors =
            if host_shares { HOST_SHARE } else { 0. } + if text_shares { shares } else { 0. };
        let fraction = if factors > 0. {
            ((container - taken) / factors).max(0.)
        } else {
            0.
        };
        if host_shares && fraction * HOST_SHARE < HOST_MIN_WIDTH {
            host_shares = false;
            continue;
        }
        if text_shares && fraction < TEXT_MIN_WIDTH {
            text_shares = false;
            continue;
        }
        let host = if host_shares {
            fraction * HOST_SHARE
        } else {
            HOST_MIN_WIDTH
        };
        let share = if text_shares {
            fraction
        } else {
            TEXT_MIN_WIDTH
        };
        return lay(host, share, container);
    }
}

/// How far the part that scrolls has to be moved so that the span `start..end` of it is in
/// view, starting from `scrolled`: not at all when it already is, and no further than
/// needed otherwise (`scrollIntoView({ inline: 'nearest' })`).
pub fn scrolled_into_view(scrolled: f32, viewport: f32, start: f32, end: f32) -> f32 {
    if start < scrolled || end - start > viewport {
        start
    } else if end > scrolled + viewport {
        end - viewport
    } else {
        scrolled
    }
}
