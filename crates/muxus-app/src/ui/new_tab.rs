//! The new tab page (`components/EmptyPane.tsx`): what a tab or a pane shows while it still
//! asks what to open.

use muxus_ui::gpui_kit::{
    AnyElement, App, BoxShadow, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::Theme;

use crate::ui::canvas::PaneGeometry;
use crate::ui::shell::AppShell;
use crate::ui::strip::click_position;

impl AppShell {
    /// `EmptyPane`: "Start a session" with the three launch cards.
    pub(crate) fn render_empty_pane(
        &mut self,
        pane_id: &str,
        replace: Option<String>,
        pane_width: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let h6 = theme.typography.h6;
        let body2 = theme.typography.body2;
        let replace_local = replace.clone();
        let replace_saved = replace.clone();
        // `repeat(auto-fit, minmax(132px, 1fr))` over `min(100%, 570px)`: as many
        // columns as fit, the cards sharing a row's width, 8px apart.
        let available = if pane_width > 0. {
            (pane_width - 40.).clamp(0., 570.)
        } else {
            570.
        };
        // Grid tracks share the row, where wrapped cards of a computed width could add up
        // to a rounding error more than it and push the last card onto a row of its own.
        let columns = empty_pane_columns(available, 3);
        let picker_card = (self.geometry.clone(), pane_id.to_string());
        let picker_pane = pane_id.to_string();
        let cards = div()
            .grid()
            .grid_cols(columns as u16)
            .gap(px(EMPTY_CARD_GAP))
            .w(px(available))
            .child(empty_action(
                "empty-local",
                "Terminal",
                "Local terminal",
                "This device",
                true,
                None,
                theme,
                cx.listener(move |this, _, _, cx| {
                    this.open_local(replace_local.as_deref(), cx);
                }),
            ))
            .child(empty_action(
                "empty-saved",
                "DnsOutlined",
                "Saved host",
                "Choose any host",
                false,
                Some(picker_card),
                theme,
                cx.listener(move |this, event: &ClickEvent, window, cx| {
                    // The picker hangs below the card (`anchorEl`).
                    let position = this
                        .geometry
                        .picker_cards
                        .borrow()
                        .get(&picker_pane)
                        .map(|bounds| bounds.bottom_left())
                        .unwrap_or_else(|| click_position(event));
                    this.open_host_picker(position, replace_saved.clone(), window, cx);
                }),
            ))
            .child(empty_action(
                "empty-add",
                "Add",
                "Add host",
                "SSH, Telnet, serial, RDP, VNC, gNMI, NETCONF",
                false,
                None,
                theme,
                cx.listener(|this, _, window, cx| this.add_host(None, window, cx)),
            ));
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px(px(20.))
            .py(px(32.))
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div().mb(px(4.)).child(
                            label("Start a session")
                                .size(h6.size)
                                .weight(650.)
                                .line_height(h6.line_height)
                                .tracking(h6.letter_spacing)
                                .color(p.text.primary)
                                .no_truncate(),
                        ),
                    )
                    .child(
                        paragraph("Open a shell, connect over SSH, Telnet or serial, open a remote desktop, or manage a device over gNMI or NETCONF.")
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.text.secondary)
                            .center(),
                    ),
            )
            .child(cards)
            .into_any_element()
    }
}

/// The gap between the empty pane's cards.
const EMPTY_CARD_GAP: f32 = 8.;
/// The narrowest a card gets before the cards wrap (`minmax(132px, 1fr)`).
const EMPTY_CARD_MIN: f32 = 132.;

/// How many columns `repeat(auto-fit, minmax(132px, 1fr))` makes of
/// `available` px for `cards` cards (empty tracks collapse, so never more).
fn empty_pane_columns(available: f32, cards: usize) -> usize {
    let fit = ((available + EMPTY_CARD_GAP) / (EMPTY_CARD_MIN + EMPTY_CARD_GAP)).floor() as usize;
    fit.clamp(1, cards.max(1))
}

/// One `EmptyAction` card: a tab stop (Enter or Space presses it) that lifts
/// a pixel under the pointer.
#[allow(clippy::too_many_arguments)]
fn empty_action(
    id: &'static str,
    glyph: &'static str,
    title: &'static str,
    description: &'static str,
    primary: bool,
    record: Option<(std::rc::Rc<PaneGeometry>, String)>,
    theme: &Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let (bg, fg, border, tile, secondary) = if primary {
        (
            p.primary.main,
            p.primary.contrast_text,
            p.primary.main,
            theme.components.on_primary_tile,
            theme.components.on_primary_secondary,
        )
    } else {
        (
            p.background_paper,
            p.text.primary,
            p.divider,
            p.action.hover,
            p.text.secondary,
        )
    };
    let caption = theme.typography.caption;
    let hover_border = p.primary.main;
    let lift = muxus_ui::widgets::button::elevation(2, theme);
    let ring = p.primary.main;
    let mut card = div()
        .id(id)
        .relative()
        .min_h(px(92.))
        .p(px(12.))
        .flex()
        .items_center()
        .gap(px(10.))
        .border_1()
        .border_color(border)
        .rounded(px(12.))
        .bg(bg)
        .text_color(fg)
        .cursor_pointer()
        .tab_stop(true)
        .focusable()
        // `outline: 2px solid primary; outline-offset: 2px` for keyboard focus.
        .focus_visible(move |s| {
            s.shadow(vec![BoxShadow {
                color: ring,
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(4.),
                inset: false,
            }])
        })
        .hover(move |s| {
            s.border_color(hover_border)
                .top(px(-1.))
                .shadow(lift.clone())
        })
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
    if let Some((geometry, pane)) = record {
        card = card.child(
            canvas(
                move |bounds, _, _| {
                    geometry
                        .picker_cards
                        .borrow_mut()
                        .insert(pane.clone(), bounds);
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
    }
    card.child(
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(34.))
            .rounded(px(8.))
            .bg(tile)
            .child(icon(glyph, 20., fg)),
    )
    .child(
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .child(
                label(title)
                    .size(13.)
                    .weight(650.)
                    .line_height(18.59)
                    .color(fg),
            )
            .child(
                div().mt(px(1.2)).child(
                    paragraph(description)
                        .size(caption.size)
                        .line_height(caption.line_height)
                        .color(secondary),
                ),
            ),
    )
    .on_click(on_click)
    .into_any_element()
}
