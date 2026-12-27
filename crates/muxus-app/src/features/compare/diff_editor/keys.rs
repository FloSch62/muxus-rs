//! What a read-only Monaco diff editor does with keys the kit's editor has no command for:
//! the switches of the find, the jump to a bracket, Go to Line, and the message that says
//! the text cannot be edited.

use std::time::Duration;

use muxus_core::js::js_trim;
use muxus_ui::gpui_kit::{Animation, AnimationExt as _, ElementId, Keystroke, anchored, deferred};

use super::super::brackets::{jump, plain_brackets};
use super::super::palette::message_edge;
use super::*;
use crate::features::sftp::editor::goto_line::{GotoTarget, parse_position};

/// What Monaco says where a read-only text is typed in.
pub const READ_ONLY: &str = "Cannot edit in read-only editor";
/// The message's letters and the room of a line: the page's, which the widget inherits (the
/// theme's 13 px on Material's 14, at a line height of 1.5).
const MESSAGE_TEXT: f32 = 16. * 13. / 14.;
const MESSAGE_LINE: f32 = MESSAGE_TEXT * 1.5;
/// The triangle under the message: 16 px wide and 8 high, 2 px in.
const TIP: (f32, f32, f32) = (16., 8., 2.);
/// How near the top of the window a widget may stand (Monaco's content widgets).
const TOP_ROOM: f32 = 22.;
/// The message comes in 150 ms and goes in 100.
const COMES: Duration = Duration::from_millis(150);
const GOES: Duration = Duration::from_millis(100);

/// The switches of a text's find. Monaco keeps them with the editor, the widget open or not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindSwitches {
    pub match_case: bool,
    pub whole_word: bool,
}

/// Go to Line, open over a text (Monaco's quick input).
pub(super) struct GotoLine {
    pub(super) side: usize,
    pub(super) input: Entity<InputState>,
    pub(super) target: GotoTarget,
    /// Where the text was scrolled, for Escape.
    scroll_before: Point<Pixels>,
    _events: Subscription,
}

/// The lines around a message the pointer may move over, counted from the line of the
/// cursor, once the pointer has moved.
pub(super) type Reach = Rc<Cell<Option<(i32, i32)>>>;

/// "Cannot edit in read-only editor", beside the cursor of a text.
pub(super) struct Message {
    pub(super) side: usize,
    /// Where the cursor was when it was said: it goes when the cursor does.
    pub(super) cursor: usize,
    /// Which showing it is: each comes in anew.
    serial: usize,
    pub(super) reach: Reach,
    /// It is going: gone when this ends.
    going: Option<Task<()>>,
}

/// Where an offset of the lines an editor shows is in the whole text of its side. None on
/// a line of the other text, which the one column shows among those of the changed one.
fn in_text(
    plan: &PanePlan,
    starts: &[usize],
    offset: usize,
    foreign: Option<Change>,
) -> Option<usize> {
    let line = plan.line_at(offset);
    let shown = plan.lines.get(line)?;
    if Some(shown.change) == foreign {
        return None;
    }
    Some(starts.get(shown.number.checked_sub(1)?)? + (offset - plan.starts.get(line)?))
}

/// Where an offset of the whole text is among the lines shown. In a line that is folded
/// away it is the end of the last line shown before it, where Monaco's cursor lands.
pub(super) fn in_plan(
    plan: &PanePlan,
    starts: &[usize],
    offset: usize,
    foreign: Option<Change>,
) -> usize {
    let number = starts.partition_point(|&start| start <= offset).max(1);
    let column = offset - starts.get(number - 1).copied().unwrap_or(0);
    let own = |line: &PaneLine| Some(line.change) != foreign;
    let shown = plan
        .lines
        .iter()
        .position(|line| own(line) && line.number == number);
    if let Some(at) = shown {
        let line = plan.line_range(at);
        return (line.start + column).min(line.end);
    }
    plan.lines
        .iter()
        .rposition(|line| own(line) && line.number < number)
        .map_or(0, |at| plan.line_range(at).end)
}

/// Scroll an editor so that a line of what it shows stands in the middle of its view
/// (Monaco's `revealRangeInCenter`), as far as the text scrolls.
fn reveal_in_center(pane: &Pane, line: usize, cx: &mut App) {
    let range = pane.shared.range.get();
    pane.editor.clone().update(cx, |state, cx| {
        let view = state.input_bounds();
        let Some(laid) = Laid::of(state, view) else {
            return;
        };
        let Some(rows) = state.display_map().buffer_line_to_display_row_range(line) else {
            return;
        };
        let wanted = view.top() + (view.size.height - laid.line_height) / 2.;
        let scroll = state.scroll_offset();
        let lowest = range.map_or(px(0.), |(content, viewport)| {
            (content.height - viewport.height).max(px(0.))
        });
        let y = (scroll.y - (laid.editor_top(rows.start) - wanted))
            .max(-lowest)
            .min(px(0.));
        state.set_scroll_offset(point(scroll.x, y), cx);
    });
}

impl DiffEditor {
    /// The lines of the other text an editor shows among its own: those taken out, in the
    /// one column.
    pub(super) fn foreign(&self) -> Option<Change> {
        self.inline.then_some(Change::Removed)
    }

    /// A key the kit's editor has no command for. True when it was one of the comparison's.
    pub(super) fn other_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let held = keystroke.modifiers;
        let key = keystroke.key.as_str();
        // The switches: Alt+C and Alt+W, on a Mac Ctrl+Cmd+C and W.
        let switch = if cfg!(target_os = "macos") {
            held.control && held.platform && !held.alt
        } else {
            held.alt && !held.control && !held.platform
        };
        if switch && !held.shift && matches!(key, "c" | "w") {
            let side = self.find_side(window, cx);
            self.toggle_find_switch(side, key == "w", cx);
            return true;
        }
        let Some(side) = self.focused(window, cx) else {
            return false;
        };
        if held.secondary(cx) && held.shift && !held.alt && matches!(key, "\\" | "|") {
            self.jump_to_bracket(side, window, cx);
            return true;
        }
        if held.control && !(held.shift || held.alt || held.platform) && key == "g" {
            self.open_goto_line(side, window, cx);
            return true;
        }
        let typed = keystroke
            .key_char
            .as_ref()
            .is_some_and(|typed| !typed.is_empty());
        let named = matches!(key, "enter" | "tab" | "escape" | "backspace" | "delete");
        if typed && !named && !(held.control || held.alt || held.platform) {
            self.say_read_only(side, cx);
        }
        false
    }

    // ---- the switches of the find -------------------------------------------------------

    pub fn find_switches(&self, side: usize) -> FindSwitches {
        self.switches[side]
    }

    /// Turn a switch of a text's find (Monaco's `toggleFindCaseSensitive` and
    /// `toggleFindWholeWord`): what is looked for is looked for again; the cursor stays.
    pub fn toggle_find_switch(&mut self, side: usize, whole_word: bool, cx: &mut Context<Self>) {
        let switches = &mut self.switches[side];
        if whole_word {
            switches.whole_word = !switches.whole_word;
        } else {
            switches.match_case = !switches.match_case;
        }
        let switches = *switches;
        let open = self.find.as_ref().is_some_and(|find| find.side == side);
        if let Some(panes) = &self.panes {
            panes[side].editor.clone().update(cx, |state, cx| {
                let query = state.search_session().query.clone();
                state.set_search_query(query, !switches.match_case, cx);
                state.set_search_whole_word(switches.whole_word, cx);
                if !open {
                    state.close_search(cx);
                }
            });
        }
        cx.notify();
    }

    // ---- the jump to a bracket ----------------------------------------------------------

    /// Monaco's `editor.action.jumpToBracket` in a text: the brackets are those of its
    /// syntax tree, and every bracket of a text that has none.
    pub fn jump_to_bracket(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        let pane = &panes[side];
        let plan = pane.shared.plan.borrow().clone();
        let text = self.text_of(side);
        let starts = line_starts(text);
        let foreign = self.foreign();
        let cursor = pane.editor.read(cx).cursor();
        let Some(at) = in_text(&plan, &starts, cursor, foreign) else {
            return;
        };
        let brackets = self.syntax[side]
            .as_ref()
            .and_then(|syntax| syntax.brackets())
            .unwrap_or_else(|| plain_brackets(text));
        let Some(target) = jump(&brackets, at) else {
            return;
        };
        let target = in_plan(&plan, &starts, target, foreign);
        pane.editor.clone().update(cx, |state, cx| {
            let position = state.text().offset_to_position(target);
            state.set_cursor_position(position, window, cx);
        });
    }

    // ---- Go to Line ---------------------------------------------------------------------

    /// Whether Go to Line is open, over which text, and what it says the position typed
    /// leads to.
    pub fn goto_line_open(&self) -> Option<(usize, &str)> {
        let goto = self.goto.as_ref()?;
        Some((goto.side, goto.target.label.as_str()))
    }

    /// Open Go to Line over a text (Monaco's `editor.action.gotoLine`).
    pub fn open_goto_line(&mut self, side: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(goto) = &self.goto {
            let focus = goto.input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            return;
        }
        let Some(panes) = &self.panes else {
            return;
        };
        let scroll_before = panes[side].editor.read(cx).scroll_offset();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).default_value(":");
            // Typing goes after the prefix.
            state.set_selected_range(1..1, cx);
            state
        });
        let events =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.goto_line_typed(cx),
                    InputEvent::PressEnter { .. } => this.close_goto_line(true, window, cx),
                    InputEvent::Blur => this.close_goto_line(false, window, cx),
                    InputEvent::Focus => {}
                },
            );
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        self.goto = Some(GotoLine {
            side,
            input,
            target: GotoTarget {
                line: None,
                column: 1,
                label: String::new(),
            },
            scroll_before,
            _events: events,
        });
        self.goto_line_typed(cx);
    }

    /// The line of what an editor shows that Go to Line points at.
    pub(super) fn goto_line_shown(&self, side: usize) -> Option<usize> {
        let goto = self.goto.as_ref().filter(|goto| goto.side == side)?;
        let number = goto.target.line?;
        let plan = self.panes.as_ref()?[side].shared.plan.borrow().clone();
        let foreign = self.foreign();
        plan.lines
            .iter()
            .position(|line| Some(line.change) != foreign && line.number == number)
    }

    /// Show where the position typed leads: its line highlighted in the middle of the view.
    fn goto_line_typed(&mut self, cx: &mut Context<Self>) {
        let Some(goto) = self.goto.as_mut() else {
            return;
        };
        let side = goto.side;
        let value = goto.input.read(cx).value().to_string();
        let typed = js_trim(&value);
        let typed = typed.strip_prefix(':').unwrap_or(typed);
        let text = if side == ORIGINAL {
            &self.texts.0
        } else {
            &self.texts.1
        };
        let lines: Vec<&str> = text
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
            .collect();
        goto.target = parse_position(typed, &lines, TAB_SIZE);
        if let (Some(line), Some(panes)) = (self.goto_line_shown(side), &self.panes) {
            reveal_in_center(&panes[side], line, cx);
        }
        cx.notify();
    }

    /// Enter goes to the position (nothing happens until one is typed); Escape and leaving
    /// the field put the view back where it was.
    pub fn close_goto_line(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        let nowhere = |goto: &GotoLine| goto.target.line.is_none();
        if accept && self.goto.as_ref().is_some_and(nowhere) {
            return;
        }
        let Some(goto) = self.goto.take() else {
            return;
        };
        cx.notify();
        let Some(panes) = &self.panes else {
            return;
        };
        let pane = &panes[goto.side];
        let Some(number) = goto.target.line.filter(|_| accept) else {
            pane.editor.clone().update(cx, |state, cx| {
                state.set_scroll_offset(goto.scroll_before, cx);
                state.focus(window, cx);
            });
            return;
        };
        let text = self.text_of(goto.side);
        let starts = line_starts(text);
        let start = starts.get(number - 1).copied().unwrap_or(text.len());
        let column: usize = text[start..]
            .chars()
            .take_while(|&c| c != '\n')
            .take(goto.target.column - 1)
            .map(char::len_utf8)
            .sum();
        let plan = pane.shared.plan.borrow().clone();
        let target = in_plan(&plan, &starts, start + column, self.foreign());
        pane.editor.clone().update(cx, |state, cx| {
            let position = state.text().offset_to_position(target);
            state.set_cursor_position(position, window, cx);
            state.focus(window, cx);
        });
        reveal_in_center(pane, plan.line_at(target), cx);
    }

    /// The box of Go to Line over a text.
    pub(super) fn goto_line_box(&self, side: usize, colors: &MonacoColors) -> Option<AnyElement> {
        let goto = self.goto.as_ref().filter(|goto| goto.side == side)?;
        Some(crate::features::sftp::editor::workspace::goto_line_box(
            colors,
            &goto.input,
            goto.target.label.clone(),
        ))
    }

    // ---- the message of a read-only text ------------------------------------------------

    /// The text whose cursor the message stands beside, while it is not going.
    pub fn read_only_message(&self) -> Option<usize> {
        let message = self
            .message
            .as_ref()
            .filter(|message| message.going.is_none())?;
        Some(message.side)
    }

    /// A text was typed in, or something was to be deleted, cut or pasted: Monaco says
    /// beside the cursor that it cannot be (`ReadOnlyMessageController`), each time anew.
    pub fn say_read_only(&mut self, side: usize, cx: &mut Context<Self>) {
        let Some(panes) = &self.panes else {
            return;
        };
        let pane = &panes[side];
        let cursor = pane.editor.read(cx).cursor();
        // The cursor's line comes into view when it is not in it.
        let seen = {
            let state = pane.editor.read(cx);
            position(state, cursor).is_some_and(|at| {
                let view = state.input_bounds();
                at.y >= view.top() && at.y < view.bottom()
            })
        };
        if !seen {
            let line = pane.shared.plan.borrow().line_at(cursor);
            reveal_in_center(pane, line, cx);
        }
        let serial = self.message.as_ref().map_or(0, |last| last.serial + 1);
        self.message = Some(Message {
            side,
            cursor,
            serial,
            reach: Rc::default(),
            going: None,
        });
        cx.notify();
    }

    /// The message goes: when the cursor moves, the text loses the keyboard, Escape is
    /// pressed, or the pointer leaves the lines around it.
    pub(super) fn close_message(&mut self, cx: &mut Context<Self>) {
        let Some(message) = self
            .message
            .as_mut()
            .filter(|message| message.going.is_none())
        else {
            return;
        };
        message.going = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GOES).await;
            let _ = this.update(cx, |this, cx| {
                this.message = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The message as it stands over a text: above the cursor's row with a triangle under
    /// it, and under the row where the window has no room above.
    pub(super) fn message_box(
        &self,
        side: usize,
        colors: &MonacoColors,
        cx: &App,
    ) -> Option<AnyElement> {
        let message = self
            .message
            .as_ref()
            .filter(|message| message.side == side)?;
        let state = self.panes.as_ref()?[side].editor.read(cx);
        let at = position(state, message.cursor)?;
        let row = at.y + px(ROW_SHIFT);
        let (tip_width, tip_height, tip_in) = TIP;
        // The line, its paddings of 2 px and its edges, and the triangle.
        let height = px(MESSAGE_LINE + 4. + 2. + tip_height);
        let above = row - height >= px(TOP_ROOM);
        let edge = message_edge();
        let tip = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, (), window, _| {
                let middle = bounds.left() + bounds.size.width / 2.;
                let (flat, point_at) = if above {
                    (bounds.top(), bounds.bottom())
                } else {
                    (bounds.bottom(), bounds.top())
                };
                let mut builder = PathBuilder::fill();
                builder.move_to(point(bounds.left(), flat));
                builder.line_to(point(bounds.right(), flat));
                builder.line_to(point(middle, point_at));
                builder.close();
                if let Ok(path) = builder.build() {
                    window.paint_path(path, edge);
                }
            },
        )
        .flex_none()
        .ml(px(tip_in))
        .w(px(tip_width))
        .h(px(tip_height));
        let said = div()
            .flex_none()
            .px(px(4.))
            .py(px(2.))
            .border_1()
            .border_color(edge)
            .rounded(px(3.))
            .bg(colors.quick_input_background)
            .text_color(colors.quick_input_foreground)
            .font_family(fonts::UI)
            .text_size(px(MESSAGE_TEXT))
            .line_height(px(MESSAGE_LINE))
            .whitespace_nowrap()
            .child(READ_ONLY);
        let column = div()
            .debug_selector(|| "diff-read-only-message".into())
            .flex()
            .flex_col()
            .items_start()
            .occlude();
        let (column, top) = if above {
            (column.child(said).child(tip), row - height)
        } else {
            let line_height = state.line_height().unwrap_or(px(18.));
            (column.child(tip).child(said), row + line_height)
        };
        let going = message.going.is_some();
        let fade = Animation::new(if going { GOES } else { COMES })
            // CSS's ease-out, near enough for a tenth of a second.
            .with_easing(|t| 1. - (1. - t) * (1. - t));
        let id = ElementId::NamedInteger(
            "diff-read-only-message".into(),
            (message.serial * 2 + usize::from(going)) as u64,
        );
        let column = column.with_animation(id, fade, move |column, delta| {
            column.opacity(if going { 1. - delta } else { delta })
        });
        Some(
            deferred(
                anchored()
                    .position(point(at.x, top))
                    .snap_to_window()
                    .child(column),
            )
            .into_any_element(),
        )
    }
}
