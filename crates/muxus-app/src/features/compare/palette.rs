//! Content colors of a comparison that Monaco's diff editor paints and the theme has no
//! token for. The tints of changed lines are `features::management::palette`'s.

use muxus_ui::color::{hex, rgba8};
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

/// `scrollbar.shadow`: the shadow the changed file's side casts on the original's.
pub fn sash_shadow(dark: bool) -> Hsla {
    hex(if dark { "#000000" } else { "#dddddd" })
}

/// The bar that stands for unchanged lines folded away: what is written on it
/// (`diffEditor.unchangedRegionForeground`) and the shadow along its upper and lower edge
/// (`diffEditor.unchangedRegionShadow`). It is filled as the editor is.
pub fn hidden_lines(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (hex("#cccccc"), hex("#000000"))
    } else {
        (hex("#616161"), hex("#737373bf"))
    }
}

/// A scrollbar's slider: at rest, under the pointer and while it is dragged
/// (`scrollbarSlider.background`, `.hoverBackground`, `.activeBackground`).
pub fn scrollbar_slider(dark: bool) -> [Hsla; 3] {
    if dark {
        [hex("#79797966"), hex("#646464b3"), hex("#bfbfbf66")]
    } else {
        [hex("#64646466"), hex("#646464b3"), hex("#00000099")]
    }
}

/// The marks of the overview ruler beside two texts: lines taken out, lines put in
/// (`diffEditor.removedTextBackground` and `.insertedTextBackground`, twice as opaque).
pub fn overview_marks(dark: bool) -> (Hsla, Hsla) {
    if dark {
        (hex("#ff000066"), hex("#9ccc2c66"))
    } else {
        (hex("#ff000066"), hex("#9ccc2c80"))
    }
}

/// Blanks inside a selection, drawn as dots (`editorWhitespace.foreground`).
pub fn whitespace(dark: bool) -> Hsla {
    hex(if dark { "#e3e4e229" } else { "#33333333" })
}

/// A switch of the find widget: what lies under the pointer on it, and the ground, the edge
/// and the ink of one that is on (`inputOption.hoverBackground`, `activeBackground`,
/// `activeBorder`, `activeForeground`).
pub fn find_switch(dark: bool) -> [Hsla; 4] {
    if dark {
        [
            hex("#5a5d5e80"),
            hex("#007fd466"),
            hex("#007acc"),
            hex("#ffffff"),
        ]
    } else {
        [
            hex("#b8b8b850"),
            hex("#0090f133"),
            hex("#007acc"),
            hex("#000000"),
        ]
    }
}

/// The edge of the message beside the cursor (`inputValidation.infoBorder`).
pub fn message_edge() -> Hsla {
    hex("#007acc")
}

/// The ring of what has the keyboard (`focusBorder`).
pub fn focus_edge(dark: bool) -> Hsla {
    hex(if dark { "#007fd4" } else { "#0090f1" })
}
