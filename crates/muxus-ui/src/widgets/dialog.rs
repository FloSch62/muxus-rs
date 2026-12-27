//! MUI `Dialog` (12px corners and a divider border per the theme),
//! `DialogTitle`, `DialogContent`, `DialogActions`, and the 50% black backdrop.
//!
//! The owning view mounts [`modal`] while the dialog is open; the backdrop
//! swallows pointer events and reports clicks outside the paper.
//!
//! A dialog fades in with its backdrop over 225 ms (`BackdropFade.tsx`, MUI's
//! `Fade`), which also dims the window's own buttons, as they are drawn under
//! the backdrop. It goes away at once.
//!
//! [`compact_dialog_paper`], [`compact_dialog_title`] and
//! [`compact_dialog_actions`] are the short questions of `DialogHost.tsx`
//! (closing a terminal, a `compact` confirmation): 360px wide, the title, a
//! line of text and the buttons in one 20px padding.

use std::rc::Rc;
use std::time::Duration;

use crate::zoom::px;
use gpui_kit::{
    Animation, AnimationExt, AnyElement, App, Div, ElementId, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, RenderOnce, SharedString, Stateful, Styled, Window,
    deferred, div, relative,
};

use crate::color::rgba8;
use crate::label::{label, paragraph};
use crate::theme::{ActiveTheme, Theme, fonts};
use crate::widgets::button::elevation;
use crate::widgets::focus::FocusTrap;

/// `maxWidth` of a dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogWidth {
    Xs,
    Sm,
    Md,
    Lg,
}

impl DialogWidth {
    /// The `maxWidth` breakpoint in px.
    pub fn px(self) -> f32 {
        match self {
            DialogWidth::Xs => 444.,
            DialogWidth::Sm => 600.,
            DialogWidth::Md => 900.,
            DialogWidth::Lg => 1200.,
        }
    }
}

/// Called when the backdrop is clicked or Escape is pressed.
pub type CloseHandler = Rc<dyn Fn(&mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Dialog {
    title: Option<SharedString>,
    subtitle: Option<SharedString>,
    content: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    width: DialogWidth,
    full_width: bool,
    on_close: Option<CloseHandler>,
}

impl Dialog {
    pub fn new() -> Self {
        Self {
            title: None,
            subtitle: None,
            content: Vec::new(),
            actions: Vec::new(),
            width: DialogWidth::Sm,
            full_width: false,
            on_close: None,
        }
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// A caption under the title, inside the title block (`DialogTitle`
    /// holding a caption `Typography`).
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn content(mut self, element: impl IntoElement) -> Self {
        self.content.push(element.into_any_element());
        self
    }

    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    pub fn max_width(mut self, width: DialogWidth) -> Self {
        self.width = width;
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Backdrop click and Escape.
    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl Default for Dialog {
    fn default() -> Self {
        Self::new()
    }
}

/// How long a backdrop takes to appear (the theme's `enteringScreen`).
pub const BACKDROP_FADE_MS: u64 = 225;
/// The black of a backdrop at full strength (`modalBackdropAlpha`).
pub const BACKDROP_ALPHA: f32 = 0.5;

/// A point on `cubic-bezier(x1, y1, x2, y2)`: the curve's height where it is
/// `x` of the way along.
pub(crate) fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        3. * (1. - t) * (1. - t) * t * a + 3. * (1. - t) * t * t * b + t * t * t
    };
    let (mut low, mut high) = (0_f32, 1_f32);
    for _ in 0..24 {
        let middle = (low + high) / 2.;
        if at(x1, x2, middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    at(y1, y2, (low + high) / 2.)
}

/// The theme's `easeInOut`, which a fade runs on: `cubic-bezier(0.4, 0, 0.2, 1)`.
pub fn ease_in_out(x: f32) -> f32 {
    cubic_bezier(0.4, 0., 0.2, 1., x.clamp(0., 1.))
}

/// MUI's `Fade` on a backdrop and what it holds as they appear.
pub(crate) fn fade_in(backdrop: Stateful<Div>) -> impl IntoElement {
    backdrop.with_animation(
        "backdrop-fade",
        Animation::new(Duration::from_millis(BACKDROP_FADE_MS)).with_easing(ease_in_out),
        |backdrop, shown| backdrop.opacity(shown),
    )
}

/// The paper of a short question: 360px wide, 12px from the window's edges,
/// its title, text and buttons in one 20px padding (`closePaper`).
pub fn compact_dialog_paper(theme: &Theme) -> Div {
    dialog_paper(theme).w(px(360.)).m(px(12.)).p(px(20.))
}

/// The title of a short question: the h6 at 17px, without padding of its own.
pub fn compact_dialog_title(theme: &Theme) -> Div {
    let h6 = theme.typography.h6;
    div()
        .flex()
        .flex_none()
        .items_center()
        .text_size(px(17.))
        .font_weight(FontWeight(h6.weight))
        .line_height(px(17. * h6.line_height / h6.size))
        .text_color(theme.palette.text.primary)
}

/// The buttons of a short question: 20px under the text, 8px apart, at the
/// right, each at least 32px tall (`closeActions`). Push one to the left with
/// `mr_auto` (ending a terminal, the checkbox of a `compact` confirmation).
pub fn compact_dialog_actions() -> Div {
    div()
        .flex()
        .flex_none()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .mt(px(20.))
        .min_h(px(32.))
}

/// The paper itself, for callers that lay out their own dialog body.
pub fn dialog_paper(theme: &Theme) -> Div {
    div()
        .flex()
        .flex_col()
        .max_h(relative(1.))
        .bg(theme.palette.background_paper)
        .border_1()
        .border_color(theme.palette.divider)
        .rounded(px(12.))
        .shadow(elevation(24, theme))
        .font_family(fonts::UI)
        .text_color(theme.palette.text.primary)
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let h6 = theme.typography.h6;
        let mut paper = dialog_paper(theme).m(px(32.)).max_w(px(self.width.px()));
        if self.full_width {
            // `fullWidth`: calc(100% - 64px) of the window, up to `maxWidth`.
            // The paper sits in a shrink-wrapped box, so the window gives the 100%.
            let available = crate::zoom::unzoom(window.viewport_size().width) - 64.;
            paper = paper.w(px(self.width.px().min(available.max(0.))));
        }
        let has_title = self.title.is_some();
        if let Some(title) = self.title {
            let caption = theme.typography.caption;
            // The h6 of a `DialogTitle` is set 0.2px tighter than the font gives it, which
            // GPUI's own text cannot do. A title that fits on one line, as nearly all do, is
            // a [`Label`] with that tracking; a longer one wraps the way GPUI sets it.
            let room = self
                .width
                .px()
                .min(crate::zoom::unzoom(window.viewport_size().width) - 64.)
                - 50.;
            let line = label(title.clone())
                .variant(h6)
                .color(theme.palette.text.primary)
                .no_truncate();
            let block = div()
                .px(px(24.))
                .py(px(16.))
                .text_size(px(h6.size))
                .font_weight(FontWeight(h6.weight))
                .line_height(px(h6.line_height));
            let mut block = if line.exact_width(window) <= room {
                block.child(line)
            } else {
                block.child(title)
            };
            if let Some(subtitle) = self.subtitle {
                // A block of its own under the title: its lines are the caption's, to the
                // fraction of a pixel (GPUI's own text rounds a line's height).
                block = block.child(
                    paragraph(subtitle)
                        .variant(caption)
                        .color(theme.palette.text.secondary),
                );
            }
            paper = paper.child(block);
        }
        let body = theme.typography.body1;
        paper = paper.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px(px(24.))
                .pt(px(if has_title { 0. } else { 20. }))
                .pb(px(20.))
                .text_size(px(body.size))
                .line_height(px(body.line_height))
                .children(self.content),
        );
        if !self.actions.is_empty() {
            paper = paper.child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .p(px(8.))
                    .children(self.actions),
            );
        }
        modal(paper, self.on_close)
    }
}

/// A full-window backdrop with `content` centred on it.
#[track_caller]
pub fn modal(content: impl IntoElement, on_close: Option<CloseHandler>) -> Modal {
    Modal {
        key: ElementId::CodeLocation(*std::panic::Location::caller()),
        content: content.into_any_element(),
        on_close,
        top: None,
    }
}

/// Like [`modal`], with `content` near the top instead of centred: the
/// paper's top edge `top` px below the window's (`position: absolute;
/// top: 10vh` papers such as the quick launcher's).
#[track_caller]
pub fn modal_at_top(content: impl IntoElement, on_close: Option<CloseHandler>, top: f32) -> Modal {
    Modal {
        key: ElementId::CodeLocation(*std::panic::Location::caller()),
        content: content.into_any_element(),
        on_close,
        top: Some(top),
    }
}

/// A modal layer (see [`modal`]). It traps the keyboard as MUI's `Modal`
/// does ([`FocusTrap`]).
#[derive(IntoElement)]
pub struct Modal {
    /// Keeps the focus traps of two modals one view mounts side by side apart.
    key: ElementId,
    content: AnyElement,
    on_close: Option<CloseHandler>,
    top: Option<f32>,
}

impl RenderOnce for Modal {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let on_close = self.on_close;
        let mut backdrop = div()
            .id("modal-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .bg(rgba8(0, 0, 0, BACKDROP_ALPHA))
            // MUI's backdrop takes the pointer: nothing under it hovers or scrolls.
            .occlude()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                if let Some(close) = &on_close {
                    close(window, cx);
                }
            });
        backdrop = match self.top {
            Some(top) => backdrop.items_start().pt(px(top)),
            None => backdrop.items_center(),
        };
        let backdrop = backdrop
            .child(crate::widgets::occlusion::occluder())
            .child(crate::widgets::hover::hover_refresh("modal-hover"))
            .child(FocusTrap::new(
                self.key,
                div()
                    .id("modal-content")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.content),
            ));
        deferred(fade_in(backdrop)).with_priority(3)
    }
}

/// `DialogTitle` for a dialog that lays out its own title row (an icon, a
/// count chip): h6 type, 16px × 24px padding, children in a row.
pub fn dialog_title(theme: &Theme) -> Div {
    let h6 = theme.typography.h6;
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(24.))
        .py(px(16.))
        .text_size(px(h6.size))
        .font_weight(FontWeight(h6.weight))
        .line_height(px(h6.line_height))
        .text_color(theme.palette.text.primary)
}

/// `DialogActions`: 8px around the buttons and between them, right-aligned.
pub fn dialog_actions() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_end()
        .gap(px(8.))
        .p(px(8.))
}

/// `DialogContent`: body1 type, 20px × 24px padding (no top padding right
/// under a title); with `dividers` 16px × 24px between two divider lines.
/// It grows to fill a paper of fixed height and clips what overflows.
pub fn dialog_content(theme: &Theme, under_title: bool, dividers: bool) -> Div {
    let body = theme.typography.body1;
    let content = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .px(px(24.))
        .text_size(px(body.size))
        .line_height(px(body.line_height));
    if dividers {
        content
            .py(px(16.))
            .border_t_1()
            .border_b_1()
            .border_color(theme.palette.divider)
    } else {
        content
            .pt(px(if under_title { 0. } else { 20. }))
            .pb(px(20.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fade_starts_slowly_and_ends_slowly() {
        assert!(ease_in_out(0.).abs() < 1e-4);
        assert!((ease_in_out(1.) - 1.).abs() < 1e-4);
        // cubic-bezier(0.4, 0, 0.2, 1) as a browser draws it.
        assert!((ease_in_out(0.25) - 0.2366).abs() < 2e-3);
        assert!((ease_in_out(0.5) - 0.7756).abs() < 2e-3);
        assert!((ease_in_out(0.75) - 0.9594).abs() < 2e-3);
        assert_eq!(BACKDROP_FADE_MS, 225);
    }
}
