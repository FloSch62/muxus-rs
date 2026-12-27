//! Monaco's Accessible Diff Viewer (F7 and Shift+F7 in a diff editor): the changes one group
//! at a time, as a list of lines the arrows walk, laid over both texts.

use muxus_ui::gpui_kit::{FocusHandle, ScrollHandle, StyledText};

use super::super::palette::focus_edge;
use super::super::rows::SideRow;
use super::keys::in_plan;
use super::*;

/// How many lines around its changes belong to a group (`viewElementGroupLineMargin`).
const MARGIN: usize = 3;

/// Lines of a text: the number of the first one, from 1, and how many there are.
pub type Lines = (usize, usize);

/// A line of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewLine {
    Header,
    Unchanged {
        original: usize,
        modified: usize,
    },
    /// A line taken out, and the line of the changed text its change starts at.
    Deleted {
        original: usize,
        at: usize,
    },
    Added {
        modified: usize,
    },
}

/// The changes that lie near each other, with the lines around them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewGroup {
    /// What the header shows after "-" and after "+". Monaco builds a group's range with
    /// its sides exchanged (`new LineRangeMapping(modifiedRange, originalRange)`), so the
    /// lines of the changed text stand after "-" and the original's after "+", and the
    /// group the viewer opens with is found by the original's.
    pub minus: Lines,
    pub plus: Lines,
    pub lines: Vec<ReviewLine>,
}

/// The changes of a comparison as Monaco's line range mappings: the lines of the original
/// and those of the changed text each one stands for.
pub fn changes(rows: &[SideRow]) -> Vec<(Lines, Lines)> {
    let (mut original, mut modified) = (1, 1);
    let mut open: Option<(Lines, Lines)> = None;
    let mut found = Vec::new();
    for row in rows {
        match row {
            SideRow::Same { left, right, .. } => {
                found.extend(open.take());
                (original, modified) = (left + 1, right + 1);
            }
            SideRow::Changed { left, right } => {
                let change = open.get_or_insert(((original, 0), (modified, 0)));
                if let Some(line) = left {
                    change.0.1 += 1;
                    original = line.number + 1;
                }
                if let Some(line) = right {
                    change.1.1 += 1;
                    modified = line.number + 1;
                }
            }
        }
    }
    found.extend(open);
    found
}

/// Monaco's `computeViewElementGroups`: changes less than six lines apart share a group,
/// which shows three lines before its first change and after its last, as far as the
/// original has lines.
pub fn review_groups(changes: &[(Lines, Lines)], original_count: usize) -> Vec<ReviewGroup> {
    let end = |lines: Lines| lines.0 + lines.1;
    let mut groups = Vec::new();
    let mut from = 0;
    while from < changes.len() {
        let mut to = from + 1;
        while to < changes.len()
            && changes[to].1.0.saturating_sub(end(changes[to - 1].1)) < 2 * MARGIN
        {
            to += 1;
        }
        let group = &changes[from..to];
        let (first, last) = (group[0], group[group.len() - 1]);
        let original_whole = (
            first.0.0.saturating_sub(MARGIN).max(1),
            (end(last.0) + MARGIN).min(original_count + 1),
        );
        let modified_start = first.1.0.saturating_sub(MARGIN).max(1);
        let mut lines = vec![ReviewLine::Header];
        for index in 0..=group.len() {
            let before = index.checked_sub(1).map(|index| group[index]);
            let after = group.get(index);
            let unchanged = before.map_or(original_whole.0, |change| end(change.0))
                ..after.map_or(original_whole.1, |change| change.0.0);
            let beside = before.map_or(modified_start, |change| end(change.1));
            for original in unchanged.clone() {
                lines.push(ReviewLine::Unchanged {
                    original,
                    modified: beside + (original - unchanged.start),
                });
            }
            if let Some(&(taken, put)) = after {
                lines.extend((taken.0..end(taken)).map(|original| ReviewLine::Deleted {
                    original,
                    at: put.0,
                }));
                lines.extend((put.0..end(put)).map(|modified| ReviewLine::Added { modified }));
            }
        }
        groups.push(ReviewGroup {
            minus: (first.1.0, end(last.1) - first.1.0),
            plus: (first.0.0, end(last.0) - first.0.0),
            lines,
        });
        from = to;
    }
    groups
}

/// A line as the list draws it: its tabs as blanks up to the next stop, and its colors
/// with them.
fn drawn(
    text: &str,
    colors: Vec<(Range<usize>, HighlightStyle)>,
) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    if !text.contains('\t') {
        return (text.to_owned(), colors);
    }
    let mut out = String::new();
    let mut at = Vec::with_capacity(text.len() + 1);
    let mut column = 0;
    for (index, c) in text.char_indices() {
        at.resize(index + 1, out.len());
        if c == '\t' {
            let blanks = TAB_SIZE - column % TAB_SIZE;
            out.extend(std::iter::repeat_n(' ', blanks));
            column += blanks;
        } else {
            out.push(c);
            column += 1;
        }
    }
    at.resize(text.len() + 1, out.len());
    let colors = colors
        .into_iter()
        .map(|(range, style)| (at[range.start]..at[range.end], style))
        .collect();
    (out, colors)
}

/// The viewer, while it lies over the texts.
pub(super) struct Review {
    groups: Vec<ReviewGroup>,
    group: usize,
    line: usize,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl Review {
    fn shown(&self) -> Option<&ReviewGroup> {
        self.groups.get(self.group)
    }

    /// `1/10: @@ -504,7 +517,7 @@`
    fn header(&self) -> Option<String> {
        let group = self.shown()?;
        Some(format!(
            "{}/{}: @@ -{},{} +{},{} @@",
            self.group + 1,
            self.groups.len(),
            group.minus.0,
            group.minus.1,
            group.plus.0,
            group.plus.1
        ))
    }
}

impl DiffEditor {
    fn groups_of_changes(&self) -> Vec<ReviewGroup> {
        let Some(computed) = &self.computed else {
            return Vec::new();
        };
        review_groups(
            &changes(&computed.model.side),
            line_starts(&self.texts.0).len(),
        )
    }

    /// Which group the viewer shows and which of its lines is the one walked to, while it
    /// is open.
    pub fn review_at(&self) -> Option<(usize, usize)> {
        let review = self.review.as_ref()?;
        Some((review.group, review.line))
    }

    /// What the viewer's first line says.
    pub fn review_header(&self) -> Option<String> {
        self.review.as_ref()?.header()
    }

    /// F7 and Shift+F7 (`editor.action.accessibleDiffViewer.next` and `prev`): the viewer
    /// opens at the group the cursor of the changed text is in or before; open, it goes to
    /// the next group, and with Shift to the one before, around the ends.
    pub fn review_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.groups_of_changes();
        let count = groups.len();
        let around = |group: usize, forward: bool| match count {
            0 | 1 => group,
            _ if forward => (group + 1) % count,
            _ => (group + count - 1) % count,
        };
        match &mut self.review {
            Some(review) => {
                review.group = around(review.group.min(count.saturating_sub(1)), forward);
                review.line = 0;
                review.groups = groups;
                review.scroll.scroll_to_item(0);
            }
            None => {
                let cursor = self.panes.as_ref().and_then(|panes| {
                    let pane = &panes[MODIFIED];
                    let plan = pane.shared.plan.borrow();
                    let line = plan
                        .lines
                        .get(plan.line_at(pane.editor.read(cx).cursor()))?;
                    (Some(line.change) != self.foreign()).then_some(line.number)
                });
                let at = cursor
                    .and_then(|line| {
                        groups
                            .iter()
                            .position(|group| line < group.plus.0 + group.plus.1)
                    })
                    .unwrap_or(0);
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                self.review = Some(Review {
                    group: if forward { at } else { around(at, false) },
                    groups,
                    line: 0,
                    focus,
                    scroll: ScrollHandle::new(),
                });
            }
        }
        cx.notify();
    }

    /// Another line of the group is the one walked to: the cursor of the changed text goes
    /// to it, or to where the change of a line taken out starts.
    fn review_go(&mut self, line: usize, cx: &mut Context<Self>) {
        let Some(review) = &mut self.review else {
            return;
        };
        let Some(&walked) = review.shown().and_then(|group| group.lines.get(line)) else {
            return;
        };
        review.line = line;
        review.scroll.scroll_to_item(line);
        cx.notify();
        let number = match walked {
            ReviewLine::Header => return,
            ReviewLine::Unchanged { modified, .. } | ReviewLine::Added { modified } => modified,
            ReviewLine::Deleted { at, .. } => at,
        };
        let Some(panes) = &self.panes else {
            return;
        };
        let target = self.shown_at(MODIFIED, number);
        panes[MODIFIED]
            .editor
            .clone()
            .update(cx, |state, cx| state.set_selected_range(target..target, cx));
    }

    /// Where the start of a line of a whole text is among the lines its editor shows.
    fn shown_at(&self, side: usize, number: usize) -> usize {
        let Some(panes) = &self.panes else {
            return 0;
        };
        let text = self.text_of(side);
        let starts = line_starts(text);
        let start = starts.get(number.saturating_sub(1)).copied();
        let plan = panes[side].shared.plan.borrow();
        let foreign = self.foreign().filter(|_| side == MODIFIED);
        in_plan(&plan, &starts, start.unwrap_or(text.len()), foreign)
    }

    /// Enter and Space: the viewer closes, and the line walked to is shown in its text with
    /// the cursor on it: a line taken out in the original, any other in the changed text.
    fn review_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.take() else {
            return;
        };
        cx.notify();
        let walked = review
            .shown()
            .and_then(|group| group.lines.get(review.line))
            .copied();
        let (side, number) = match walked {
            Some(ReviewLine::Deleted { original, .. }) if !self.inline => {
                (ORIGINAL, Some(original))
            }
            Some(ReviewLine::Unchanged { modified, .. } | ReviewLine::Added { modified }) => {
                (MODIFIED, Some(modified))
            }
            _ => (MODIFIED, None),
        };
        let Some(panes) = &self.panes else {
            return;
        };
        let target = number.map(|number| self.shown_at(side, number));
        panes[side].editor.clone().update(cx, |state, cx| {
            if let Some(target) = target {
                let position = state.text().offset_to_position(target);
                state.set_cursor_position(position, window, cx);
            }
            state.focus(window, cx);
        });
    }

    /// Escape and the cross: the viewer closes, and the changed text has the keyboard.
    pub fn close_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review.take().is_some() {
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn review_open(&self) -> bool {
        self.review.is_some()
    }

    fn on_review_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let held = event.keystroke.modifiers;
        let (secondary, key) = (held.control || held.platform, event.keystroke.key.as_str());
        // Alone, or with Ctrl/Cmd, or with Alt.
        let walks = !held.shift && !(secondary && held.alt);
        let Some(line) = self.review.as_ref().map(|review| review.line) else {
            return;
        };
        match key {
            "down" if walks => self.review_go(line + 1, cx),
            "up" if walks => self.review_go(line.saturating_sub(1), cx),
            // Escape with one of Ctrl/Cmd, Alt and Shift closes it too.
            "escape"
                if [secondary, held.alt, held.shift]
                    .iter()
                    .filter(|&&on| on)
                    .count()
                    <= 1 =>
            {
                self.close_review(window, cx);
            }
            "enter" | "space" if !(secondary || held.alt || held.shift) => {
                self.review_reveal(window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// The viewer over the texts: the header of the group, then its lines, each with its
    /// number in the original and in the changed text, a sign, and the line as the editor
    /// colors it.
    pub(super) fn review_box(
        &self,
        colors: &MonacoColors,
        dark: bool,
        app: &'static AppTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let review = self.review.as_ref()?;
        let look = self.look;
        let tints = diff_colors(dark);
        let lanes = self.panes.as_ref().map_or([look.numbers; 2], |panes| {
            [
                panes[ORIGINAL].shared.lane.get(),
                panes[MODIFIED].shared.lane.get(),
            ]
        });
        let tokens = self
            .grammar
            .clone()
            .map(|grammar| MonacoTokens::for_theme(app, grammar));
        let texts = [&self.texts.0, &self.texts.1];
        let starts = [line_starts(texts[ORIGINAL]), line_starts(texts[MODIFIED])];
        let line_of =
            |side: usize, number: usize| -> (String, Vec<(Range<usize>, HighlightStyle)>) {
                let text: &str = texts[side];
                let start = starts[side].get(number - 1).copied().unwrap_or(text.len());
                let end = starts[side].get(number).copied().unwrap_or(text.len());
                let line = text[start..end].trim_end_matches(['\r', '\n']);
                let colors = match (&self.syntax[side], &tokens) {
                    (Some(syntax), Some(tokens)) => syntax.line(number, line, tokens),
                    _ => Vec::new(),
                };
                drawn(line, colors)
            };
        let number = |number: Option<usize>, width: f32, ground: Option<Hsla>| {
            let cell = div()
                .flex_none()
                .w(px(width))
                .h_full()
                .flex()
                .justify_end()
                .text_color(tints.line_number)
                .children(number.map(|number| number.to_string()));
            match ground {
                Some(ground) => cell.bg(ground),
                None => cell,
            }
        };
        let rows = review.shown().into_iter().flat_map(|group| {
            group.lines.iter().enumerate().map(|(index, &line)| {
                let row = div()
                    .id(("diff-review-row", index))
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .min_w_full()
                    .h(px(look.line_height))
                    .whitespace_nowrap()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.review_go(index, cx)),
                    );
                let row = match line {
                    ReviewLine::Header => row.pl(px(10.)).children(review.header()),
                    _ => {
                        let (original, modified, ground, tint, sign) = match line {
                            ReviewLine::Added { modified } => (
                                None,
                                Some(modified),
                                Some(tints.inserted_line),
                                Some(tints.inserted_text),
                                Some("CodiconAdd"),
                            ),
                            ReviewLine::Deleted { original, .. } => (
                                Some(original),
                                None,
                                Some(tints.removed_line),
                                Some(tints.removed_text),
                                Some("CodiconRemove"),
                            ),
                            ReviewLine::Unchanged { original, modified } => {
                                (Some(original), Some(modified), None, None, None)
                            }
                            ReviewLine::Header => (None, None, None, None, None),
                        };
                        let (text, highlights) = match modified {
                            Some(modified) => line_of(MODIFIED, modified),
                            None => line_of(ORIGINAL, original.unwrap_or(1)),
                        };
                        let row = match ground {
                            Some(ground) => row.bg(ground),
                            None => row,
                        };
                        row.child(number(original, lanes[ORIGINAL], tint))
                            .child(number(modified, lanes[MODIFIED] + 10., tint))
                            .child(div().flex_none().w(px(10.)).flex().items_center().children(
                                sign.map(|sign| muxus_ui::icon::icon(sign, 9., colors.foreground)),
                            ))
                            .child(StyledText::new(text).with_highlights(highlights))
                    }
                };
                // The line walked to has the focus, and its ring.
                let ring = (index == review.line).then(|| {
                    div()
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(focus_edge(dark))
                });
                row.children(ring)
            })
        });
        let close = div()
            .id("diff-review-close")
            .absolute()
            .top(px(4.))
            .right(px(10.))
            .size(px(16.))
            .cursor_pointer()
            .child(muxus_ui::icon::icon("CodiconClose", 16., colors.foreground))
            .on_click(cx.listener(|this, _, window, cx| this.close_review(window, cx)));
        Some(
            div()
                .id("diff-review")
                .debug_selector(|| "diff-review".into())
                .track_focus(&review.focus)
                .on_key_down(cx.listener(Self::on_review_key))
                .absolute()
                .inset_0()
                .occlude()
                .bg(colors.background)
                .font_family(fonts::MONO)
                .text_size(px(look.font_size))
                .line_height(px(look.line_height))
                .text_color(colors.foreground)
                .child(
                    div()
                        .id("diff-review-lines")
                        .size_full()
                        .overflow_scroll()
                        .track_scroll(&review.scroll)
                        .flex()
                        .flex_col()
                        .children(rows),
                )
                .child(close)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_shows_three_lines_before_it_and_after() {
        let groups = review_groups(&[((5, 1), (5, 1)), ((40, 1), (40, 1))], 82);
        assert_eq!(groups.len(), 2);
        let lines = &groups[0].lines;
        assert_eq!(lines.len(), 9);
        assert_eq!(lines[0], ReviewLine::Header);
        assert_eq!(
            lines[1],
            ReviewLine::Unchanged {
                original: 2,
                modified: 2
            }
        );
        assert_eq!(lines[4], ReviewLine::Deleted { original: 5, at: 5 });
        assert_eq!(lines[5], ReviewLine::Added { modified: 5 });
        assert_eq!(
            lines[8],
            ReviewLine::Unchanged {
                original: 8,
                modified: 8
            }
        );
        // The ends of the texts cut the lines around a change short.
        let groups = review_groups(&[((1, 1), (1, 2))], 2);
        assert_eq!(
            groups[0].lines,
            [
                ReviewLine::Header,
                ReviewLine::Deleted { original: 1, at: 1 },
                ReviewLine::Added { modified: 1 },
                ReviewLine::Added { modified: 2 },
                ReviewLine::Unchanged {
                    original: 2,
                    modified: 3
                },
            ]
        );
    }

    #[test]
    fn changes_less_than_six_lines_apart_share_a_group() {
        let near = review_groups(&[((5, 1), (5, 1)), ((9, 1), (9, 1))], 82);
        assert_eq!(near.len(), 1);
        assert_eq!(near[0].lines.len(), 1 + 3 + 2 + 3 + 2 + 3);
        assert_eq!((near[0].minus, near[0].plus), ((5, 5), (5, 5)));
        let far = review_groups(&[((5, 1), (5, 1)), ((12, 1), (12, 1))], 82);
        assert_eq!(far.len(), 2);
    }

    /// Monaco's header names the lines of the changed text after "-" and the original's
    /// after "+": lines put in where the original has none read `-10,2 +10,0`.
    #[test]
    fn the_header_has_the_sides_as_monaco_exchanges_them() {
        let groups = review_groups(&[((10, 0), (10, 2))], 30);
        assert_eq!((groups[0].minus, groups[0].plus), ((10, 2), (10, 0)));
    }
}
