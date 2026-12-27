//! Dragging hosts in the hosts tab (`components/hosts/useHostsDnd.ts` at v0.18.0): one
//! set of listeners on the list resolves the pointer to a section and a place among its
//! hosts from the boxes of the list, so the line that is drawn is exactly where the drop
//! lands. The rules are `hosts::sections`; the boxes are `layout.rs`.
//!
//! The drag itself is shared with the sidebar's tree: a host picked up here can be dropped
//! on a folder there, and one dragged from the tree lands here. The window keeps what is
//! in the air for both (`HostDragState`): the tab says when a drag starts here, and is
//! told of one that started elsewhere.

use std::sync::Arc;

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    App, AppContext, BoxShadow, Context, Div, DragMoveEvent, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, Render, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, point, px,
};
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::zoom::unzoom;

use super::controls::place;
use super::layout::{Rect, edge_scroll, hit_test};
use super::view::{HostsTab, HostsTabEvent};
use crate::hosts::sections::{can_drop_on_section, plan_section_drop, same_section_target};
use crate::hosts::tree::{RowNode, VisibleNode};
use crate::sidebar::tree_dnd::{DragSource, drag_source_for_row};

/// What travels with a host dragged out of the hosts tab. The drag's source itself is kept
/// by the tab, and by the window for every other place that takes hosts, from the moment
/// the drag starts.
#[derive(Clone, Debug)]
pub struct DraggedHosts {
    /// The host the drag was started on.
    pub key: String,
}

/// The picture under the pointer while dragging: the host's name, or how many hosts.
pub struct HostsDragPreview {
    text: SharedString,
}

impl HostsDragPreview {
    pub(super) fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl Render for HostsDragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = theme.palette;
        div()
            .px(px(10.))
            .py(px(3.))
            .rounded(px(6.))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.divider)
            .child(
                label(self.text.clone())
                    .size(theme.typography.body2.size)
                    .color(p.text.primary)
                    .no_truncate(),
            )
    }
}

/// The line that says where dragged hosts would land.
pub(super) fn drop_line(rect: Rect, theme: &Theme) -> Div {
    let p = theme.palette;
    place(div(), &rect)
        .rounded(px(2.))
        .bg(p.primary.main)
        .shadow(vec![BoxShadow {
            color: alpha(p.primary.main, 0.55),
            offset: point(px(0.), px(0.)),
            blur_radius: px(8.),
            spread_radius: px(0.),
            inset: false,
        }])
}

impl HostsTab {
    /// Whether a host is among those in the air (`draggedKeys`).
    pub(super) fn dragged(&self, key: &str) -> bool {
        matches!(&self.drag.source, Some(DragSource::Host { hosts })
            if hosts.iter().any(|host| host.host_key == key))
    }

    pub(super) fn clear_drop_target(&mut self) {
        self.drop_target = None;
        self.indicator = None;
    }

    /// `onDragStart`: what dragging a host picks up, and the words under the pointer. A
    /// host inside a selection of several brings the whole selection along.
    fn start_drag(&mut self, key: &str, cx: &mut Context<Self>) -> Option<String> {
        let host = self.host_by_key.get(key)?.clone();
        let parent_key = self
            .sections
            .iter()
            .find(|section| section.hosts.contains(&host))?
            .key
            .clone();
        // Only the node and its key are read to decide what a drag picks up.
        let row = VisibleNode {
            node: RowNode::Host {
                host: host.clone(),
                parent_key,
            },
            key: key.to_string(),
            depth: 0,
            level: 1,
            pos_in_set: 1,
            set_size: 1,
            expanded: None,
            rail_color: None,
            ancestors: Arc::from(Vec::<String>::new()),
            host: None,
        };
        let source = drag_source_for_row(&row, &self.tree, &self.selection.keys)?;
        let text = match &source {
            DragSource::Host { hosts } if hosts.len() > 1 => format!("{} hosts", hosts.len()),
            _ => host.display_name().to_string(),
        };
        self.clear_drop_target();
        self.drag.set_source(Some(source.clone()));
        self.drag_from_here = true;
        cx.emit(HostsTabEvent::DragStarted(source));
        cx.notify();
        Some(text)
    }

    /// A host's line can be dragged: to another folder, to the sidebar, or onto a pane.
    pub(super) fn draggable(
        &self,
        line: Stateful<Div>,
        key: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tab = cx.entity().downgrade();
        line.on_drag(
            DraggedHosts {
                key: key.to_string(),
            },
            move |dragged, _, _, cx: &mut App| {
                let text = tab
                    .update(cx, |this, cx| this.start_drag(&dragged.key, cx))
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                cx.new(|_| HostsDragPreview { text: text.into() })
            },
        )
    }

    /// The list's drag listeners: where the pointer is among the hosts, and the drop.
    pub(super) fn drop_zone(&self, list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        list.on_drag_move(
            cx.listener(|this, event: &DragMoveEvent<DraggedHosts>, _, cx| {
                let position = event.event.position;
                if event.bounds.contains(&position) {
                    this.drag_moved(position, cx);
                } else {
                    this.drag_left(cx);
                }
            }),
        )
        .on_drop(cx.listener(|this, _: &DraggedHosts, _, cx| this.drop_dragged(cx)))
    }

    /// `onDragOver`: hosts in the air moved to `position` of the window, over the
    /// list. The tab calls it for a drag that started here; the window calls it for one
    /// that started in the sidebar.
    pub fn drag_moved(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(source @ DragSource::Host { .. }) = self.drag.source.clone() else {
            return;
        };
        if !self.droppable() {
            return;
        }
        // The canvas shows where the hosts would open: the tab shows no place of its own.
        if self.drag.over_canvas {
            self.drag_left(cx);
            return;
        }
        // A drag does not scroll the list it is over by itself.
        let shown = self.scroll.bounds();
        let step = edge_scroll(
            unzoom(position.y),
            unzoom(shown.top()),
            unzoom(shown.bottom()),
        );
        if step != 0. {
            let offset = self.scroll.offset();
            let furthest = self.scroll.max_offset().y;
            self.scroll.set_offset(point(
                offset.x,
                (offset.y - px(step)).clamp(-furthest, px(0.)),
            ));
            cx.notify();
        }
        let (x, y) = self.in_list(position);
        let hit = hit_test(&self.layout, x, y);
        let section = hit.as_ref().and_then(|hit| {
            self.sections
                .iter()
                .find(|section| section.key == hit.target.section_key)
        });
        let (Some(hit), Some(section)) = (hit, section) else {
            self.drag_left(cx);
            return;
        };
        if !can_drop_on_section(&source, section) {
            self.drag_left(cx);
            return;
        }
        if same_section_target(self.drop_target.as_ref(), Some(&hit.target)) {
            return;
        }
        // Where the hosts already are there is nothing to announce.
        self.indicator = plan_section_drop(&source, section, &hit.target).and(hit.indicator);
        self.drop_target = Some(hit.target);
        cx.notify();
    }

    /// `onDragLeave`: the pointer left the list, or is over nothing that takes a drop.
    pub fn drag_left(&mut self, cx: &mut Context<Self>) {
        if self.drop_target.is_some() || self.indicator.is_some() {
            self.clear_drop_target();
            cx.notify();
        }
    }

    /// `onDrop`: the hosts were let go over the list. Where that changes something, the
    /// window is asked to file them and to write their order.
    pub fn drop_dragged(&mut self, cx: &mut Context<Self>) {
        let plan = match (&self.drag.source, &self.drop_target) {
            (Some(source), Some(target)) => self
                .sections
                .iter()
                .find(|section| section.key == target.section_key)
                .and_then(|section| plan_section_drop(source, section, target)),
            _ => None,
        };
        self.end_drag(cx);
        if let Some(plan) = plan {
            cx.emit(HostsTabEvent::DropHosts(plan));
        }
    }

    /// `onDragEnd`.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        self.drag.set_source(None);
        self.clear_drop_target();
        if self.drag_from_here {
            self.drag_from_here = false;
            cx.emit(HostsTabEvent::DragEnded);
        }
        cx.notify();
    }

    /// The drag may end over the sidebar or a pane, or be cancelled with Escape: it leaves
    /// no line and no faded card behind.
    pub(super) fn settle_drag(&mut self, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            return;
        }
        if self.drag_from_here {
            self.end_drag(cx);
        } else if self.drop_target.is_some() || self.indicator.is_some() {
            self.clear_drop_target();
        }
    }
}
