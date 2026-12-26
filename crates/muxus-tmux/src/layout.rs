//! How tmux divides a window among its panes (port of `server/src/tmux/layout.ts`).

use std::collections::HashMap;

use muxus_core::tmux::{LayoutDirection, SessionLayout};

/// A tree of boxes, each a pane or a row or column of further boxes, measured in character
/// cells. Neighbours are one cell apart, for the border between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxLayout {
    pub cols: u32,
    pub rows: u32,
    pub content: TmuxLayoutContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxLayoutContent {
    /// tmux's own id of the pane, such as `%7`.
    Pane(String),
    Split {
        split: TmuxSplit,
        children: Vec<TmuxLayout>,
    },
}

/// `Row`: the children sit side by side. `Column`: they are stacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TmuxSplit {
    Row,
    Column,
}

impl TmuxLayout {
    pub fn pane(cols: u32, rows: u32, pane: impl Into<String>) -> Self {
        Self {
            cols,
            rows,
            content: TmuxLayoutContent::Pane(pane.into()),
        }
    }

    pub fn split(cols: u32, rows: u32, split: TmuxSplit, children: Vec<TmuxLayout>) -> Self {
        Self {
            cols,
            rows,
            content: TmuxLayoutContent::Split { split, children },
        }
    }
}

/// Read a layout as tmux writes it. The form it has always had:
/// `eb8b,100x30,0,0{50x30,0,0,0,49x30,51,0,2}`, a checksum, then a box with its size and
/// place and either the number of its pane or its children, side by side in braces or
/// stacked in brackets. And the form since tmux 3.8:
/// `{"V":2,"L":{"t":"h","w":100,"h":30,"c":[{"t":"p","w":50,"h":30,"I":"%0"},…]}}`.
pub fn parse_tmux_layout(text: &str) -> Option<TmuxLayout> {
    let trimmed = muxus_core::js::js_trim(text);
    if trimmed.starts_with('{') {
        return parse_json_layout(trimmed);
    }
    let comma = trimmed.find(',')?;
    let mut reader = Reader {
        text: trimmed.as_bytes(),
        at: comma + 1,
    };
    let layout = reader.read_box(0)?;
    (reader.at == trimmed.len()).then_some(layout)
}

/// Deeper than any window is split; a string nested further is not a layout.
const MAX_DEPTH: usize = 64;

struct Reader<'a> {
    text: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    fn number(&mut self) -> Option<u32> {
        let start = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
        if self.at == start {
            return None;
        }
        std::str::from_utf8(&self.text[start..self.at])
            .ok()?
            .parse()
            .ok()
    }

    fn expect(&mut self, character: u8) -> Option<()> {
        if self.peek() != Some(character) {
            return None;
        }
        self.at += 1;
        Some(())
    }

    fn read_box(&mut self, depth: usize) -> Option<TmuxLayout> {
        if depth > MAX_DEPTH {
            return None;
        }
        let cols = self.number()?;
        self.expect(b'x')?;
        let rows = self.number()?;
        self.expect(b',')?;
        self.number()?;
        self.expect(b',')?;
        self.number()?;
        let next = self.peek();
        if next == Some(b',') {
            self.at += 1;
            return Some(TmuxLayout::pane(cols, rows, format!("%{}", self.number()?)));
        }
        let (split, close) = match next {
            Some(b'{') => (TmuxSplit::Row, b'}'),
            Some(b'[') => (TmuxSplit::Column, b']'),
            _ => return None,
        };
        self.at += 1;
        let mut children = vec![self.read_box(depth + 1)?];
        while self.peek() == Some(b',') {
            self.at += 1;
            children.push(self.read_box(depth + 1)?);
        }
        self.expect(close)?;
        Some(TmuxLayout::split(cols, rows, split, children))
    }
}

/// The JSON form, read by hand: this crate has no JSON reader, and the form is small. A
/// value is an object, an array, a string or a number; nothing else occurs in a layout.
fn parse_json_layout(text: &str) -> Option<TmuxLayout> {
    let mut json = Json {
        text: text.as_bytes(),
        at: 0,
    };
    let value = json.value(0)?;
    json.blank();
    if json.at != text.len() {
        return None;
    }
    let JsonValue::Object(fields) = value else {
        return None;
    };
    json_box(field(&fields, "L")?, 0)
}

#[derive(Debug)]
enum JsonValue {
    Object(Vec<(String, JsonValue)>),
    Array(Vec<JsonValue>),
    Text(String),
    Number(f64),
    Other,
}

fn field<'a>(fields: &'a [(String, JsonValue)], name: &str) -> Option<&'a JsonValue> {
    // As `JSON.parse` has it, the last of several fields of one name counts.
    fields
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

struct Json<'a> {
    text: &'a [u8],
    at: usize,
}

impl Json<'_> {
    fn blank(&mut self) {
        while self
            .text
            .get(self.at)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.at += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.blank();
        if self.text.get(self.at) == Some(&byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        // Twice a layout's depth: every box sits in an object inside an array.
        if depth > 2 * MAX_DEPTH + 8 {
            return None;
        }
        self.blank();
        match *self.text.get(self.at)? {
            b'{' => {
                self.at += 1;
                let mut fields = Vec::new();
                if self.eat(b'}') {
                    return Some(JsonValue::Object(fields));
                }
                loop {
                    self.blank();
                    let key = self.string()?;
                    if !self.eat(b':') {
                        return None;
                    }
                    fields.push((key, self.value(depth + 1)?));
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b'}').then_some(JsonValue::Object(fields));
                }
            }
            b'[' => {
                self.at += 1;
                let mut items = Vec::new();
                if self.eat(b']') {
                    return Some(JsonValue::Array(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if self.eat(b',') {
                        continue;
                    }
                    return self.eat(b']').then_some(JsonValue::Array(items));
                }
            }
            b'"' => self.string().map(JsonValue::Text),
            b'-' | b'0'..=b'9' => {
                let start = self.at;
                while self.text.get(self.at).is_some_and(|byte| {
                    matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                }) {
                    self.at += 1;
                }
                std::str::from_utf8(&self.text[start..self.at])
                    .ok()?
                    .parse()
                    .ok()
                    .map(JsonValue::Number)
            }
            _ => {
                for word in ["true", "false", "null"] {
                    if self.text[self.at..].starts_with(word.as_bytes()) {
                        self.at += word.len();
                        return Some(JsonValue::Other);
                    }
                }
                None
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.text.get(self.at) != Some(&b'"') {
            return None;
        }
        self.at += 1;
        let mut out = Vec::new();
        loop {
            let byte = *self.text.get(self.at)?;
            self.at += 1;
            match byte {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let escaped = *self.text.get(self.at)?;
                    self.at += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' => out.push(escaped),
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0c),
                        b'u' => {
                            let digits = self.text.get(self.at..self.at + 4)?;
                            self.at += 4;
                            let code =
                                u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
                            // A layout's strings are pane ids; half of a pair is not one.
                            let character = char::from_u32(code)?;
                            out.extend_from_slice(character.encode_utf8(&mut [0; 4]).as_bytes());
                        }
                        _ => return None,
                    }
                }
                _ => out.push(byte),
            }
        }
    }
}

fn cells(value: Option<&JsonValue>) -> Option<u32> {
    match value {
        Some(JsonValue::Number(number))
            if number.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(number) =>
        {
            Some(*number as u32)
        }
        _ => None,
    }
}

fn json_box(value: &JsonValue, depth: usize) -> Option<TmuxLayout> {
    if depth > MAX_DEPTH {
        return None;
    }
    let JsonValue::Object(fields) = value else {
        return None;
    };
    let cols = cells(field(fields, "w"))?;
    let rows = cells(field(fields, "h"))?;
    let kind = match field(fields, "t") {
        Some(JsonValue::Text(kind)) => kind.as_str(),
        _ => return None,
    };
    if kind == "p" {
        return match field(fields, "I") {
            Some(JsonValue::Text(id)) if is_pane_id(id) => {
                Some(TmuxLayout::pane(cols, rows, id.clone()))
            }
            _ => None,
        };
    }
    let split = match kind {
        "h" => TmuxSplit::Row,
        "v" => TmuxSplit::Column,
        _ => return None,
    };
    let Some(JsonValue::Array(items)) = field(fields, "c") else {
        return None;
    };
    let children: Vec<TmuxLayout> = items
        .iter()
        .filter_map(|child| json_box(child, depth + 1))
        .collect();
    if children.is_empty() {
        return None;
    }
    Some(TmuxLayout::split(cols, rows, split, children))
}

fn is_pane_id(id: &str) -> bool {
    id.strip_prefix('%')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// A size in character cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cells {
    pub cols: u32,
    pub rows: u32,
}

/// A pane of a layout with the size tmux gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LayoutPane {
    pub pane: String,
    pub cols: u32,
    pub rows: u32,
}

/// The panes of a layout in reading order, each with the size tmux gives it.
pub fn layout_panes(layout: Option<&TmuxLayout>) -> Vec<LayoutPane> {
    fn visit(layout: &TmuxLayout, panes: &mut Vec<LayoutPane>) {
        match &layout.content {
            TmuxLayoutContent::Pane(pane) => panes.push(LayoutPane {
                pane: pane.clone(),
                cols: layout.cols,
                rows: layout.rows,
            }),
            TmuxLayoutContent::Split { children, .. } => {
                for child in children {
                    visit(child, panes);
                }
            }
        }
    }
    let mut panes = Vec::new();
    if let Some(layout) = layout {
        visit(layout, &mut panes);
    }
    panes
}

/// A layout the way Muxus lays panes out: every split has two parts. A row of three is the
/// first beside a row of the other two.
pub fn to_session_layout(
    layout: Option<&TmuxLayout>,
    id: &dyn Fn(&str) -> String,
) -> Option<SessionLayout> {
    let layout = layout?;
    let (split, children) = match &layout.content {
        TmuxLayoutContent::Pane(pane) => {
            return Some(SessionLayout::Terminal { terminal: id(pane) });
        }
        TmuxLayoutContent::Split { split, children } => (*split, children),
    };
    let along = |child: &TmuxLayout| -> f64 {
        f64::from(match split {
            TmuxSplit::Row => child.cols,
            TmuxSplit::Column => child.rows,
        })
    };
    fn nest(
        children: &[TmuxLayout],
        split: TmuxSplit,
        along: &dyn Fn(&TmuxLayout) -> f64,
        id: &dyn Fn(&str) -> String,
    ) -> Option<SessionLayout> {
        let (first, rest) = children.split_first()?;
        let head = to_session_layout(Some(first), id);
        let tail = nest(rest, split, along, id);
        let (Some(head), Some(tail)) = (&head, &tail) else {
            return head.or(tail);
        };
        // The cells of the rest, and the borders between them.
        let others = rest.iter().map(along).sum::<f64>() + rest.len() as f64 - 1.0;
        let ratio = along(first) / f64::max(1.0, along(first) + others);
        Some(SessionLayout::Split {
            direction: match split {
                TmuxSplit::Row => LayoutDirection::Horizontal,
                TmuxSplit::Column => LayoutDirection::Vertical,
            },
            ratio: ratio.clamp(0.05, 0.95),
            first: Box::new(head.clone()),
            second: Box::new(tail.clone()),
        })
    }
    nest(children, split, &along, id)
}

/// A window fitted to the tabs that show its panes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fitted {
    pub cols: u32,
    pub rows: u32,
    pub panes: HashMap<String, Cells>,
}

/// The size a window should have for the tabs that show its panes, and the size each pane
/// then has. Along a split the panes add up, with a cell between neighbours. Across it they
/// are as large as each other, and that is as large as the smallest that was asked for: a
/// pane never gets more than its tab has room for, so nothing of it is beyond the tab's
/// edge, and a tab with more room leaves the rest of it empty. A pane nobody asked a size
/// for keeps its share along the split and follows the others across.
pub fn fit_layout(layout: &TmuxLayout, wanted: &HashMap<String, Cells>) -> Fitted {
    let size = size_for(layout, wanted);
    let mut panes = HashMap::new();
    place(layout, wanted, size.cols, size.rows, &mut panes);
    Fitted {
        cols: cell(size.cols),
        rows: cell(size.rows),
        panes,
    }
}

/// Sizes while they are worked out: a window too small for its borders goes below nothing
/// on the way.
#[derive(Clone, Copy)]
struct Size {
    cols: i64,
    rows: i64,
    asked: bool,
}

fn cell(cells: i64) -> u32 {
    u32::try_from(cells.max(0)).unwrap_or(u32::MAX)
}

fn size_for(layout: &TmuxLayout, wanted: &HashMap<String, Cells>) -> Size {
    let (split, children) = match &layout.content {
        TmuxLayoutContent::Pane(pane) => {
            return match wanted.get(pane) {
                Some(want) => Size {
                    cols: i64::from(want.cols),
                    rows: i64::from(want.rows),
                    asked: true,
                },
                None => Size {
                    cols: i64::from(layout.cols),
                    rows: i64::from(layout.rows),
                    asked: false,
                },
            };
        }
        TmuxLayoutContent::Split { split, children } => (*split, children),
    };
    let sizes: Vec<Size> = children
        .iter()
        .map(|child| size_for(child, wanted))
        .collect();
    let asked = sizes.iter().any(|size| size.asked);
    let sum = |pick: fn(&Size) -> i64| sizes.iter().map(pick).sum::<i64>() + sizes.len() as i64 - 1;
    // Across the split, those that were asked decide; with none, it stays as it is.
    let least = |pick: fn(&Size) -> i64| {
        sizes
            .iter()
            .filter(|size| !asked || size.asked)
            .map(pick)
            .min()
            .unwrap_or(0)
    };
    match split {
        TmuxSplit::Row => Size {
            cols: sum(|size| size.cols),
            rows: least(|size| size.rows),
            asked,
        },
        TmuxSplit::Column => Size {
            cols: least(|size| size.cols),
            rows: sum(|size| size.rows),
            asked,
        },
    }
}

/// Give a box its place in a window of the fitted size, and its panes theirs.
fn place(
    layout: &TmuxLayout,
    wanted: &HashMap<String, Cells>,
    cols: i64,
    rows: i64,
    panes: &mut HashMap<String, Cells>,
) {
    let (split, children) = match &layout.content {
        TmuxLayoutContent::Pane(pane) => {
            panes.insert(
                pane.clone(),
                Cells {
                    cols: cell(cols),
                    rows: cell(rows),
                },
            );
            return;
        }
        TmuxLayoutContent::Split { split, children } => (*split, children),
    };
    let row = split == TmuxSplit::Row;
    let wants: Vec<i64> = children
        .iter()
        .map(|child| {
            let size = size_for(child, wanted);
            if row { size.cols } else { size.rows }
        })
        .collect();
    let shares = divide(
        (if row { cols } else { rows }) - (wants.len() as i64 - 1),
        &wants,
    );
    for (child, share) in children.iter().zip(shares) {
        if row {
            place(child, wanted, share, rows, panes);
        } else {
            place(child, wanted, cols, share, panes);
        }
    }
}

/// Divide cells among boxes that want some each. When there are as many as they want, each
/// gets that; otherwise each gets its share of what there is, a cell at least, and the last
/// takes what rounding left.
fn divide(cells: i64, wants: &[i64]) -> Vec<i64> {
    let total: i64 = wants.iter().sum();
    if total == cells || total <= 0 {
        return wants.to_vec();
    }
    let mut left = cells.max(wants.len() as i64);
    wants
        .iter()
        .enumerate()
        .map(|(index, want)| {
            let others = (wants.len() - 1 - index) as i64;
            if others == 0 {
                return left;
            }
            // `Math.round`: halves go up.
            let rounded = ((cells * want) as f64 / total as f64 + 0.5).floor() as i64;
            let share = rounded.min(left - others).max(1);
            left -= share;
            share
        })
        .collect()
}
