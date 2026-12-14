//! The panel's tree lines (`components/environments/EnvironmentTree.tsx`):
//! chevron, icon, name with a dim detail, a status column and the line's own
//! actions. Hosts, providers, groups and items all use one line, so every
//! level reads the same way.

use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, ClickEvent, Div, Element, ElementId, GlobalElementId,
    Hsla, InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton,
    ParentElement, Pixels, SharedString, StatefulInteractiveElement, Style, Styled, Window, div,
    px, relative, size,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::text::measure_text;
use muxus_ui::theme::{Theme, fonts, weight};
use muxus_ui::widgets::{Placement, Tooltip};
use muxus_ui::zoom::{css, layout_px};

/// Indent of one tree level, in px.
pub const LEVEL: f32 = 16.;

/// How a line's dot reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    Up,
    Warn,
    Down,
    Off,
}

/// An 8px status dot (`StatusDot`).
pub fn status_dot(health: Health, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let dot = div().size(px(8.)).rounded(px(4.)).flex_none();
    match health {
        Health::Off => dot.border(px(1.5)).border_color(p.text.disabled),
        Health::Up => dot.bg(p.success.main),
        Health::Warn => dot.bg(p.warning.main),
        Health::Down => dot.bg(p.error.main),
    }
    .into_any_element()
}

/// What one line shows (`TreeLine` props).
pub struct LineSpec {
    pub id: String,
    pub depth: usize,
    /// `None`: a leaf, no chevron.
    pub open: Option<bool>,
    pub icon: Option<AnyElement>,
    pub title: SharedString,
    /// The title in the monospace face at this size (pod names, ports).
    pub title_mono: Option<f32>,
    pub detail: Option<SharedString>,
    pub detail_mono: bool,
    pub status: Option<AnyElement>,
    pub actions: Vec<AnyElement>,
    pub emphasis: bool,
    pub dim: bool,
    /// Label and value pairs shown when the pointer rests on the line; empty values are left out.
    pub hint: Vec<(&'static str, String)>,
}

impl LineSpec {
    pub fn new(id: impl Into<String>, depth: usize, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            depth,
            open: None,
            icon: None,
            title: title.into(),
            title_mono: None,
            detail: None,
            detail_mono: false,
            status: None,
            actions: Vec::new(),
            emphasis: false,
            dim: false,
            hint: Vec::new(),
        }
    }

    pub fn open(mut self, open: bool) -> Self {
        self.open = Some(open);
        self
    }

    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn maybe_detail(mut self, detail: Option<impl Into<SharedString>>) -> Self {
        self.detail = detail.map(Into::into);
        self
    }

    pub fn status_text(mut self, status: impl Into<SharedString>, theme: &Theme) -> Self {
        self.status = Some(small_text(status, theme).into_any_element());
        self
    }

    pub fn status(mut self, status: impl IntoElement) -> Self {
        self.status = Some(status.into_any_element());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn hint(mut self, label: &'static str, value: impl Into<Option<String>>) -> Self {
        if let Some(value) = value.into().filter(|value| !value.is_empty()) {
            self.hint.push((label, value));
        }
        self
    }
}

/// 11px secondary text, cut off with an ellipsis.
pub fn small_text(text: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
    label(text)
        .size(11.)
        .line_height(16.)
        .color(theme.palette.text.secondary)
}

/// A line's click handler.
pub type Click =
    Box<dyn Fn(&ClickEvent, &mut muxus_ui::gpui_kit::Window, &mut muxus_ui::gpui_kit::App)>;

/// One line of the tree. `on_click` runs on every click, with the click count, so a single
/// click can toggle and a double click open the line's main action.
pub fn tree_line(spec: LineSpec, theme: &Theme, on_click: Option<Click>) -> AnyElement {
    let p = theme.palette;
    let group: SharedString = format!("env-line-{}", spec.id).into();
    let chevron = div()
        .w(px(16.))
        .flex()
        .flex_none()
        .when_some(spec.open, |el, open| {
            el.child(icon(
                if open { "ExpandMore" } else { "ChevronRight" },
                16.,
                p.text.secondary,
            ))
        });
    let names = LineNames {
        title: spec.title.clone(),
        title_weight: if spec.emphasis {
            weight::SEMIBOLD
        } else {
            weight::MEDIUM
        },
        title_mono: spec.title_mono,
        detail: spec.detail.clone(),
        detail_mono: spec.detail_mono,
        primary: p.text.primary,
        secondary: p.text.secondary,
    };
    let text = div()
        .id(ElementId::Name(format!("env-text-{}", spec.id).into()))
        .flex()
        .flex_1()
        .min_w_0();
    let mut text = if names.detail.is_some() {
        text.child(names)
    } else {
        text.items_baseline().child(names.row(None))
    };
    if !spec.hint.is_empty() {
        let lines: Vec<SharedString> = spec
            .hint
            .iter()
            .map(|(label, value)| {
                if label.is_empty() {
                    value.clone().into()
                } else {
                    format!("{label}: {value}").into()
                }
            })
            .collect();
        text = text
            .tooltip(Tooltip::card(
                spec.title.clone(),
                lines,
                None,
                Placement::Bottom,
            ))
            .tooltip_show_delay(std::time::Duration::from_millis(500));
    }
    let mut row = div()
        .id(ElementId::Name(format!("env-line-{}", spec.id).into()))
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(30.))
        .pl(px(8. + spec.depth as f32 * LEVEL))
        .pr(px(6.))
        .when(spec.open.is_some(), |el| el.cursor_pointer())
        .when(spec.dim, |el| el.opacity(0.62))
        .hover(|style| style.bg(p.action.hover))
        .child(chevron)
        .children(spec.icon.map(|icon| div().flex().flex_none().child(icon)))
        .child(text);
    if let Some(status) = spec.status {
        row = row.child(
            div()
                .flex_none()
                .max_w(relative(0.38))
                .overflow_hidden()
                .child(status),
        );
    }
    if !spec.actions.is_empty() {
        row = row.child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .opacity(0.55)
                .group_hover(group, |style| style.opacity(1.))
                // A press on an action is the action's, not the line's (no toggle, no open).
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(spec.actions),
        );
    }
    if let Some(on_click) = on_click {
        row = row.on_click(move |event, window, cx| on_click(event, window, cx));
    }
    row.into_any_element()
}

/// A line's name and its dim detail (`TreeLine`'s title and detail spans).
struct LineNames {
    title: SharedString,
    title_weight: f32,
    title_mono: Option<f32>,
    detail: Option<SharedString>,
    detail_mono: bool,
    primary: Hsla,
    secondary: Hsla,
}

impl LineNames {
    fn title_font(&self) -> (&'static str, f32) {
        match self.title_mono {
            Some(size) => (fonts::MONO, size),
            None => (fonts::UI, 13.),
        }
    }

    fn detail_font(&self) -> &'static str {
        if self.detail_mono {
            fonts::MONO
        } else {
            fonts::UI
        }
    }

    /// The spans at their own widths, or at `widths` (title, detail) when the line
    /// overflows.
    fn row(&self, widths: Option<(Pixels, Pixels)>) -> Div {
        let (family, size) = self.title_font();
        let mut title = label(self.title.clone())
            .family(family)
            .size(size)
            .line_height(18.)
            .weight(self.title_weight)
            .color(self.primary);
        // TS nests a monospace span in the line's UI-font one, which cuts it off.
        if self.title_mono.is_some() {
            title = title.ellipsis_font(fonts::UI, 13.);
        }
        let span = |el: Div, width: Option<Pixels>| match width {
            Some(width) => el.flex_none().w(width),
            None => el.min_w_0(),
        };
        let mut row = div()
            .flex()
            .items_baseline()
            .gap(px(6.))
            .child(span(div().flex_shrink(1.), widths.map(|(title, _)| title)).child(title));
        if let Some(detail) = self.detail.clone() {
            let mut detail = label(detail)
                .family(self.detail_font())
                .size(11.)
                .line_height(16.)
                .color(self.secondary);
            if self.detail_mono {
                detail = detail.ellipsis_font(fonts::UI, 11.);
            }
            row = row.child(
                span(div().flex_shrink(100.), widths.map(|(_, detail)| detail)).child(detail),
            );
        }
        row
    }
}

impl IntoElement for LineNames {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Chrome shrinks the title by any fraction of a pixel the line overflows by, so a title
/// beside a cut detail always ends in an ellipsis. Taffy's widths are snapped to device
/// pixels and a measured label is rounded up, which swallows such a sliver: the spans are
/// sized here instead, the overflow shared as CSS shares it and each width floored.
impl Element for LineNames {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let natural = self.row(None).into_any_element().layout_as_root(
            size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
            window,
            cx,
        );
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = natural.height.into();
        style.min_size.width = Pixels::ZERO.into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let (family, title_size) = self.title_font();
        let title = css(measure_text(
            window,
            &self.title,
            family,
            title_size,
            self.title_weight,
        ));
        let detail = self.detail.as_ref().map_or(0., |detail| {
            css(measure_text(
                window,
                detail,
                self.detail_font(),
                11.,
                weight::REGULAR,
            ))
        });
        let available = f32::from(bounds.size.width) - css(6.);
        let widths = shrink_shares(available, title, detail).map(|(title, detail)| {
            let scale = window.scale_factor();
            let floor = |width: f32| layout_px((width * scale).floor() / scale);
            (floor(title), floor(detail))
        });
        let mut row = self.row(widths).into_any_element();
        row.layout_as_root(
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::Definite(bounds.size.height),
            ),
            window,
            cx,
        );
        row.prepaint_at(bounds.origin, window, cx);
        Some(row)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        row: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(row) = row {
            row.paint(window, cx);
        }
    }
}

/// The title's and the detail's widths when they overflow `available`: CSS shrinks each by
/// its `flex-shrink` (1 and 100) times its width, neither below zero. `None` when both fit.
pub fn shrink_shares(available: f32, title: f32, detail: f32) -> Option<(f32, f32)> {
    let overflow = title + detail - available;
    if overflow <= 0. {
        return None;
    }
    let (title_weight, detail_weight) = (title, 100. * detail);
    let total = title_weight + detail_weight;
    let detail_width = detail - overflow * detail_weight / total;
    if detail_width < 0. {
        return Some((available.max(0.), 0.));
    }
    Some((title - overflow * title_weight / total, detail_width))
}

/// A short note under an item, such as why a pod is not running (`NoteLine`).
pub fn note_line(
    depth: usize,
    text: impl Into<SharedString>,
    color: muxus_ui::gpui_kit::Hsla,
) -> AnyElement {
    div()
        .pl(px(8. + depth as f32 * LEVEL + 22.))
        .pr(px(8.))
        .pb(px(4.))
        .child(muxus_ui::label::paragraph(text).size(11.).color(color))
        .into_any_element()
}
