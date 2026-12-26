//! The panel's tree lines (`components/environments/EnvironmentTree.tsx`):
//! chevron, icon, name with a dim detail, a status column and the line's own
//! actions. Hosts, providers, groups and items all use one line, so every
//! level reads the same way.

// The `IntoElement` derive names its paths `gpui::`.
use muxus_ui::gpui_kit::gpui;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    self, AnyElement, App, BoxShadow, ClickEvent, ElementId, Hsla, InteractiveElement, IntoElement,
    KeyboardButton, KeyboardClickEvent, MouseButton, MouseDownEvent, ParentElement, RenderOnce,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, point, px,
    relative,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Truncation, label, paragraph};
use muxus_ui::theme::{Theme, fonts, weight};
use muxus_ui::widgets::focus::{keyed_focus, ripple};
use muxus_ui::widgets::{Placement, Tooltip};

/// Indent of one tree level, in px.
pub const LEVEL: f32 = 12.;

/// How much room the panel has, which decides how a line lays its parts out
/// (the `workloads` container queries).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelWidth {
    /// At most 300px, a narrow pane: every line puts what it ends in under its name, with
    /// less indent, and a leaf's actions take a line of their own.
    Narrow,
    /// At most 560px, as in the sidebar: a leaf's status goes under its name.
    Compact,
    Regular,
    /// From 700px: the host picker and the search share a row.
    Roomy,
    /// From 800px, with the width in px: a line that can publish ports lays its name, its
    /// detail, its status and its ports out in columns that line up down the list.
    Wide(u32),
}

impl PanelWidth {
    pub fn of(width: f32) -> Self {
        if width <= 300. {
            PanelWidth::Narrow
        } else if width <= 560. {
            PanelWidth::Compact
        } else if width < 700. {
            PanelWidth::Regular
        } else if width < 800. {
            PanelWidth::Roomy
        } else {
            PanelWidth::Wide(width.round() as u32)
        }
    }

    pub fn roomy(self) -> bool {
        matches!(self, PanelWidth::Roomy | PanelWidth::Wide(_))
    }

    /// From 1050px the tool tabs and the search share a row.
    pub fn tabs_beside_search(self) -> bool {
        matches!(self, PanelWidth::Wide(width) if width >= 1050)
    }

    pub fn compact(self) -> bool {
        matches!(self, PanelWidth::Narrow | PanelWidth::Compact)
    }

    pub fn narrow(self) -> bool {
        self == PanelWidth::Narrow
    }
}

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

/// What a line says at its end.
pub enum LineStatus {
    /// Plain words. A leaf with these puts them under its name in a narrow panel.
    Text(SharedString),
    /// An address, in the monospace face.
    Mono(SharedString),
    Element(AnyElement),
}

/// A press that opens a line's menu at the pointer.
pub type ContextClick = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// What one line shows (`TreeLine` props).
pub struct LineSpec {
    pub id: String,
    pub depth: usize,
    /// `None`: a leaf, no chevron.
    pub open: Option<bool>,
    pub icon: Option<AnyElement>,
    pub title: SharedString,
    /// The title in the monospace face (pod names, port numbers).
    pub title_mono: bool,
    pub count: Option<usize>,
    pub detail: Option<SharedString>,
    /// The detail is not plain words (an image, in the monospace face).
    pub detail_mono: bool,
    pub status: Option<LineStatus>,
    /// Port chips, after the status.
    pub ports: Vec<AnyElement>,
    pub actions: Vec<AnyElement>,
    pub emphasis: bool,
    /// A host's own line: a tinted bar instead of a ruled heading.
    pub host_heading: bool,
    /// It can publish ports, as a container can: in a wide panel its name, detail, status
    /// and ports stand in columns.
    pub port_columns: bool,
    pub dim: bool,
    /// Label and value pairs shown when the pointer rests on the line; empty values are left out.
    pub hint: Vec<(&'static str, String)>,
    /// A right-click anywhere on the line opens the "…" menu it has.
    pub context: Option<ContextClick>,
}

impl LineSpec {
    pub fn new(id: impl Into<String>, depth: usize, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            depth,
            open: None,
            icon: None,
            title: title.into(),
            title_mono: false,
            count: None,
            detail: None,
            detail_mono: false,
            status: None,
            ports: Vec::new(),
            actions: Vec::new(),
            emphasis: false,
            host_heading: false,
            port_columns: false,
            dim: false,
            hint: Vec::new(),
            context: None,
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

    pub fn count(mut self, count: usize) -> Self {
        self.count = Some(count);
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

    pub fn status_text(mut self, status: impl Into<SharedString>) -> Self {
        self.status = Some(LineStatus::Text(status.into()));
        self
    }

    pub fn status_mono(mut self, status: impl Into<SharedString>) -> Self {
        self.status = Some(LineStatus::Mono(status.into()));
        self
    }

    pub fn status(mut self, status: impl IntoElement) -> Self {
        self.status = Some(LineStatus::Element(status.into_any_element()));
        self
    }

    pub fn maybe_status(mut self, status: Option<LineStatus>) -> Self {
        self.status = status;
        self
    }

    pub fn port(mut self, chip: impl IntoElement) -> Self {
        self.ports.push(chip.into_any_element());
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

/// 11.5px secondary text, cut off with an ellipsis: a line's status.
pub fn small_text(text: impl Into<SharedString>, theme: &Theme) -> impl IntoElement {
    label(text)
        .size(11.5)
        .line_height(17.25)
        .color(theme.palette.text.secondary)
}

/// A line's click handler.
pub type Click = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// The same, for the pointer and for the keys.
type SharedClick = std::rc::Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One line of the tree. `on_click` runs on every click, with the click count, so a single
/// click can toggle and a double click open the line's main action.
pub fn tree_line(
    spec: LineSpec,
    width: PanelWidth,
    theme: &Theme,
    on_click: Option<Click>,
) -> AnyElement {
    let p = theme.palette;
    let group: SharedString = format!("env-line-{}", spec.id).into();
    let expandable = spec.open.is_some();
    let top = spec.depth == 0;
    // A leaf that ends in plain words puts them under its name where the panel is narrow.
    let stacked = !expandable && matches!(spec.status, Some(LineStatus::Text(_)));
    let narrow = width.narrow();
    let stacks = narrow || (stacked && width.compact());
    let ink = if spec.dim {
        p.text.secondary
    } else {
        p.text.primary
    };
    // A leaf of a narrow pane gives the chevron's place to its name.
    let chevron = (expandable || !narrow).then(|| {
        div()
            .w(px(16.))
            .flex()
            .flex_none()
            .when_some(spec.open, |el, open| {
                el.child(icon(
                    if open { "ExpandMore" } else { "ChevronRight" },
                    16.,
                    p.text.secondary,
                ))
            })
    });
    let size = if top { 13.5 } else { 13. };
    let title_weight = if spec.emphasis {
        weight::SEMIBOLD
    } else {
        weight::MEDIUM
    };
    // Without details of its own, a line explains itself only when its text is cut off.
    let title_cut = Truncation::default();
    let detail_cut = Truncation::default();
    let title: AnyElement = if !expandable && width.compact() && !spec.title_mono {
        // A leaf's name wraps there instead of being cut off.
        paragraph(spec.title.clone())
            .size(size)
            .line_height(size * 1.5)
            .weight(title_weight)
            .color(ink)
            .into_any_element()
    } else {
        let mut title = label(spec.title.clone())
            .size(size)
            .line_height(size * 1.5)
            .weight(title_weight)
            .color(ink)
            .truncation(&title_cut);
        if spec.title_mono {
            title = title.family(fonts::MONO);
        }
        title.into_any_element()
    };
    // In a wide panel the lines that can publish ports share their columns.
    let columns = match width {
        PanelWidth::Wide(width) if spec.port_columns => Some(width as f32),
        _ => None,
    };
    let half = |el: gpui_kit::Div| {
        if columns.is_some() {
            el.w(relative(0.5)).flex_none()
        } else {
            el
        }
    };
    let mut text = div()
        .id(ElementId::Name(format!("env-text-{}", spec.id).into()))
        .flex()
        .flex_1()
        .min_w_0()
        .items_baseline()
        .gap(px(6.))
        .child(half(div().flex_shrink(1.).min_w_0()).child(title));
    if let Some(count) = spec.count {
        text = text.child(
            div().flex_none().child(
                label(format!("({count})"))
                    .size(11.)
                    .line_height(16.5)
                    .tabular_nums()
                    .color(p.text.secondary),
            ),
        );
    }
    let hide_detail =
        (width.compact() && (top || (stacked && spec.detail_mono))) || (narrow && expandable);
    if let Some(detail) = spec.detail.clone().filter(|_| !hide_detail) {
        let mut detail = label(detail)
            .size(11.)
            .line_height(16.5)
            .color(p.text.secondary)
            .truncation(&detail_cut);
        if spec.detail_mono {
            detail = detail.family(fonts::MONO);
        }
        text = text.child(half(div().flex_shrink(100.).min_w_0()).child(detail));
    }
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
    } else if !spec.title.is_empty() {
        // Its name, with its detail and its status when they are words.
        let lines: Vec<SharedString> = spec
            .detail
            .clone()
            .into_iter()
            .chain(match &spec.status {
                Some(LineStatus::Text(text) | LineStatus::Mono(text)) => Some(text.clone()),
                _ => None,
            })
            .collect();
        let cut = Truncation::default();
        text = text
            .child(
                canvas(|_, _, _| (), {
                    let cut = cut.clone();
                    move |_, _, _, _| cut.set(title_cut.get() || detail_cut.get())
                })
                .absolute()
                .size_0(),
            )
            .tooltip(Tooltip::card_when_cut(
                spec.title.clone(),
                lines,
                &cut,
                Placement::Bottom,
            ))
            .tooltip_show_delay(std::time::Duration::from_millis(500));
    }
    let mut body = div().flex().flex_1().min_w_0().gap_x(px(8.));
    body = if stacks {
        body.flex_col()
            .items_stretch()
            .py(px(if narrow { 3. } else { 5. }))
    } else {
        body.items_center()
    };
    body = body.child(text);
    if spec.status.is_some() || !spec.ports.is_empty() {
        let status = spec.status.map(|status| match status {
            LineStatus::Text(text) => small_text(text, theme).into_any_element(),
            LineStatus::Mono(text) => label(text)
                .size(11.5)
                .line_height(17.25)
                .family(fonts::MONO)
                .color(p.text.secondary)
                .into_any_element(),
            LineStatus::Element(element) => element,
        });
        let mut end = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .flex_none()
            .max_w(relative(if stacks { 1. } else { 0.46 }));
        if let Some(width) = columns {
            end = end.w(px(width * 0.34));
        }
        if let Some(status) = status {
            let mut status = div().max_w_full().overflow_hidden().child(status);
            if let Some(width) = columns {
                status = status.min_w(px(width * 0.11));
            }
            end = end.child(status);
        }
        body = body.child(end.children(spec.ports));
    }
    let line_id = ElementId::Name(format!("env-line-{}", spec.id).into());
    let mut row = div()
        .id(line_id.clone())
        .group(group.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .min_h(px(if spec.host_heading {
            36.
        } else if top {
            39.
        } else {
            32.
        }))
        .pr(px(if spec.host_heading { 10. } else { 4. }))
        .when(expandable, |el| el.cursor_pointer());
    row = if narrow {
        row.pl(px(2. + spec.depth as f32 * 5.))
            .gap(px(4.))
            .flex_wrap()
    } else {
        row.pl(px(3. + spec.depth as f32 * LEVEL))
    };
    row = if spec.host_heading {
        row.mt(px(6.))
            .rounded(px(6.))
            .bg(p.action.hover)
            .hover(|style| style.bg(p.action.selected))
    } else if top {
        // A tool's heading opens its part of the list under a rule.
        row.mt(px(4.))
            .border_t_1()
            .border_color(p.divider)
            .hover(|style| style.bg(p.action.hover))
    } else {
        row.rounded(px(6.)).hover(|style| style.bg(p.action.hover))
    };
    row = row
        .children(chevron)
        .children(spec.icon.map(|icon| div().flex().flex_none().child(icon)))
        .child(body);
    if !spec.actions.is_empty() {
        let mut actions = div().flex().flex_none().items_center();
        if narrow && !expandable {
            actions = actions.w_full().justify_end();
        }
        row = row.child(
            actions
                .opacity(0.55)
                .group_hover(group, |style| style.opacity(1.))
                // A press on an action is the action's, not the line's (no toggle, no open).
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .children(spec.actions),
        );
    }
    if let Some(context) = spec.context {
        row = row.on_mouse_down(MouseButton::Right, move |event, window, cx| {
            context(event, window, cx)
        });
    }
    KeyboardLine {
        row,
        id: line_id,
        open: spec.open,
        click: on_click.map(std::rc::Rc::from),
        ring: p.primary.main,
    }
    .into_any_element()
}

/// A line as a stop of the Tab key (`tabIndex={0}`), ringed while the keyboard is on it.
/// Enter is the line's main action when it has one; Enter and Space otherwise, the right
/// arrow on a closed line and the left arrow on an open one toggle it. Keys pressed on one
/// of the line's own buttons are the button's.
#[derive(IntoElement)]
struct KeyboardLine {
    row: Stateful<gpui_kit::Div>,
    id: ElementId,
    open: Option<bool>,
    click: Option<SharedClick>,
    ring: Hsla,
}

impl RenderOnce for KeyboardLine {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focus = keyed_focus(&self.id, window, cx);
        let ring = self.ring;
        let mut row = self.row.track_focus(&focus).focus_visible(move |style| {
            style.shadow(vec![BoxShadow {
                color: ring,
                offset: point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(2.),
                inset: true,
            }])
        });
        if let (Some(open), Some(click)) = (self.open, self.click.clone()) {
            row = row.on_key_down(move |event, window, cx| {
                if !focus.is_focused(window) {
                    return;
                }
                let key = event.keystroke.key.as_str();
                if (key == "right" && !open) || (key == "left" && open) {
                    cx.stop_propagation();
                    // Space toggles and never opens, which is what the arrows do.
                    let toggle = ClickEvent::Keyboard(KeyboardClickEvent {
                        button: KeyboardButton::Space,
                        bounds: Default::default(),
                    });
                    click(&toggle, window, cx);
                }
            });
        }
        if let Some(click) = self.click {
            row = row.on_click(move |event, window, cx| click(event, window, cx));
        }
        row
    }
}

/// A service a host serves, opened in the browser through a forward when needed (`PortChip`).
pub fn port_chip(
    id: String,
    text: impl Into<SharedString>,
    title: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    let group: SharedString = format!("env-chip-{id}").into();
    let text: SharedString = text.into();
    let face = |ink: Hsla| {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                label(text.clone())
                    .size(11.)
                    .line_height(16.5)
                    .family(fonts::MONO)
                    .color(ink),
            )
            .child(icon("OpenInNewOutlined", 11., ink))
    };
    let mut chip = div()
        .id(ElementId::Name(id.into()))
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .h(px(20.))
        .px(px(6.))
        .rounded(px(10.))
        .border_1()
        .border_color(p.divider)
        .tooltip(Tooltip::text(title.into()));
    if disabled {
        chip = chip
            .opacity(0.5)
            .child(face(p.text.secondary))
            // A press on a chip is the chip's, not the line's.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    } else {
        // Under the pointer its edge, its words and its icon take the primary color: the
        // same face twice, the colored one over the other.
        let ring = ripple(p.text.secondary, None);
        chip = chip
            .cursor_pointer()
            .hover(|style| style.border_color(p.primary.main))
            .child(face(p.text.secondary).group_hover(group.clone(), |style| style.opacity(0.)))
            .child(
                face(p.primary.main)
                    .absolute()
                    .inset_0()
                    .justify_center()
                    .opacity(0.)
                    .group_hover(group, |style| style.opacity(1.)),
            )
            // A stop of the Tab key, as a button is (`ButtonBase`).
            .tab_stop(true)
            .focusable()
            .focus_visible(move |style| style.bg(ring))
            // A press on a chip is the chip's, not the line's, and leaves the keyboard
            // where it is.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(on_click);
    }
    chip.into_any_element()
}

/// Port chips under an item, indented to its title (`ChipRow`).
pub fn chip_row(depth: usize, chips: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_wrap()
        .gap(px(4.))
        .pl(px(3. + depth as f32 * LEVEL + 16. + 6. + 14.))
        .pr(px(8.))
        .pb(px(6.))
        .children(chips)
        .into_any_element()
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
        .child(paragraph(text).size(11.).line_height(16.5).color(color))
        .into_any_element()
}
