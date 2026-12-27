//! Monaco's colors for the widgets the remote editor draws itself (the hover, the suggest
//! widget, sticky scroll, folded lines, snippet stops, the symbol icons) and for the two
//! lighter severities, by the color ids of Monaco's registry. What the editor itself is
//! colored with is `muxus_ui::syntax::MonacoColors`.

use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::Hsla;
use muxus_ui::syntax::MonacoColors;
use muxus_ui::theme::AppTheme;

/// The widgets' colors for one window theme.
#[derive(Clone, Copy, Debug)]
pub struct WidgetColors {
    /// `editorInfo.foreground`: an info's squiggle, its ruler and minimap marks.
    pub info: Hsla,
    /// `editorHint.foreground`: a hint's three dots.
    pub hint: Hsla,
    /// `editorHoverWidget.background`, `.foreground`, `.border`, `.statusBarBackground`.
    pub hover_background: Hsla,
    pub hover_foreground: Hsla,
    pub hover_border: Hsla,
    pub hover_status_bar: Hsla,
    /// `textLink.foreground`: a link in a hover.
    pub link: Hsla,
    /// `textCodeBlock.background`: code in a hover.
    pub code_background: Hsla,
    /// `editorSuggestWidget.background`, `.foreground`, `.border`, the focused row
    /// (`.selectedBackground`, `.selectedForeground`), the letters that match
    /// (`.highlightForeground`, `.focusHighlightForeground`) and
    /// `editorSuggestWidgetStatus.foreground`.
    pub suggest_background: Hsla,
    pub suggest_foreground: Hsla,
    pub suggest_border: Hsla,
    pub suggest_selected_background: Hsla,
    pub suggest_selected_foreground: Hsla,
    pub suggest_highlight: Hsla,
    pub suggest_focus_highlight: Hsla,
    pub suggest_status: Hsla,
    /// `editorStickyScroll.background`, `editorStickyScrollHover.background`,
    /// `editorStickyScroll.shadow`.
    pub sticky_background: Hsla,
    pub sticky_hover: Hsla,
    pub sticky_shadow: Hsla,
    /// `editor.foldBackground` and `editor.foldPlaceholderForeground`.
    pub fold_background: Hsla,
    pub fold_placeholder: Hsla,
    /// `editor.snippetTabstopHighlightBackground` and
    /// `editor.snippetFinalTabstopHighlightBorder`.
    pub snippet_stop: Hsla,
    pub snippet_final_stop: Hsla,
    /// `foreground`: most symbol icons.
    pub symbol: Hsla,
    /// `symbolIcon.classForeground` (also enums and events), `.fieldForeground` (also
    /// interfaces, variables and enum members), `.methodForeground` (also functions and
    /// constructors).
    pub symbol_class: Hsla,
    pub symbol_field: Hsla,
    pub symbol_method: Hsla,
    /// A quick pick's list: `list.hoverBackground`, `descriptionForeground` (the heading
    /// of a group), `pickerGroup.border` (the line over a group), and the letters that
    /// match (`list.highlightForeground`, on the focused row
    /// `quickInputList.focusHighlightForeground`).
    pub list_hover: Hsla,
    pub description: Hsla,
    pub group_border: Hsla,
    pub list_highlight: Hsla,
    pub list_focus_highlight: Hsla,
    /// `editorOverviewRuler.rangeHighlightForeground`: the ruler's mark of what a quick
    /// pick previews.
    pub ruler_range_highlight: Hsla,
}

impl WidgetColors {
    pub fn for_theme(app: &AppTheme) -> Self {
        let dark = app.mode.is_dark();
        let pick = |light: &str, dark_color: &str| hex(if dark { dark_color } else { light });
        let editor = MonacoColors::for_theme(app);
        // `editorWidget.background`, which a window theme of its own sets.
        let widget = editor.quick_input_background;
        // `lighten(…, 0.2)` and `darken(…, 0.05)` of Monaco's `Color`.
        let mut status_bar = widget;
        status_bar.l = if dark {
            status_bar.l * 1.2
        } else {
            status_bar.l * 0.95
        };
        Self {
            info: pick("#0063d3", "#59a4f9"),
            hint: pick("#6c6c6c", "#eeeeeeb3"),
            hover_background: widget,
            hover_foreground: editor.quick_input_foreground,
            hover_border: editor.widget_border,
            hover_status_bar: status_bar,
            link: pick("#006ab1", "#3794ff"),
            code_background: pick("#dcdcdc66", "#0a0a0a66"),
            suggest_background: widget,
            suggest_foreground: editor.foreground,
            suggest_border: editor.widget_border,
            suggest_selected_background: editor.quick_input_focus,
            suggest_selected_foreground: editor.quick_input_focus_ink,
            suggest_highlight: pick("#0066bf", "#2aaaff"),
            suggest_focus_highlight: pick("#bbe7ff", "#2aaaff"),
            suggest_status: alpha(editor.foreground, 0.5),
            sticky_background: editor.background,
            sticky_hover: pick("#f0f0f0", "#2a2d2e"),
            sticky_shadow: pick("#dddddd", "#000000"),
            fold_background: alpha(editor.selection, editor.selection.a * 0.3),
            fold_placeholder: hex("#808080"),
            snippet_stop: pick("#0a326433", "#7c7c7c4d"),
            snippet_final_stop: pick("#0a326480", "#525252"),
            symbol: editor.quick_input_foreground,
            symbol_class: pick("#d67e00", "#ee9d28"),
            symbol_field: pick("#007acc", "#75beff"),
            symbol_method: pick("#652d90", "#b180d7"),
            list_hover: pick("#f0f0f0", "#2a2d2e"),
            description: if dark {
                alpha(editor.quick_input_foreground, 0.7)
            } else {
                hex("#717171")
            },
            group_border: pick("#cccedb", "#3f3f46"),
            list_highlight: pick("#0066bf", "#2aaaff"),
            list_focus_highlight: pick("#bbe7ff", "#2aaaff"),
            ruler_range_highlight: hex("#007acc99"),
        }
    }

    /// The color of a symbol kind's glyph (`symbolIcons.css`), by Monaco's `SymbolKind`.
    pub fn symbol_kind(&self, kind: u8) -> Hsla {
        match kind {
            4 | 9 | 23 => self.symbol_class,
            7 | 10 | 12 | 21 => self.symbol_field,
            5 | 8 | 11 => self.symbol_method,
            _ => self.symbol,
        }
    }
}
