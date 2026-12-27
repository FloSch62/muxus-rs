//! The parts the rows of the Hosts panel and of the hosts tab are made of: the label, the
//! chevron, the buttons that show under the pointer, and the mark of what a session's tab
//! is doing (`HostTreeItem.tsx`, `SessionRows.tsx`).

use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, Hsla, InteractiveElement, IntoElement,
    MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement,
    StyleRefinement, Styled, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{Status, Theme};
use muxus_ui::widgets::{IconButton, Tooltip, WorkingRing};

use super::row_style::TREE_CHEVRON_SLOT;
use super::session_row_status::{SessionStatus, StatusColor, StatusIcon};

/// The gap the rows keep between their parts.
pub const ROW_GAP: f32 = 6.;
/// Width of the chevron itself; with the row's gap it fills the slot a folder's chevron takes.
pub const CHEVRON_WIDTH: f32 = TREE_CHEVRON_SLOT - ROW_GAP;
/// The height the quiet text of a row is held to.
pub const DETAIL_LINE: f32 = 18.;
/// How far a name is cut for the sake of what a program reports, before the report goes
/// instead (`NAME_FLOOR`).
pub const NAME_FLOOR: f32 = 84.;

/// `rowNoteTextSx`: the quiet text of a row, on one line.
pub fn row_note(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(11.5)
        .tracking(-0.1)
        .line_height(DETAIL_LINE)
        .color(color)
}

/// `RowFillingDetail`: what fills the row after its name, and is the first to give way.
pub fn row_filling_detail(text: impl Into<SharedString>, theme: &Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(px(DETAIL_LINE))
        .overflow_hidden()
        .child(row_note(text, theme.palette.text.secondary))
}

/// What a click on a part of a row does.
pub type RowClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// `RowChevron`: the chevron of a row that lists something beneath it. With `on_toggle`
/// it is a target of its own, for a row whose click does something else; `hidden` keeps its
/// place, so names stay in one column. `tooltip` says what a click on it does.
pub fn row_chevron(
    id: ElementId,
    open: bool,
    hidden: bool,
    theme: &Theme,
    on_toggle: Option<RowClick>,
    tooltip: Option<&'static str>,
) -> AnyElement {
    let p = theme.palette;
    let mut chevron = div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(CHEVRON_WIDTH))
        .rounded(px(4.));
    if hidden {
        return chevron.into_any_element();
    }
    chevron = chevron.child(
        icon("ChevronRight", 14., p.text.secondary).with_transformation(Transformation::rotate(
            radians(if open {
                std::f32::consts::FRAC_PI_2
            } else {
                0.
            }),
        )),
    );
    if let Some(on_toggle) = on_toggle {
        chevron = chevron
            .cursor_pointer()
            .hover(move |s| s.bg(p.action.selected))
            // The row beneath must neither take the focus nor start a drag for it.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_toggle(event, window, cx);
            });
    }
    match tooltip {
        Some(tooltip) => chevron.tooltip(Tooltip::text(tooltip)).into_any_element(),
        None => chevron.into_any_element(),
    }
}

/// `RowAction`: a row's button that only shows while the row is hovered. Until then it
/// takes no width (nor the row's gap), which goes to the name.
pub fn row_action(
    group: &SharedString,
    id: ElementId,
    glyph: &'static str,
    tooltip: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    // An element of its own, with what it keeps between frames: where the row is hovered is
    // known only once the row is painted, and a width has to be known before that. So the
    // width follows what the last frame found, which only an element with an id remembers,
    // and only one that is painted hears of the pointer: it is clipped to no width instead
    // of being hidden.
    let name = match &id {
        ElementId::Name(name) => name.clone(),
        _ => SharedString::default(),
    };
    div()
        .id(id.clone())
        .debug_selector(move || format!("row-action-{name}"))
        .flex_none()
        .w(px(0.))
        .ml(px(-ROW_GAP))
        .overflow_hidden()
        .group_hover(group.clone(), unfolded)
        .child(
            IconButton::new(id, glyph)
                .icon_size(15.)
                .padding(1.)
                .skip_tab()
                .tooltip(tooltip)
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_click(event, window, cx);
                }),
        )
}

pub fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

/// `sessionStatusColor`.
pub fn status_color(status: &SessionStatus, theme: &Theme) -> Hsla {
    match status.color {
        Some(StatusColor::Warning) => theme.status_text_color(Status::Warning),
        Some(StatusColor::Info) => theme.status_text_color(Status::Info),
        Some(StatusColor::Success) => theme.status_text_color(Status::Success),
        Some(StatusColor::Error) => theme.status_text_color(Status::Error),
        None => theme.palette.text.secondary,
    }
}

/// `SessionStatusIcon`: the icon stays visible when the row runs out of space for the
/// label. `open` stands for a session with nothing to report: what its tab shows, where
/// that is not a terminal.
pub fn status_icon(status: &SessionStatus, open: &'static str, theme: &Theme) -> Div {
    let color = status_color(status, theme);
    let glyph = match status.icon {
        StatusIcon::Terminal => open,
        StatusIcon::Connecting => "Sync",
        StatusIcon::Offline => "CloudOffOutlined",
        StatusIcon::Unlinked => "LinkOffOutlined",
        StatusIcon::Clock => "AccessTimeOutlined",
        StatusIcon::Permission => "ShieldOutlined",
        StatusIcon::Question => "HelpOutlined",
        StatusIcon::Auth => "LockOutlined",
        StatusIcon::Waiting => "HourglassEmpty",
        StatusIcon::Done => "Check",
        StatusIcon::Failed => "ErrorOutlineOutlined",
        StatusIcon::Working => "",
    };
    let mark = div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(14.));
    if status.icon == StatusIcon::Working {
        mark.child(
            // The whole circle shows beneath an arc that says how far the program is.
            WorkingRing::new(12., color)
                .thickness(6.)
                .track(status.progress.is_some())
                .progress(status.progress.map(|value| value as f32)),
        )
    } else {
        mark.child(icon(glyph, 14., color))
    }
}

/// A `RowAction` as it shows (`width: 'auto', ml: 0` of `revealRowActionsSx`).
pub fn unfolded(style: StyleRefinement) -> StyleRefinement {
    style.w_auto().ml(px(0.))
}

/// `treeLabelSx`: 13px, -0.1px tracking, one line.
pub fn label_text(text: impl Into<SharedString>, ink: Hsla, weight: f32) -> Label {
    // Electron draws these rows' text one device pixel below the line model's baseline;
    // the nudge follows it.
    label(text)
        .size(13.)
        .weight(weight)
        .line_height(19.5)
        .tracking(-0.1)
        .color(ink)
        .nudge(0.5)
}
