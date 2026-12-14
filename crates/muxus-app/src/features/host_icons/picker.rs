//! What the host icon picker shows and where its keys move the focus. Port of
//! the logic in `client/src/components/HostIconPicker.tsx`, without the view.

use super::catalog::{
    HOST_ICON_SECTIONS, HostIconEntry, HostIconSection, host_icon_entry, search_host_icons,
};

pub const CELL: f32 = 32.;
pub const CELL_GAP: f32 = 4.;
pub const COLUMNS: usize = 9;
pub const PADDING: f32 = 12.;
/// The popover's width: nine cells, the gaps between them and the padding.
pub const POPOVER_WIDTH: f32 =
    COLUMNS as f32 * CELL + (COLUMNS - 1) as f32 * CELL_GAP + 2. * PADDING;

/// The catalog entry the picker shows as chosen. Several hosts with different
/// icons (`mixed`) choose nothing, not even the default; an id this build does
/// not know shows as the default.
pub fn chosen_entry(value: Option<&str>, mixed: bool) -> Option<&'static HostIconEntry> {
    if mixed { None } else { host_icon_entry(value) }
}

/// The text on the picker's button.
pub fn button_label(value: Option<&str>, mixed: bool) -> &'static str {
    if mixed {
        return "Mixed";
    }
    chosen_entry(value, mixed).map_or("Default", |entry| entry.label)
}

/// The button's accessible name.
pub fn button_accessible_label(value: Option<&str>, mixed: bool) -> String {
    let what = if mixed {
        "mixed"
    } else {
        chosen_entry(value, mixed).map_or("default", |entry| entry.label)
    };
    format!("Host icon: {what}")
}

/// The "Default" row is pressed when no known icon is chosen and the hosts agree.
pub fn default_pressed(value: Option<&str>, mixed: bool) -> bool {
    !mixed && chosen_entry(value, mixed).is_none()
}

/// One cell the arrow keys walk: the "Default" row or an icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerCell {
    Default,
    Icon(&'static str),
}

/// The popover's contents for a query.
#[derive(Clone, Debug, PartialEq)]
pub struct PickerContents {
    /// The "Default" row, shown unless a search leaves it out.
    pub show_default: bool,
    /// The sections with a match, each with its label and icons in catalog order.
    pub sections: Vec<(HostIconSection, &'static str, Vec<&'static HostIconEntry>)>,
    /// What the popover says when nothing matches.
    pub empty_message: Option<String>,
    /// The icon Enter in the search field picks.
    pub enter_choice: Option<&'static str>,
}

impl PickerContents {
    pub fn new(query: &str) -> Self {
        let trimmed = query.trim();
        let matches = search_host_icons(query);
        let searching = !trimmed.is_empty();
        let show_default = !searching || "default".contains(&trimmed.to_lowercase());
        let sections = HOST_ICON_SECTIONS
            .iter()
            .filter_map(|&(section, label)| {
                let icons: Vec<_> = matches
                    .iter()
                    .copied()
                    .filter(|icon| icon.section == section)
                    .collect();
                (!icons.is_empty()).then_some((section, label, icons))
            })
            .collect();
        PickerContents {
            show_default,
            sections,
            empty_message: (matches.is_empty() && !show_default)
                .then(|| format!("No icon matches \u{201c}{trimmed}\u{201d}.")),
            enter_choice: matches.first().filter(|_| searching).map(|icon| icon.id),
        }
    }

    /// The cells in the order they are drawn, each with the row and column it
    /// is drawn in. "Default" spans its row from the first column, and every
    /// section starts a new row.
    pub fn grid(&self) -> PickerGrid {
        let mut cells = Vec::new();
        let mut row = 0;
        if self.show_default {
            cells.push((PickerCell::Default, row, 0));
            row += 1;
        }
        for (_, _, icons) in &self.sections {
            for (index, icon) in icons.iter().enumerate() {
                cells.push((
                    PickerCell::Icon(icon.id),
                    row + index / COLUMNS,
                    index % COLUMNS,
                ));
            }
            row += icons.len().div_ceil(COLUMNS);
        }
        PickerGrid { cells }
    }
}

/// The keys that move the focus between cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerKey {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PickerGrid {
    cells: Vec<(PickerCell, usize, usize)>,
}

impl PickerGrid {
    pub fn cells(&self) -> impl Iterator<Item = PickerCell> + '_ {
        self.cells.iter().map(|(cell, _, _)| *cell)
    }

    pub fn cell(&self, index: usize) -> Option<PickerCell> {
        self.cells.get(index).map(|(cell, _, _)| *cell)
    }

    /// Where `key` moves the focus from the cell at `focused` (none when the
    /// focus is outside the grid). Arrow keys walk the cells by where they are
    /// drawn, across the sections: up and down go to the nearest column of the
    /// next row that has cells. `None` leaves the focus where it is.
    pub fn move_focus(&self, focused: Option<usize>, key: PickerKey) -> Option<usize> {
        let last = self.cells.len().checked_sub(1)?;
        let index = match focused {
            Some(index) if index <= last => index,
            _ => return Some(0),
        };
        match key {
            PickerKey::Home => Some(0),
            PickerKey::End => Some(last),
            PickerKey::Left => Some(index.saturating_sub(1)),
            PickerKey::Right => Some((index + 1).min(last)),
            PickerKey::Up | PickerKey::Down => {
                let (_, from_row, from_column) = self.cells[index];
                let down = key == PickerKey::Down;
                let beyond = self.cells.iter().enumerate().filter(|(_, (_, row, _))| {
                    if down {
                        *row > from_row
                    } else {
                        *row < from_row
                    }
                });
                let row = if down {
                    beyond.clone().map(|(_, (_, row, _))| *row).min()
                } else {
                    beyond.clone().map(|(_, (_, row, _))| *row).max()
                }?;
                beyond
                    .filter(|(_, (_, candidate, _))| *candidate == row)
                    .min_by_key(|(_, (_, _, column))| column.abs_diff(from_column))
                    .map(|(index, _)| index)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(contents: &PickerContents) -> Vec<&'static str> {
        contents
            .sections
            .iter()
            .flat_map(|(_, _, icons)| icons.iter().map(|icon| icon.id))
            .collect()
    }

    #[test]
    fn is_as_wide_as_nine_cells_and_their_gaps() {
        assert_eq!(POPOVER_WIDTH, 344.);
    }

    #[test]
    fn labels_the_button_with_the_chosen_icon() {
        assert_eq!(button_label(Some("ubuntu"), false), "Ubuntu");
        assert_eq!(button_label(None, false), "Default");
        assert_eq!(button_label(Some("not-an-icon"), false), "Default");
        assert_eq!(button_label(Some("ubuntu"), true), "Mixed");
        assert_eq!(
            button_accessible_label(Some("ubuntu"), false),
            "Host icon: Ubuntu"
        );
        assert_eq!(button_accessible_label(None, false), "Host icon: default");
        assert_eq!(button_accessible_label(None, true), "Host icon: mixed");
    }

    #[test]
    fn presses_default_only_when_no_known_icon_is_chosen() {
        assert!(default_pressed(None, false));
        assert!(default_pressed(Some("not-an-icon"), false));
        assert!(!default_pressed(Some("vm"), false));
        assert!(!default_pressed(None, true));
    }

    #[test]
    fn lists_default_and_every_section_without_a_query() {
        let contents = PickerContents::new("");
        assert!(contents.show_default);
        assert_eq!(contents.sections.len(), 5);
        assert_eq!(contents.sections[1].1, "Operating systems");
        assert_eq!(ids(&contents).len(), 99);
        assert_eq!(contents.enter_choice, None);
        assert_eq!(contents.empty_message, None);
    }

    #[test]
    fn keeps_default_while_the_query_spells_it() {
        let contents = PickerContents::new(" DEF ");
        assert!(contents.show_default);
        assert!(ids(&contents).is_empty());
        assert_eq!(contents.empty_message, None);
        assert!(!PickerContents::new("k8s").show_default);
    }

    #[test]
    fn says_so_when_nothing_matches() {
        let contents = PickerContents::new("  zzz ");
        assert!(!contents.show_default);
        assert!(contents.sections.is_empty());
        assert_eq!(
            contents.empty_message.as_deref(),
            Some("No icon matches \u{201c}zzz\u{201d}.")
        );
        assert_eq!(contents.enter_choice, None);
    }

    #[test]
    fn picks_the_first_match_on_enter() {
        assert_eq!(PickerContents::new("nas").enter_choice, Some("storage"));
        assert_eq!(PickerContents::new("k8s").enter_choice, Some("kubernetes"));
        let contents = PickerContents::new("linux");
        assert_eq!(contents.sections.len(), 1);
        assert_eq!(contents.sections[0].0, HostIconSection::Os);
    }

    #[test]
    fn walks_the_cells_by_where_they_are_drawn() {
        let grid = PickerContents::new("").grid();
        let at = |index: usize| grid.cell(index).unwrap();
        assert_eq!(at(0), PickerCell::Default);
        assert_eq!(grid.move_focus(None, PickerKey::Down), Some(0));
        assert_eq!(grid.move_focus(Some(0), PickerKey::Left), Some(0));
        assert_eq!(grid.move_focus(Some(0), PickerKey::Down), Some(1));
        assert_eq!(at(1), PickerCell::Icon("server"));
        // Column 5 of the first general row goes up to the default row, the only cell there.
        assert_eq!(grid.move_focus(Some(6), PickerKey::Up), Some(0));
        assert_eq!(grid.move_focus(Some(1), PickerKey::Down), Some(10));
        assert_eq!(grid.move_focus(Some(1), PickerKey::Right), Some(2));
        assert_eq!(grid.move_focus(Some(0), PickerKey::End), Some(99));
        assert_eq!(grid.move_focus(Some(99), PickerKey::Right), Some(99));
        assert_eq!(grid.move_focus(Some(99), PickerKey::Down), None);
        assert_eq!(grid.move_focus(Some(0), PickerKey::Up), None);
        assert_eq!(grid.move_focus(Some(40), PickerKey::Home), Some(0));
    }

    #[test]
    fn moves_up_into_a_short_row_to_its_nearest_cell() {
        let grid = PickerContents::new("").grid();
        // 36 general (rows 1-4), 27 os (rows 5-7), 13 platforms: rows 8 (9 icons) and 9 (4 icons).
        let platforms = 1 + 36 + 27;
        assert_eq!(grid.cell(platforms), Some(PickerCell::Icon("docker")));
        let last_column_of_row_8 = platforms + 8;
        let row_9 = platforms + 9;
        assert_eq!(
            grid.move_focus(Some(last_column_of_row_8), PickerKey::Down),
            Some(row_9 + 3)
        );
        let network = platforms + 13;
        assert_eq!(grid.cell(network), Some(PickerCell::Icon("cisco")));
        assert_eq!(
            grid.move_focus(Some(network + 8), PickerKey::Up),
            Some(row_9 + 3)
        );
        assert_eq!(
            grid.move_focus(Some(row_9 + 1), PickerKey::Down),
            Some(network + 1)
        );
    }

    #[test]
    fn has_nowhere_to_go_without_cells() {
        let grid = PickerContents::new("zzz").grid();
        assert_eq!(grid.cells().count(), 0);
        assert_eq!(grid.move_focus(None, PickerKey::Down), None);
    }
}
