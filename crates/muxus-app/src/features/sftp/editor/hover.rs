//! Monaco's hover over the text (`contentHoverWidget.ts`): the problems and hints under the
//! pointer, each with its severity's icon, its message and its source and code
//! (`markerHoverParticipant.ts`), what the language server tells of the word there as
//! Markdown (`markdownHoverParticipant.ts`), and a status bar that opens the problem's own
//! widget. It shows a quarter of a second after the pointer came to rest (`hover.delay`)
//! under the line (`hover.above: false`), above it where the room below is the smaller one,
//! and stays while the pointer is over it (`hover.sticky`).

use std::rc::Rc;
use std::time::Duration;

use muxus_ui::gpui_kit::base::TextView;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Pixels, SharedString, StatefulInteractiveElement, StyleRefinement, Styled, Window, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::syntax::MonacoColors;
use muxus_ui::theme::{AppTheme, fonts};

use super::markers::{Marker, Severity};
use super::palette::WidgetColors;

/// `hover.delay` of the client's editor options, and Monaco's `hover.hidingDelay`.
pub const HOVER_DELAY: Duration = Duration::from_millis(250);
pub const HOVER_HIDE_DELAY: Duration = Duration::from_millis(300);
/// `--vscode-hover-maxWidth`: how wide what a language server tells may get.
const MARKDOWN_MAX_WIDTH: f32 = 500.;

/// What a hover shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverContent {
    /// The problems and hints under the pointer, the worst first.
    pub markers: Vec<Marker>,
    /// What the language server tells of the word there.
    pub markdown: Option<SharedString>,
    /// Where it is placed: the start of the leftmost thing it is about.
    pub anchor: usize,
}

/// The text of a language server's hover, as Markdown.
pub fn hover_markdown(hover: &lsp_types::Hover) -> Option<SharedString> {
    let marked = |item: &lsp_types::MarkedString| match item {
        lsp_types::MarkedString::String(text) => text.clone(),
        lsp_types::MarkedString::LanguageString(code) => {
            format!("```{}\n{}\n```", code.language, code.value)
        }
    };
    let text = match &hover.contents {
        lsp_types::HoverContents::Scalar(item) => marked(item),
        lsp_types::HoverContents::Array(items) => {
            items.iter().map(marked).collect::<Vec<_>>().join("\n\n")
        }
        lsp_types::HoverContents::Markup(markup) => markup.value.clone(),
    };
    (!text.trim().is_empty()).then(|| text.into())
}

/// Where the hover goes, relative to the editor's top left: the x of its anchor, the top and
/// bottom of the anchor's line, the editor's size and the room kept free on its right (the
/// minimap and the scrollbar).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HoverPlace {
    pub left: Pixels,
    pub line_top: Pixels,
    pub line_bottom: Pixels,
    pub width: Pixels,
    pub height: Pixels,
    pub right: Pixels,
}

impl HoverPlace {
    /// Under the line, unless there is more room above it.
    pub fn below(&self) -> bool {
        self.height - self.line_bottom >= self.line_top
    }
}

type ClickHandler = dyn Fn(&ClickEvent, &mut Window, &mut App);
type HoverHandler = dyn Fn(&bool, &mut Window, &mut App);

/// What the hover does when it is used.
pub struct HoverActions {
    /// "View Problem": open the problem's widget.
    pub view_problem: Rc<ClickHandler>,
    /// The pointer came over the hover, or left it.
    pub hovered: Rc<HoverHandler>,
}

/// The icon of a severity in a hover (`SeverityIcon.className`: a hint takes the info's).
fn severity_icon(severity: Severity, app: &AppTheme) -> (&'static str, muxus_ui::gpui_kit::Hsla) {
    let colors = MonacoColors::for_theme(app);
    match severity {
        Severity::Error => ("CodiconError", colors.error),
        Severity::Warning => ("CodiconWarning", colors.warning),
        Severity::Info | Severity::Hint => ("CodiconInfo", WidgetColors::for_theme(app).info),
    }
}

/// The marker the status bar speaks for: the only one, or the worst.
pub fn status_marker(markers: &[Marker]) -> Option<&Marker> {
    markers.iter().min_by_key(|marker| marker.severity.rank())
}

/// The hover, absolutely placed in the editor's box. `editable` is false in a read-only
/// editor, which is told nothing about quick fixes.
pub fn render_hover(
    content: &HoverContent,
    place: HoverPlace,
    editable: bool,
    line_height: f32,
    app: &'static AppTheme,
    actions: HoverActions,
) -> AnyElement {
    let colors = WidgetColors::for_theme(app);
    let mut rows = div().flex().flex_col();
    for marker in &content.markers {
        let (glyph, color) = severity_icon(marker.severity, app);
        let lines: Vec<&str> = marker.message.split('\n').collect();
        let count = lines.len();
        let details = marker.details();
        let mut message = div().flex().flex_col().min_w_0();
        for (index, line) in lines.into_iter().enumerate() {
            let mut row = div()
                .flex()
                .flex_wrap()
                .min_h(px(line_height))
                .child(SharedString::from(line.to_string()));
            if index + 1 == count
                && let Some(details) = &details
            {
                row = row.child(
                    div()
                        .pl(px(6.))
                        .opacity(0.6)
                        .child(SharedString::from(details.clone())),
                );
            }
            message = message.child(row);
        }
        rows = rows.child(
            div()
                .flex()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .font_family(fonts::MONO)
                .text_size(px(13.))
                .line_height(px(line_height))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(line_height))
                        .child(icon(glyph, 16., color)),
                )
                .child(message),
        );
    }
    if let Some(markdown) = &content.markdown {
        let code = StyleRefinement::default()
            .font_family(fonts::MONO)
            .bg(colors.code_background)
            .rounded(px(3.))
            .px(px(13. * 0.4));
        rows = rows.child(
            div()
                .px(px(8.))
                .py(px(4.))
                .max_w(px(MARKDOWN_MAX_WIDTH))
                .font_family(fonts::UI)
                .font_weight(FontWeight::NORMAL)
                .text_size(px(13.))
                .line_height(px(line_height))
                .child(
                    TextView::markdown("editor-hover-markdown", markdown.clone())
                        .inline_code_style(code)
                        .selectable(false),
                ),
        );
    }
    if let Some(marker) = status_marker(&content.markers) {
        let mut bar = div()
            .flex()
            .px(px(8.))
            .bg(colors.hover_status_bar)
            .font_family(fonts::UI)
            .text_size(px(12.))
            .line_height(px(22.))
            .whitespace_nowrap();
        if marker.severity.is_problem() {
            let view = actions.view_problem.clone();
            bar = bar.child(
                div()
                    .id("editor-hover-view-problem")
                    .mr(px(16.))
                    .cursor_pointer()
                    .text_color(colors.link)
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        view(event, window, cx)
                    })
                    .child("View Problem (Alt+F8)"),
            );
        }
        if editable {
            bar = bar.child(div().child("No quick fixes available"));
        }
        rows = rows.child(bar);
    }
    let below = place.below();
    let room = if below {
        place.height - place.line_bottom
    } else {
        place.line_top
    };
    let hovered = actions.hovered.clone();
    let widget = div()
        .id("editor-hover")
        .flex_none()
        .max_w((place.width - place.right).max(px(120.)))
        .max_h(room.max(px(line_height * 2.)))
        .overflow_y_scroll()
        .border_1()
        .border_color(colors.hover_border)
        .bg(colors.hover_background)
        .text_color(colors.hover_foreground)
        .occlude()
        .on_hover(move |over, window, cx| hovered(over, window, cx))
        .child(rows);
    // The hover starts at its anchor and moves left where it would leave the editor.
    let line = div()
        .absolute()
        .left_0()
        .right(place.right)
        .flex()
        .child(div().w(place.left).flex_shrink(1.))
        .child(widget);
    if below {
        line.top(place.line_bottom)
    } else {
        line.bottom(place.height - place.line_top)
    }
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(severity: Severity) -> Marker {
        Marker {
            range: 0..1,
            message: "m".into(),
            severity,
            source: None,
            code: None,
        }
    }

    #[test]
    fn the_status_bar_speaks_for_the_worst_problem() {
        let markers = [
            marker(Severity::Hint),
            marker(Severity::Warning),
            marker(Severity::Info),
        ];
        assert_eq!(
            status_marker(&markers).map(|marker| marker.severity),
            Some(Severity::Warning)
        );
        assert_eq!(status_marker(&[]), None);
    }

    #[test]
    fn a_hover_goes_under_its_line_unless_there_is_more_room_above() {
        let place = |line_top: f32| HoverPlace {
            left: px(100.),
            line_top: px(line_top),
            line_bottom: px(line_top + 18.),
            width: px(800.),
            height: px(400.),
            right: px(14.),
        };
        assert!(place(11.).below());
        assert!(place(190.).below());
        assert!(!place(300.).below());
    }

    #[test]
    fn a_language_servers_hover_is_markdown() {
        let markup = lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: "**admin-state** — *leaf*".into(),
            }),
            range: None,
        };
        assert_eq!(
            hover_markdown(&markup).as_deref(),
            Some("**admin-state** — *leaf*")
        );
        let empty = lsp_types::Hover {
            contents: lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String(
                "  ".into(),
            )),
            range: None,
        };
        assert_eq!(hover_markdown(&empty), None);
        let code = lsp_types::Hover {
            contents: lsp_types::HoverContents::Array(vec![
                lsp_types::MarkedString::String("a".into()),
                lsp_types::MarkedString::LanguageString(lsp_types::LanguageString {
                    language: "sros".into(),
                    value: "port 1".into(),
                }),
            ]),
            range: None,
        };
        assert_eq!(
            hover_markdown(&code).as_deref(),
            Some("a\n\n```sros\nport 1\n```")
        );
    }
}
