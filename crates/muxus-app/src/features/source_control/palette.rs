//! Content colors of a comparison that Monaco's diff editor paints and the theme has no
//! token for. The tints of changed lines are `features::management::palette`'s.

use muxus_ui::color::{alpha, hex, rgba8};
use muxus_ui::gpui_kit::Hsla;

/// `diffEditor.diagonalFill`: the stripes of the side a line is missing on.
pub fn diagonal_fill(dark: bool) -> Hsla {
    if dark {
        rgba8(204, 204, 204, 0.2)
    } else {
        rgba8(34, 34, 34, 0.2)
    }
}

/// `editorIndentGuide.background1`: the lines that show how far a line is indented.
pub fn indent_guide(dark: bool) -> Hsla {
    hex(if dark { "#404040" } else { "#d3d3d3" })
}

/// `scrollbar.shadow` where it is deepest: the shadow the changed file's side casts on the
/// original's.
pub fn sash_shadow(dark: bool) -> Hsla {
    alpha(hex(if dark { "#000000" } else { "#dddddd" }), 0.6)
}
