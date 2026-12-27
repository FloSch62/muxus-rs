//! Monaco's sticky scroll (`contrib/stickyScroll`): the lines that open the blocks around
//! the first line on screen stay at the top of the editor while their block is scrolled
//! through. The blocks come from the file's outline when a language server gives one, and
//! from what folds otherwise.
//!
//! Lines are counted from one here, as Monaco counts them, so that the conditions read as
//! theirs do.

use super::outline::Symbol;

/// The most lines that stick (`stickyScroll.maxLineCount` of the client's editor).
pub const MAX_LINE_COUNT: usize = 5;

/// A block and the blocks inside it (`StickyElement`); the root has no range.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickyElement {
    /// The line that opens the block and the line after its last.
    pub range: Option<(usize, usize)>,
    /// Sorted by where they start.
    pub children: Vec<StickyElement>,
}

fn by_range(a: &StickyElement, b: &StickyElement) -> std::cmp::Ordering {
    let (a, b) = (a.range.unwrap_or_default(), b.range.unwrap_or_default());
    a.0.cmp(&b.0).then(b.1.cmp(&a.1))
}

/// The blocks of an outline (`_stickyModelFromOutlineModel`): a symbol reaches from the line
/// of its name to its last line. A symbol of one line holds nothing, and one that starts on
/// the line of what holds it gives way to its own children.
pub fn model_from_outline(symbols: &[Symbol]) -> StickyElement {
    fn element(symbol: &Symbol, previous_start: usize) -> StickyElement {
        let mut children = Vec::new();
        for child in &symbol.children {
            if child.selection.0.line == child.range.1.line {
                continue;
            }
            if child.selection.0.line != previous_start {
                children.push(element(child, child.selection.0.line));
            } else {
                for inner in &child.children {
                    children.push(element(inner, child.selection.0.line));
                }
            }
        }
        children.sort_by(by_range);
        StickyElement {
            range: Some((symbol.selection.0.line + 1, symbol.range.1.line + 1)),
            children,
        }
    }
    let mut roots: Vec<&Symbol> = symbols.iter().collect();
    roots.sort_by(|a, b| {
        (a.range.0.line)
            .cmp(&b.range.0.line)
            .then(b.range.1.line.cmp(&a.range.1.line))
    });
    StickyElement {
        range: None,
        children: roots
            .into_iter()
            .map(|symbol| element(symbol, symbol.selection.0.line))
            .collect(),
    }
}

/// The blocks of what folds (`_fromFoldingRegions`): each fold as its first line and the
/// last line it hides, counted from zero and sorted by their first lines. A fold is in the
/// nearest fold before it that reaches around it.
pub fn model_from_folds(folds: &[(usize, usize)]) -> StickyElement {
    fn place<'a>(parent: &'a mut StickyElement, path: &[usize]) -> &'a mut StickyElement {
        match path.split_first() {
            None => parent,
            Some((index, rest)) => place(&mut parent.children[*index], rest),
        }
    }
    let mut root = StickyElement::default();
    // The folds around the one last placed: where each is in the tree, and its last line.
    let mut around: Vec<(usize, usize)> = Vec::new();
    for &(start, end) in folds {
        while around
            .last()
            .is_some_and(|(_, last)| start > *last || end > *last)
        {
            around.pop();
        }
        let path: Vec<usize> = around.iter().map(|(index, _)| *index).collect();
        let parent = place(&mut root, &path);
        parent.children.push(StickyElement {
            // Monaco's region is start..=end counted from one; the block ends a line on.
            range: Some((start + 1, end + 2)),
            children: Vec::new(),
        });
        around.push((parent.children.len() - 1, end));
    }
    root
}

/// A line that may stick: the block it opens ends on `end`, and it would stand `top` below
/// the editor's top edge (`StickyLineCandidate`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub start: usize,
    pub end: usize,
    pub top: f32,
    pub height: f32,
}

/// Monaco's `binarySearch` over the start lines, turned into the index of the last child
/// that starts at or before `line` (`updateIndex`).
fn child_index(starts: &[usize], line: usize) -> usize {
    match starts.binary_search(&line) {
        Ok(index) => index,
        Err(0) => 0,
        Err(insert) => insert - 1,
    }
}

/// The lines that may stick while the lines `visible` are on screen
/// (`getCandidateStickyLinesIntersecting`), the outermost block first. A block needs a line
/// between its first and its last, and `line_count` lines are in the text.
pub fn candidates(
    model: &StickyElement,
    visible: (usize, usize),
    line_height: f32,
    line_count: usize,
) -> Vec<Candidate> {
    fn collect(
        visible: (usize, usize),
        element: &StickyElement,
        result: &mut Vec<Candidate>,
        top: f32,
        last_start: Option<usize>,
        line_height: f32,
        line_count: usize,
    ) {
        if element.children.is_empty() {
            return;
        }
        let starts: Vec<usize> = element
            .children
            .iter()
            .filter_map(|child| child.range.map(|(start, _)| start))
            .collect();
        let lower = child_index(&starts, visible.0);
        let upper = child_index(&starts, visible.1);
        let mut last = last_start;
        for child in element.children.iter().take(upper + 1).skip(lower) {
            let Some((start, end)) = child.range else {
                continue;
            };
            if end > start + 1
                && visible.0 <= end + 1
                && start <= visible.1 + 1
                && Some(start) != last
                && start >= 1
                && end <= line_count
            {
                last = Some(start);
                result.push(Candidate {
                    start,
                    end: end - 1,
                    top,
                    height: line_height,
                });
                collect(
                    visible,
                    child,
                    result,
                    top + line_height,
                    Some(start),
                    line_height,
                    line_count,
                );
            }
        }
    }
    let mut result = Vec::new();
    collect(
        visible,
        model,
        &mut result,
        0.,
        None,
        line_height,
        line_count,
    );
    result
}

/// What sticks (`StickyScrollWidgetState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StickyState {
    /// The lines, the outermost first.
    pub lines: Vec<usize>,
    /// The line after each one's block: where Shift+click goes.
    pub end_lines: Vec<usize>,
    /// How far the last line is pushed up by the end of its block (zero or less).
    pub last_line_offset: f32,
}

impl StickyState {
    /// How high the widget is.
    pub fn height(&self, line_height: f32) -> f32 {
        self.lines.len() as f32 * line_height + self.last_line_offset
    }
}

/// The most lines that stick in an editor `height` high: a quarter of what it shows, and
/// never more than the setting allows (`_onDidResize`).
pub fn max_lines(height: f32, line_height: f32) -> usize {
    ((height / line_height * 0.25).round() as usize).min(MAX_LINE_COUNT)
}

/// Which of the candidates stick (`findScrollWidgetState`): a line sticks once its own
/// place is above where it would stand, and until the last line of its block is, which
/// pushes it out. `top_of` and `bottom_of` say where a line is from the editor's top
/// edge as it is scrolled now.
pub fn sticky_state(
    candidates: &[Candidate],
    max_lines: usize,
    top_of: impl Fn(usize) -> f32,
    bottom_of: impl Fn(usize) -> f32,
) -> StickyState {
    let mut state = StickyState::default();
    for candidate in candidates {
        if state.lines.len() == max_lines {
            break;
        }
        let top = candidate.top;
        let bottom = top + candidate.height;
        let line_top = top_of(candidate.start);
        let block_bottom = bottom_of(candidate.end);
        if top > line_top && top <= block_bottom {
            state.lines.push(candidate.start);
            state.end_lines.push(candidate.end + 1);
            if bottom > block_bottom {
                state.last_line_offset = block_bottom - bottom;
            }
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::super::outline::Place;
    use super::*;

    fn element(range: (usize, usize), children: Vec<StickyElement>) -> StickyElement {
        StickyElement {
            range: Some(range),
            children,
        }
    }

    fn root(children: Vec<StickyElement>) -> StickyElement {
        StickyElement {
            range: None,
            children,
        }
    }

    fn found(model: &StickyElement, visible: (usize, usize)) -> Vec<(usize, usize, f32)> {
        candidates(model, visible, 18., 100)
            .into_iter()
            .map(|c| (c.start, c.end, c.top))
            .collect()
    }

    /// What Monaco's `getCandidateStickyLinesIntersectingFromStickyModel` answers for the
    /// same blocks and lines (run under Node).
    #[test]
    fn the_candidates_are_monacos() {
        let nested = root(vec![
            element((2, 9), vec![element((3, 8), vec![element((5, 7), vec![])])]),
            element((11, 14), vec![]),
            element((16, 17), vec![]),
        ]);
        let all = [(2, 8, 0.), (3, 7, 18.), (5, 6, 36.), (11, 13, 0.)];
        assert_eq!(found(&nested, (1, 20)), all);
        assert_eq!(found(&nested, (6, 12)), all);
        assert_eq!(found(&nested, (10, 13)), [(2, 8, 0.), (11, 13, 0.)]);

        let wide = root(vec![element(
            (1, 30),
            vec![
                element((2, 10), vec![]),
                element((2, 12), vec![]),
                element(
                    (12, 20),
                    vec![element((13, 15), vec![]), element((15, 19), vec![])],
                ),
                element((22, 29), vec![]),
            ],
        )]);
        assert_eq!(
            found(&wide, (14, 25)),
            [
                (1, 29, 0.),
                (12, 19, 18.),
                (13, 14, 36.),
                (15, 18, 36.),
                (22, 28, 18.)
            ]
        );
        assert_eq!(found(&wide, (40, 50)), Vec::<(usize, usize, f32)>::new());

        // A block of two lines holds nothing, and a block that starts where the one around
        // it does is passed over.
        let same_start = root(vec![
            element((5, 6), vec![]),
            element(
                (8, 12),
                vec![element((8, 11), vec![]), element((9, 11), vec![])],
            ),
        ]);
        assert_eq!(found(&same_start, (1, 12)), [(8, 11, 0.), (9, 10, 18.)]);
    }

    #[test]
    fn folds_nest_as_they_reach_around_each_other() {
        // Zero-based folds: lines 1..=7 around 2..=6, then 9..=10.
        let model = model_from_folds(&[(1, 7), (2, 6), (9, 10)]);
        assert_eq!(
            model,
            root(vec![
                element((2, 9), vec![element((3, 8), vec![])]),
                element((10, 12), vec![]),
            ])
        );
        // One that ends after the fold it starts in is beside it.
        let model = model_from_folds(&[(1, 4), (3, 6)]);
        assert_eq!(
            model,
            root(vec![element((2, 6), vec![]), element((4, 8), vec![])])
        );
    }

    #[test]
    fn an_outline_gives_the_blocks_of_its_symbols() {
        let symbol = |lines: (usize, usize), children: Vec<Symbol>| Symbol {
            range: (
                Place {
                    line: lines.0,
                    column: 0,
                },
                Place {
                    line: lines.1,
                    column: 1,
                },
            ),
            selection: (
                Place {
                    line: lines.0,
                    column: 0,
                },
                Place {
                    line: lines.0,
                    column: 4,
                },
            ),
            children,
            ..Symbol::default()
        };
        // srpls: `configure` on line 1 to 7, `port` on 2 to 6 with three leaves of one line.
        let outline = [symbol(
            (1, 7),
            vec![symbol(
                (2, 6),
                vec![symbol((3, 3), vec![]), symbol((4, 4), vec![])],
            )],
        )];
        assert_eq!(
            model_from_outline(&outline),
            root(vec![element((2, 8), vec![element((3, 7), vec![])])])
        );
        // A symbol on the line of the one around it gives way to what is inside it.
        let outline = [symbol(
            (1, 9),
            vec![symbol((1, 8), vec![symbol((3, 6), vec![])])],
        )];
        assert_eq!(
            model_from_outline(&outline),
            root(vec![element((2, 10), vec![element((4, 7), vec![])])])
        );
    }

    /// Lines 18 high under a padding of 12, scrolled by `scroll`.
    fn state(candidates: &[Candidate], scroll: f32, max: usize) -> StickyState {
        let top = move |line: usize| 12. + (line as f32 - 1.) * 18. - scroll;
        sticky_state(candidates, max, top, move |line| top(line) + 18.)
    }

    #[test]
    fn a_line_sticks_while_its_block_is_scrolled_through() {
        let model = root(vec![element(
            (2, 9),
            vec![element((3, 8), vec![element((5, 7), vec![])])],
        )]);
        let found = candidates(&model, (1, 30), 18., 100);
        // At the top nothing sticks: line 2 is still below the editor's edge.
        assert_eq!(state(&found, 0., 5), StickyState::default());
        assert_eq!(state(&found, 30., 5), StickyState::default());
        // Once line 2 starts to leave it sticks, and line 3 right under it with it; line 5
        // follows when it reaches the place below them.
        assert_eq!(state(&found, 31., 5).lines, [2, 3]);
        assert_eq!(state(&found, 48., 5).lines, [2, 3]);
        assert_eq!(state(&found, 49., 5).lines, [2, 3, 5]);
        assert_eq!(state(&found, 60., 5).end_lines, [9, 8, 7]);
        assert_eq!(state(&found, 60., 5).last_line_offset, 0.);
        // No more than the editor allows.
        assert_eq!(state(&found, 60., 2).lines, [2, 3]);
        // The end of the innermost block pushes its line out: line 6 ends 48 down, the
        // sticky line would end 54 down.
        let pushed = state(&found, 72., 5);
        assert_eq!(pushed.lines, [2, 3, 5]);
        assert_eq!(pushed.last_line_offset, 48. - 54.);
        assert_eq!(pushed.height(18.), 48.);
        // And once that block is past, the two around it are left, the inner of them
        // pushed out in its turn.
        assert_eq!(state(&found, 85., 5).lines, [2, 3]);
        assert_eq!(state(&found, 85., 5).last_line_offset, 0.);
        assert_eq!(state(&found, 110., 5).lines, [2, 3]);
        assert_eq!(state(&found, 110., 5).last_line_offset, 28. - 36.);
        assert_eq!(state(&found, 125., 5).lines, [2]);
        assert_eq!(state(&found, 157., 5).lines, Vec::<usize>::new());
    }

    #[test]
    fn a_quarter_of_the_editor_at_most() {
        assert_eq!(max_lines(750., 18.), 5);
        assert_eq!(max_lines(200., 18.), 3);
        assert_eq!(max_lines(30., 18.), 0);
    }
}
