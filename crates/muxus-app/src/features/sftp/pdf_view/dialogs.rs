//! The reader's dialogs (`cr-dialog`): light paper in the middle of the darkened reader,
//! with a title, what it has to say, and one button. One asks for a document's password,
//! one says that a file could not be read, one shows what a document says of itself.

use muxus_ui::color::hex;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, BoxShadow, Context, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, deferred, div, point, px,
};
use muxus_ui::label::{label, paragraph};

use super::super::palette::pdf_reader as colors;
use super::super::pdf::file_size_label;
use super::{FAMILY, Field, MEDIUM, PdfView, PdfViewEvent, Stage, TEXT, tint, words};

/// A dialog is this wide unless it is made to fit what it holds, with this much room
/// around what it holds.
const WIDTH: f32 = 512.;
const EDGE: f32 = 20.;
/// Its title (`15 / 13` of the text) and a line of its text (`154%`).
const TITLE: f32 = 15.;
const LINE: f32 = 20.;
/// What it says takes at least this much room (`1.375rem`).
const LEAST: f32 = 22.;
/// Its button (`cr-button`): as high as this, no narrower than `5.14em`.
const ACTION_HEIGHT: f32 = 36.;
const ACTION_LEAST: f32 = 66.8;
/// The names of a document's properties: the widest of them and the room after it.
const NAMES: f32 = 97.5;
/// A property's value: no narrower and no wider than this.
const VALUE: (f32, f32) = (200., 300.);
/// Above and below the line that sets a group of properties apart.
const GROUP: f32 = 8.;
/// Where a password is typed (`cr-input`): its height with its underline, its text, and
/// the room for what is said of a wrong one.
const ENTRY_HEIGHT: f32 = 36.;
const ENTRY_TEXT: (f32, f32) = (12., 16.);
const WRONG_TEXT: (f32, f32) = (11., 16.);

impl PdfView {
    /// The dialog the reader shows now, if any.
    pub(super) fn render_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match &self.stage {
            Stage::Locked => Some(self.locked_dialog(window, cx)),
            Stage::Failed => Some(Self::failed_dialog(cx)),
            Stage::Open(_) if self.properties => Some(self.properties_dialog(cx)),
            _ => None,
        }
    }

    /// The paper of a dialog over the darkened reader.
    fn paper(
        id: &'static str,
        title: &'static str,
        fitted: bool,
        body: AnyElement,
        action: AnyElement,
    ) -> AnyElement {
        let [around, below] = colors::DIALOG_SHADOWS;
        let shadow = |color, down: f32| BoxShadow {
            color: tint(color),
            offset: point(px(0.), px(down)),
            blur_radius: px(16.),
            spread_radius: px(0.),
            inset: false,
        };
        let paper = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_col()
            .flex_none()
            .when(!fitted, |paper| paper.w(px(WIDTH)))
            .rounded(px(8.))
            .bg(hex(colors::DIALOG))
            .shadow(vec![shadow(around, 0.), shadow(below, 16.)])
            .child(div().pt(px(EDGE)).px(px(EDGE)).pb(px(16.)).child(words(
                title,
                TITLE,
                TITLE,
                hex(colors::DIALOG_TITLE),
            )))
            .child(div().px(px(EDGE)).min_h(px(LEAST)).child(body))
            .child(div().flex().justify_end().p(px(16.)).child(action));
        deferred(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(tint(colors::BACKDROP))
                .child(paper),
        )
        .with_priority(2)
        .into_any_element()
    }

    /// A dialog's button.
    fn action(
        id: &'static str,
        text: &'static str,
        cx: &mut Context<Self>,
        on_click: fn(&mut Self, &mut Context<Self>),
    ) -> AnyElement {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(ACTION_HEIGHT))
            .min_w(px(ACTION_LEAST))
            .px(px(16.))
            .rounded_full()
            .bg(hex(colors::ACTION))
            .cursor_pointer()
            .hover(|style| style.bg(hex(colors::ACTION_POINTED)))
            .child(
                label(text)
                    .family(FAMILY)
                    .weight(MEDIUM)
                    .size(TEXT)
                    .line_height(LINE)
                    .color(hex(colors::ACTION_TEXT))
                    .no_truncate(),
            )
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .into_any_element()
    }

    /// "Error": the file is no PDF that can be read. "Reload" fetches it again.
    fn failed_dialog(cx: &mut Context<Self>) -> AnyElement {
        Self::paper(
            "pdf-failed",
            "Error",
            false,
            words(
                "Failed to load PDF document.",
                TEXT,
                LINE,
                hex(colors::DIALOG_TEXT),
            )
            .into_any_element(),
            Self::action("pdf-reload", "Reload", cx, |_, cx| {
                cx.emit(PdfViewEvent::Reload);
            }),
        )
    }

    /// "Password required": the password is typed unseen; one that was turned down is
    /// said to be wrong under its field.
    fn locked_dialog(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let handle = &self.fields[Field::Password as usize];
        let focused = handle.is_focused(window);
        let mark = if self.denied {
            colors::WRONG
        } else {
            colors::ACTION
        };
        let typed = Self::typed_line(
            &self.secret,
            focused,
            ENTRY_TEXT,
            (hex(colors::DIALOG_TITLE), hex(mark)),
            &|letters| "•".repeat(letters.len()),
        );
        let entry = div()
            .id("pdf-password")
            .debug_selector(|| "pdf-password".into())
            .track_focus(handle)
            .relative()
            .mt(px(16.))
            .h(px(ENTRY_HEIGHT))
            .rounded_tl(px(4.))
            .rounded_tr(px(4.))
            .overflow_hidden()
            .bg(hex(colors::ENTRY))
            .hover(|style| style.bg(hex(colors::ENTRY_POINTED)))
            .cursor_text()
            .child(div().absolute().left(px(10.)).top(px(7.5)).child(typed))
            .when(focused || self.denied, |entry| {
                entry.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(2.))
                        .bg(hex(mark)),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.fields[Field::Password as usize], cx);
                    this.secret.all = false;
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_field_key(Field::Password, event, window, cx);
            }));
        // The room under the field is there before anything is said in it.
        let wrong =
            div()
                .mx(px(10.))
                .my(px(4.))
                .min_h(px(WRONG_TEXT.0))
                .when(self.denied, |wrong| {
                    wrong.child(words(
                        "Incorrect password",
                        WRONG_TEXT.0,
                        WRONG_TEXT.1,
                        hex(colors::WRONG),
                    ))
                });
        let body = div()
            .flex()
            .flex_col()
            .child(words(
                "This document is password protected. Please enter a password.",
                TEXT,
                LINE,
                hex(colors::DIALOG_TEXT),
            ))
            .child(entry)
            .child(wrong);
        Self::paper(
            "pdf-locked",
            "Password required",
            false,
            body.into_any_element(),
            Self::action("pdf-submit", "Submit", cx, Self::submit_password),
        )
    }

    /// What "Document properties" says, a name and a value to a row; the last of each
    /// row says whether a line follows it. What a document does not say is a dash.
    fn property_rows(&self) -> Vec<(&'static str, String, bool)> {
        let says = self
            .document()
            .map(|document| document.properties.clone())
            .unwrap_or_default();
        let said = |text: &str| {
            if text.is_empty() {
                "-".to_string()
            } else {
                text.to_string()
            }
        };
        let fast = if says.fast_web_view { "Yes" } else { "No" };
        vec![
            ("File name:", self.name.to_string(), false),
            ("File size:", file_size_label(self.bytes.len() as u64), true),
            ("Title:", said(&says.title), false),
            ("Author:", said(&says.author), false),
            ("Subject:", said(&says.subject), false),
            ("Keywords:", said(&says.keywords), false),
            ("Created:", said(&says.created), false),
            ("Modified:", said(&says.modified), false),
            ("Application:", said(&says.application), true),
            ("PDF producer:", said(&says.producer), false),
            ("PDF version:", said(&says.version), false),
            ("Page count:", self.page_count().to_string(), false),
            ("Page size:", said(&says.page_size), true),
            ("Fast web view:", fast.to_string(), false),
        ]
    }

    /// The rows of "Document properties": each name with what is said beside it.
    pub fn shown_properties(&self) -> Vec<(&'static str, String)> {
        self.property_rows()
            .into_iter()
            .map(|(name, value, _)| (name, value))
            .collect()
    }

    /// "Document properties": what the file and the document say of themselves, with a
    /// line after each group. The dialog is as wide as its widest value.
    fn properties_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let (name_ink, value_ink) = (hex(colors::DIALOG_TITLE), hex(colors::DIALOG_TEXT));
        let mut table = div().flex().flex_col();
        let mut after_line = false;
        for (name, value, line) in self.property_rows() {
            // Keywords run on to further lines; any other value is cut where its room ends.
            let value = if name == "Keywords:" {
                paragraph(value)
                    .family(FAMILY)
                    .size(TEXT)
                    .line_height(LINE)
                    .color(value_ink)
                    .into_any_element()
            } else {
                label(value)
                    .family(FAMILY)
                    .size(TEXT)
                    .line_height(LINE)
                    .color(value_ink)
                    .into_any_element()
            };
            let row = div()
                .flex()
                .items_start()
                .pt(px(if after_line { GROUP } else { 1. }))
                .pb(px(if line { GROUP } else { 1. }))
                .when(line, |row| {
                    row.border_b_1().border_color(hex(colors::DIALOG_LINE))
                })
                .child(
                    div()
                        .flex_none()
                        .w(px(NAMES))
                        .pl(px(1.))
                        .child(words(name, TEXT, LINE, name_ink)),
                )
                .child(
                    div().px(px(1.)).child(
                        div()
                            .debug_selector(move || format!("pdf-property {name}"))
                            .min_w(px(VALUE.0))
                            .max_w(px(VALUE.1))
                            .overflow_hidden()
                            .child(value),
                    ),
                );
            after_line = line;
            table = table.child(row);
        }
        Self::paper(
            "pdf-properties",
            "Document properties",
            true,
            table.into_any_element(),
            Self::action("pdf-close", "Close", cx, |this, cx| {
                this.show_properties(false, cx);
            }),
        )
    }
}
