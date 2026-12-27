//! Syntax highlighting for every code editor (the remote editor, the management
//! workbench): gpui-component's tree-sitter grammars with fold ranges. The colors are
//! `muxus_ui::syntax` (Monaco's `vs` and `vs-dark` themes).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::{Rc, Weak};

use muxus_ui::gpui_kit::base::input::{
    EditorState, FoldIconRenderer, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter,
    InputHighlighterFactory, Rope,
};
use muxus_ui::gpui_kit::component::highlighter::{LanguageRegistry, SyntaxHighlighter};
use muxus_ui::gpui_kit::{Context, HighlightStyle, SharedString, Window};
use muxus_ui::gpui_kit::{
    ElementId, InteractiveElement, IntoElement, ParentElement, Styled, div, px,
};

/// Files past this size are shown without syntax colors: they are parsed on
/// the UI thread.
pub const MAX_HIGHLIGHT_BYTES: usize = 256 * 1024;

/// gpui-component's tree-sitter highlighter, parsed in full on every change.
struct TreeSitterHighlighter {
    inner: SyntaxHighlighter,
    /// The document's brackets with their color, found in the syntax tree after each parse.
    brackets: Vec<(usize, BracketColor)>,
    /// `independentColorPoolPerBracketType`: each kind counts its own depth.
    pools: BracketPools,
    /// Where the syntax tree is published after each parse, for the features beside the
    /// editor.
    probe: Option<SharedProbe>,
}

/// What an editor's highlighter shares with the features drawn beside the editor (the remote
/// editor's problem markers and minimap): its syntax tree after the latest parse, itself for
/// token colors, and a version that moves whenever either changes.
#[derive(Default)]
pub struct HighlighterProbe {
    version: u64,
    grammar: SharedString,
    tree: Option<tree_sitter::Tree>,
    highlighter: Weak<RefCell<Box<dyn InputHighlighter>>>,
    /// What folds when a language server says it, in place of what the highlighter finds.
    folds: Option<Vec<(usize, usize)>>,
}

/// One editor's probe.
pub type SharedProbe = Rc<RefCell<HighlighterProbe>>;

impl HighlighterProbe {
    /// Moves whenever the tree or the highlighter changes.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The grammar the tree and colors come from (`""` while there is no highlighter).
    pub fn grammar(&self) -> &SharedString {
        &self.grammar
    }

    /// The syntax tree of the text as it is now, for a tree-sitter grammar.
    pub fn tree(&self) -> Option<&tree_sitter::Tree> {
        self.tree.as_ref()
    }

    /// The blocks a language server says fold, each as its first line and the last line it
    /// hides (Monaco's folding region). While they are set, the editor folds by them and
    /// not by what its highlighter finds, and they follow the lines through every edit
    /// until the server answers anew. `None` gives the folds back to the highlighter.
    pub fn set_folds(&mut self, folds: Option<Vec<(usize, usize)>>) {
        self.folds = folds;
    }

    /// The blocks a language server said fold, where they are now.
    pub fn folds(&self) -> Option<&[(usize, usize)]> {
        self.folds.as_deref()
    }

    /// What folds in `text` now: the language server's blocks, or else what the highlighter
    /// finds. For handing to the editor when the first took the other's place.
    pub fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        if let Some(folds) = self.fold_candidates() {
            return folds;
        }
        self.highlighter
            .upgrade()
            .and_then(|highlighter| Some(highlighter.try_borrow().ok()?.fold_ranges(text)))
            .unwrap_or_default()
    }

    /// The folds as the editor takes them: it hides the lines between a range's two ends.
    fn fold_candidates(&self) -> Option<Vec<FoldRange>> {
        let folds = self.folds.as_ref()?;
        Some(
            folds
                .iter()
                .map(|&(start, end)| FoldRange::new(start, end + 1))
                .collect(),
        )
    }

    /// Follow an edit as Monaco's folding regions do: a region reaches from the end of
    /// its first line to the end of its last, and both ends move with the text.
    fn shift_folds(&mut self, edit: &InputEdit) {
        let Some(folds) = self.folds.as_mut() else {
            return;
        };
        let first = edit.start_position.row;
        let (old_last, new_last) = (edit.old_end_position.row, edit.new_end_position.row);
        if old_last == new_last {
            return;
        }
        let moved = |line: usize| {
            if line < first {
                line
            } else if line >= old_last {
                line - old_last + new_last
            } else {
                new_last
            }
        };
        folds.retain_mut(|(start, end)| {
            (*start, *end) = (moved(*start), moved(*end));
            end > start
        });
    }

    /// The highlighter's style runs over `range`, as the editor paints them; `None` without a
    /// highlighter.
    pub fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Option<Vec<(Range<usize>, HighlightStyle)>> {
        let highlighter = self.highlighter.upgrade()?;
        let highlighter = highlighter.try_borrow().ok()?;
        Some(highlighter.styles(range, resolver))
    }
}

/// A highlighter that tells its probe when it reparses, and lends itself to it.
struct Probed {
    inner: Rc<RefCell<Box<dyn InputHighlighter>>>,
    probe: SharedProbe,
}

impl Probed {
    fn touch(&self) {
        let mut probe = self.probe.borrow_mut();
        probe.version += 1;
    }
}

impl InputHighlighter for Probed {
    fn language(&self) -> SharedString {
        self.inner.borrow().language()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        if let Some(edit) = &edit {
            self.probe.borrow_mut().shift_folds(edit);
        }
        self.inner
            .borrow_mut()
            .update(edit, text, folding, window, cx);
        self.touch();
    }

    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        window: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        for (edit, _) in edits {
            self.probe.borrow_mut().shift_folds(edit);
        }
        self.inner
            .borrow_mut()
            .update_batch(edits, folding, window, cx);
        self.touch();
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        self.inner.borrow().styles(range, resolver)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        if let Some(folds) = self.probe.borrow().fold_candidates() {
            return folds;
        }
        self.inner.borrow().fold_ranges(text)
    }

    fn fold_ranges_for_edit(&self, range: Range<usize>, text: &Rope) -> Vec<FoldRange> {
        // The editor drops the candidates on the edited lines and takes these in their
        // place: all of a language server's are handed back, each where it is now.
        if let Some(folds) = self.probe.borrow().fold_candidates() {
            return folds;
        }
        self.inner.borrow().fold_ranges_for_edit(range, text)
    }
}

/// `highlighter`, reporting to `probe` (which forgets the previous highlighter's tree).
pub fn probe_highlighter(
    highlighter: Box<dyn InputHighlighter>,
    probe: &SharedProbe,
) -> Box<dyn InputHighlighter> {
    let inner = Rc::new(RefCell::new(highlighter));
    {
        let mut state = probe.borrow_mut();
        state.version += 1;
        state.grammar = inner.borrow().language();
        state.tree = None;
        state.folds = None;
        state.highlighter = Rc::downgrade(&inner);
    }
    Box::new(Probed {
        inner,
        probe: probe.clone(),
    })
}

/// Whether the three bracket kinds share one depth (Monaco's default) or each counts its
/// own (`independentColorPoolPerBracketType`, the remote editor's setting).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BracketPools {
    Shared,
    PerKind,
}

/// Monaco's bracket pair colorization: one depth across all three bracket kinds, three
/// colors in turn, and a color of its own for a bracket that closes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BracketColor {
    Depth(usize),
    Unexpected,
}

impl BracketColor {
    pub fn token(self) -> &'static str {
        match self {
            BracketColor::Depth(depth) => match depth % 3 {
                0 => "bracket.depth.1",
                1 => "bracket.depth.2",
                _ => "bracket.depth.3",
            },
            BracketColor::Unexpected => "bracket.unexpected",
        }
    }
}

/// Colors for `brackets` (byte offset and the bracket) in document order, as Monaco pairs
/// them: an opening bracket gets the depth it opens, a closing one the depth of the bracket it
/// closes, a closing one that matches nothing is unexpected (and an unclosed opening one
/// keeps its depth).
pub fn color_brackets(
    brackets: &[(usize, char)],
    pools: BracketPools,
) -> Vec<(usize, BracketColor)> {
    let mut open: Vec<char> = Vec::new();
    // The depth a bracket of `kind` sits at among the brackets still open.
    let depth_of = |open: &[char], kind: char| match pools {
        BracketPools::Shared => open.len(),
        BracketPools::PerKind => open.iter().filter(|&&c| c == kind).count(),
    };
    brackets
        .iter()
        .map(|&(offset, bracket)| {
            let color = match bracket {
                '(' | '[' | '{' => {
                    let depth = depth_of(&open, bracket);
                    open.push(bracket);
                    BracketColor::Depth(depth)
                }
                _ => {
                    let wanted = match bracket {
                        ')' => '(',
                        ']' => '[',
                        _ => '{',
                    };
                    if open.last() == Some(&wanted) {
                        open.pop();
                        BracketColor::Depth(depth_of(&open, wanted))
                    } else {
                        BracketColor::Unexpected
                    }
                }
            };
            (offset, color)
        })
        .collect()
}

/// The bracket tokens of a syntax tree (strings and comments hold none: their brackets are
/// not tokens of their own).
pub(crate) fn tree_brackets(node: tree_sitter::Node, out: &mut Vec<(usize, char)>) {
    if node.child_count() == 0 {
        if !node.is_named() || node.kind().len() == 1 {
            let mut chars = node.kind().chars();
            if let (Some(c @ ('(' | ')' | '[' | ']' | '{' | '}')), None) =
                (chars.next(), chars.next())
            {
                out.push((node.start_byte(), c));
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        tree_brackets(child, out);
    }
}

fn to_tree_sitter(edit: InputEdit) -> tree_sitter::InputEdit {
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: tree_sitter::Point::new(
            edit.start_position.row,
            edit.start_position.column,
        ),
        old_end_position: tree_sitter::Point::new(
            edit.old_end_position.row,
            edit.old_end_position.column,
        ),
        new_end_position: tree_sitter::Point::new(
            edit.new_end_position.row,
            edit.new_end_position.column,
        ),
    }
}

impl InputHighlighter for TreeSitterHighlighter {
    fn language(&self) -> SharedString {
        self.inner.language().clone()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        self.inner.update(edit.map(to_tree_sitter), text, None);
        let mut found = Vec::new();
        if let Some(tree) = self.inner.tree() {
            tree_brackets(tree.root_node(), &mut found);
        }
        self.brackets = color_brackets(&found, self.pools);
        if let Some(probe) = &self.probe {
            probe.borrow_mut().tree = self.inner.tree().cloned();
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut styles = self.inner.styles(range, resolver);
        let first = self
            .brackets
            .partition_point(|(offset, _)| *offset < range.start);
        let colored = self.brackets[first..]
            .iter()
            .take_while(|(offset, _)| *offset < range.end)
            .filter_map(|&(offset, color)| {
                resolver
                    .style(color.token())
                    .map(|style| (offset..offset + 1, style))
            })
            .collect::<Vec<_>>();
        if !colored.is_empty() {
            // The bracket colors take the place of whatever colored the bracket before.
            styles.retain(|(range, _)| {
                !colored
                    .iter()
                    .any(|(bracket, _)| range.start == bracket.start && range.end == bracket.end)
            });
            styles.extend(colored);
            styles.sort_by_key(|(range, _)| (range.start, range.end));
        }
        styles
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        let Some(tree) = self.inner.tree() else {
            return Vec::new();
        };
        let mut ranges = Vec::new();
        collect_folds(tree.root_node(), &mut ranges, true);
        ranges.sort_by_key(|range| range.start_line);
        ranges.dedup_by_key(|range| range.start_line);
        ranges
    }
}

/// Nodes spanning three or more lines fold, as the component's adapter folds.
fn collect_folds(node: tree_sitter::Node, ranges: &mut Vec<FoldRange>, root: bool) {
    let start = node.start_position().row;
    let end = node.end_position().row;
    if !root {
        if end.saturating_sub(start) < 2 {
            return;
        }
        ranges.push(FoldRange::new(start, end));
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        collect_folds(child, ranges, false);
    }
}

/// Folding chevrons as Monaco's `showFoldingControls: 'mouseover'` shows them: a folded
/// range always, an open one only while the pointer is over it (the engine would also keep
/// the cursor line's).
pub fn mouseover_fold_icons(dark: bool) -> FoldIconRenderer {
    mouseover_fold_icons_in(muxus_ui::syntax::MonacoColors::new(dark).line_number)
}

/// [`mouseover_fold_icons`] in the color a window theme gives the line numbers.
pub fn mouseover_fold_icons_in(ink: muxus_ui::gpui_kit::Hsla) -> FoldIconRenderer {
    Rc::new(move |index, folded| {
        let glyph = if folded {
            "ChevronRight"
        } else {
            "KeyboardArrowDown"
        };
        let chevron = div().child(muxus_ui::icon::icon(glyph, 14., ink));
        let chevron = if folded {
            chevron
        } else {
            chevron
                .invisible()
                .group_hover("fold-icon", |s| s.visible())
        };
        div()
            .id(ElementId::NamedInteger("fold-icon".into(), index as u64))
            .group("fold-icon")
            .size(px(14.))
            .child(chevron)
            .into_any_element()
    })
}

/// The highlighter factory the editor states use; `pools` as the editor's
/// `bracketPairColorization` sets them.
pub fn highlighter_factory(pools: BracketPools) -> InputHighlighterFactory {
    tree_sitter_factory(pools, None)
}

/// [`highlighter_factory`] for one editor, reporting each parse to `probe`.
pub fn probed_highlighter_factory(
    pools: BracketPools,
    probe: SharedProbe,
) -> InputHighlighterFactory {
    tree_sitter_factory(pools, Some(probe))
}

fn tree_sitter_factory(pools: BracketPools, probe: Option<SharedProbe>) -> InputHighlighterFactory {
    Rc::new(move |language: &str| {
        if language == "text" || language.is_empty() {
            if let Some(probe) = &probe {
                let mut probe = probe.borrow_mut();
                probe.version += 1;
                probe.grammar = SharedString::default();
                probe.tree = None;
                probe.highlighter = Weak::new();
            }
            return None;
        }
        // Grammars register on first use; a language without one is plain text.
        let registry = LanguageRegistry::singleton();
        let known = registry.language(language).is_some();
        known.then(|| {
            let highlighter = Box::new(TreeSitterHighlighter {
                inner: SyntaxHighlighter::new(language),
                brackets: Vec::new(),
                pools,
                probe: probe.clone(),
            }) as Box<dyn InputHighlighter>;
            match &probe {
                Some(probe) => probe_highlighter(highlighter, probe),
                None => highlighter,
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use muxus_ui::gpui_kit::base::input::Point;

    use super::*;

    /// A language server's folds keep to their lines while the text changes under them, as
    /// Monaco's folding regions do between two answers of a folding provider.
    #[test]
    fn server_folds_follow_the_lines_through_edits() {
        // Rows `first..=old_last` became rows `first..=new_last`.
        let edit = |first: usize, old_last: usize, new_last: usize| InputEdit {
            start_byte: 0,
            old_end_byte: 0,
            new_end_byte: 0,
            start_position: Point::new(first, 0),
            old_end_position: Point::new(old_last, 0),
            new_end_position: Point::new(new_last, 0),
        };
        let after = |folds: &[(usize, usize)], edit: InputEdit| {
            let mut probe = HighlighterProbe::default();
            probe.set_folds(Some(folds.to_vec()));
            probe.shift_folds(&edit);
            probe.folds().unwrap().to_vec()
        };
        let folds = [(1, 8), (2, 4), (6, 7)];
        // Typing in a line moves nothing.
        assert_eq!(after(&folds, edit(3, 3, 3)), folds);
        // A new line above everything, and one inside the first inner block.
        assert_eq!(after(&folds, edit(0, 0, 1)), [(2, 9), (3, 5), (7, 8)]);
        assert_eq!(after(&folds, edit(3, 3, 4)), [(1, 9), (2, 5), (7, 8)]);
        // Lines 3 to 5 joined into one: the block that ended among them ends there, and
        // the ones after move up.
        assert_eq!(after(&folds, edit(3, 5, 3)), [(1, 6), (2, 3), (4, 5)]);
        // A block whose lines are all gone is gone.
        assert_eq!(after(&folds, edit(2, 4, 2)), [(1, 6), (4, 5)]);
        // Without a server's folds there is nothing to follow.
        let mut probe = HighlighterProbe::default();
        probe.shift_folds(&edit(0, 0, 1));
        assert_eq!(probe.folds(), None);
    }

    #[test]
    fn colors_brackets_by_depth_across_kinds() {
        let text = r#"{"a": [1, {"b": (2)}], "c": [ ]}"#;
        let brackets: Vec<(usize, char)> = text
            .char_indices()
            .filter(|(_, c)| "()[]{}".contains(*c))
            .collect();
        let colors: Vec<BracketColor> = color_brackets(&brackets, BracketPools::Shared)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        use BracketColor::Depth;
        assert_eq!(
            colors,
            vec![
                Depth(0), // {
                Depth(1), // [
                Depth(2), // {
                Depth(3), // (
                Depth(3), // )
                Depth(2), // }
                Depth(1), // ]
                Depth(1), // [
                Depth(1), // ]
                Depth(0), // }
            ]
        );
        assert_eq!(BracketColor::Depth(3).token(), "bracket.depth.1");
        // Each kind on its own: `[` inside `{` is the first `[`.
        let per_kind: Vec<BracketColor> = color_brackets(&brackets, BracketPools::PerKind)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
        assert_eq!(
            per_kind,
            vec![
                Depth(0), // {
                Depth(0), // [
                Depth(1), // {
                Depth(0), // (
                Depth(0), // )
                Depth(1), // }
                Depth(0), // ]
                Depth(0), // [
                Depth(0), // ]
                Depth(0), // }
            ]
        );
    }

    #[test]
    fn marks_a_bracket_that_closes_nothing() {
        let colors = color_brackets(
            &[(0, '('), (1, ']'), (2, ')'), (3, '}')],
            BracketPools::Shared,
        );
        assert_eq!(
            colors.iter().map(|(_, c)| *c).collect::<Vec<_>>(),
            vec![
                BracketColor::Depth(0),
                BracketColor::Unexpected,
                BracketColor::Depth(0),
                BracketColor::Unexpected
            ]
        );
    }

    #[test]
    fn finds_brackets_in_the_tree_but_not_in_strings() {
        let mut parser = tree_sitter::Parser::new();
        let registry = LanguageRegistry::singleton();
        let Some(language) = registry
            .language("json")
            .and_then(|config| config.language.clone())
        else {
            return;
        };
        parser.set_language(&language).unwrap();
        let text = r#"{"a": "(not a bracket)", "b": [1]}"#;
        let tree = parser.parse(text, None).unwrap();
        let mut found = Vec::new();
        tree_brackets(tree.root_node(), &mut found);
        let chars: String = found.iter().map(|(_, c)| *c).collect();
        assert_eq!(chars, "{[]}");
    }
}
