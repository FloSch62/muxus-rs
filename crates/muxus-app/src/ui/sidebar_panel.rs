//! The one panel beside the sidebar's rail (`client/src/layout/Sidebar.tsx`): its frame as
//! wide as the view in front asks, the card in it (a sheet like every pane, with the sheet's
//! theme inside), the views it holds and the grip that resizes it
//! (`components/PanelResizeHandle.tsx`). A view can fill the window beside the rail.

use muxus_app::features::forwarding::panel as forwarding;
use muxus_app::sidebar_width::{DEFAULT_SIDEBAR_WIDTH, clamp_sidebar_width};
use muxus_app::state::flow_geometry::{CARD_INSET, CARD_RADIUS, rail_width};
use muxus_app::state::sidebar_rail::{
    CARD_CORNER_MS, ENVIRONMENTS_PANEL_LABEL, SOURCE_CONTROL_PANEL_LABEL, VIEW_SETTLE_MS,
    VIEW_SETTLE_OFFSET, frame_width, rail_motion_ms, transition, view_ease, view_meta,
};
use muxus_app::state::ui::SidebarView;
use muxus_store::prefs::layout::{
    DEFAULT_ENVIRONMENTS_PANEL_WIDTH, clamp_environments_panel_width,
};
use muxus_ui::gpui_kit::{
    AnyElement, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Styled,
    Window, canvas, div, px,
};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::theme::sheet_scope::sheet_scope;
use muxus_ui::widgets::reveal::{RevealFrom, reveal};
use muxus_ui::widgets::{PanelEdge, PanelHeader, PanelResizeHandle};

use crate::ui::panels::{headed_panel, title_row};
use crate::ui::rail::paint_card;
use crate::ui::shell::{AppShell, ShellMenu, WindowPart};

/// What the sidebar puts into the row between the bars.
pub struct SidebarParts {
    /// Keeps the rail's place in the row; the rail itself is drawn over the row.
    pub spacer: AnyElement,
    /// The panel's frame beside the rail, while the panel is open.
    pub frame: Option<AnyElement>,
    /// What is drawn over the row, in this order: a panel that fills the window, the rail.
    pub over: Vec<AnyElement>,
}

impl AppShell {
    /// The sidebar: the rail and, while it is open, the panel beside it.
    pub fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> SidebarParts {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.sidebar_on_right();
        let pinned = self.rail_pinned();
        let view = self.sidebar_view();
        let open = self.rail.sidebar.sidebar_panel_open;
        let full = self.sidebar_full();
        let rail = rail_width(pinned);
        // The host whose open-sessions menu shows stays marked in the tree.
        let sessions_key = match &self.menu {
            Some(ShellMenu::HostSessions { host, .. }) => Some(host.key()),
            _ => None,
        };
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_sessions_menu_key(sessions_key, cx)
        });

        let spacer = div().flex_none().h_full().w(px(rail)).into_any_element();
        let mut over = Vec::new();
        let mut frame = None;
        if open {
            let row = f64::from(muxus_ui::zoom::unzoom(window.viewport_size().width));
            let environments = view == SidebarView::Environments;
            // All panels but Workloads share one width, so switching between them never
            // reflows the terminals.
            let (sidebar_width, environments_width) = match self.rail.drag_width {
                Some(dragged) if environments => (self.prefs.sidebar_width, f64::from(dragged)),
                Some(dragged) => (f64::from(dragged), self.prefs.environments_panel_width),
                None => (
                    self.prefs.sidebar_width,
                    self.prefs.environments_panel_width,
                ),
            };
            let width = frame_width(view, sidebar_width, environments_width, row) as f32;
            // The first rail item stands level with the card's top edge and runs straight
            // into it, so the card has no corner to round there.
            let joined_at_top = self.rail_views().first() == Some(&view);
            let card = self.render_sidebar_card(joined_at_top, window, cx);
            let mut surface = div()
                .flex()
                .min_w_0()
                .bg(p.sidebar)
                .py(px(CARD_INSET))
                .child(card);
            surface = if on_right {
                surface.pl(px(CARD_INSET))
            } else {
                surface.pr(px(CARD_INSET))
            };
            let scope = self.rail.panel_scope(cx);
            // Escape gives the window back to the panes (`onKeyDown` of the frame).
            let on_key = cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if this.sidebar_full() && event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.set_sidebar_full(false, cx);
                }
            });
            // The card's edge takes the place of the rail's, a pixel into it. The frame keeps
            // its place and its width while its view fills the window: the panes beside it
            // are never resized.
            let mut holder = div()
                .id("sidebar-panel")
                .relative()
                .flex()
                .flex_none()
                .h_full()
                .w(px(width));
            holder = if on_right {
                holder.mr(px(-1.))
            } else {
                holder.ml(px(-1.))
            };
            if full {
                // Over the panes rather than beside them, from the rail to the far edge of
                // the window.
                let mut overlay = surface
                    .id("sidebar-panel-full")
                    .track_focus(&scope)
                    .on_key_down(on_key)
                    .occlude()
                    .absolute()
                    .top_0()
                    .bottom_0();
                overlay = if on_right {
                    overlay.right(px(rail - 1.)).left_0()
                } else {
                    overlay.left(px(rail - 1.)).right_0()
                };
                let overlay = overlay.debug_selector(|| "sidebar-panel-full".into());
                // It grows out of the sidebar it was, rather than appearing: laid out as
                // wide as it ends up, and cut to the frame's width at first
                // (`muxus-panel-fill`, with `--panel-width` the frame's).
                let (grown, growing) = self
                    .rail
                    .fill_share(muxus_ui::clock::now(cx), cx.reduce_motion());
                if growing {
                    window.request_animation_frame();
                    let from = if on_right {
                        RevealFrom::Right
                    } else {
                        RevealFrom::Left
                    };
                    let growing = reveal(overlay, from, px(width), grown);
                    over.push(self.in_tab_order(WindowPart::Panel, growing, cx));
                } else {
                    over.push(self.in_tab_order(WindowPart::Panel, overlay, cx));
                }
            } else {
                let shell = cx.entity().downgrade();
                let (id, default, clamp): (&'static str, f64, fn(f64, f64) -> f64) = if environments
                {
                    (
                        "workloads-resize",
                        DEFAULT_ENVIRONMENTS_PANEL_WIDTH,
                        clamp_environments_panel_width,
                    )
                } else {
                    ("sidebar-resize", DEFAULT_SIDEBAR_WIDTH, clamp_sidebar_width)
                };
                // The grip is on the edge that faces the panes, in the frame's own gutter.
                let edge = if on_right {
                    PanelEdge::Left
                } else {
                    PanelEdge::Right
                };
                let grip = PanelResizeHandle::new(id, edge, width, default as f32)
                    .inside(true)
                    .clamp(move |wanted| clamp(f64::from(wanted), row) as f32)
                    .on_drag({
                        let shell = shell.clone();
                        move |dragged, _, cx| {
                            let _ = shell.update(cx, |this, cx| {
                                this.rail.drag_width = Some(dragged);
                                cx.notify();
                            });
                        }
                    })
                    .on_change(move |kept, _, cx| {
                        let _ = shell.update(cx, |this, cx| {
                            this.rail.drag_width = None;
                            if environments {
                                this.prefs.environments_panel_width = f64::from(kept);
                            } else {
                                this.prefs.sidebar_width = f64::from(kept);
                            }
                            this.prefs_changed(cx);
                        });
                    });
                holder = holder
                    .track_focus(&scope)
                    .on_key_down(on_key)
                    .child(surface.flex_1())
                    .child(grip);
            }
            frame = Some(self.in_tab_order(WindowPart::Panel, holder, cx));
        }
        // The rail lies over the row and is painted after the panes; Tab walks it where the
        // client's document has it.
        let rail = self.render_rail(window, cx);
        over.push(self.in_tab_order(WindowPart::Rail, rail, cx));
        SidebarParts {
            spacer,
            frame,
            over,
        }
    }

    /// The card: a sheet with a hairline around it, and in it the view in front. The hosts
    /// and the file browser stay mounted behind the others, so they keep where they were.
    fn render_sidebar_card(
        &mut self,
        joined_at_top: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let on_right = self.sidebar_on_right();
        let view = self.sidebar_view();
        let behind = |shown: bool, content: AnyElement| {
            let holder = div().flex().flex_col().flex_1().min_h_0().child(content);
            if shown { holder } else { holder.hidden() }
        };
        let mut views = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(behind(
                view == SidebarView::Hosts,
                self.sidebar.clone().into_any_element(),
            ));
        if let Some(browser) = self.docked_file_browser() {
            views = views.child(behind(
                view == SidebarView::Files,
                browser.into_any_element(),
            ));
        } else if view == SidebarView::Files {
            views = views.child(placeholder_panel(view));
        }
        // Source control is mounted when it first comes to the front and stays behind the
        // others from then on (`sourceControlOpened`), while the rail has it.
        let source_control = view == SidebarView::SourceControl;
        if source_control
            || (self.rail.source_control_opened
                && self.rail_views().contains(&SidebarView::SourceControl))
        {
            views = match self.render_source_control_panel(cx) {
                Some(panel) => views.child(behind(source_control, panel)),
                None if source_control => views.child(placeholder_panel(view)),
                None => views,
            };
        }
        // Workloads and Port forwarding are in the card only while they are in front.
        let front = match view {
            SidebarView::Hosts | SidebarView::Files | SidebarView::SourceControl => None,
            SidebarView::Environments => Some(self.render_environments_panel(window, cx)),
            SidebarView::Forwarding => Some(self.render_forwarding_panel(cx)),
        };
        if let Some(panel) = front {
            views = views.child(panel.unwrap_or_else(|| placeholder_panel(view)));
        }

        // Coming to the front, a view settles in: it fades in over the last pixels of its
        // way from the left (`muxus-sidebar-view`).
        let now = muxus_ui::clock::now(cx);
        if let Some(since) = self.rail.front_since() {
            let elapsed = now.saturating_duration_since(since).as_secs_f32() * 1000.;
            let lasts = rail_motion_ms(VIEW_SETTLE_MS, cx.reduce_motion());
            let (at, settling) = transition(0., 1., elapsed, lasts, view_ease);
            if settling {
                window.request_animation_frame();
                views = views
                    .relative()
                    .opacity(at)
                    .left(px(VIEW_SETTLE_OFFSET * (1. - at)));
            }
        }

        // `transition: border-radius 200ms cubic-bezier(0.4, 0, 0.2, 1)`.
        let mut radii = [CARD_RADIUS; 4];
        let lasts = rail_motion_ms(CARD_CORNER_MS, cx.reduce_motion());
        let straight = if joined_at_top { 0. } else { CARD_RADIUS };
        let (corner, turning) = self.rail.card_corner(straight, now, lasts);
        if turning {
            window.request_animation_frame();
        }
        radii[if on_right { 1 } else { 0 }] = corner;
        let (canvas_color, edge) = (p.sidebar, p.sidebar_edge);
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(p.sidebar_sheet)
            // The hairline's room: it is drawn over the content, with the corners it cuts.
            .p(px(1.))
            .child(sheet_scope(views))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        paint_card(bounds, radii, canvas_color, edge, window)
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    /// The Port forwarding view (`ForwardingPanel` without a connection in `Sidebar.tsx`):
    /// the saved tunnels and the forwards of every connection, under the panel's title row
    /// with the button that adds a tunnel. `None` in a window without a backend.
    fn render_forwarding_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.features.forwarding.clone()?;
        let actions = panel.update(cx, |panel, cx| panel.header_actions(cx));
        Some(headed_panel(
            title_row(
                view_meta(SidebarView::Forwarding).icon,
                forwarding::TITLE,
                actions,
            ),
            panel,
        ))
    }
}

/// A view that has nothing to mount (a window without a backend): its header, as every
/// panel starts.
fn placeholder_panel(view: SidebarView) -> AnyElement {
    let (icon, title) = match view {
        SidebarView::Files => ("FolderOpenOutlined", view_meta(view).label),
        SidebarView::SourceControl => (view_meta(view).icon, SOURCE_CONTROL_PANEL_LABEL),
        SidebarView::Environments => (view_meta(view).icon, ENVIRONMENTS_PANEL_LABEL),
        _ => (view_meta(view).icon, view_meta(view).label),
    };
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(PanelHeader::new(icon, title))
        .into_any_element()
}
