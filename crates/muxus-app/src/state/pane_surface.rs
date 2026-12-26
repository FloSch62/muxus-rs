//! What a tab paints its pane with, when that is not the sheet color: a terminal's scheme
//! background (`client/src/state/pane-surface.ts`). The pane's sheet takes it under the
//! terminal, so the two meet in one color at the sheet's rounded corners.

use std::collections::HashMap;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneSurfaces {
    colors: HashMap<String, String>,
}

impl PaneSurfaces {
    /// The color a tab paints its pane with, if it has one of its own.
    pub fn color(&self, tab_id: &str) -> Option<&str> {
        self.colors.get(tab_id).map(String::as_str)
    }

    /// Set or take away a tab's color; whether that changed anything.
    pub fn set(&mut self, tab_id: &str, color: Option<&str>) -> bool {
        if self.color(tab_id) == color {
            return false;
        }
        match color {
            Some(color) => {
                self.colors.insert(tab_id.to_owned(), color.to_owned());
            }
            None => {
                self.colors.remove(tab_id);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_a_color_for_each_tab_and_reports_only_changes() {
        let mut surfaces = PaneSurfaces::default();
        assert!(surfaces.set("a", Some("#101010")));
        assert!(!surfaces.set("a", Some("#101010")));
        assert_eq!(surfaces.color("a"), Some("#101010"));
        assert!(!surfaces.set("b", None));
        assert!(surfaces.set("a", None));
        assert_eq!(surfaces.color("a"), None);
    }
}
