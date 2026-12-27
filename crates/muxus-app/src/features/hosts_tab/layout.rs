//! Where the hosts tab puts what it lists, in CSS pixels from the top left of the scrolled
//! content (`HostsViewImpl.tsx`, `HostCard.tsx`, `HostTable.tsx`, `HostListItem.tsx` and
//! `useHostsDnd.ts` of `client/src/components/hosts` at v0.18.0).
//!
//! The client lays the list out with CSS and reads the boxes back from the page: for the
//! arrow keys, for the place a drag would drop at, and to draw only the hosts near the
//! visible part of the list. Here the boxes are worked out once from the list's width, and
//! the view draws every card and row where this says. Drawing, the arrow keys, the drop
//! line and which hosts are drawn at all read one geometry, so they cannot disagree.

use crate::hosts::navigation::CardBounds;
use crate::hosts::sections::SectionDropTarget;
use crate::sidebar::row_style::{TREE_ROW_GAP, TREE_ROW_HEIGHT};

/// `HOST_CARD_HEIGHT`: a card that lists nothing, its border included.
pub const HOST_CARD_HEIGHT: f32 = 52.;
/// The narrowest a card gets: `repeat(auto-fill, minmax(212px, 1fr))`.
pub const CARD_MIN_WIDTH: f32 = 212.;
/// The grid's gap, between cards and between their rows.
pub const CARD_GAP: f32 = 8.;
/// `TABLE_ROW_HEIGHT`.
pub const TABLE_ROW_HEIGHT: f32 = 32.;
/// The table scrolls sideways rather than squeeze its columns (`minWidth: 860`).
pub const TABLE_MIN_WIDTH: f32 = 860.;
/// How far beyond the visible part of the list hosts are drawn ahead of the scrolling
/// (`AHEAD`).
pub const AHEAD: f32 = 600.;
/// How far from the top or bottom edge a drag starts scrolling the list.
pub const SCROLL_EDGE: f32 = 56.;
pub const SCROLL_STEP: f32 = 18.;

/// A section of cards: 8px above its heading, 4px below its cards (`sectionSx`).
const SECTION_TOP: f32 = 8.;
const SECTION_BOTTOM: f32 = 4.;
/// A heading over cards, and the gap beneath it.
const HEADING_HEIGHT: f32 = 28.;
const HEADING_GAP: f32 = 4.;
/// The gap above a heading of the table, which is as tall as a row.
const TABLE_HEADING_GAP: f32 = 6.;
/// What an empty folder holds over cards, and wherever hosts are in the air.
const EMPTY_FOLDER_HEIGHT: f32 = 36.;
/// How far the table sets "Add host…" in (`ml: 4`).
const TABLE_EMPTY_INSET: f32 = 32.;

/// A box of the list.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.left + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// How many cards fit side by side in `width`: as many 212px columns as there is room
/// for with 8px between them, and one at least.
pub fn card_columns(width: f32) -> usize {
    (((width + CARD_GAP) / (CARD_MIN_WIDTH + CARD_GAP)).floor() as usize).max(1)
}

/// The width the columns share out (`1fr` each), never less than a card's least.
pub fn card_width(width: f32, columns: usize) -> f32 {
    let columns = columns.max(1) as f32;
    ((width - (columns - 1.) * CARD_GAP) / columns).max(CARD_MIN_WIDTH)
}

/// Where the card of `column` is in a line of `columns` across `width`, as its left edge
/// and its width. The tracks seldom come out at a whole number of pixels, and the client's
/// engine paints each card on whole ones: a card's place and its width are rounded each for
/// itself, so that no edge is drawn across two pixels and the cards of a line are all as
/// wide.
pub fn card_slot(width: f32, columns: usize, column: usize) -> (f32, f32) {
    let track = card_width(width, columns);
    let card = track.round();
    let left = (column as f32 * (track + CARD_GAP)).round();
    // A width that was rounded up never takes the last card past the list's edge.
    (left.min((width - card).floor().max(0.)), card)
}

/// What a card leaves free at its end, where it is wider than its `track`. A card's text
/// is cut where it no longer fits, and in the client it has the track's width to fit in,
/// not that of the card as it is painted. It gets the width nearest to the track's that
/// the display can show, with `device` of its pixels to one of the layout's, and the
/// narrower one where two are as near: never a letter more than in the client.
pub fn card_spare(track: f32, device: f32) -> f32 {
    if device <= 0. {
        return 0.;
    }
    let shown = (track * device - 0.5).ceil() / device;
    (track.round() - shown).max(0.)
}

/// One track of `TABLE_COLUMNS`.
#[derive(Clone, Copy)]
enum Track {
    Fixed(f32),
    /// `minmax(min, <share>fr)`.
    Flexible {
        min: f32,
        share: f32,
    },
}

/// `36px minmax(160px, 1.3fr) minmax(200px, 2fr) minmax(120px, 1fr) minmax(90px, 0.8fr)
/// 84px 112px`: the box, the name, the address, the folder, the route, the kind and when
/// the host was last used.
const TABLE_TRACKS: [Track; 7] = [
    Track::Fixed(36.),
    Track::Flexible {
        min: 160.,
        share: 1.3,
    },
    Track::Flexible {
        min: 200.,
        share: 2.,
    },
    Track::Flexible {
        min: 120.,
        share: 1.,
    },
    Track::Flexible {
        min: 90.,
        share: 0.8,
    },
    Track::Fixed(84.),
    Track::Fixed(112.),
];

/// The widths of the table's columns in a table `width` wide, as CSS grid sizes the
/// tracks: the fixed ones first, the rest of the width by shares, and a column whose share
/// is less than its least width kept at that, the others sharing what is left.
pub fn table_columns(width: f32) -> [f32; 7] {
    let mut held = [false; 7];
    loop {
        let mut taken = 0.;
        let mut shares = 0.;
        for (index, track) in TABLE_TRACKS.iter().enumerate() {
            match *track {
                Track::Fixed(size) => taken += size,
                Track::Flexible { min, .. } if held[index] => taken += min,
                Track::Flexible { share, .. } => shares += share,
            }
        }
        let unit = if shares > 0. {
            ((width - taken) / shares).max(0.)
        } else {
            0.
        };
        let mut again = false;
        for (index, track) in TABLE_TRACKS.iter().enumerate() {
            if let Track::Flexible { min, share } = *track
                && !held[index]
                && share * unit < min
            {
                held[index] = true;
                again = true;
            }
        }
        if !again {
            let mut out = [0.; 7];
            for (index, track) in TABLE_TRACKS.iter().enumerate() {
                out[index] = match *track {
                    Track::Fixed(size) => size,
                    Track::Flexible { min, .. } if held[index] => min,
                    Track::Flexible { share, .. } => share * unit,
                };
            }
            return out;
        }
    }
}

/// The height of `rows` rows beneath a host: each 26px with a 1px margin above and below,
/// the margins of neighbours collapsing into one.
fn session_rows_height(rows: usize) -> f32 {
    rows as f32 * (TREE_ROW_HEIGHT + TREE_ROW_GAP) + TREE_ROW_GAP
}

/// What a card adds to its line for the rows it lists (`CardRows`): a hairline, 2px above
/// the rows and 4px below. Nothing for a card that lists nothing, so the grid stays even
/// where nothing runs.
pub fn card_rows_height(rows: usize) -> f32 {
    if rows == 0 {
        0.
    } else {
        1. + 2. + session_rows_height(rows) + 4.
    }
}

/// The same beneath a row of the table (`TableRunningRows`): 2px above and below, and the
/// hairline that ends the host.
pub fn table_rows_height(rows: usize) -> f32 {
    if rows == 0 {
        0.
    } else {
        2. + session_rows_height(rows) + 2. + 1.
    }
}

/// A host to place: its key and how many rows it lists beneath its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostItem {
    pub key: String,
    pub rows: usize,
}

/// A section to place, with the hosts it shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionItems {
    pub key: String,
    /// Shown without a heading: the hosts that are in no folder.
    pub headless: bool,
    pub hosts: Vec<HostItem>,
}

/// What the list holds, in the order it is drawn.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListShape {
    /// Cards in a grid; rows of a table otherwise.
    pub cards: bool,
    /// The width the list has to itself.
    pub width: f32,
    /// This computer, when it is listed, with the number of rows beneath it.
    pub local_rows: Option<usize>,
    /// The sections drawn: the hosts in no folder first, then every folder.
    pub sections: Vec<SectionItems>,
    /// The hosts with kept sessions that are no saved host: after the hosts in no folder,
    /// ahead of the folders.
    pub unsaved: Vec<HostItem>,
    /// They stand under a heading, as the folders do where the list follows them.
    pub unsaved_heading: bool,
    /// The rows of a table that a column sorts, which has no sections.
    pub sorted: Vec<HostItem>,
    /// Hosts are in the air and could be dropped here: an empty folder says "Drop here".
    pub dragging: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlacedHost {
    pub key: String,
    /// The whole of it, the rows it lists included.
    pub rect: Rect,
    pub rows: usize,
}

/// What stands in an empty folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyFolder {
    /// A way to add a host.
    AddHost,
    /// Where to drop hosts while some are in the air.
    DropHere,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlacedSection {
    pub key: String,
    /// The section's own box, top and bottom: a pointer between two sections is over none.
    pub top: f32,
    pub bottom: f32,
    pub heading: Option<Rect>,
    pub hosts: Vec<PlacedHost>,
    pub empty: Option<(EmptyFolder, Rect)>,
}

/// Every box of the list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListLayout {
    pub cards: bool,
    /// The content's width: the list's, or the table's least.
    pub width: f32,
    pub height: f32,
    /// The table's header, where it stands before anything is scrolled.
    pub header: Option<Rect>,
    /// This computer's card or row.
    pub local: Option<Rect>,
    pub sections: Vec<PlacedSection>,
    /// The hosts with kept sessions that are no saved host, where there are any. No host
    /// is dropped among them and the arrow keys pass them by.
    pub unsaved: Option<PlacedSection>,
    pub sorted: Vec<PlacedHost>,
    /// How wide a card's track is, before the card was put on whole pixels (`card_slot`).
    pub card_track: f32,
}

pub fn lay_out(shape: &ListShape) -> ListLayout {
    if shape.cards {
        lay_out_cards(shape)
    } else {
        lay_out_table(shape)
    }
}

/// The key of the box of the hosts that are no saved host.
pub const UNSAVED_SECTION: &str = "unsaved-kept-hosts";

/// The cards of one section in lines of `columns`, from `y` down.
fn card_lines(hosts: &[HostItem], width: f32, columns: usize, y: &mut f32) -> Vec<PlacedHost> {
    let (_, card) = card_slot(width, columns, 0);
    let mut placed = Vec::with_capacity(hosts.len());
    for (index, line) in hosts.chunks(columns).enumerate() {
        if index > 0 {
            *y += CARD_GAP;
        }
        let mut tallest: f32 = 0.;
        for (column, host) in line.iter().enumerate() {
            // A card that lists nothing stays as tall as its line beside a taller one.
            let height = HOST_CARD_HEIGHT + card_rows_height(host.rows);
            tallest = tallest.max(height);
            placed.push(PlacedHost {
                key: host.key.clone(),
                rect: Rect {
                    left: card_slot(width, columns, column).0,
                    top: *y,
                    width: card,
                    height,
                },
                rows: host.rows,
            });
        }
        *y += tallest;
    }
    placed
}

/// Where the hosts that are no saved host go among the sections: after the hosts in no
/// folder, which follow this computer directly.
fn unsaved_at(shape: &ListShape) -> usize {
    shape
        .sections
        .iter()
        .position(|section| !section.headless)
        .unwrap_or(shape.sections.len())
}

fn lay_out_cards(shape: &ListShape) -> ListLayout {
    let width = shape.width.max(0.);
    let columns = card_columns(width);
    let (_, card) = card_slot(width, columns, 0);
    let mut y = 0.;
    let local = shape.local_rows.map(|rows| {
        y += SECTION_TOP;
        let rect = Rect {
            left: 0.,
            top: y,
            width: card,
            height: HOST_CARD_HEIGHT + card_rows_height(rows),
        };
        y += rect.height + SECTION_BOTTOM;
        rect
    });
    let mut sections = Vec::with_capacity(shape.sections.len());
    let mut unsaved = None;
    let unsaved_at = unsaved_at(shape);
    let mut place_unsaved = |y: &mut f32| {
        if shape.unsaved.is_empty() {
            return;
        }
        let top = *y;
        *y += SECTION_TOP;
        let heading = shape.unsaved_heading.then(|| {
            let rect = Rect {
                left: 0.,
                top: *y,
                width,
                height: HEADING_HEIGHT,
            };
            *y += HEADING_HEIGHT + HEADING_GAP;
            rect
        });
        let hosts = card_lines(&shape.unsaved, width, columns, y);
        *y += SECTION_BOTTOM;
        unsaved = Some(PlacedSection {
            key: UNSAVED_SECTION.into(),
            top,
            bottom: *y,
            heading,
            hosts,
            empty: None,
        });
    };
    for (index, section) in shape.sections.iter().enumerate() {
        if index == unsaved_at {
            place_unsaved(&mut y);
        }
        let top = y;
        y += SECTION_TOP;
        let heading = (!section.headless).then(|| {
            let rect = Rect {
                left: 0.,
                top: y,
                width,
                height: HEADING_HEIGHT,
            };
            y += HEADING_HEIGHT + HEADING_GAP;
            rect
        });
        let hosts = card_lines(&section.hosts, width, columns, &mut y);
        let empty = section.hosts.is_empty().then(|| {
            let placed = if shape.dragging {
                // The whole row of the grid.
                (
                    EmptyFolder::DropHere,
                    Rect {
                        left: 0.,
                        top: y,
                        width,
                        height: EMPTY_FOLDER_HEIGHT,
                    },
                )
            } else {
                (
                    EmptyFolder::AddHost,
                    Rect {
                        left: 0.,
                        top: y,
                        width: card,
                        height: EMPTY_FOLDER_HEIGHT,
                    },
                )
            };
            y += EMPTY_FOLDER_HEIGHT;
            placed
        });
        y += SECTION_BOTTOM;
        sections.push(PlacedSection {
            key: section.key.clone(),
            top,
            bottom: y,
            heading,
            hosts,
            empty,
        });
    }
    if unsaved_at == shape.sections.len() {
        place_unsaved(&mut y);
    }
    ListLayout {
        cards: true,
        width,
        height: y,
        header: None,
        local,
        sections,
        unsaved,
        sorted: Vec::new(),
        card_track: card_width(width, columns),
    }
}

fn lay_out_table(shape: &ListShape) -> ListLayout {
    let width = shape.width.max(TABLE_MIN_WIDTH);
    let mut y = TABLE_ROW_HEIGHT;
    let row = |y: &mut f32, host: &HostItem| {
        let rect = Rect {
            left: 0.,
            top: *y,
            width,
            height: TABLE_ROW_HEIGHT + table_rows_height(host.rows),
        };
        *y += rect.height;
        PlacedHost {
            key: host.key.clone(),
            rect,
            rows: host.rows,
        }
    };
    let local = shape.local_rows.map(|rows| {
        let rect = Rect {
            left: 0.,
            top: y,
            width,
            height: TABLE_ROW_HEIGHT + table_rows_height(rows),
        };
        y += rect.height;
        rect
    });
    let mut sections = Vec::with_capacity(shape.sections.len());
    let mut unsaved = None;
    let unsaved_at = unsaved_at(shape);
    let mut place_unsaved = |y: &mut f32| {
        if shape.unsaved.is_empty() {
            return;
        }
        if shape.unsaved_heading {
            *y += TABLE_HEADING_GAP;
        }
        let top = *y;
        let heading = shape.unsaved_heading.then(|| {
            let rect = Rect {
                left: 0.,
                top: *y,
                width,
                height: TABLE_ROW_HEIGHT,
            };
            *y += TABLE_ROW_HEIGHT;
            rect
        });
        let hosts: Vec<PlacedHost> = shape.unsaved.iter().map(|host| row(y, host)).collect();
        unsaved = Some(PlacedSection {
            key: UNSAVED_SECTION.into(),
            top,
            bottom: *y,
            heading,
            hosts,
            empty: None,
        });
    };
    for (index, section) in shape.sections.iter().enumerate() {
        if index == unsaved_at {
            place_unsaved(&mut y);
        }
        // The gap above a heading is its margin, outside the section's own box.
        if !section.headless {
            y += TABLE_HEADING_GAP;
        }
        let top = y;
        let heading = (!section.headless).then(|| {
            let rect = Rect {
                left: 0.,
                top: y,
                width,
                height: TABLE_ROW_HEIGHT,
            };
            y += TABLE_ROW_HEIGHT;
            rect
        });
        let hosts: Vec<PlacedHost> = section.hosts.iter().map(|host| row(&mut y, host)).collect();
        let empty = section.hosts.is_empty().then(|| {
            let placed = if shape.dragging {
                (
                    EmptyFolder::DropHere,
                    Rect {
                        left: 0.,
                        top: y,
                        width,
                        height: EMPTY_FOLDER_HEIGHT,
                    },
                )
            } else {
                (
                    EmptyFolder::AddHost,
                    Rect {
                        left: TABLE_EMPTY_INSET,
                        top: y,
                        width: width - TABLE_EMPTY_INSET,
                        height: TABLE_ROW_HEIGHT,
                    },
                )
            };
            y += placed.1.height;
            placed
        });
        sections.push(PlacedSection {
            key: section.key.clone(),
            top,
            bottom: y,
            heading,
            hosts,
            empty,
        });
    }
    if unsaved_at == shape.sections.len() {
        place_unsaved(&mut y);
    }
    let sorted: Vec<PlacedHost> = shape.sorted.iter().map(|host| row(&mut y, host)).collect();
    ListLayout {
        cards: false,
        width,
        height: y,
        header: Some(Rect {
            left: 0.,
            top: 0.,
            width,
            height: TABLE_ROW_HEIGHT,
        }),
        local,
        sections,
        unsaved,
        sorted,
        card_track: 0.,
    }
}

impl ListLayout {
    /// Every host placed, section by section, then the sorted rows.
    pub fn hosts(&self) -> impl Iterator<Item = &PlacedHost> {
        self.sections
            .iter()
            .flat_map(|section| section.hosts.iter())
            .chain(self.sorted.iter())
    }

    pub fn host(&self, key: &str) -> Option<&PlacedHost> {
        self.hosts().find(|host| host.key == key)
    }

    /// Where the card or row of a host is, for the arrow keys (`itemRefs`).
    pub fn card_bounds(&self, key: &str) -> Option<CardBounds> {
        self.host(key).map(|host| CardBounds {
            top: host.rect.top,
            left: host.rect.left,
            width: host.rect.width,
        })
    }
}

/// Whether a box is near enough to the visible part of the list to be drawn: within
/// `AHEAD` of it. `scrolled` is how far the list is scrolled, `viewport` how much of
/// it shows.
pub fn is_near(rect: &Rect, scrolled: f32, viewport: f32) -> bool {
    rect.bottom() >= scrolled - AHEAD && rect.top <= scrolled + viewport + AHEAD
}

/// How far the list has to be scrolled for a box to show whole, where it does not: just
/// enough, as focusing an element scrolls to it. `covered` is what the table's header hides
/// at the top.
pub fn scroll_to_show(rect: &Rect, scrolled: f32, viewport: f32, covered: f32) -> Option<f32> {
    if viewport <= 0. {
        return None;
    }
    if rect.top - covered < scrolled {
        Some((rect.top - covered).max(0.))
    } else if rect.bottom() > scrolled + viewport {
        Some(rect.bottom() - viewport)
    } else {
        None
    }
}

/// How far a drag at `y` scrolls the list that shows from `top` to `bottom`: a step
/// while the pointer is near either edge.
pub fn edge_scroll(y: f32, top: f32, bottom: f32) -> f32 {
    if y < top + SCROLL_EDGE {
        -SCROLL_STEP
    } else if y > bottom - SCROLL_EDGE {
        SCROLL_STEP
    } else {
        0.
    }
}

/// The section under the pointer, the place among its hosts the pointer is closest to, and
/// where the line that says so is drawn (`Hit`).
#[derive(Clone, Debug, PartialEq)]
pub struct DropHit {
    pub target: SectionDropTarget,
    pub indicator: Option<Rect>,
}

/// `hitTest`: measured from the boxes of the list, so the line that is drawn is exactly
/// where the drop lands. Cards flow in a grid and take a vertical line; table rows take a
/// horizontal one.
pub fn hit_test(layout: &ListLayout, x: f32, y: f32) -> Option<DropHit> {
    let section = layout
        .sections
        .iter()
        .find(|section| y >= section.top && y <= section.bottom)?;
    let target = |before: Option<&PlacedHost>| SectionDropTarget {
        section_key: section.key.clone(),
        before_key: before.map(|host| host.key.clone()),
    };
    let items = &section.hosts;
    let (Some(first), Some(last)) = (items.first(), items.last()) else {
        return Some(DropHit {
            target: target(None),
            indicator: None,
        });
    };

    if !layout.cards {
        let next = items
            .iter()
            .find(|item| y < item.rect.top + item.rect.height / 2.);
        let edge = next.map_or(last.rect.bottom(), |next| next.rect.top);
        return Some(DropHit {
            target: target(next),
            indicator: Some(Rect {
                left: first.rect.left,
                top: edge - 1.,
                width: first.rect.width,
                height: 2.,
            }),
        });
    }

    // Cards wrap: find the row of cards the pointer is level with, then the gap in that
    // row it is nearest to.
    let mut rows: Vec<&[PlacedHost]> = Vec::new();
    let mut start = 0;
    for index in 1..=items.len() {
        if index == items.len() || (items[start].rect.top - items[index].rect.top).abs() >= 2. {
            rows.push(&items[start..index]);
            start = index;
        }
    }
    let level = rows
        .iter()
        .position(|row| y <= row[0].rect.bottom() + 4.)
        .unwrap_or(rows.len() - 1);
    let row = rows[level];
    let gap = if row.len() > 1 {
        row[1].rect.left - row[0].rect.right()
    } else {
        CARD_GAP
    };
    if let Some(item) = row
        .iter()
        .find(|item| x < item.rect.left + item.rect.width / 2.)
    {
        return Some(DropHit {
            target: target(Some(item)),
            indicator: Some(Rect {
                left: item.rect.left - gap / 2. - 1.,
                top: item.rect.top,
                width: 2.,
                height: item.rect.height,
            }),
        });
    }
    // Past the last card of a row: before the first card of the next one.
    let last = &row[row.len() - 1];
    Some(DropHit {
        target: target(rows.get(level + 1).map(|next| &next[0])),
        indicator: Some(Rect {
            left: last.rect.right() + gap / 2. - 1.,
            top: last.rect.top,
            width: 2.,
            height: last.rect.height,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(key: &str, rows: usize) -> HostItem {
        HostItem {
            key: key.into(),
            rows,
        }
    }

    fn section(key: &str, headless: bool, hosts: &[(&str, usize)]) -> SectionItems {
        SectionItems {
            key: key.into(),
            headless,
            hosts: hosts.iter().map(|(key, rows)| host(key, *rows)).collect(),
        }
    }

    /// The list of the documentation's picture: 1079px of tab less 20px on either side.
    const PICTURED: f32 = 1039.;

    fn cards(sections: Vec<SectionItems>) -> ListShape {
        ListShape {
            cards: true,
            width: PICTURED,
            local_rows: Some(0),
            sections,
            unsaved: Vec::new(),
            unsaved_heading: false,
            sorted: Vec::new(),
            dragging: false,
        }
    }

    fn table(sections: Vec<SectionItems>) -> ListShape {
        ListShape {
            cards: false,
            ..cards(sections)
        }
    }

    fn near(left: f32, right: f32) {
        assert!((left - right).abs() < 0.01, "{left} is not {right}");
    }

    fn target(section_key: &str, before_key: Option<&str>) -> SectionDropTarget {
        SectionDropTarget {
            section_key: section_key.into(),
            before_key: before_key.map(Into::into),
        }
    }

    // The grid of cards.

    #[test]
    fn fits_as_many_columns_as_there_is_room_for() {
        assert_eq!(card_columns(PICTURED), 4);
        near(card_width(PICTURED, 4), 253.75);
        // On whole pixels, as the picture shows them: 8px between the first three, 7px
        // before the last, which ends at the list's edge.
        let slots: Vec<(f32, f32)> = (0..4)
            .map(|column| card_slot(PICTURED, 4, column))
            .collect();
        assert_eq!(
            slots,
            [(0., 254.), (262., 254.), (524., 254.), (785., 254.)]
        );
        // Tracks of 253.5px: the last card stays inside the list.
        assert_eq!(card_slot(1038., 4, 3), (784., 254.));
        // Four need 4 × 212 + 3 × 8 = 872.
        assert_eq!(card_columns(871.), 3);
        assert_eq!(card_columns(872.), 4);
        assert_eq!(card_columns(432.), 2);
        // Too narrow for one: the card keeps its least width.
        assert_eq!(card_columns(150.), 1);
        near(card_width(150., 1), CARD_MIN_WIDTH);
        assert_eq!(card_columns(0.), 1);
    }

    #[test]
    fn a_card_wider_than_its_track_keeps_the_text_to_the_tracks_width() {
        // Two device pixels to one: 253.5px is as near to the track as 254px, and narrower.
        near(card_spare(253.75, 2.), 0.5);
        // One to one: 254px is the nearest there is.
        near(card_spare(253.75, 1.), 0.);
        near(card_spare(253.5, 1.), 1.);
        // A card that was rounded down, or not at all, has nothing to spare.
        near(card_spare(253.25, 1.), 0.);
        near(card_spare(253.25, 2.), 0.);
        near(card_spare(254., 2.), 0.);
        near(card_spare(254., 0.), 0.);
    }

    #[test]
    fn places_the_cards_of_the_pictured_list() {
        let layout = lay_out(&cards(vec![
            section(
                "folder:lab",
                false,
                &[("a", 0), ("b", 0), ("c", 0), ("d", 0), ("e", 0)],
            ),
            section("folder:lab/fabric", false, &[("f", 0)]),
        ]));
        // This computer: 8px beneath the bar, a card high.
        assert_eq!(
            layout.local,
            Some(Rect {
                left: 0.,
                top: 8.,
                width: 254.,
                height: 52.
            })
        );
        let lab = &layout.sections[0];
        near(lab.top, 64.);
        near(lab.heading.expect("a heading").top, 72.);
        // The cards follow the heading and its gap, four to a row and the fifth beneath.
        let tops: Vec<f32> = lab.hosts.iter().map(|host| host.rect.top).collect();
        assert_eq!(tops, [104., 104., 104., 104., 164.]);
        near(lab.hosts[1].rect.left, 262.);
        near(lab.hosts[3].rect.right(), PICTURED);
        near(lab.hosts[4].rect.left, 0.);
        near(lab.bottom, 220.);
        let fabric = &layout.sections[1];
        near(fabric.top, 220.);
        near(fabric.hosts[0].rect.top, 260.);
        near(layout.height, 316.);
        assert_eq!(layout.header, None);
    }

    #[test]
    fn a_card_that_lists_rows_is_taller_and_its_neighbours_are_not() {
        assert_eq!(card_rows_height(0), 0.);
        // A hairline, 2px, the row between its margins, 4px.
        assert_eq!(card_rows_height(1), 35.);
        assert_eq!(card_rows_height(3), 89.);
        let layout = lay_out(&cards(vec![section(
            "folder:lab",
            false,
            &[("a", 0), ("b", 2), ("c", 0), ("d", 0), ("e", 0)],
        )]));
        let lab = &layout.sections[0];
        assert_eq!(lab.hosts[0].rect.height, 52.);
        assert_eq!(lab.hosts[1].rect.height, 52. + 62.);
        // The next row starts beneath the tallest card of this one.
        near(lab.hosts[4].rect.top, lab.hosts[1].rect.bottom() + CARD_GAP);
    }

    #[test]
    fn the_hosts_in_no_folder_have_no_heading_and_an_empty_folder_holds_a_place() {
        let shape = ListShape {
            local_rows: None,
            ..cards(vec![
                section("file:unfiled", true, &[("a", 0)]),
                section("folder:staging", false, &[]),
            ])
        };
        let layout = lay_out(&shape);
        assert_eq!(layout.local, None);
        let unfiled = &layout.sections[0];
        assert_eq!(unfiled.heading, None);
        near(unfiled.hosts[0].rect.top, 8.);
        near(unfiled.bottom, 64.);
        let staging = &layout.sections[1];
        let (kind, rect) = staging.empty.expect("a place to add a host");
        assert_eq!(kind, EmptyFolder::AddHost);
        near(rect.top, 64. + 8. + 28. + 4.);
        near(rect.height, 36.);
        near(staging.bottom, rect.bottom() + 4.);
        // While hosts are in the air it is where to drop them, the whole row of the grid.
        let dragging = lay_out(&ListShape {
            dragging: true,
            ..shape
        });
        let (kind, rect) = dragging.sections[1].empty.expect("where to drop");
        assert_eq!(kind, EmptyFolder::DropHere);
        near(rect.width, PICTURED);
    }

    /// The hosts with kept sessions that are no saved host follow the hosts in no folder,
    /// under a heading of their own where the folders have theirs; nothing is dropped
    /// among them and the arrow keys pass them by.
    #[test]
    fn the_hosts_that_are_not_saved_stand_between_the_unfiled_hosts_and_the_folders() {
        let sections = || {
            vec![
                section("file:unfiled", true, &[("a", 0)]),
                section("folder:lab", false, &[("b", 0)]),
            ]
        };
        let layout = lay_out(&ListShape {
            unsaved: vec![host("target:ops@build-01", 2)],
            unsaved_heading: true,
            ..cards(sections())
        });
        let unsaved = layout.unsaved.as_ref().expect("placed");
        assert_eq!(unsaved.key, UNSAVED_SECTION);
        // This computer ends at 64 and the unfiled hosts at 128.
        near(unsaved.top, 128.);
        near(unsaved.heading.expect("a heading").top, 136.);
        let card = &unsaved.hosts[0];
        near(card.rect.top, 168.);
        near(card.rect.height, HOST_CARD_HEIGHT + card_rows_height(2));
        near(unsaved.bottom, 286.);
        near(layout.sections[1].top, 286.);
        assert_eq!(layout.host("target:ops@build-01"), None);
        assert_eq!(layout.card_bounds("target:ops@build-01"), None);
        assert_eq!(
            hit_test(&layout, 10., 200.),
            None,
            "no host is dropped among them"
        );

        // As rows of the table.
        let layout = lay_out(&ListShape {
            unsaved: vec![host("target:ops@build-01", 2)],
            unsaved_heading: true,
            ..table(sections())
        });
        let unsaved = layout.unsaved.as_ref().expect("placed");
        near(unsaved.top, 102.);
        near(unsaved.heading.expect("a heading").top, 102.);
        near(unsaved.hosts[0].rect.top, 134.);
        near(unsaved.bottom, 226.);
        near(layout.sections[1].top, 232.);

        // A table a column sorts has no headings: they come ahead of its rows.
        let layout = lay_out(&ListShape {
            unsaved: vec![host("target:ops@build-01", 0)],
            sorted: vec![host("a", 0)],
            ..table(Vec::new())
        });
        let unsaved = layout.unsaved.as_ref().expect("placed");
        assert_eq!(unsaved.heading, None);
        near(unsaved.hosts[0].rect.top, 64.);
        near(layout.sorted[0].rect.top, 96.);
        // Without any there is no box for them.
        assert_eq!(lay_out(&cards(sections())).unsaved, None);
    }

    // The table.

    #[test]
    fn sizes_the_columns_of_the_table_like_a_css_grid() {
        let columns = table_columns(1039.);
        // 232px are fixed; the rest goes by 5.1 shares of 158.235px.
        near(columns[0], 36.);
        near(columns[1], 1.3 * 807. / 5.1);
        near(columns[2], 2. * 807. / 5.1);
        near(columns[3], 807. / 5.1);
        near(columns[4], 0.8 * 807. / 5.1);
        near(columns[5], 84.);
        near(columns[6], 112.);
        near(columns.iter().sum::<f32>(), 1039.);
        // At its least width every column still has more than its least.
        let least = table_columns(TABLE_MIN_WIDTH);
        near(least.iter().sum::<f32>(), TABLE_MIN_WIDTH);
        assert!(least[1] >= 160. && least[4] >= 90.);
        // Narrower still, a column whose share is too small keeps its least width and the
        // others share what is left.
        let narrow = table_columns(850.);
        near(narrow[1], 160.);
        near(narrow[2], 2. * (850. - 232. - 160.) / 3.8);
        near(narrow.iter().sum::<f32>(), 850.);
        let none = table_columns(100.);
        assert_eq!(
            [none[1], none[2], none[3], none[4]],
            [160., 200., 120., 90.]
        );
    }

    #[test]
    fn stacks_the_rows_of_the_table_beneath_its_header() {
        assert_eq!(table_rows_height(0), 0.);
        assert_eq!(table_rows_height(2), 60.);
        let layout = lay_out(&table(vec![
            section("file:unfiled", true, &[("a", 0)]),
            section("folder:lab", false, &[("b", 2), ("c", 0)]),
            section("folder:staging", false, &[]),
        ]));
        assert_eq!(layout.width, PICTURED);
        assert_eq!(layout.header.expect("a header").height, 32.);
        near(layout.local.expect("this computer").top, 32.);
        let unfiled = &layout.sections[0];
        near(unfiled.top, 64.);
        near(unfiled.bottom, 96.);
        // A heading keeps 6px above itself, outside its section's box.
        let lab = &layout.sections[1];
        near(lab.top, 102.);
        near(lab.heading.expect("a heading").height, 32.);
        near(lab.hosts[0].rect.top, 134.);
        near(lab.hosts[0].rect.height, 92.);
        near(lab.hosts[1].rect.top, 226.);
        near(lab.bottom, 258.);
        let (kind, rect) = layout.sections[2].empty.expect("a place to add a host");
        assert_eq!(kind, EmptyFolder::AddHost);
        near(rect.left, 32.);
        near(rect.height, 32.);
        near(layout.height, 258. + 6. + 32. + 32.);
        // A narrow tab does not squeeze the table.
        let narrow = lay_out(&ListShape {
            width: 500.,
            ..table(Vec::new())
        });
        assert_eq!(narrow.width, TABLE_MIN_WIDTH);
    }

    #[test]
    fn a_sorted_table_is_one_run_of_rows() {
        let layout = lay_out(&ListShape {
            local_rows: None,
            sorted: vec![host("a", 0), host("b", 1), host("c", 0)],
            ..table(Vec::new())
        });
        let tops: Vec<f32> = layout.sorted.iter().map(|host| host.rect.top).collect();
        assert_eq!(tops, [32., 64., 129.]);
        near(layout.height, 161.);
        assert_eq!(
            layout.card_bounds("b"),
            Some(CardBounds {
                top: 64.,
                left: 0.,
                width: PICTURED
            })
        );
        assert_eq!(layout.card_bounds("gone"), None);
    }

    // Where a drag would drop.

    fn two_rows_of_cards() -> ListLayout {
        lay_out(&ListShape {
            dragging: true,
            ..cards(vec![
                section(
                    "folder:lab",
                    false,
                    &[("a", 0), ("b", 0), ("c", 0), ("d", 0), ("e", 0), ("f", 0)],
                ),
                section("folder:staging", false, &[]),
            ])
        })
    }

    #[test]
    fn a_card_takes_a_line_in_the_gap_before_it() {
        let layout = two_rows_of_cards();
        // Over the left half of the second card: before it, the line in the middle of the gap.
        let hit = hit_test(&layout, 300., 120.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("b")));
        assert_eq!(
            hit.indicator,
            Some(Rect {
                left: 262. - 4. - 1.,
                top: 104.,
                width: 2.,
                height: 52.
            })
        );
        // Over its right half: before the third.
        let hit = hit_test(&layout, 450., 120.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("c")));
    }

    #[test]
    fn past_the_last_card_of_a_row_is_before_the_first_of_the_next() {
        let layout = two_rows_of_cards();
        let hit = hit_test(&layout, 1030., 120.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("e")));
        let line = hit.indicator.expect("a line");
        near(line.left, PICTURED + 4. - 1.);
        near(line.top, 104.);
        // Past the last card of the last row: at the end.
        let hit = hit_test(&layout, 900., 180.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", None));
        near(hit.indicator.expect("a line").left, 262. + 254. + 4. - 1.);
    }

    #[test]
    fn the_pointer_is_level_with_a_row_down_to_four_pixels_beneath_it() {
        let layout = two_rows_of_cards();
        // The heading is above every row: the first one.
        assert_eq!(
            hit_test(&layout, 10., 80.).expect("over the folder").target,
            target("folder:lab", Some("a"))
        );
        assert_eq!(
            hit_test(&layout, 10., 160.)
                .expect("over the folder")
                .target,
            target("folder:lab", Some("a"))
        );
        assert_eq!(
            hit_test(&layout, 10., 161.)
                .expect("over the folder")
                .target,
            target("folder:lab", Some("e"))
        );
        // Beneath the last row it is still the last row.
        assert_eq!(
            hit_test(&layout, 10., 219.)
                .expect("over the folder")
                .target,
            target("folder:lab", Some("e"))
        );
    }

    #[test]
    fn an_empty_folder_takes_the_drop_and_shows_no_line() {
        let layout = two_rows_of_cards();
        let staging = &layout.sections[1];
        let hit = hit_test(&layout, 500., staging.top + 50.).expect("over the folder");
        assert_eq!(hit.target, target("folder:staging", None));
        assert_eq!(hit.indicator, None);
        // This computer is in no section, and neither is what is past the last one.
        assert_eq!(hit_test(&layout, 10., 30.), None);
        assert_eq!(hit_test(&layout, 10., layout.height + 1.), None);
    }

    #[test]
    fn a_row_of_the_table_takes_a_line_above_or_below() {
        let layout = lay_out(&table(vec![section(
            "folder:lab",
            false,
            &[("a", 0), ("b", 0), ("c", 0)],
        )]));
        let lab = &layout.sections[0];
        let top = lab.hosts[0].rect.top;
        // The upper half of the second row: before it.
        let hit = hit_test(&layout, 400., top + 32. + 10.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("b")));
        assert_eq!(
            hit.indicator,
            Some(Rect {
                left: 0.,
                top: top + 32. - 1.,
                width: PICTURED,
                height: 2.
            })
        );
        // Its lower half: before the third.
        let hit = hit_test(&layout, 400., top + 32. + 20.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("c")));
        // The lower half of the last row: at the end, the line beneath it.
        let hit = hit_test(&layout, 400., top + 64. + 20.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", None));
        near(hit.indicator.expect("a line").top, top + 96. - 1.);
        // The heading is above every row.
        let hit = hit_test(&layout, 400., lab.top + 5.).expect("over the folder");
        assert_eq!(hit.target, target("folder:lab", Some("a")));
        // The gap above the heading belongs to no section.
        assert_eq!(hit_test(&layout, 400., lab.top - 3.), None);
    }

    // What is drawn, and scrolling.

    #[test]
    fn draws_what_is_within_reach_of_the_visible_part() {
        let rect = Rect {
            left: 0.,
            top: 2000.,
            width: 100.,
            height: 52.,
        };
        // Scrolled to the top of a list 700px high, it is too far below.
        assert!(!is_near(&rect, 0., 700.));
        assert!(is_near(&rect, 700., 700.));
        assert!(is_near(&rect, 2600., 700.));
        // And too far above.
        assert!(!is_near(&rect, 2653., 700.));
    }

    #[test]
    fn scrolls_just_enough_to_show_a_box() {
        let rect = Rect {
            left: 0.,
            top: 300.,
            width: 100.,
            height: 52.,
        };
        assert_eq!(scroll_to_show(&rect, 0., 400., 0.), None);
        assert_eq!(scroll_to_show(&rect, 320., 400., 0.), Some(300.));
        assert_eq!(scroll_to_show(&rect, 0., 340., 0.), Some(12.));
        // The table's header covers the top of the list.
        assert_eq!(scroll_to_show(&rect, 290., 400., 32.), Some(268.));
        assert_eq!(scroll_to_show(&rect, 0., 0., 0.), None);
    }

    #[test]
    fn a_drag_near_an_edge_scrolls_the_list() {
        assert_eq!(edge_scroll(120., 100., 700.), -SCROLL_STEP);
        assert_eq!(edge_scroll(400., 100., 700.), 0.);
        assert_eq!(edge_scroll(660., 100., 700.), SCROLL_STEP);
    }
}
