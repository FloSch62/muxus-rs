//! The rows of the view (`client/src/components/SourceControlRows.tsx`): a quiet notice, a
//! row that folds what is under it, and a changed file. They are the sidebar's tree rows
//! (`sidebar/tree-row-style.ts`), so the view reads as the host tree beside it does.

use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;
use std::time::Duration;

use muxus_core::source_control::{GitChangeKind, GitFileChange};
use muxus_ui::color::hex;
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{Status, Theme, fonts, weight};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::tooltip_lines::LinesTooltip;
use muxus_ui::widgets::{AnchorBounds, Button, IconButton, Placement, Tooltip, bounds_probe};

use super::menus::{Command, MenuEntry, NoticeAction, RowAction, change_row_menu};
use super::model::{
    DiffRequest, LineTotals, change_color, change_description, change_letter, split_change_path,
};
use crate::features::sftp::icons::{file_icon_kind, folder_icon_kind};
use crate::features::sftp::palette::LABEL_INK;
use crate::sidebar::row_style::{
    TREE_LABEL_SIZE, TREE_LABEL_TRACKING, TREE_LABEL_WEIGHT, TREE_ROW_GAP, TREE_ROW_HEIGHT,
    indent_guides, indent_px,
};

/// The margin beside a row that takes a click (`MuiListItemButton` in the theme).
pub const ROW_MARGIN: f32 = 6.;
/// Padding after what ends a row (`TREE_ROW_END`).
pub const ROW_END: f32 = 4.;
/// The icons of a row.
const ICON: f32 = 16.;

pub type Run = Rc<dyn Fn(Command, &mut Window, &mut App)>;
pub type OpenMenu = Rc<dyn Fn(Point<Pixels>, Vec<MenuEntry>, &mut Window, &mut App)>;
pub type Hover = Rc<dyn Fn(SharedString, bool, &mut Window, &mut App)>;

/// What every row is drawn with.
#[derive(Clone)]
pub struct RowContext {
    pub theme: Theme,
    pub run: Run,
    pub menu: OpenMenu,
    pub hover: Hover,
    /// The row under the pointer: it shows its buttons.
    pub hovered: Option<SharedString>,
}

impl RowContext {
    fn is_hovered(&self, id: &SharedString) -> bool {
        self.hovered.as_ref() == Some(id)
    }
}

/// The indent guides of a row: one hairline per level above it.
pub(super) fn guides(depth: usize, color: Hsla) -> Vec<Div> {
    indent_guides(depth, None, None)
        .into_iter()
        .map(|guide| {
            div()
                .absolute()
                .top(px(0.))
                .bottom(px(0.))
                .left(px(guide.x))
                .w(px(guide.width))
                .bg(color)
        })
        .collect()
}

/// `treeRowSx` on a row that takes a click.
fn button_row(id: &SharedString, depth: usize, ctx: &RowContext) -> Stateful<Div> {
    let hover_tint = ctx.theme.components.list_hover;
    let (hover, hover_id) = (ctx.hover.clone(), id.clone());
    div()
        .id(ElementId::Name(id.clone()))
        .relative()
        .flex()
        .flex_none()
        .items_center()
        // Rows are a pitch apart: the margins of two rows collapse into one gap.
        .mt(px(TREE_ROW_GAP))
        .mx(px(ROW_MARGIN))
        .py(px(2.))
        .pr(px(ROW_END))
        .pl(px(indent_px(depth)))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover_tint))
        .children(guides(depth, ctx.theme.palette.divider))
        .on_hover(move |hovered, window, cx| hover(hover_id.clone(), *hovered, window, cx))
}

/// `treeLabelSx`.
fn tree_label(text: impl Into<SharedString>, color: Hsla) -> muxus_ui::label::Label {
    label(text)
        .size(TREE_LABEL_SIZE)
        .weight(TREE_LABEL_WEIGHT)
        .line_height(TREE_LABEL_SIZE * 1.5)
        .tracking(TREE_LABEL_TRACKING)
        .color(color)
        .nudge(0.5)
}

/// `treeRowSx` on a line that takes no click: no margin beside it, and as tall as what it
/// holds.
pub(super) fn plain_row(depth: usize, theme: &Theme) -> Div {
    div()
        .relative()
        .flex_none()
        .mt(px(TREE_ROW_GAP))
        .py(px(2.))
        .pr(px(ROW_END))
        .pl(px(indent_px(depth)))
        .children(guides(depth, theme.palette.divider))
}

pub(super) fn caption(text: impl Into<SharedString>, theme: &Theme) -> muxus_ui::label::Label {
    label(text)
        .variant(theme.typography.caption)
        .color(theme.palette.text.secondary)
}

/// The colour a tone's words and icons take (`<tone>.main`).
pub fn tone_color(theme: &Theme, tone: Status) -> Hsla {
    theme.tone(tone.into()).main
}

/// What leads a notice.
pub enum NoticeIcon {
    Icon(&'static str),
    /// Something is being read or done.
    Spinner,
    /// Room for an icon, and none.
    Blank,
}

/// `Notice`: a quiet line about a host, a folder or a repository, with what can be done about
/// it.
pub struct NoticeSpec {
    pub id: SharedString,
    pub depth: usize,
    pub icon: NoticeIcon,
    pub text: SharedString,
    /// All of what was said, shown beside the line under the pointer.
    pub detail: Option<String>,
    pub tone: Option<Status>,
    pub actions: Vec<NoticeAction>,
}

impl NoticeSpec {
    pub fn new(
        id: impl Into<SharedString>,
        icon: NoticeIcon,
        text: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            depth: 0,
            icon,
            text: text.into(),
            detail: None,
            tone: None,
            actions: Vec::new(),
        }
    }

    pub fn depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    pub fn tone(mut self, tone: Status) -> Self {
        self.tone = Some(tone);
        self
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn actions(mut self, actions: Vec<NoticeAction>) -> Self {
        self.actions = actions;
        self
    }
}

pub fn notice(spec: NoticeSpec, ctx: &RowContext) -> AnyElement {
    let theme = &ctx.theme;
    let color = spec
        .tone
        .map_or(theme.palette.text.secondary, |tone| tone_color(theme, tone));
    let lead = match spec.icon {
        NoticeIcon::Icon(name) => icon(name, ICON, color).into_any_element(),
        NoticeIcon::Spinner => CircularProgress::new(
            ElementId::Name(format!("{}-spinner", spec.id).into()),
            12.,
            theme.palette.primary.main,
        )
        .into_any_element(),
        NoticeIcon::Blank => div().w(px(ICON)).into_any_element(),
    };
    let mut text = div()
        .id(ElementId::Name(format!("{}-text", spec.id).into()))
        .relative()
        .flex_grow(1.)
        .flex_shrink(1.)
        .flex_basis(px(120.))
        .min_w_0()
        .child(
            paragraph(spec.text)
                .variant(theme.typography.caption)
                .color(color),
        );
    if let Some(detail) = spec.detail.filter(|detail| !detail.is_empty()) {
        let anchor = AnchorBounds::default();
        text = text
            .child(bounds_probe(&anchor))
            .tooltip(LinesTooltip::pre(detail, anchor));
    }
    let mut row = plain_row(spec.depth, theme)
        .flex()
        // The buttons go below the text where a narrow panel has no room beside it.
        .flex_wrap()
        .items_center()
        .gap_x(px(6.))
        .min_h(px(TREE_ROW_HEIGHT))
        .child(div().flex().flex_none().child(lead))
        .child(text);
    if !spec.actions.is_empty() {
        let buttons = spec.actions.into_iter().enumerate().map(|(index, action)| {
            let (run, command) = (ctx.run.clone(), action.command);
            Button::new(
                ElementId::Name(format!("{}-action-{index}", spec.id).into()),
                action.label,
            )
            .padding_y(0.)
            .padding_x(6.)
            .min_width(0.)
            .font_size(12.)
            .on_click(move |_, window, cx| run(command.clone(), window, cx))
        });
        row = row.child(
            div()
                .flex()
                .flex_none()
                .gap(px(6.))
                .ml_auto()
                .children(buttons),
        );
    }
    row.into_any_element()
}

/// `FileTypeIcon` as a row of changes has it: its drawing at 16px (`'& svg': { fontSize: 16 }`).
/// A kind drawn as a document or a folder with letters keeps the box and the letters of the
/// file browser's badge, so the smaller drawing stands in the box's top left corner.
fn row_file_icon(name: &str, folder: bool) -> AnyElement {
    let (visual, shape, width, inset, tracking) = if folder {
        (
            folder_icon_kind(name).visual(),
            "FolderRounded",
            21.,
            (7., 1., 1., 1.),
            -0.45,
        )
    } else {
        let visual = file_icon_kind(name).visual();
        if let Some(glyph) = visual.glyph {
            return icon(glyph, ICON, hex(visual.color)).into_any_element();
        }
        (visual, "DescriptionRounded", 20., (5., 2., 1., 1.), -0.35)
    };
    let ink = hex(visual.label_color.unwrap_or(LABEL_INK));
    let (top, right, bottom, left) = inset;
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(20.))
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .child(icon(shape, ICON, hex(visual.color))),
        )
        .children(visual.label.map(|text| {
            let size = if text.chars().count() > 2 { 5.5 } else { 7. };
            div()
                .absolute()
                .top(px(top))
                .right(px(right))
                .bottom(px(bottom))
                .left(px(left))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    label(text)
                        .size(size)
                        .weight(800.)
                        .tracking(tracking)
                        .line_height(size)
                        .color(ink)
                        .no_truncate(),
                )
        }))
        .into_any_element()
}

/// `RowActions`: the buttons a row shows while the pointer is over it. A press on one is the
/// button's, not the row's.
fn row_actions(id: &SharedString, actions: Vec<RowAction>, ctx: &RowContext) -> Vec<AnyElement> {
    actions
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            let (run, command) = (ctx.run.clone(), action.command);
            small_button(
                ElementId::Name(format!("{id}-row-action-{index}").into()),
                action.icon,
                ICON,
            )
            .tooltip(action.label)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                run(command.clone(), window, cx);
            })
            .into_any_element()
        })
        .collect()
}

/// A button on a row: its icon in 2px of padding.
fn small_button(id: ElementId, name: &'static str, size: f32) -> IconButton {
    IconButton::new(id, name).icon_size(size).padding(2.)
}

/// The buttons of a row keep a press to themselves: it neither folds nor opens the row.
fn held_apart(children: Vec<AnyElement>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(children)
}

/// `FoldRow`: a row that folds what is under it.
pub struct FoldSpec {
    pub id: SharedString,
    pub depth: usize,
    pub open: bool,
    pub toggle: Command,
    pub icon: Option<&'static str>,
    pub label: SharedString,
    /// A repository: its name in the weight of a folder.
    pub bold: bool,
    /// A commit's first line: the quiet size in the ink of a name.
    pub ink: bool,
    pub secondary: Option<SharedString>,
    pub count: Option<usize>,
    pub totals: Option<LineTotals>,
    pub tooltip: Vec<String>,
    pub menu: Option<Vec<MenuEntry>>,
    pub actions: Vec<RowAction>,
}

impl FoldSpec {
    pub fn new(
        id: impl Into<SharedString>,
        depth: usize,
        open: bool,
        toggle: Command,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            depth,
            open,
            toggle,
            icon: None,
            label: label.into(),
            bold: false,
            ink: false,
            secondary: None,
            count: None,
            totals: None,
            tooltip: Vec::new(),
            menu: None,
            actions: Vec::new(),
        }
    }
}

pub fn fold_row(spec: FoldSpec, ctx: &RowContext) -> AnyElement {
    let theme = &ctx.theme;
    let p = theme.palette;
    let hovered = ctx.is_hovered(&spec.id);
    let chevron = icon("ChevronRight", ICON, p.text.secondary);
    let chevron = if spec.open {
        chevron.with_transformation(Transformation::rotate(radians(FRAC_PI_2)))
    } else {
        chevron
    };
    let name = if spec.bold {
        tree_label(spec.label.clone(), p.sidebar_ink).weight(weight::EMPHASIS)
    } else {
        tree_label(
            spec.label.clone(),
            if spec.ink {
                p.sidebar_ink
            } else {
                p.text.secondary
            },
        )
        .size(12.)
        .line_height(18.)
    };
    let mut names = div()
        .flex()
        .flex_grow(1.)
        .flex_shrink(1.)
        .flex_basis(px(108.))
        .min_w_0()
        .items_center()
        .gap(px(4.))
        .child(div().flex_shrink(1.).min_w_0().child(name));
    if let Some(secondary) = spec.secondary.clone() {
        names = names.child(
            div()
                .flex_shrink(1.)
                .min_w_0()
                .child(caption(secondary, theme)),
        );
    }
    let mut middle = div()
        .flex()
        .flex_1()
        .min_w_0()
        .flex_wrap()
        .items_center()
        .gap_x(px(4.))
        .child(names);
    if let Some(totals) = spec.totals {
        middle = middle.child(line_counts(
            Some(totals.additions),
            Some(totals.deletions),
            false,
            true,
            theme,
        ));
    }
    let mut row = button_row(&spec.id, spec.depth, ctx)
        .gap(px(4.))
        .child(div().flex().flex_none().child(chevron))
        .children(spec.icon.map(|name| {
            div()
                .flex()
                .flex_none()
                .child(icon(name, ICON, p.text.secondary))
        }))
        .child(middle);
    // The totals wrap beneath the name when room is short: the row then grows.
    row = if spec.totals.is_some() {
        row.min_h(px(TREE_ROW_HEIGHT))
    } else {
        row.h(px(TREE_ROW_HEIGHT))
    };
    // A row with totals keeps the room of its buttons, so that showing them does not push
    // the totals under the name; any other row gives that room to its name until then.
    let roomy = spec.totals.is_some();
    let mut buttons = Vec::new();
    if hovered || roomy {
        buttons = row_actions(&spec.id, spec.actions, ctx);
        if let Some(items) = spec.menu.clone() {
            let open = ctx.menu.clone();
            buttons.push(
                small_button(
                    ElementId::Name(format!("{}-more", spec.id).into()),
                    "MoreVert",
                    ICON,
                )
                .tooltip("More actions")
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    open(event.position(), items.clone(), window, cx);
                })
                .into_any_element(),
            );
        }
    }
    if !buttons.is_empty() {
        let buttons = held_apart(buttons).gap(px(4.));
        row = row.child(if hovered {
            buttons
        } else {
            buttons.opacity(0.)
        });
    }
    if let Some(count) = spec.count {
        row = row.child(count_badge(count, theme));
    }
    if let Some(items) = spec.menu {
        let open = ctx.menu.clone();
        row = row.on_mouse_down(
            MouseButton::Right,
            move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                open(event.position, items.clone(), window, cx);
            },
        );
    }
    let (run, toggle) = (ctx.run.clone(), spec.toggle);
    row = row.on_click(move |_, window, cx| run(toggle.clone(), window, cx));
    if let Some((title, lines)) = spec.tooltip.split_first() {
        let anchor = AnchorBounds::default();
        row = row
            .child(bounds_probe(&anchor))
            .tooltip(Tooltip::card(
                title.clone(),
                lines.iter().cloned().map(SharedString::from).collect(),
                Some(anchor),
                Placement::Right,
            ))
            .tooltip_show_delay(Duration::from_millis(600));
    }
    row.into_any_element()
}

/// `CountBadge`.
fn count_badge(count: usize, theme: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(px(18.))
        .h(px(18.))
        .px(px(6.))
        .rounded(px(9.))
        .bg(theme.palette.action.selected)
        .child(
            label(count.to_string())
                .size(11.)
                .line_height(18.)
                .color(theme.palette.text.secondary)
                .tabular_nums()
                .no_truncate(),
        )
}

/// `LineCounts`: lines added and deleted. A row shows the sides there are; a total shows
/// both.
fn line_counts(
    additions: Option<u64>,
    deletions: Option<u64>,
    binary: bool,
    total: bool,
    theme: &Theme,
) -> AnyElement {
    let p = theme.palette;
    if binary {
        return div()
            .flex_none()
            .child(caption("binary", theme).size(11.).no_truncate())
            .into_any_element();
    }
    if additions.is_none() && deletions.is_none() {
        return div().into_any_element();
    }
    let count = |sign: &str, value: u64, color: Hsla| {
        let text = label(format!("{sign}{value}"))
            .size(if total { 12. } else { 11. })
            .line_height(if total { 18. } else { 16.5 })
            .color(color)
            .tabular_nums()
            .no_truncate();
        if total {
            text.weight(weight::SEMIBOLD)
        } else {
            text
        }
    };
    let (added, deleted) = (additions.unwrap_or(0), deletions.unwrap_or(0));
    div()
        .flex()
        .flex_none()
        .gap(px(4.))
        .when(total || added > 0, |el| {
            el.child(count("+", added, p.success.main))
        })
        .when(total || deleted > 0, |el| {
            el.child(count("−", deleted, p.error.main))
        })
        .into_any_element()
}

/// `ChangeRow`: a changed file.
pub struct ChangeSpec<'a> {
    pub id: SharedString,
    pub change: &'a GitFileChange,
    pub depth: usize,
    pub root: &'a str,
    /// The repository's paths are written with backslashes.
    pub windows: bool,
    /// The comparison a click opens; a double click keeps its tab.
    pub open: Option<DiffRequest>,
    pub open_file: bool,
    /// Stage, unstage, discard: beside the name under the pointer.
    pub actions: Vec<RowAction>,
    /// The same in the context menu, after opening.
    pub menu_items: Vec<MenuEntry>,
}

pub fn change_row(spec: ChangeSpec<'_>, ctx: &RowContext) -> AnyElement {
    let theme = &ctx.theme;
    let p = theme.palette;
    let change = spec.change;
    let path = split_change_path(&change.path);
    let deleted = change.kind == GitChangeKind::Deleted;
    let hovered = ctx.is_hovered(&spec.id);
    let menu = change_row_menu(
        spec.root,
        spec.windows,
        change,
        spec.open.clone(),
        spec.open_file,
        spec.menu_items,
    );
    let open_file = Command::OpenFile {
        root: spec.root.to_owned(),
        path: change.path.clone(),
    };
    let file_icon = row_file_icon(path.name.trim_end_matches('/'), change.path.ends_with('/'));
    let name = if deleted {
        // The label paints its own glyphs and has no strike: plain text with one, cut at
        // the row's end.
        div()
            .flex_shrink(1.)
            .min_w(px(24.))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family(fonts::UI)
            .text_size(px(TREE_LABEL_SIZE))
            .line_height(px(TREE_LABEL_SIZE * 1.5))
            .text_color(p.sidebar_ink)
            .line_through()
            .child(SharedString::from(path.name.clone()))
    } else {
        div()
            .flex_shrink(1.)
            .min_w(px(24.))
            .child(tree_label(path.name.clone(), p.sidebar_ink))
    };
    let place = match &change.orig_path {
        Some(orig) => format!("{orig} → {}", path.dir),
        None => path.dir.clone(),
    };
    let mut row = button_row(&spec.id, spec.depth, ctx)
        .h(px(TREE_ROW_HEIGHT))
        .gap(px(6.))
        .child(div().flex().flex_none().child(file_icon))
        .child(name)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(caption(place, theme).size(11.5)),
        );
    if hovered {
        let mut buttons = Vec::new();
        if spec.open_file {
            let (run, command) = (ctx.run.clone(), open_file.clone());
            buttons.push(
                small_button(
                    ElementId::Name(format!("{}-open-file", spec.id).into()),
                    "InsertDriveFileOutlined",
                    15.,
                )
                .tooltip("Open file")
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    run(command.clone(), window, cx);
                })
                .into_any_element(),
            );
        }
        buttons.extend(row_actions(&spec.id, spec.actions, ctx));
        if !buttons.is_empty() {
            row = row.child(held_apart(buttons));
        }
    }
    row = row
        .child(line_counts(
            change.additions.map(u64::from),
            change.deletions.map(u64::from),
            change.binary,
            false,
            theme,
        ))
        .child(
            div().flex().flex_none().w(px(12.)).justify_center().child(
                label(change_letter(change.kind))
                    .family(fonts::MONO)
                    .size(12.)
                    .line_height(18.)
                    // Weight 600 of a family that has 400, 500 and 700: a browser takes
                    // the heavier one.
                    .weight(weight::BOLD)
                    .color(tone_color(theme, change_color(change.kind)))
                    .no_truncate(),
            ),
        );
    let open = ctx.menu.clone();
    row = row.on_mouse_down(
        MouseButton::Right,
        move |event: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            open(event.position, menu.clone(), window, cx);
        },
    );
    let (run, root) = (ctx.run.clone(), spec.root.to_owned());
    let (request, can_open_file) = (spec.open, spec.open_file);
    row = row.on_click(move |event, window, cx| {
        let command = match &request {
            Some(request) => Command::OpenDiff {
                root: root.clone(),
                request: request.clone(),
                // A click opens the comparison in a tab the next one takes over; a double
                // click keeps it.
                keep: event.click_count() >= 2,
            },
            None if can_open_file => open_file.clone(),
            None => return,
        };
        run(command, window, cx);
    });
    let anchor = AnchorBounds::default();
    row.child(bounds_probe(&anchor))
        .tooltip(Tooltip::card(
            change.path.clone(),
            vec![SharedString::from(change_description(change))],
            Some(anchor),
            Placement::Right,
        ))
        .tooltip_show_delay(Duration::from_millis(700))
        .into_any_element()
}
