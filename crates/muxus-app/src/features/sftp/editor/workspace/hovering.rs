//! The hover of the file in front: what the pointer rests on is told after Monaco's delay,
//! and goes with the next key, edit or scroll.

use std::rc::Rc;

use muxus_ui::gpui_kit::base::input::{EditorState, InputHitArea, RopeExt as _};
use muxus_ui::gpui_kit::{AnyElement, Context, Pixels, Point, Task, Window, px};

use super::super::hover::{
    HOVER_DELAY, HOVER_HIDE_DELAY, HoverActions, HoverContent, HoverPlace, hover_markdown,
    render_hover,
};
use super::super::overlays::RULER_WIDTH;
use super::RemoteEditorWorkspace;

/// What the pointer is over, and the hover that tells of it.
#[derive(Default)]
pub(super) struct Hovering {
    /// The character under the pointer: its file and the byte it starts at.
    at: Option<(String, usize)>,
    /// What is told, once `visible`, and the file it is told of.
    content: Option<HoverContent>,
    path: Option<String>,
    visible: bool,
    /// The pointer stayed on its character for Monaco's delay: what arrives now shows at
    /// once.
    rested: bool,
    /// The pointer is over the hover itself, which keeps it open.
    over_widget: bool,
    /// Where the editor was scrolled, and where its cursor was, when the hover was asked
    /// for: a scroll, a click into the text and a key that moves the cursor take it away.
    scroll: Point<Pixels>,
    cursor: usize,
    show: Option<Task<()>>,
    hide: Option<Task<()>>,
}

impl Hovering {
    /// The hover on screen.
    pub(super) fn shown(&self) -> Option<&HoverContent> {
        self.content.as_ref().filter(|_| self.visible)
    }
}

/// The byte the character under `position` (in the window) starts at: a caret goes to the
/// nearer side of a character, so the character is the one before or after it. None over
/// the gutter and over the blank after a line's end.
fn character_under(state: &EditorState, position: Point<Pixels>) -> Option<usize> {
    let hit = state.hit_test(position)?;
    let InputHitArea::Text { offset, .. } = hit.area else {
        return None;
    };
    if hit.spacer {
        return None;
    }
    let text = state.text();
    let point = text.offset_to_point(offset);
    let line = text.slice_line(point.row).to_string();
    let column = point.column.min(line.len());
    let line_start = offset - column;
    let before = line[..column].chars().next_back().map(char::len_utf8);
    let after = line[column..]
        .chars()
        .next()
        .filter(|c| !matches!(c, '\n' | '\r'))
        .map(char::len_utf8);
    let candidates = [
        before.map(|len| line_start + column - len..line_start + column),
        after.map(|len| line_start + column..line_start + column + len),
    ];
    candidates
        .into_iter()
        .flatten()
        .find(|range| {
            state
                .range_to_bounds(range)
                .is_some_and(|bounds| bounds.contains(&position))
        })
        .map(|range| range.start)
}

impl RemoteEditorWorkspace {
    /// The pointer moved over the editor of the file in front.
    pub(super) fn hover_pointer(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let at = self.options.active_path.clone().and_then(|path| {
            let document = self.documents.get(&path)?;
            if document.loading || document.error.is_some() {
                return None;
            }
            let offset = character_under(document.editor.read(cx), position)?;
            Some((path, offset))
        });
        if at != self.hovering.at {
            self.hovering.at = at;
            self.hover_sync(cx);
        }
    }

    /// The pointer left the editor.
    pub(super) fn hover_left(&mut self, cx: &mut Context<Self>) {
        if self.hovering.at.take().is_some() {
            self.hover_sync(cx);
        }
    }

    /// What there is to tell of the character under the pointer.
    fn hover_wanted(&self, cx: &Context<Self>) -> Option<HoverContent> {
        let (path, at) = self.hovering.at.as_ref()?;
        let document = self.documents.get(path)?;
        let state = document.editor.read(cx);
        let found = document.features.markers_at(*at);
        let mut anchor = found.iter().map(|(_, start)| *start).min();
        let markers = found
            .into_iter()
            .map(|(marker, _)| marker.clone())
            .collect();
        // What the language server told of the word the pointer is in.
        let markdown = state
            .hover_popover()
            .filter(|told| told.symbol_range.start <= *at && *at < told.symbol_range.end)
            .and_then(|told| {
                let markdown = hover_markdown(&told.hover)?;
                anchor = Some(anchor.map_or(told.symbol_range.start, |start| {
                    start.min(told.symbol_range.start)
                }));
                Some(markdown)
            });
        Some(HoverContent {
            markers,
            markdown,
            anchor: anchor?,
        })
    }

    /// The pointer is over another character, or over none. A hover on screen stays for
    /// Monaco's hiding delay first (`hover.sticky`): the pointer may be on its way to it.
    pub(super) fn hover_sync(&mut self, cx: &mut Context<Self>) {
        if self.hovering.shown().is_none() {
            self.hover_settle(cx);
        } else if self.hovering.hide.is_none() && !self.hovering.over_widget {
            self.hovering.hide = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOVER_HIDE_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    this.hovering.hide = None;
                    if !this.hovering.over_widget {
                        this.hover_settle(cx);
                    }
                });
            }));
        }
    }

    /// Look at where the pointer is now: the hover on screen stays if it is about that
    /// place, and anything else is told once the pointer rested for Monaco's delay.
    fn hover_settle(&mut self, cx: &mut Context<Self>) {
        let wanted = self.hover_wanted(cx);
        let editor = self
            .hovering
            .at
            .as_ref()
            .and_then(|(path, _)| self.documents.get(path))
            .map(|document| {
                let state = document.editor.read(cx);
                (state.scroll_offset(), state.cursor())
            });
        let hovering = &mut self.hovering;
        let Some((path, _)) = hovering.at.clone() else {
            self.hover_dismiss(cx);
            return;
        };
        let same = match (hovering.shown(), &wanted) {
            (Some(shown), Some(wanted)) => shown.anchor == wanted.anchor,
            _ => false,
        };
        if hovering.content != wanted {
            cx.notify();
        }
        hovering.content = wanted;
        hovering.path = Some(path);
        (hovering.scroll, hovering.cursor) = editor.unwrap_or_default();
        if same {
            return;
        }
        hovering.visible = false;
        hovering.rested = false;
        hovering.show = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                this.hovering.show = None;
                this.hovering.rested = true;
                this.hovering.visible = this.hovering.content.is_some();
                cx.notify();
            });
        }));
    }

    /// A key, an edit, a scroll: the hover goes, and comes back only with the pointer.
    pub(super) fn hover_dismiss(&mut self, cx: &mut Context<Self>) {
        let hovering = std::mem::take(&mut self.hovering);
        if hovering.content.is_some() {
            cx.notify();
        }
    }

    /// The editor of `path` changed: what a language server told may have arrived, and a
    /// scroll or a cursor that moved takes the hover away.
    pub(super) fn hover_editor_changed(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.hovering.path.as_deref() != Some(path) {
            return;
        }
        let moved = self.documents.get(path).is_some_and(|document| {
            let state = document.editor.read(cx);
            state.scroll_offset() != self.hovering.scroll || state.cursor() != self.hovering.cursor
        });
        if moved {
            self.hover_dismiss(cx);
            return;
        }
        let wanted = self.hover_wanted(cx);
        let hovering = &mut self.hovering;
        if hovering.content == wanted {
            return;
        }
        match (hovering.shown(), &wanted) {
            // The hover on screen grows by what arrived for its place; anything else waits
            // for the pointer's own turn.
            (Some(shown), Some(wanted)) if shown.anchor != wanted.anchor => return,
            (Some(_), None) => return,
            _ => {}
        }
        hovering.content = wanted;
        hovering.visible = hovering.rested && hovering.content.is_some();
        cx.notify();
    }

    /// "View Problem (Alt+F8)": the problem's own widget, as F8 opens it.
    fn hover_view_problem(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.options.active_path.clone() else {
            return;
        };
        let start = self
            .hovering
            .shown()
            .and_then(|content| super::super::hover::status_marker(&content.markers))
            .map(|marker| marker.range.start);
        self.hover_dismiss(cx);
        let Some(start) = start else {
            return;
        };
        if let Some(document) = self.documents.get_mut(&path) {
            document.features.reset_navigation();
        }
        self.step_marker_from(true, Some(start), window, cx);
    }

    /// The hover of the file in front, placed at what it is about.
    pub(super) fn render_hover(
        &self,
        app: &'static muxus_ui::theme::AppTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let path = self.options.active_path.as_ref()?;
        if self.hovering.path.as_ref() != Some(path) {
            return None;
        }
        let content = self.hovering.shown()?;
        let document = self.documents.get(path)?;
        let state = document.editor.read(cx);
        let anchor = state.range_to_bounds(&(content.anchor..content.anchor))?;
        let text_box = document.text_box.get();
        let (origin, editor) = (text_box.origin, text_box.size);
        let line_height = state.line_height().unwrap_or(px(18.));
        let place = HoverPlace {
            left: anchor.origin.x - origin.x,
            line_top: anchor.origin.y - origin.y,
            line_bottom: anchor.origin.y - origin.y + line_height,
            width: editor.width,
            height: editor.height,
            right: Pixels::from(document.minimap_room.get() + RULER_WIDTH),
        };
        let editable = self.options.source.available();
        let actions = HoverActions {
            view_problem: Rc::new(cx.listener(|this, _, window, cx| {
                this.hover_view_problem(window, cx);
            })),
            hovered: Rc::new(cx.listener(|this, over: &bool, _, cx| {
                this.hovering.over_widget = *over;
                if *over {
                    this.hovering.hide = None;
                } else {
                    this.hover_sync(cx);
                }
            })),
        };
        Some(render_hover(
            content,
            place,
            editable,
            f32::from(line_height),
            app,
            actions,
        ))
    }
}
