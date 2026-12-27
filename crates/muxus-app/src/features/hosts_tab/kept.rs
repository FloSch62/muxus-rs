//! What the hosts tab says and offers of the servers that keep a host's sessions: the
//! notes and the mark in the line that says where a host lives (`RunningLine` of
//! `HostCard.tsx`), the hosts with kept sessions that are no saved host
//! (`UnsavedRexHost` of `HostTable.tsx`, under "Session hosts not saved" in
//! `HostsViewImpl.tsx`), and the drag of a session among the sessions of its host
//! (`SessionRow.tsx` with `state/session-drag.ts`).
//!
//! What a mark says is `features::rex::host_mark`'s, as in the Hosts panel; here it is put
//! on the tab's cards and rows, and what it asks goes to the window.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use muxus_core::environments::SessionServer;
use muxus_ui::color::try_hex;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Div, DragMoveEvent, FocusHandle, InteractiveElement,
    IntoElement, ParentElement, Pixels, Point, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Task, Window, div, px,
};
use muxus_ui::label::Label;
use muxus_ui::theme::Theme;

use super::card::RunItem;
use super::controls::{HeadingLook, heading};
use super::dnd::HostsDragPreview;
use super::layout::{PlacedSection, Rect};
use super::rows::ROW_GAP;
use super::view::{HostsTab, HostsTabEvent, now_ms};
use crate::features::environments::model::LOCAL_ENVIRONMENT_KEY;
use crate::features::rex::host_mark::{
    AGO_TICK_MS, MarkLink, host_mark, host_mark_element, host_mark_speaks, host_notes,
    host_notes_element, listing_stale, mark_link,
};
use crate::features::rex::save_host::typed_target;
use crate::hosts::VisibleNode;
use crate::hosts::session_row_actions::move_session_row;
use crate::hosts::sidebar_sessions::{HostSessionRow, KeptListing, SessionNode, SessionStep};
use crate::sidebar::row_style::{TREE_BASE_INSET, indent_px};
use crate::sidebar::session_drag::{SessionDrag, SessionDragSource, SessionDropTarget};
use crate::state::tab_state::Edge;

/// What a host with kept sessions that is no saved host asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum UnsavedAsk {
    /// A click on it: open it as it was typed, as `open_host` decides; `new_session` for
    /// a middle click and for its +.
    Open { new_session: bool },
    /// Its + where new terminals are set to be asked for: an ordinary session, or one of
    /// `servers`.
    NewSessionMenu {
        position: Point<Pixels>,
        servers: Vec<SessionServer>,
    },
    /// Its menu (`RexHostMenu`).
    Menu(Point<Pixels>),
    /// "Save as host": the editor opens filled in with it.
    Save,
}

/// The row of a session out of a list of the window, the Hosts panel's or a hosts tab's, on
/// its way to another place among the sessions of its host, to a pane or to a row of tabs.
/// It is the row's one drag (`draggable` of `sidebar/SessionRow.tsx`), and what it is let go
/// on says what it was. A row that has a tab in the window acts as that tab once it leaves
/// the list (`tabDragHandlers(tab)`); one that has none is a listed session
/// (`beginSessionDrag` and `draggedSession` of `canvas-drop.ts`): where it is let go it
/// opens as a press on its row opens it, and what opened is put there.
#[derive(Clone, Debug, PartialEq)]
pub struct DraggedSession {
    pub node: Arc<SessionNode>,
}

/// What the tab keeps for the hosts that keep sessions.
#[derive(Default)]
pub(super) struct KeptTab {
    /// The session being dragged among its neighbours, and where it would land
    /// (`useSessionDragStore`).
    pub(super) drag: SessionDrag,
    /// The row the pointer was last over while it aimed.
    aimed_row: Option<String>,
    /// The canvas aims at a place for the session in the air: it takes what is let go
    /// there, ahead of every row.
    canvas_aims: bool,
    /// The keyboard focus of the rows beneath the hosts, by row: each is a tab stop of its
    /// own (`SessionRows`).
    row_focus: RefCell<HashMap<String, FocusHandle>>,
    /// The keyboard focus of the lines of what is no saved host, by its key: the head of a
    /// `RunCard` and a `RunTableRow` are tab stops of their own.
    run_focus: RefCell<HashMap<String, FocusHandle>>,
    /// Writes "read 5 min ago" again while a line says it.
    ago_tick: Option<Task<()>>,
}

/// The row of a kept session, or of one of its terminals, the pointer is asked about.
struct SessionRowUnder<'a> {
    row: &'a str,
    host: &'a str,
    session: &'a str,
    /// The session's own row, not one of its terminals.
    is_session: bool,
}

impl HostsTab {
    /// What was read of the servers that keep sessions on the host of `key`.
    pub(super) fn kept_of(&self, key: &str) -> Option<&KeptListing> {
        self.sessions
            .by_key
            .get(key)
            .and_then(|entry| entry.kept.as_ref())
    }

    /// `RunningLine`: where a host lives, and after it what its servers have to say: that
    /// the sessions listed are what was last read, and the way out of that. The address
    /// keeps its room; a narrow line drops how old the listing is, then that it is, and
    /// keeps the way out. `note` is said ahead of the mark, such as the way to save the
    /// host; `group` is the line's, whose hover hides the dot of a note.
    pub(super) fn running_line(
        &self,
        key: &str,
        text: Label,
        note: Option<AnyElement>,
        group: &SharedString,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let kept = self.kept_of(key);
        let stale = kept.filter(|kept| listing_stale(Some(kept)));
        let now = now_ms();
        let mut said = div().min_w_0().overflow_hidden().child(text);
        said = if stale.is_some() {
            said.flex_initial()
        } else {
            said.flex_1()
        };
        let mut line = div()
            .flex()
            .items_center()
            .gap(px(ROW_GAP))
            .min_w_0()
            .child(said);
        if let Some(stale) = stale {
            line = line.child(host_notes_element(&host_notes(stale, now), group, theme));
        }
        line = line.children(note);
        if let Some(kept) = kept
            && let Some(mark) = host_mark(kept, stale.is_some(), now)
        {
            let tab = cx.entity().downgrade();
            let host = kept.host.key.clone();
            line = line.child(host_mark_element(
                &format!("tab-{key}"),
                &mark,
                0.,
                theme,
                move |ask, _, cx| {
                    let key = host.clone();
                    let _ = tab.update(cx, |_, cx| {
                        cx.emit(HostsTabEvent::KeptMark { key, ask });
                    });
                },
            ));
        }
        line
    }

    /// The ages the lines say ("read 5 min ago", "Last seen 5 min ago") are written again
    /// every half minute, while a host is listed as it was last seen.
    pub(super) fn tick_ages(&mut self, cx: &mut Context<Self>) {
        let stale = self
            .feed
            .listings
            .iter()
            .any(|listing| listing_stale(Some(listing)));
        if !stale {
            self.kept.ago_tick = None;
            return;
        }
        if self.kept.ago_tick.is_some() {
            return;
        }
        self.kept.ago_tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(AGO_TICK_MS))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// Whether `key` is a host with kept sessions that is no saved host.
    pub(super) fn is_unsaved(&self, key: &str) -> bool {
        self.sessions.unsaved.iter().any(|unsaved| unsaved == key)
    }

    /// The hosts with kept sessions that are no saved host, as the list shows them. They
    /// are no kind of saved host, so they show while every kind does (`unsavedKeys`).
    pub(super) fn unsaved_keys(&self) -> Vec<&String> {
        if self.kind.is_some() {
            return Vec::new();
        }
        self.sessions
            .unsaved
            .iter()
            .filter(|key| self.kept_of(key).is_some())
            .collect()
    }

    /// `UnsavedRexHost`: a host with kept sessions that is no saved host, as the card or
    /// the row that lists it. It has no folder to be listed in; saving it makes a host of
    /// it that has.
    fn unsaved_item(&self, key: &str) -> Option<RunItem> {
        let kept = self.kept_of(key)?;
        let host = &kept.host;
        Some(RunItem {
            key: key.to_string(),
            title: host.label.clone().into(),
            subtitle: "Not saved",
            glyph: "DnsOutlined",
            color: host.color().and_then(try_hex),
            plain_label: "New session",
            // Beside a mark that is spelled out there is no room for a second one: the
            // menu saves too. And only a destination can be saved.
            save: typed_target(host).is_some() && !host_mark_speaks(kept),
        })
    }

    /// The way to save a host that is not saved, in its line ahead of its server's mark.
    pub(super) fn save_link(
        &self,
        item: &RunItem,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !item.save {
            return None;
        }
        let tab = cx.entity().downgrade();
        let key = item.key.clone();
        Some(
            div()
                .flex()
                .flex_none()
                .child(mark_link(
                    &format!("tab-save-{}", item.key),
                    MarkLink {
                        words: "Save as host".into(),
                        tooltip: "Save it as a host, so it can go in a folder".into(),
                        warning: false,
                        joined: false,
                        end_inset: 0.,
                        shrinks: false,
                    },
                    theme,
                    move |_, cx| {
                        let key = key.clone();
                        let _ = tab.update(cx, |_, cx| {
                            cx.emit(HostsTabEvent::UnsavedHost {
                                key,
                                ask: UnsavedAsk::Save,
                            });
                        });
                    },
                ))
                .into_any_element(),
        )
    }

    /// The group "Session hosts not saved": its heading where the list follows the
    /// folders, and its hosts that are near.
    pub(super) fn unsaved_group(
        &self,
        placed: &PlacedSection,
        near: &dyn Fn(&Rect) -> bool,
        theme: &Theme,
        window: &muxus_ui::gpui_kit::Window,
        cx: &mut Context<Self>,
        out: &mut Vec<AnyElement>,
    ) {
        let cards = self.cards();
        if let Some(rect) = placed.heading.filter(|rect| near(rect)) {
            out.push(
                heading(
                    "hosts-tab-heading-unsaved".into(),
                    HeadingLook {
                        glyph: "DnsOutlined",
                        color: None,
                        label: "Session hosts not saved".into(),
                        count: Some(placed.hosts.len()),
                        tooltip: Some(
                            "Rex or tmux sessions were found on them, but they are no saved \
                             hosts. Save one to file it in a folder."
                                .into(),
                        ),
                        accepting: false,
                        table: !cards,
                    },
                    rect,
                    theme,
                )
                .into_any_element(),
            );
        }
        for host in placed.hosts.iter().filter(|host| near(&host.rect)) {
            let Some(item) = self.unsaved_item(&host.key) else {
                continue;
            };
            out.push(if cards {
                self.run_card(&item, host.rect, theme, window, cx)
            } else {
                self.run_row(&item, host.rect, theme, window, cx)
            });
        }
    }

    /// A click on what is listed like a host without being a saved one, or its +.
    pub(super) fn open_run_item(&mut self, key: &str, new_session: bool, cx: &mut Context<Self>) {
        if self.is_unsaved(key) {
            cx.emit(HostsTabEvent::UnsavedHost {
                key: key.to_string(),
                ask: UnsavedAsk::Open { new_session },
            });
        } else {
            cx.emit(HostsTabEvent::OpenLocalTerminal { plain: false });
        }
    }

    /// The menu of what is listed like a host without being a saved one.
    pub(super) fn run_item_menu(
        &mut self,
        key: &str,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.is_unsaved(key) {
            cx.emit(HostsTabEvent::UnsavedHost {
                key: key.to_string(),
                ask: UnsavedAsk::Menu(position),
            });
        } else {
            cx.emit(HostsTabEvent::LocalMenu { position });
        }
    }

    /// A row beneath a host as part of the drag of a session among the sessions of its
    /// host: a session's row is picked up, and every row of a session says where the
    /// dragged one would land. Its terminals stand for it: over one of them the session
    /// would land after the whole of it.
    pub(super) fn with_session_drag(
        &self,
        mut shell: Stateful<Div>,
        row: &VisibleNode,
        node: &Arc<SessionNode>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // The one drag of the row (`draggable` of `SessionRow.tsx`): where it is let go says
        // what it was. On a row of the same host the session goes there among its
        // neighbours; on a pane or a row of tabs it leaves the list, which is the window's
        // to do.
        let tab = cx.entity().downgrade();
        let dragged = DraggedSession { node: node.clone() };
        shell = shell.on_drag(dragged, move |dragged, _, _, cx: &mut App| {
            let _ = tab.update(cx, |this, cx| {
                this.session_drag_begun(&dragged.node, cx);
                cx.emit(HostsTabEvent::SessionDragStarted(dragged.node.clone()));
            });
            cx.new(|_| HostsDragPreview::new(dragged.node.label.clone()))
        });
        let (host, session, is_session) = match &node.row {
            HostSessionRow::KeptSession { host, session, .. } => {
                (host.key.clone(), session.id.clone(), true)
            }
            HostSessionRow::KeptTerminal { host, session, .. } => {
                (host.key.clone(), session.id.clone(), false)
            }
            HostSessionRow::Tab { .. } => return shell,
        };
        let drag = &self.kept.drag;
        if drag.drags(&host, &session) {
            shell = shell.opacity(0.4);
        }
        // The line of where it would land: before a session on the session's own row, after
        // it under the last row that stands for it.
        let last_of_session = if is_session {
            !row.expanded.unwrap_or(false)
        } else {
            row.pos_in_set == row.set_size
        };
        let line = match drag.aimed_at(&host, &session) {
            Some(Edge::Before) if is_session => Some(Edge::Before),
            Some(Edge::After) if last_of_session => Some(Edge::After),
            _ => None,
        };
        if let Some(edge) = line {
            // At the session's indent, whichever of its rows draws it.
            let left = indent_px(row.depth.saturating_sub(usize::from(!is_session)));
            let line = div()
                .absolute()
                .left(px(left))
                .right(px(TREE_BASE_INSET))
                .h(px(2.))
                .rounded(px(2.))
                .bg(theme.palette.primary.main);
            shell = shell.child(match edge {
                Edge::Before => line.top(px(-1.)),
                Edge::After => line.bottom(px(-1.)),
            });
        }
        let row_key = row.key.clone();
        let (over_host, over_session) = (host.clone(), session.clone());
        shell
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedSession>, _, cx| {
                    let position = event.event.position;
                    let upper = event.bounds.contains(&position).then(|| {
                        position.y < event.bounds.origin.y + event.bounds.size.height / 2.
                    });
                    let over = SessionRowUnder {
                        row: &row_key,
                        host: &over_host,
                        session: &over_session,
                        is_session,
                    };
                    this.session_drag_over(over, upper, cx);
                }),
            )
            .on_drop(cx.listener(move |this, _: &DraggedSession, _, cx| {
                this.session_dropped(&host, cx);
            }))
    }

    /// The row of a session was picked up, in this tab or in another list of the window
    /// (`onDragStart` of `SessionRow.tsx`; `useSessionDragStore` is one for all of them): a
    /// session a server keeps can go to another place among the sessions of its host from
    /// now on (`movable`), and nothing else is dragged among them.
    pub fn session_drag_begun(&mut self, node: &SessionNode, cx: &mut Context<Self>) {
        self.kept.aimed_row = None;
        self.kept.canvas_aims = false;
        let changed = match &node.row {
            HostSessionRow::KeptSession { host, session, .. } => {
                self.kept.drag.start(SessionDragSource {
                    host: host.key.clone(),
                    session: session.id.clone(),
                })
            }
            _ => self.kept.drag.end(),
        };
        if changed {
            cx.notify();
        }
    }

    /// Whether the canvas aims at a place for the session in the air. It takes what is let
    /// go there ahead of every row (`onDragOverCapture` of `PaneCanvas`, which a hosts tab
    /// is a part of), so no row says where the session would go among its neighbours.
    pub fn set_session_drag_over_canvas(&mut self, aims: bool, cx: &mut Context<Self>) {
        if self.kept.canvas_aims == aims {
            return;
        }
        self.kept.canvas_aims = aims;
        if aims {
            self.kept.aimed_row = None;
            if self.kept.drag.aim(None) {
                cx.notify();
            }
        }
    }

    /// The session in the air and where it would land among the sessions of its host.
    pub fn session_drag(&self) -> &SessionDrag {
        &self.kept.drag
    }

    /// The pointer moved during the drag of a session: over the upper or the lower half of
    /// a row of the same host, or (`None`) not over that row.
    fn session_drag_over(
        &mut self,
        over: SessionRowUnder<'_>,
        upper: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.kept.canvas_aims {
            return;
        }
        let Some(source) = self.kept.drag.source.clone() else {
            return;
        };
        if source.host != over.host {
            return;
        }
        let Some(upper) = upper else {
            // The pointer left the row it aimed at: nothing is aimed at until it is over
            // another.
            if self.kept.aimed_row.as_deref() == Some(over.row) {
                self.kept.aimed_row = None;
                if self.kept.drag.aim(None) {
                    cx.notify();
                }
            }
            return;
        };
        self.kept.aimed_row = Some(over.row.to_owned());
        // Over itself there is nowhere to go, but the drag is still the list's own.
        let target = (source.session != over.session).then(|| SessionDropTarget {
            session: over.session.to_owned(),
            edge: if over.is_session && upper {
                Edge::Before
            } else {
                Edge::After
            },
        });
        if self.kept.drag.aim(target) {
            cx.notify();
        }
    }

    /// The dragged session was dropped on a row of `host`: it goes where the line was.
    fn session_dropped(&mut self, host: &str, cx: &mut Context<Self>) {
        let drag = std::mem::take(&mut self.kept.drag);
        self.kept.aimed_row = None;
        cx.notify();
        let (Some(source), Some(target)) = (drag.source, drag.target) else {
            return;
        };
        if source.host != host {
            return;
        }
        cx.emit(HostsTabEvent::PlaceSession {
            host: source.host,
            session: source.session,
            target: target.session,
            edge: target.edge,
        });
    }

    /// The tab stop of a row beneath a host.
    pub(super) fn session_row_focus(&self, row: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.kept
            .row_focus
            .borrow_mut()
            .entry(row.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// The tab stop of the line of what is no saved host: this computer, or a host that
    /// keeps sessions and is not saved.
    pub(super) fn run_line_focus(&self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.kept
            .run_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Whether that line was reached with the keyboard (`.Mui-focusVisible`).
    pub(super) fn run_line_keyed(&self, key: &str, window: &Window) -> bool {
        window.last_input_was_keyboard()
            && self
                .kept
                .run_focus
                .borrow()
                .get(key)
                .is_some_and(|focus| focus.is_focused(window))
    }

    /// Whether the keys are with such a line or something in it (`[data-run-head]`), which
    /// the list leaves alone as it does the rows beneath a host.
    pub(super) fn keys_on_run_line(&self, window: &Window, cx: &App) -> bool {
        let lines = self.kept.run_focus.borrow();
        lines.values().any(|line| line.contains_focused(window, cx))
    }

    /// The key of the line that has the keys.
    #[cfg(test)]
    pub(crate) fn run_line_with_keys(&self, window: &Window) -> Option<String> {
        let lines = self.kept.run_focus.borrow();
        lines
            .iter()
            .find(|(_, focus)| focus.is_focused(window))
            .map(|(key, _)| key.clone())
    }

    /// Whether the keys are with what a host lists beneath it (`[data-running-rows]`): a row
    /// or a button of one.
    pub(super) fn keys_in_session_rows(&self, window: &Window, cx: &App) -> bool {
        let rows = self.kept.row_focus.borrow();
        rows.values().any(|row| row.contains_focused(window, cx))
    }

    /// The rows that are listed no longer are no tab stops any more.
    pub(super) fn forget_session_rows_gone(&mut self) {
        let running = &self.running;
        self.kept.row_focus.get_mut().retain(|key, _| {
            running
                .values()
                .any(|rows| rows.iter().any(|row| row.key == *key))
        });
        // Nor is the line of a host that is listed no longer.
        let mut lines = std::mem::take(self.kept.run_focus.get_mut());
        lines.retain(|key, _| key == LOCAL_ENVIRONMENT_KEY || self.unsaved_item(key).is_some());
        *self.kept.run_focus.get_mut() = lines;
    }

    /// Alt+Up and Alt+Down on the row of a session (`onMove`): it trades places with its
    /// neighbour among the sessions the tab lists of its host (`moveSessionRow`).
    pub(super) fn move_session(
        &mut self,
        node: &SessionNode,
        step: SessionStep,
        cx: &mut Context<Self>,
    ) {
        let Some(place) = move_session_row(&self.sessions, node, step) else {
            return;
        };
        cx.emit(HostsTabEvent::PlaceSession {
            host: place.host_key,
            session: place.session,
            target: place.target,
            edge: place.edge,
        });
    }

    /// A drag of a session that ended somewhere else leaves no line behind.
    pub(super) fn settle_session_drag(&mut self, cx: &App) {
        if self.kept.drag.source.is_some() && !cx.has_active_drag() {
            self.kept.drag.end();
            self.kept.aimed_row = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use gpui::{Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point};
    use muxus_store::prefs::state::HostsTabView;
    use serde_json::json;

    use super::*;
    use crate::features::hosts_tab::{HostsTabFeed, HostsTabInput};
    use crate::features::tmux::records::{ListedHost, TmuxHostRecord};
    use crate::hosts::ManagedHost;
    use crate::hosts::kept_hosts::listed_host_for_managed;
    use crate::hosts::sidebar_sessions::{KeptLink, KeptLinkReason, KeptLinkState};
    use crate::hosts::table::HostKind;
    use crate::hosts::test_support::{ROOT, ssh_host};
    use crate::model::{Catalog, SshConfig};

    /// The key of the host that was only typed.
    const TYPED: &str = "target:ops@staging";

    struct Harness<'a> {
        tab: Entity<HostsTab>,
        cx: &'a mut VisualTestContext,
        events: Rc<RefCell<Vec<HostsTabEvent>>>,
    }

    /// The tab of a list with one saved host, `box`.
    fn harness(view: HostsTabView, cx: &mut TestAppContext) -> Harness<'_> {
        cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
        let input = HostsTabInput {
            catalog: Catalog {
                ssh: SshConfig {
                    path: ROOT.into(),
                    files: vec![ROOT.into()],
                    hosts: vec![ssh_host("box", None)],
                    error: None,
                },
                profiles: Vec::new(),
            },
            view,
            ..HostsTabInput::default()
        };
        let (tab, cx) = cx.add_window_view(|window, cx| HostsTab::new(input, window, cx));
        let events: Rc<RefCell<Vec<HostsTabEvent>>> = Rc::default();
        let sink = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&tab, move |_, event: &HostsTabEvent, _| {
                sink.borrow_mut().push(event.clone())
            })
            .detach()
        });
        let mut harness = Harness { tab, cx, events };
        harness.redraw();
        harness
    }

    impl Harness<'_> {
        /// The list is placed from the box it was last painted in: draw until it is.
        fn redraw(&mut self) {
            for _ in 0..3 {
                self.cx.update(|window, _| window.refresh());
                self.cx.run_until_parked();
            }
        }

        fn feed(&mut self, listings: Vec<KeptListing>) {
            self.tab.update(self.cx, |tab, cx| {
                tab.set_feed(
                    HostsTabFeed {
                        listings,
                        ..HostsTabFeed::default()
                    },
                    cx,
                )
            });
            self.redraw();
        }

        fn asked(&mut self) -> Vec<HostsTabEvent> {
            self.events.borrow_mut().drain(..).collect()
        }

        /// A click in the middle of what was painted under `selector`.
        fn click(&mut self, selector: &str) {
            let at = self.center(selector);
            self.cx.simulate_click(at, Modifiers::none());
            self.redraw();
        }

        fn center(&mut self, selector: &str) -> Point<Pixels> {
            self.cx
                .debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
                .unwrap_or_else(|| panic!("{selector} is not painted"))
                .center()
        }

        /// A point `ratio` down the row of the session called `label` beneath `host`.
        fn row_point(&mut self, host: &str, label: &str, ratio: f32) -> Point<Pixels> {
            let key = self.tab.read_with(self.cx, |tab, _| {
                tab.running[host]
                    .iter()
                    .find(|row| row.node.label() == label)
                    .unwrap_or_else(|| panic!("no row {label}"))
                    .key
                    .clone()
            });
            let selector = format!("hosts-tab-session-row-{key}");
            let bounds = self
                .cx
                .debug_bounds(Box::leak(selector.into_boxed_str()))
                .unwrap_or_else(|| panic!("the row of {label} is not painted"));
            point(
                bounds.center().x,
                bounds.origin.y + bounds.size.height * ratio,
            )
        }

        /// Press on `from`, move past the drag threshold, then over `to` and let go there.
        fn drag(&mut self, from: Point<Pixels>, to: Point<Pixels>) {
            let none = Modifiers::none();
            self.cx.simulate_mouse_down(from, MouseButton::Left, none);
            self.cx
                .simulate_mouse_move(from + point(px(0.), px(6.)), MouseButton::Left, none);
            self.redraw();
            self.cx.simulate_mouse_move(to, MouseButton::Left, none);
            self.redraw();
            self.cx.simulate_mouse_move(to, MouseButton::Left, none);
            self.cx.simulate_mouse_up(to, MouseButton::Left, none);
            self.redraw();
        }
    }

    /// The saved host of the list, as a listing names it.
    fn saved() -> ListedHost {
        listed_host_for_managed(&ManagedHost::ssh(ssh_host("box", None))).expect("a host")
    }

    fn typed() -> ListedHost {
        ListedHost::remote(
            TYPED,
            "ops@staging",
            json!({ "kind": "ssh", "target": "ops@staging" }),
        )
    }

    /// What was last read of a host whose Rex keeps these sessions, each with one shell.
    fn listing(host: ListedHost, sessions: &[&str], link: KeptLink) -> KeptListing {
        let sessions: Vec<serde_json::Value> = sessions
            .iter()
            .map(|name| {
                json!({
                    "id": format!("session:{name}"),
                    "label": name,
                    "server": "rex",
                    "windows": [{
                        "id": format!("window:{name}"),
                        "label": "w",
                        "terminals": [{ "id": format!("block:{name}"), "label": "shell" }],
                        "layout": { "terminal": format!("block:{name}") },
                    }],
                })
            })
            .collect();
        let mut record: TmuxHostRecord = serde_json::from_value(json!({
            "key": host.key,
            "label": host.label,
            "running": true,
            "seenAt": 1_000,
            "sessions": sessions,
        }))
        .expect("a record");
        record.servers = Some(vec![SessionServer::Rex]);
        KeptListing { host, record, link }
    }

    fn offline(reason: Option<KeptLinkReason>) -> KeptLink {
        KeptLink {
            state: KeptLinkState::Offline,
            reason,
            problem: None,
        }
    }

    /// The line of a host ends with the way out of the state its servers are in, on a card
    /// and in the table alike.
    #[gpui::test]
    fn the_mark_in_the_line_of_a_host_asks_what_its_state_calls_for(cx: &mut TestAppContext) {
        use crate::features::rex::host_mark::HostMarkAsk;

        for view in [HostsTabView::Cards, HostsTabView::Table] {
            let mut h = harness(view, cx);
            let key = saved().key;
            let mark = format!("kept-host-mark-tab-{key}");
            let asked = |h: &mut Harness<'_>| match h.asked().as_slice() {
                [HostsTabEvent::KeptMark { key: of, ask }] => {
                    assert_eq!(of, &key);
                    *ask
                }
                other => panic!("unexpected {other:?}"),
            };
            // Read as they are: the line says nothing of its servers.
            h.feed(vec![listing(
                saved(),
                &["main"],
                KeptLink::of(KeptLinkState::Live),
            )]);
            let selector: &'static str = Box::leak(mark.clone().into_boxed_str());
            assert!(h.cx.debug_bounds(selector).is_none());
            // Out of reach: "retry" connects again.
            h.feed(vec![listing(
                saved(),
                &["main"],
                offline(Some(KeptLinkReason::Unreachable)),
            )]);
            h.click(&mark);
            assert_eq!(asked(&mut h), HostMarkAsk::Connect);
            // While Muxus connects, the ring stops that.
            h.feed(vec![listing(
                saved(),
                &["main"],
                KeptLink::of(KeptLinkState::Connecting),
            )]);
            h.click(&mark);
            assert_eq!(asked(&mut h), HostMarkAsk::StopConnecting);
            // A Rex server that does not run is started from the line.
            let mut stopped = listing(saved(), &[], KeptLink::of(KeptLinkState::Live));
            stopped.record.running = false;
            h.feed(vec![stopped]);
            h.click(&mark);
            assert_eq!(asked(&mut h), HostMarkAsk::StartServer);
        }
    }

    /// The hosts with kept sessions that are no saved host are a group of their own, each
    /// with the way to save it; the kinds of saved hosts leave them out.
    #[gpui::test]
    fn the_hosts_that_are_not_saved_are_listed_with_the_way_to_save_them(cx: &mut TestAppContext) {
        for view in [HostsTabView::Cards, HostsTabView::Table] {
            let mut h = harness(view, cx);
            h.feed(vec![
                listing(saved(), &["main"], KeptLink::of(KeptLinkState::Live)),
                listing(typed(), &["rollout"], KeptLink::of(KeptLinkState::Live)),
            ]);
            h.tab.read_with(h.cx, |tab, _| {
                assert_eq!(tab.unsaved_keys(), [TYPED]);
                let group = tab.layout.unsaved.as_ref().expect("the group");
                assert!(group.heading.is_some());
                let listed: Vec<&str> = group.hosts.iter().map(|h| h.key.as_str()).collect();
                assert_eq!(listed, [TYPED]);
                // The saved host is no part of it, and it is no saved host.
                assert!(!tab.is_unsaved(&saved().key));
                assert!(tab.layout.host(TYPED).is_none());
                let item = tab.unsaved_item(TYPED).expect("its card");
                assert_eq!(
                    (
                        item.title.as_ref(),
                        item.subtitle,
                        item.plain_label,
                        item.save
                    ),
                    ("ops@staging", "Not saved", "New session", true)
                );
            });
            // Its session is listed beneath it.
            h.row_point(TYPED, "rollout", 0.5);
            h.click(&format!("kept-host-mark-tab-save-{TYPED}"));
            match h.asked().as_slice() {
                [HostsTabEvent::UnsavedHost { key, ask }] => {
                    assert_eq!((key.as_str(), ask), (TYPED, &UnsavedAsk::Save));
                }
                other => panic!("unexpected {other:?}"),
            }
            // Its click, its + and its menu are its own, not a saved host's.
            h.tab.update(h.cx, |tab, cx| {
                tab.open_run_item(TYPED, true, cx);
                tab.run_item_menu(TYPED, Point::default(), cx);
                tab.open_host_menu(TYPED, Point::default(), cx);
            });
            let asks: Vec<UnsavedAsk> = h
                .asked()
                .into_iter()
                .map(|event| match event {
                    HostsTabEvent::UnsavedHost { key, ask } if key == TYPED => ask,
                    other => panic!("unexpected {other:?}"),
                })
                .collect();
            assert_eq!(
                asks,
                [
                    UnsavedAsk::Open { new_session: true },
                    UnsavedAsk::Menu(Point::default()),
                    UnsavedAsk::Menu(Point::default()),
                ]
            );
            // Where the mark is spelled out there is no room for a second way: the menu
            // saves too.
            h.feed(vec![listing(
                typed(),
                &["rollout"],
                offline(Some(KeptLinkReason::Unreachable)),
            )]);
            h.tab.read_with(h.cx, |tab, _| {
                assert!(!tab.unsaved_item(TYPED).expect("its card").save);
            });
            h.click(&format!("kept-host-mark-tab-{TYPED}"));
            assert!(matches!(
                h.asked().as_slice(),
                [HostsTabEvent::KeptMark { key, .. }] if key == TYPED
            ));
            // A kind of saved host is none of theirs.
            h.tab.update(h.cx, |tab, cx| {
                tab.kind = Some(HostKind::Ssh);
                tab.rebuild();
                cx.notify();
            });
            h.redraw();
            h.tab.read_with(h.cx, |tab, _| {
                assert!(tab.unsaved_keys().is_empty());
                assert!(tab.layout.unsaved.is_none());
            });
        }
    }

    /// A session is dragged to another place among the sessions of its host.
    #[gpui::test]
    fn a_session_is_dragged_among_the_sessions_of_its_host(cx: &mut TestAppContext) {
        for view in [HostsTabView::Cards, HostsTabView::Table] {
            let mut h = harness(view, cx);
            let key = saved().key;
            h.feed(vec![listing(
                saved(),
                &["main", "logs", "notes"],
                KeptLink::of(KeptLinkState::Live),
            )]);
            // The window hears of the row that was picked up, and then of where it went.
            let placed = |h: &mut Harness<'_>| match h.asked().as_slice() {
                [
                    HostsTabEvent::SessionDragStarted(picked),
                    HostsTabEvent::PlaceSession {
                        host,
                        session,
                        target,
                        edge,
                    },
                ] => {
                    assert_eq!(picked.host_key, *host);
                    (host.clone(), session.clone(), target.clone(), *edge)
                }
                other => panic!("unexpected {other:?}"),
            };
            // Onto the lower half of another session: after it.
            let (from, to) = (
                h.row_point(&key, "main", 0.5),
                h.row_point(&key, "notes", 0.8),
            );
            h.drag(from, to);
            assert_eq!(
                placed(&mut h),
                (
                    key.clone(),
                    "session:main".into(),
                    "session:notes".into(),
                    Edge::After
                )
            );
            // Onto the upper half: before it.
            let (from, to) = (
                h.row_point(&key, "notes", 0.5),
                h.row_point(&key, "logs", 0.2),
            );
            h.drag(from, to);
            assert_eq!(
                placed(&mut h),
                (
                    key.clone(),
                    "session:notes".into(),
                    "session:logs".into(),
                    Edge::Before
                )
            );
            // Dropped on itself it stays, and nothing of the drag is left.
            let (from, to) = (
                h.row_point(&key, "logs", 0.3),
                h.row_point(&key, "logs", 0.7),
            );
            h.drag(from, to);
            assert!(matches!(
                h.asked().as_slice(),
                [HostsTabEvent::SessionDragStarted(_)]
            ));
            h.tab.read_with(h.cx, |tab, _| {
                assert!(tab.kept.drag.source.is_none() && tab.kept.drag.target.is_none());
            });
            // Where the canvas aims it takes the session: no row says where it would go.
            let (from, to) = (
                h.row_point(&key, "main", 0.5),
                h.row_point(&key, "notes", 0.8),
            );
            let none = Modifiers::none();
            h.cx.simulate_mouse_down(from, MouseButton::Left, none);
            h.cx.simulate_mouse_move(from + point(px(0.), px(6.)), MouseButton::Left, none);
            h.redraw();
            h.tab
                .update(h.cx, |tab, cx| tab.set_session_drag_over_canvas(true, cx));
            h.cx.simulate_mouse_move(to, MouseButton::Left, none);
            h.redraw();
            h.tab.read_with(h.cx, |tab, _| {
                assert!(tab.kept.drag.source.is_some() && tab.kept.drag.target.is_none());
            });
            // Away from its aim the rows have it again.
            h.tab
                .update(h.cx, |tab, cx| tab.set_session_drag_over_canvas(false, cx));
            h.cx.simulate_mouse_move(to, MouseButton::Left, none);
            h.cx.simulate_mouse_up(to, MouseButton::Left, none);
            h.redraw();
            assert_eq!(
                placed(&mut h),
                (
                    key.clone(),
                    "session:main".into(),
                    "session:notes".into(),
                    Edge::After
                )
            );
        }
    }

    /// A host that keeps nothing yet lists only its tabs, and the + of its line offers a
    /// first session of what was found on it.
    #[gpui::test]
    fn the_plus_of_a_host_that_keeps_nothing_yet_offers_a_first_session(cx: &mut TestAppContext) {
        use muxus_store::prefs::state::NewTerminalKind;

        use crate::features::hosts_tab::model::NewOnHost;
        use crate::hosts::sidebar_sessions::UnlistedKept;
        use crate::hosts::sidebar_sessions::fixtures::tab;

        let mut h = harness(HostsTabView::Cards, cx);
        let key = saved().key;
        let mut found = listing(saved(), &[], KeptLink::of(KeptLinkState::Live)).record;
        found.servers = Some(vec![SessionServer::Tmux]);
        let feed = |found: Option<&TmuxHostRecord>| HostsTabFeed {
            tabs: vec![tab("tab-1", &key)],
            unlisted: found
                .map(|record| {
                    let unlisted = UnlistedKept {
                        record: record.clone(),
                        link: Some(KeptLink::of(KeptLinkState::Live)),
                    };
                    (key.clone(), unlisted)
                })
                .into_iter()
                .collect(),
            ..HostsTabFeed::default()
        };
        let offer = |h: &mut Harness<'_>, feed: HostsTabFeed, kind: NewTerminalKind| {
            h.tab.update(h.cx, |tab, cx| {
                tab.set_new_terminals(kind, cx);
                tab.set_feed(feed, cx);
            });
            h.redraw();
            h.tab.read_with(h.cx, |tab, _| {
                // Its tab is all the host lists.
                assert!(tab.kept_of(&key).is_none());
                assert_eq!(tab.running[&key].len(), 1);
                tab.new_on_host_of(&key, "New session")
            })
        };
        // Nothing was found on the host: one kind, and nothing to ask.
        assert_eq!(
            offer(&mut h, feed(None), NewTerminalKind::Ask),
            NewOnHost::Open {
                label: "New session".into()
            }
        );
        // tmux was found there, and keeps nothing yet.
        assert_eq!(
            offer(&mut h, feed(Some(&found)), NewTerminalKind::Ask),
            NewOnHost::Ask {
                label: "New session or tmux session".into(),
                servers: vec![SessionServer::Tmux],
            }
        );
        assert_eq!(
            offer(&mut h, feed(Some(&found)), NewTerminalKind::Tmux),
            NewOnHost::Open {
                label: "New tmux session".into()
            }
        );

        // Where it asks, its menu opens under the button's left corner, wherever on the
        // button the press was.
        offer(&mut h, feed(Some(&found)), NewTerminalKind::Ask);
        let plus: &'static str =
            Box::leak(format!("row-action-hosts-tab-new-{key}").into_boxed_str());
        // Folded away it has no width, and its place is in the line that unfolds it.
        let folded = h.cx.debug_bounds(plus).expect("the + of the line");
        h.cx.simulate_mouse_move(
            folded.origin + point(px(-4.), px(4.)),
            None,
            Modifiers::none(),
        );
        h.redraw();
        let button = h.cx.debug_bounds(plus).expect("the + of the line");
        assert!(button.size.width > px(0.), "{button:?}");
        h.asked();
        h.cx.simulate_click(button.center() + point(px(3.), px(2.)), Modifiers::none());
        match h.asked().as_slice() {
            [
                HostsTabEvent::NewSessionMenu {
                    host: Some(host),
                    position,
                    servers,
                },
            ] => {
                assert_eq!(host.key(), key);
                assert_eq!(*position, button.bottom_left());
                assert_eq!(servers, &[SessionServer::Tmux]);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A button of a host's line is no tab stop, but a press gives it the keys. Checked in
    /// the client with the menu button of a card: the arrows, Home and End went on from that
    /// card and Delete asked for that host, Enter and Space opened the button's menu again
    /// and not the host, and on the card of this computer only the selection's keys were
    /// the list's.
    #[gpui::test]
    fn a_pressed_button_of_a_hosts_line_keeps_the_keys(cx: &mut TestAppContext) {
        use crate::features::environments::model::LOCAL_ENVIRONMENT_KEY;
        use gpui::{KeyUpEvent, Keystroke};

        /// Enter or Space, pressed and let go: the click a button makes of them.
        fn tap(h: &mut Harness<'_>, key: &'static str) {
            h.cx.simulate_keystrokes(key);
            h.cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("a key"),
            });
            h.redraw();
        }
        /// The host the keys go on from, and whether a button has them: of a saved host
        /// or not.
        fn keys_at(h: &mut Harness<'_>) -> (Option<String>, Option<bool>) {
            h.tab.update_in(h.cx, |tab, window, _| {
                (tab.focused_key.clone(), tab.keys_on_button(window))
            })
        }
        /// The hosts whose menu was asked for, and nothing else.
        fn menus(h: &mut Harness<'_>) -> Vec<String> {
            let menu = |event| match event {
                HostsTabEvent::HostMenu { host, .. } => host.key(),
                HostsTabEvent::LocalMenu { .. } => LOCAL_ENVIRONMENT_KEY.to_string(),
                other => panic!("unexpected {other:?}"),
            };
            h.asked().into_iter().map(menu).collect()
        }

        for view in [HostsTabView::Cards, HostsTabView::Table] {
            let mut h = harness(view, cx);
            let hosts = ["ant", "box", "cat"].map(|alias| ssh_host(alias, None));
            let [ant, middle, cat] = hosts.clone().map(|host| ManagedHost::ssh(host).key());
            h.tab.update(h.cx, |tab, cx| {
                let catalog = Catalog {
                    ssh: SshConfig {
                        path: ROOT.into(),
                        files: vec![ROOT.into()],
                        hosts: hosts.to_vec(),
                        error: None,
                    },
                    profiles: Vec::new(),
                };
                tab.set_catalog(catalog, cx)
            });
            h.redraw();
            let menu_of = |key: &str| format!("hosts-tab-menu-of-{key}");

            // A press on the button of a host's menu: the keys are the button's, and the
            // list goes on from its host.
            h.click(&menu_of(&middle));
            assert_eq!(menus(&mut h), [middle.as_str()]);
            assert_eq!(
                keys_at(&mut h),
                (Some(middle.clone()), Some(true)),
                "{view:?}"
            );
            // Enter and Space are the button's click, and open nothing of the host.
            for key in ["enter", "space"] {
                tap(&mut h, key);
                assert_eq!(menus(&mut h), [middle.as_str()], "{key} in {view:?}");
            }
            // The walk through the hosts goes on from there, and takes the keys with it.
            h.cx.simulate_keystrokes("home");
            assert_eq!(keys_at(&mut h), (Some(ant.clone()), None));
            h.click(&menu_of(&middle));
            h.cx.simulate_keystrokes("end");
            assert_eq!(keys_at(&mut h), (Some(cat.clone()), None));
            // Delete asks for the button's host.
            h.click(&menu_of(&middle));
            h.asked();
            h.cx.simulate_keystrokes("delete");
            match h.asked().as_slice() {
                [HostsTabEvent::DeleteHosts(hosts)] => {
                    assert_eq!(hosts.len(), 1);
                    assert_eq!(hosts[0].key(), middle);
                }
                other => panic!("unexpected {other:?}"),
            }
            // The selection's keys are the list's there too.
            h.cx.simulate_keystrokes("ctrl-a");
            h.tab
                .read_with(h.cx, |tab, _| assert_eq!(tab.selection.keys.len(), 3));
            h.cx.simulate_keystrokes("escape");
            h.tab
                .read_with(h.cx, |tab, _| assert!(tab.selection.keys.is_empty()));
            assert_eq!(keys_at(&mut h), (Some(middle.clone()), Some(true)));

            // The line of this computer is no part of the walk: with one of its buttons
            // pressed the list keeps only the selection's keys.
            h.click(&menu_of(LOCAL_ENVIRONMENT_KEY));
            assert_eq!(menus(&mut h), [LOCAL_ENVIRONMENT_KEY]);
            assert_eq!(keys_at(&mut h), (Some(middle.clone()), Some(false)));
            h.cx.simulate_keystrokes("down home delete");
            assert!(h.asked().is_empty());
            assert_eq!(keys_at(&mut h), (Some(middle.clone()), Some(false)));
            for key in ["enter", "space"] {
                tap(&mut h, key);
                assert_eq!(menus(&mut h), [LOCAL_ENVIRONMENT_KEY], "{key} in {view:?}");
            }
            h.cx.simulate_keystrokes("ctrl-a");
            h.tab
                .read_with(h.cx, |tab, _| assert_eq!(tab.selection.keys.len(), 3));
            h.cx.simulate_keystrokes("escape");
            h.tab
                .read_with(h.cx, |tab, _| assert!(tab.selection.keys.is_empty()));
        }
    }

    /// The line of this computer is a tab stop of its own, as the head of the client's
    /// `RunCard` and its `RunTableRow` are (a `ButtonBase`): Tab reaches it, Enter and
    /// Space open a terminal there under either gesture, and a press leaves the keys with
    /// it without opening anything where hosts open on a double click.
    #[gpui::test]
    fn the_line_of_this_computer_is_a_tab_stop_of_its_own(cx: &mut TestAppContext) {
        use crate::sidebar::row_clicks::SidebarOpenGesture;
        use gpui::{KeyUpEvent, Keystroke};

        fn keyed(h: &mut Harness<'_>) -> Option<String> {
            h.tab
                .update_in(h.cx, |tab, window, _| tab.run_line_with_keys(window))
        }
        for (view, line) in [
            (HostsTabView::Cards, "hosts-tab-run-line-local"),
            (HostsTabView::Table, "hosts-tab-run-line-local"),
        ] {
            let mut h = harness(view, cx);
            h.tab.update(h.cx, |tab, cx| {
                tab.open_gesture = SidebarOpenGesture::DoubleClick;
                cx.notify();
            });
            h.redraw();
            assert_eq!(keyed(&mut h), None);

            // Tab reaches the line.
            let mut reached = false;
            for _ in 0..24 {
                h.cx.update(|window, cx| window.focus_next(cx));
                h.redraw();
                if keyed(&mut h).as_deref() == Some(LOCAL_ENVIRONMENT_KEY) {
                    reached = true;
                    break;
                }
            }
            assert!(reached, "Tab does not reach the line of this computer");

            // Enter and Space are its click, which opens under either gesture.
            h.asked();
            for key in ["enter", "space"] {
                h.cx.simulate_keystrokes(key);
                h.cx.simulate_event(KeyUpEvent {
                    keystroke: Keystroke::parse(key).expect("a key"),
                });
                h.redraw();
                match h.asked().as_slice() {
                    [HostsTabEvent::OpenLocalTerminal { plain: false }] => {}
                    other => panic!("unexpected {other:?} on {key}"),
                }
            }

            // A press gives it the keys; one click opens nothing here.
            h.cx.update(|window, cx| window.blur(cx));
            h.redraw();
            assert_eq!(keyed(&mut h), None);
            h.click(line);
            assert_eq!(keyed(&mut h).as_deref(), Some(LOCAL_ENVIRONMENT_KEY));
            assert!(h.asked().is_empty());
        }
    }

    /// The kinds and the two layouts above the hosts are tab stops, as the client's are
    /// (`HostListControls.tsx`: each a `ButtonBase`): Tab goes over them in their order
    /// ahead of the hosts, and Enter and Space press what has the keys.
    #[gpui::test]
    fn the_controls_above_the_hosts_are_tab_stops(cx: &mut TestAppContext) {
        use gpui::{KeyUpEvent, Keystroke};

        fn keyed(h: &mut Harness<'_>) -> Option<String> {
            h.tab.update_in(h.cx, |tab, window, _| {
                tab.stops.focused(window).map(|name| name.to_string())
            })
        }
        fn tap(h: &mut Harness<'_>, key: &'static str) {
            h.cx.simulate_keystrokes(key);
            h.cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).expect("a key"),
            });
            h.redraw();
        }
        fn reach(h: &mut Harness<'_>, name: &str) {
            for _ in 0..40 {
                if keyed(h).as_deref() == Some(name) {
                    return;
                }
                h.cx.update(|window, cx| window.focus_next(cx));
                h.redraw();
            }
            panic!("Tab does not reach {name}");
        }

        let mut h = harness(HostsTabView::Cards, cx);
        let hosts = ["ant", "box"].map(|alias| ssh_host(alias, None));
        h.tab.update(h.cx, |tab, cx| {
            let catalog = Catalog {
                ssh: SshConfig {
                    path: ROOT.into(),
                    files: vec![ROOT.into()],
                    hosts: hosts.to_vec(),
                    error: None,
                },
                profiles: Vec::new(),
            };
            tab.set_catalog(catalog, cx)
        });
        h.redraw();
        let mut walked: Vec<String> = Vec::new();
        for _ in 0..40 {
            h.cx.update(|window, cx| window.focus_next(cx));
            h.redraw();
            if let Some(name) = keyed(&mut h) {
                if walked.contains(&name) {
                    break;
                }
                walked.push(name);
            }
        }
        let kinds = walked
            .iter()
            .take_while(|name| name.starts_with("hosts-tab-kind-"))
            .count();
        assert!(kinds >= 2, "{walked:?}");
        assert_eq!(walked[0], "hosts-tab-kind-All");
        let layouts = &walked[kinds..];
        assert_eq!(layouts.len(), 2, "{walked:?}");
        assert!(
            layouts
                .iter()
                .all(|name| name.starts_with("hosts-tab-layout-")),
            "{walked:?}"
        );

        // A kind narrows the list under the keys, and widens it again.
        let all = h.tab.read_with(h.cx, |tab, _| tab.kind);
        reach(&mut h, &walked[1]);
        tap(&mut h, "enter");
        assert!(h.tab.read_with(h.cx, |tab, _| tab.kind != all));
        tap(&mut h, "space");
        assert!(h.tab.read_with(h.cx, |tab, _| tab.kind == all));
        assert_eq!(keyed(&mut h).as_deref(), Some(walked[1].as_str()));

        // The other layout is asked for.
        h.asked();
        reach(&mut h, &layouts[1]);
        tap(&mut h, "enter");
        match h.asked().as_slice() {
            [HostsTabEvent::SetView(HostsTabView::Table)] => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Each row beneath a host is a tab stop of its own. Alt+Up and Alt+Down move the row of
    /// a session among the sessions of its host; of the list's keys only the selection's are
    /// heard there.
    #[gpui::test]
    fn alt_and_an_arrow_move_the_row_of_a_session(cx: &mut TestAppContext) {
        for view in [HostsTabView::Cards, HostsTabView::Table] {
            let mut h = harness(view, cx);
            let key = saved().key;
            h.feed(vec![listing(
                saved(),
                &["main", "logs", "notes"],
                KeptLink::of(KeptLinkState::Live),
            )]);
            let placed = |h: &mut Harness<'_>| -> Vec<(String, String, Edge)> {
                let moved = |event| match event {
                    HostsTabEvent::PlaceSession {
                        host,
                        session,
                        target,
                        edge,
                    } => {
                        assert_eq!(host, key);
                        Some((session, target, edge))
                    }
                    // The press that gave the row the keys opened it too.
                    HostsTabEvent::OpenSession(_) => None,
                    other => panic!("unexpected {other:?}"),
                };
                h.asked().into_iter().filter_map(moved).collect()
            };
            // A press gives the row the keys, as it gives them to a button.
            let logs = h.row_point(&key, "logs", 0.5);
            h.cx.simulate_click(logs, Modifiers::none());
            h.redraw();
            h.cx.simulate_keystrokes("alt-down");
            h.cx.simulate_keystrokes("alt-up");
            assert_eq!(
                placed(&mut h),
                [
                    ("session:logs".into(), "session:notes".into(), Edge::After),
                    ("session:logs".into(), "session:main".into(), Edge::Before),
                ]
            );
            // The first has no neighbour above it: the key is still the row's.
            let main = h.row_point(&key, "main", 0.5);
            h.cx.simulate_click(main, Modifiers::none());
            h.redraw();
            h.cx.simulate_keystrokes("alt-up");
            assert!(placed(&mut h).is_empty());
            // The walk through the hosts, Delete and Enter are the hosts', not a row's.
            h.cx.simulate_keystrokes("down delete enter space");
            assert!(placed(&mut h).is_empty());
            h.tab.read_with(h.cx, |tab, _| {
                assert!(tab.selection.keys.is_empty());
                assert_eq!(tab.focused_key, None);
            });
            // The selection's keys are the list's there too.
            h.cx.simulate_keystrokes("ctrl-a");
            h.tab
                .read_with(h.cx, |tab, _| assert!(tab.selection.keys.contains(&key)));
            h.cx.simulate_keystrokes("escape");
            h.tab
                .read_with(h.cx, |tab, _| assert!(tab.selection.keys.is_empty()));
        }
    }
}
