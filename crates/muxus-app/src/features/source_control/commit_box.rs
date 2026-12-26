//! The commit message and the button that commits it, as an editor's source control has them,
//! and a clean repository's one button (`client/src/components/SourceControlCommitBox.tsx`).

use std::time::Duration;

use muxus_core::source_control::{GitRepository, SourceControlActionKind};
use muxus_ui::gpui_kit::base::input::{Textarea, TextareaState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, div,
    px,
};
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::label::label;
use muxus_ui::theme::{Theme, fonts, weight};
use muxus_ui::widgets::{AnchorBounds, Placement, Tooltip, bounds_probe};

use super::menus::{Command, CommitOptions, commit_box_menu, remote_name};
use super::model::{CommitPlan, sync_plan};
use super::rows::RowContext;
use crate::sidebar::row_style::indent_px;

/// The line of the message: 13px at 1.45.
const MESSAGE_SIZE: f32 = 13.;
const MESSAGE_LINE: f32 = MESSAGE_SIZE * 1.45;

pub struct CommitBoxSpec<'a> {
    /// Where the half-written message is kept; names the box's elements too.
    pub key: &'a str,
    pub repo: &'a GitRepository,
    pub depth: usize,
    /// An action is running on the repository.
    pub busy: bool,
    pub plan: CommitPlan,
    pub input: Entity<TextareaState>,
    pub focused: bool,
    /// A commit was asked for without a message, and none was written since.
    pub asked: bool,
}

/// The frame of the box and of the lone button: where the rows under a repository start.
fn frame(depth: usize) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_none()
        .mt(px(1.))
        .pl(px(indent_px(depth)))
        .pr(px(8.))
        .pt(px(4.))
        .pb(px(6.))
}

/// A contained button without a shadow (`disableElevation`): the fill of the theme's primary
/// colour, or of a button that takes no click.
fn flat_button(
    id: ElementId,
    start_icon: &'static str,
    text: impl Into<SharedString>,
    disabled: bool,
    theme: &Theme,
) -> (Stateful<Div>, Hsla) {
    let p = theme.palette;
    let (fill, ink) = if disabled {
        (p.action.disabled_background, p.action.disabled)
    } else {
        (p.primary.main, p.primary.contrast_text)
    };
    let size = theme.typography.px_to_rem(13.);
    let pressed = p.primary.dark;
    let button = div()
        .id(id)
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .justify_center()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .bg(fill)
        .font_family(fonts::UI)
        .font_weight(FontWeight(weight::MEDIUM))
        .child(
            div()
                .flex()
                .flex_none()
                .ml(px(-2.))
                .mr(px(8.))
                .child(icon(start_icon, 18., ink)),
        )
        .child(
            div().min_w_0().child(
                label(text)
                    .size(size)
                    .weight(weight::MEDIUM)
                    // A whole number of pixels: the button is 29 high, as a browser
                    // paints it.
                    .line_height((size * 1.75).floor())
                    .color(ink),
            ),
        )
        .when(!disabled, |el| {
            el.cursor_pointer().hover(move |style| style.bg(pressed))
        });
    (button, ink)
}

/// `CommitBox`.
pub fn commit_box(spec: CommitBoxSpec<'_>, ctx: &RowContext) -> AnyElement {
    let theme = &ctx.theme;
    let p = theme.palette;
    let repo = spec.repo;
    let plan = spec.plan;
    let disabled = spec.busy || plan.disabled;
    let outline = if spec.asked {
        p.error.main
    } else if spec.focused {
        p.primary.main
    } else {
        p.divider
    };
    // The outline thickens with the focus, inside the field: its text stays where it is.
    let field = div()
        .w_full()
        .rounded(px(8.))
        .border_color(outline)
        .map(|el| {
            if spec.focused {
                el.border_2().px(px(6.)).py(px(4.))
            } else {
                el.border_1().px(px(7.)).py(px(5.))
            }
        })
        .font_family(fonts::UI)
        .text_size(px(MESSAGE_SIZE))
        .line_height(px(MESSAGE_LINE))
        .text_color(p.text.primary)
        .child(Textarea::new(&spec.input));

    let commit = |options: CommitOptions| Command::Commit {
        root: repo.root.clone(),
        options,
    };
    let (run, command) = (
        ctx.run.clone(),
        commit(CommitOptions {
            all: plan.all,
            ..Default::default()
        }),
    );
    let (main, _) = flat_button(
        ElementId::Name(format!("{}-commit", spec.key).into()),
        "Check",
        plan.label,
        disabled,
        theme,
    );
    let edge = if disabled {
        p.action.disabled
    } else {
        p.primary.dark
    };
    let main = main
        .rounded_r(px(0.))
        .border_r_1()
        .border_color(edge)
        .when(!disabled, |el| {
            el.on_click(move |_, window, cx| run(command.clone(), window, cx))
        });
    let (open, items) = (ctx.menu.clone(), commit_box_menu(repo, &plan, spec.busy));
    let pressed = p.primary.dark;
    let arrow = div()
        .id(ElementId::Name(format!("{}-commit-more", spec.key).into()))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        // The button asks for 30; a button of a group is never narrower than 40.
        .w(px(40.))
        .rounded_r(px(7.))
        .bg(p.primary.main)
        .cursor_pointer()
        .hover(move |style| style.bg(pressed))
        .child(icon("ArrowDropDown", SMALL, p.primary.contrast_text))
        .on_click(move |event, window, cx| open(event.position(), items.clone(), window, cx));
    let anchor = AnchorBounds::default();
    let group = div()
        .id(ElementId::Name(format!("{}-commit-group", spec.key).into()))
        .relative()
        .flex()
        .w_full()
        .mt(px(6.))
        .child(main)
        .child(arrow)
        .child(bounds_probe(&anchor))
        .tooltip(Tooltip::anchored(plan.hint, anchor, Placement::Bottom))
        .tooltip_show_delay(Duration::from_millis(500));

    // Ctrl or Cmd with Enter commits what the button would.
    let (run, command) = (
        ctx.run.clone(),
        commit(CommitOptions {
            all: plan.all,
            ..Default::default()
        }),
    );
    let can_commit = !plan.disabled;
    frame(spec.depth)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let modifiers = event.keystroke.modifiers;
            if event.keystroke.key != "enter" || !(modifiers.control || modifiers.platform) {
                return;
            }
            cx.stop_propagation();
            if can_commit {
                run(command.clone(), window, cx);
            }
        })
        .child(field)
        .when(spec.asked, |el| {
            el.child(
                div().mx(px(2.)).mt(px(4.)).child(
                    label("Write a message for the commit.")
                        .variant(theme.typography.caption)
                        .color(p.error.main),
                ),
            )
        })
        .child(group)
        .into_any_element()
}

/// `SyncButton`: publish the branch, or bring it and its upstream together.
pub fn sync_button(
    key: &str,
    repo: &GitRepository,
    depth: usize,
    busy: bool,
    ctx: &RowContext,
) -> Option<AnyElement> {
    let plan = sync_plan(&repo.head, remote_name(repo))?;
    let start_icon = match plan.action.kind() {
        SourceControlActionKind::Push => "CloudUploadOutlined",
        SourceControlActionKind::Pull => "CloudDownloadOutlined",
        _ => "Sync",
    };
    let (button, _) = flat_button(
        ElementId::Name(format!("{key}-sync").into()),
        start_icon,
        plan.label,
        busy,
        &ctx.theme,
    );
    let (run, command) = (
        ctx.run.clone(),
        Command::Act {
            root: repo.root.clone(),
            action: plan.action,
        },
    );
    let anchor = AnchorBounds::default();
    let button = button
        .relative()
        .when(!busy, |el| {
            el.on_click(move |_, window, cx| run(command.clone(), window, cx))
        })
        .child(bounds_probe(&anchor))
        .tooltip(Tooltip::anchored(plan.hint, anchor, Placement::Bottom))
        .tooltip_show_delay(Duration::from_millis(500));
    Some(
        frame(depth)
            .child(div().flex().w_full().child(button))
            .into_any_element(),
    )
}
