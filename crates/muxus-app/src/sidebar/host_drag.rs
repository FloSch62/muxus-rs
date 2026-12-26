//! What is being dragged, for every place that lists hosts. The sidebar tree
//! and the hosts tab each start drags and each take drops, so the source lives
//! here rather than in either of them: a card picked up in the tab can then be
//! dropped on a folder in the sidebar, and the other way round.
//! Port of `client/src/state/host-drag.ts`: the store is a plain value the window keeps.

use crate::sidebar::tree_dnd::DragSource;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostDragState {
    pub source: Option<DragSource>,
    /// The canvas shows where the hosts would open, so the hosts tab under the pointer shows
    /// no place of its own.
    pub over_canvas: bool,
}

impl HostDragState {
    pub fn set_source(&mut self, source: Option<DragSource>) {
        self.source = source;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::tree_dnd::DraggedHost;

    #[test]
    fn starts_with_nothing_dragged_and_keeps_the_source_it_is_given() {
        let mut drag = HostDragState::default();
        assert_eq!((&drag.source, drag.over_canvas), (&None, false));

        let source = DragSource::Host {
            hosts: vec![DraggedHost {
                host_key: "ssh:router".into(),
                parent_key: "folder:lab".into(),
            }],
        };
        drag.over_canvas = true;
        drag.set_source(Some(source.clone()));
        assert_eq!(drag.source, Some(source));

        // Letting go ends the drag; where the pointer is stays what the canvas last said.
        drag.set_source(None);
        assert_eq!((&drag.source, drag.over_canvas), (&None, true));
    }
}
