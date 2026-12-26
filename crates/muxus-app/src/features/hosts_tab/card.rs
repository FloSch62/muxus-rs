//! One host as a card (`components/hosts/HostCard.tsx` at v0.18.0): what it is, what it
//! is called and where it lives, and beneath that what runs on it, as the sidebar lists it.
//! A click follows the sidebar's rules: it connects, or selects where hosts open on a
//! double-click. A card can be dragged to another folder, to the sidebar, or onto a pane.
//!
//! This computer has a card too (`RunCard`): it opens and lists like a host's, and is
//! not selected, dragged or filed.

use muxus_ui::color::{alpha, try_hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, ClickEvent, Context, Div, ElementId, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Svg,
    Window, div, px,
};
use muxus_ui::host_icon::host_icon;
use muxus_ui::host_name::host_name;
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::Theme;
use muxus_ui::widgets::{AnchorBounds, IconButton};
use muxus_ui::zoom::unzoom;

use super::controls::place;
use super::layout::{HOST_CARD_HEIGHT, Rect, card_spare};
use super::model::{LiveDot, NewOnHost, close_tabs_label, live_dot, new_on_host};
use super::rows::{ROW_GAP, row_action, row_note};
use super::view::{HostsTab, HostsTabEvent};
use crate::features::environments::model::LOCAL_ENVIRONMENT_KEY;
use crate::features::tmux::records::kept_servers_label;
use crate::hosts::managed::{ManagedHost, managed_host_address};
use crate::sidebar::kind_icon::host_kind_icon_name;
use crate::sidebar::open_host::ListPosition;
use crate::sidebar::row_clicks::{HostActivation, click_opens_row};

/// The line of a card that is its host: the frame's border takes two pixels of the card's
/// height.
const CARD_HEAD: f32 = HOST_CARD_HEIGHT - 2.;

/// `CardShell`: the frame of a card: one host, and beneath its line what runs on it. A
/// card that lists nothing is as tall as its line, so the grid stays even where nothing
/// runs.
fn card_shell(id: ElementId, selected: bool, theme: &Theme) -> Stateful<Div> {
    let p = theme.palette;
    let hover = alpha(p.primary.main, 0.6);
    div()
        .id(id)
        .flex()
        .flex_col()
        .size_full()
        .rounded(px(8.))
        .border_1()
        .border_color(if selected { p.primary.main } else { p.divider })
        .bg(if selected {
            alpha(p.primary.main, 0.1)
        } else {
            p.background_paper
        })
        .when(!selected, |el| el.hover(move |s| s.border_color(hover)))
}

/// The line of a card (`cardHeadSx`). `spare`: what stays free at the line's end
/// (`card_spare`).
fn card_head(id: ElementId, group: &SharedString, spare: f32) -> Stateful<Div> {
    div()
        .id(id)
        .group(group.clone())
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .h(px(CARD_HEAD))
        .pl(px(10.))
        .pr(px(10. + spare))
        .gap(px(10.))
        .rounded(px(7.))
        .cursor_pointer()
}

/// `CardIcon`: the host's icon on its tile, with the dot of a host tabs are open to.
fn card_icon(glyph: Svg, live: Option<LiveDot>, theme: &Theme) -> Div {
    let p = theme.palette;
    let mut tile = div()
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(30.))
        .rounded(px(7.))
        .bg(p.action.hover)
        .child(glyph);
    if let Some(live) = live {
        // An 8px dot at right -2 / bottom -2 of the tile, inside a 2px ring in the card's
        // colour (the `box-shadow` ring).
        tile = tile.child(
            div()
                .absolute()
                .left(px(22.))
                .top(px(22.))
                .size(px(12.))
                .rounded(px(6.))
                .bg(p.background_paper)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(8.)).rounded(px(4.)).bg(match live {
                    LiveDot::Connected => p.success.main,
                    LiveDot::Connecting => p.warning.main,
                })),
        );
    }
    tile
}

/// `CardText`: the name, with how many sessions are open where there are several, and
/// where the host lives.
fn card_text(title: SharedString, subtitle: String, count: u32, theme: &Theme) -> Div {
    let p = theme.palette;
    let mut name = div()
        .flex()
        .items_center()
        .gap(px(4.))
        .min_w_0()
        .h(px(20.))
        .child(
            div().flex_initial().min_w_0().child(
                host_name(title)
                    .size(13.)
                    .weight(500.)
                    .tracking(-0.1)
                    .line_height(19.5)
                    .color(p.text.primary),
            ),
        );
    if count > 1 {
        name = name.child(
            div().flex_none().child(
                label(format!("×{count}"))
                    .size(10.)
                    .line_height(15.)
                    .color(p.success.main)
                    .no_truncate(),
            ),
        );
    }
    div().flex_1().min_w_0().child(name).child(
        div()
            .h(px(18.))
            .min_w_0()
            .overflow_hidden()
            .child(row_note(subtitle, p.text.secondary)),
    )
}

impl HostsTab {
    /// What a host's line offers of what runs on it, ahead of the line's own menu
    /// (`RunningActions`): one more session, and closing the tabs open to it. Only where
    /// something runs, and only while the line is hovered.
    pub(super) fn running_actions(
        &self,
        key: &str,
        group: &SharedString,
        plain_label: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let sessions = self.sessions.by_key.get(key);
        let kept = sessions.and_then(|sessions| sessions.kept.as_ref());
        let open_tabs = sessions.map_or(0, |sessions| sessions.tab_ids.len());
        if kept.is_none() && open_tabs == 0 {
            return Vec::new();
        }
        let mut actions = Vec::new();
        let tab = cx.entity().downgrade();
        let new_key = key.to_string();
        let (new_label, servers) = match new_on_host(plain_label, self.new_terminals, kept) {
            NewOnHost::Open { label } => (label, None),
            NewOnHost::Ask { label, servers } => (label, Some(servers)),
        };
        actions.push(
            row_action(
                group,
                ElementId::Name(format!("hosts-tab-new-{key}").into()),
                "Add",
                new_label,
                move |event, _, cx| {
                    let key = new_key.clone();
                    let servers = servers.clone();
                    // The button folds away when the pointer leaves the line: the menu
                    // keeps the spot.
                    let position = event.position();
                    let _ = tab.update(cx, |this, cx| match servers {
                        Some(servers) => cx.emit(HostsTabEvent::NewSessionMenu {
                            host: this.host_by_key.get(&key).cloned(),
                            position,
                            servers,
                        }),
                        None => this.new_session(&key, cx),
                    });
                },
            )
            .into_any_element(),
        );
        if open_tabs > 0 {
            let ids = sessions
                .map(|sessions| sessions.tab_ids.clone())
                .unwrap_or_default();
            let tab = cx.entity().downgrade();
            actions.push(
                row_action(
                    group,
                    ElementId::Name(format!("hosts-tab-close-{key}").into()),
                    "Close",
                    close_tabs_label(
                        open_tabs,
                        kept.map(|kept| kept_servers_label(Some(&kept.record))),
                    ),
                    move |_, _, cx| {
                        let ids = ids.clone();
                        let _ = tab.update(cx, |_, cx| cx.emit(HostsTabEvent::CloseTabs(ids)));
                    },
                )
                .into_any_element(),
            );
        }
        actions
    }

    /// One more terminal of the kind new terminals are set to be: on a host, or on this
    /// computer.
    fn new_session(&mut self, key: &str, cx: &mut Context<Self>) {
        if key == LOCAL_ENVIRONMENT_KEY {
            cx.emit(HostsTabEvent::OpenLocalTerminal { plain: false });
        } else {
            self.activate(
                key,
                HostActivation {
                    new_session: true,
                    ..HostActivation::default()
                },
                None,
                false,
                cx,
            );
        }
    }

    /// The button of a line's menu, which shows while the line is hovered
    /// (`host-card-menu`, `host-row-menu`).
    pub(super) fn menu_handle(
        &self,
        key: &str,
        title: &SharedString,
        group: &SharedString,
        icon_size: f32,
        margin_right: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let tab = cx.entity().downgrade();
        let menu_key = key.to_string();
        // The menu opens under its button, wherever in it the click was.
        let button = AnchorBounds::default();
        let pressed = button.clone();
        div()
            .flex_none()
            .mr(px(margin_right))
            .opacity(0.)
            .group_hover(group.clone(), |s| s.opacity(1.))
            // Neither the line beneath nor a drag of it starts from the button.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                IconButton::new(
                    ElementId::Name(format!("hosts-tab-menu-{key}").into()),
                    "MoreVert",
                )
                .icon_size(icon_size)
                .padding(2.)
                .skip_tab()
                .track_bounds(&button)
                .tooltip(format!("Options for {title}"))
                .on_click(move |event, _, cx| {
                    cx.stop_propagation();
                    let key = menu_key.clone();
                    let position = pressed
                        .get()
                        .map_or_else(|| event.position(), |button| button.bottom_left());
                    let _ = tab.update(cx, |this, cx| {
                        if key == LOCAL_ENVIRONMENT_KEY {
                            cx.emit(HostsTabEvent::LocalMenu { position });
                        } else {
                            this.open_host_menu(&key, position, cx);
                        }
                    });
                }),
            )
    }

    /// The clicks of a host's line, as a card and as a row of the table: a click, a middle
    /// click for another session, the menu, and the drag. `wide` is a row with no room
    /// beside it to list sessions in, which says where it was clicked.
    pub(super) fn host_gestures(
        &self,
        line: Stateful<Div>,
        key: &str,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let press_key = key.to_string();
        let click_key = key.to_string();
        let middle_key = key.to_string();
        let menu_key = key.to_string();
        let line = line
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| this.press_host(&press_key, window, cx)),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !event.standard_click() {
                    return;
                }
                let modifiers = event.modifiers();
                let clicks = event.click_count() as u32;
                let position = event
                    .mouse_position()
                    .filter(|_| wide)
                    .map(|at| ListPosition {
                        top: unzoom(at.y),
                        left: unzoom(at.x),
                    });
                this.activate(
                    &click_key,
                    HostActivation {
                        // With the pointer, Shift selects a range: only the keys open
                        // another session with it.
                        new_session: false,
                        repeat: clicks > 1,
                        clicks: Some(clicks),
                        toggle_selection: modifiers.control || modifiers.platform,
                        extend_selection: modifiers.shift,
                    },
                    position,
                    true,
                    cx,
                );
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.activate(
                        &middle_key,
                        HostActivation {
                            new_session: true,
                            ..HostActivation::default()
                        },
                        None,
                        true,
                        cx,
                    );
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_host_menu(&menu_key, event.position, cx);
                }),
            );
        self.draggable(line, key, cx)
    }

    /// The clicks of what is listed like a host without being a saved one
    /// (`runItemGestures`): this computer's card or row.
    pub(super) fn local_gestures(
        &self,
        line: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        line.on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if event.standard_click()
                && click_opens_row(event.click_count() as u32, this.open_gesture)
            {
                cx.emit(HostsTabEvent::OpenLocalTerminal { plain: false });
            }
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(HostsTabEvent::OpenLocalTerminal { plain: false });
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|_, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(HostsTabEvent::LocalMenu {
                    position: event.position,
                });
            }),
        )
    }

    /// What a card leaves free at its end on this window's display (`card_spare`).
    fn card_spare(&self, window: &Window) -> f32 {
        card_spare(
            self.layout.card_track,
            f32::from(px(1.)) * window.scale_factor(),
        )
    }

    /// `CardRows`: the rows of a card, their names in the column of the card's own.
    fn card_rows(&self, key: &str, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        let rows = self.session_rows(key, theme, cx)?;
        Some(
            div()
                .flex_none()
                .pl(px(2.))
                .pr(px(4.))
                .pt(px(2.))
                .pb(px(4.))
                .border_t_1()
                .border_color(theme.palette.divider)
                .child(rows),
        )
    }

    /// `HostCard`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn host_card(
        &self,
        key: &str,
        host: &ManagedHost,
        rect: Rect,
        ring: bool,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let selected = self.selection.keys.contains(key);
        let live = self.live.get(key).copied();
        let title: SharedString = host.display_name().to_string().into();
        let color = host
            .metadata()
            .and_then(|metadata| metadata.color.as_deref())
            .and_then(try_hex);
        let group: SharedString = format!("hosts-tab-host-{key}").into();
        let glyph = if selected {
            icon("Check", 17., p.primary.main)
        } else {
            host_icon(
                host.metadata()
                    .and_then(|metadata| metadata.icon.as_deref()),
                host_kind_icon_name(host.kind()),
                17.,
                color.unwrap_or(p.text.secondary),
            )
        };
        let head = self
            .host_gestures(
                card_head(
                    ElementId::Name(format!("hosts-tab-card-head-{key}").into()),
                    &group,
                    self.card_spare(window),
                ),
                key,
                false,
                cx,
            )
            .child(card_icon(glyph, live_dot(live), theme))
            .child(card_text(
                title.clone(),
                managed_host_address(host),
                live.map_or(0, |live| live.connected),
                theme,
            ))
            .child(
                // What ends a card's line: what it offers while hovered, its marks, and its
                // menu. Unfolding ahead of the marks, the actions do not push them away
                // from the pointer.
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(ROW_GAP))
                    .children(self.running_actions(key, &group, "New session", cx))
                    .children(self.environment_mark(key, window, cx))
                    .child(self.menu_handle(key, &title, &group, 16., -4., cx)),
            );
        let shell = card_shell(
            ElementId::Name(format!("hosts-tab-card-{key}").into()),
            selected,
            theme,
        )
        .child(head)
        .children(self.card_rows(key, theme, cx));
        place(div(), &rect)
            .when(self.dragged(key), |el| el.opacity(0.4))
            .child(shell)
            .when(ring, |el| {
                // The outline of the host that has the keys, a pixel off the card.
                el.child(
                    div()
                        .absolute()
                        .top(px(-3.))
                        .left(px(-3.))
                        .right(px(-3.))
                        .bottom(px(-3.))
                        .rounded(px(11.))
                        .border_2()
                        .border_color(p.primary.main),
                )
            })
            .into_any_element()
    }

    /// `RunCard` for this computer.
    pub(super) fn local_card(
        &self,
        rect: Rect,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let key = LOCAL_ENVIRONMENT_KEY;
        let title: SharedString = "Local terminal".into();
        let group: SharedString = "hosts-tab-host-local".into();
        let live_tabs = self
            .sessions
            .by_key
            .get(key)
            .map_or(0, |sessions| sessions.live_tabs);
        let head = self
            .local_gestures(
                card_head(
                    "hosts-tab-card-head-local".into(),
                    &group,
                    self.card_spare(window),
                ),
                cx,
            )
            .child(card_icon(
                icon("Terminal", 17., p.text.secondary),
                (live_tabs > 0).then_some(LiveDot::Connected),
                theme,
            ))
            .child(card_text(
                title.clone(),
                "Shell on this computer".into(),
                0,
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(ROW_GAP))
                    .children(self.running_actions(key, &group, "New terminal", cx))
                    .children(self.environment_mark(key, window, cx))
                    .child(self.menu_handle(key, &title, &group, 16., -4., cx)),
            );
        place(div(), &rect)
            .child(
                card_shell("hosts-tab-card-local".into(), false, theme)
                    .child(head)
                    .children(self.card_rows(key, theme, cx)),
            )
            .into_any_element()
    }
}
