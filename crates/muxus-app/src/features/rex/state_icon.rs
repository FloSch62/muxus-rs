//! What the programs of some terminals report, as one mark
//! (`client/src/components/environments/RexStateIcon.tsx`): a ring while one works, filled as
//! far as it says it is; amber when one waits for the person; red when one failed; green
//! otherwise.

use muxus_core::rex::RexTerminalInfo;
use muxus_ui::gpui_kit::{AnyElement, IntoElement, ParentElement, Styled, div, px};
use muxus_ui::theme::Theme;
use muxus_ui::widgets::WorkingRing;

use super::info::rex_most_urgent;

/// The mark of some terminals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RexStateMark {
    /// A program works: a ring, filled as far as the program says it is (0 to 100), or
    /// turning when it does not say.
    Working { progress: Option<f64> },
    /// A program waits for the person: amber.
    Waiting,
    /// A program failed: red.
    Failed,
    /// Nothing to report: green.
    Running,
    /// Terminals that run without a tab of this window showing them: a green outline where
    /// the mark would be plain green.
    Detached,
    /// Terminals read some time ago: an outline, since nobody knows what they report now.
    Stale,
}

/// The mark of `terminals`, by the most urgent thing one of them reports.
pub fn rex_state_mark<'a>(
    terminals: impl IntoIterator<Item = &'a RexTerminalInfo>,
    stale: bool,
    detached: bool,
) -> RexStateMark {
    let status = if stale {
        None
    } else {
        rex_most_urgent(terminals)
    };
    let state = status.map(|status| status.state.as_str());
    match state {
        Some("working") => RexStateMark::Working {
            progress: status.and_then(|status| status.progress),
        },
        _ if stale => RexStateMark::Stale,
        Some("blocked") => RexStateMark::Waiting,
        Some("error") => RexStateMark::Failed,
        _ if detached => RexStateMark::Detached,
        _ => RexStateMark::Running,
    }
}

/// The mark as it is drawn: an 8px dot, or a ring in the dot's place.
pub fn rex_state_icon(mark: RexStateMark, theme: &Theme) -> AnyElement {
    let p = theme.palette;
    let dot = div().size(px(8.)).flex_none().rounded(px(4.));
    match mark {
        // The margin keeps the ring in the dot's place, so the names stay in one column.
        RexStateMark::Working { progress } => div()
            .flex_none()
            .m(px(-1.))
            .child(
                WorkingRing::new(10., p.primary.main)
                    .thickness(6.)
                    .track(progress.is_some())
                    .progress(progress.map(|progress| progress as f32)),
            )
            .into_any_element(),
        RexStateMark::Stale => dot
            .border(px(1.5))
            .border_color(p.text.disabled)
            .into_any_element(),
        RexStateMark::Detached => dot
            .border(px(1.5))
            .border_color(p.success.main)
            .into_any_element(),
        RexStateMark::Waiting => dot.bg(p.warning.main).into_any_element(),
        RexStateMark::Failed => dot.bg(p.error.main).into_any_element(),
        RexStateMark::Running => dot.bg(p.success.main).into_any_element(),
    }
}
