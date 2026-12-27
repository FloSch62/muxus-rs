//! Snippets as Monaco inserts them (`contrib/snippet/browser`): the grammar of a snippet
//! (`snippetParser.ts`), how its whitespace is fitted to the line it lands on and which
//! variables it knows (`snippetSession.ts`, `snippetVariables.ts`), and the stops the keys walk
//! afterwards, kept in place through edits as Monaco's decorations are (`intervalTree.ts`).
//!
//! Offsets are UTF-8 bytes. A transform's pattern is JavaScript's; it is compiled by
//! `fancy_regex`, and one that does not compile makes its `${1/…/…/}` plain text, as an invalid
//! pattern does in Monaco.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ops::Range;
use std::rc::Rc;

/// A piece of a snippet.
#[derive(Clone, Debug)]
pub enum Marker {
    Text(String),
    Placeholder(Placeholder),
    /// The options of `${1|one,two|}`; the first is what is written.
    Choice(Vec<String>),
    Variable(Variable),
}

/// `$1`, `${1}`, `${1:default}`, `${1|a,b|}`, `${1/regex/format/options}`.
#[derive(Clone, Debug)]
pub struct Placeholder {
    /// Whole in a snippet as it is written; a snippet merged into a stop of another gets
    /// fractions (Monaco sorts them right after the stop they went into).
    pub index: f64,
    pub children: Vec<Marker>,
    pub transform: Option<Rc<Transform>>,
}

impl Placeholder {
    fn new(index: f64) -> Self {
        Self {
            index,
            children: Vec::new(),
            transform: None,
        }
    }

    pub fn is_final(&self) -> bool {
        self.index == 0.
    }

    fn choice(&self) -> Option<&Vec<String>> {
        match self.children.as_slice() {
            [Marker::Choice(options)] => Some(options),
            _ => None,
        }
    }
}

/// `$NAME`, `${NAME}`, `${NAME:default}`, `${NAME/regex/format/options}`.
#[derive(Clone, Debug)]
pub struct Variable {
    pub name: String,
    pub children: Vec<Marker>,
    pub transform: Option<Rc<Transform>>,
}

/// `/regex/format/options`.
#[derive(Debug)]
pub struct Transform {
    regex: fancy_regex::Regex,
    global: bool,
    format: Vec<Format>,
}

#[derive(Clone, Debug)]
enum Format {
    Text(String),
    Group {
        index: usize,
        shorthand: Option<String>,
        if_value: Option<String>,
        else_value: Option<String>,
    },
}

/// The runs of letters and digits of a value.
fn words(value: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    for c in value.chars() {
        if c.is_alphabetic() || c.is_ascii_digit() {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

/// A word with its first letter large or small.
fn capital(word: &str, upper: bool) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) if upper => first.to_uppercase().chain(chars).collect(),
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

impl Format {
    /// `FormatString.resolve`.
    fn resolve(&self, value: &str) -> String {
        let Format::Group {
            shorthand,
            if_value,
            else_value,
            ..
        } = self
        else {
            return String::new();
        };
        match shorthand.as_deref() {
            Some("upcase") => value.to_uppercase(),
            Some("downcase") => value.to_lowercase(),
            Some("capitalize") => capital(value, true),
            Some("pascalcase" | "camelcase" | "kebabcase" | "snakecase") if value.is_empty() => {
                String::new()
            }
            Some(case @ ("pascalcase" | "camelcase")) => {
                let words = words(value);
                if words.is_empty() {
                    return value.to_string();
                }
                words
                    .iter()
                    .enumerate()
                    .map(|(at, word)| capital(word, at > 0 || case == "pascalcase"))
                    .collect()
            }
            Some("kebabcase") => kebab_case(value),
            Some("snakecase") => snake_case(value),
            _ => match (value.is_empty(), if_value, else_value) {
                (false, Some(if_value), _) => if_value.clone(),
                (true, _, Some(else_value)) => else_value.clone(),
                _ => value.to_string(),
            },
        }
    }
}

/// `FormatString._toKebabCase`: the words of camel case, of capitals in a row and of
/// digits, in small letters with dashes between.
fn kebab_case(value: &str) -> String {
    if !value
        .chars()
        .any(|c| c.is_alphabetic() || c.is_ascii_digit())
    {
        return value.to_string();
    }
    let cleaned = value.trim().trim_matches('_');
    let pattern = r"\p{Lu}{2,}(?=\p{Lu}\p{Ll}+[0-9]*|[\s_-]|$)|\p{Lu}?\p{Ll}+[0-9]*|\p{Lu}(?=\p{Lu}\p{Ll})|\p{Lu}(?=[\s_-]|$)|[0-9]+";
    let words: Vec<String> = fancy_regex::Regex::new(pattern)
        .map(|regex| {
            regex
                .find_iter(cleaned)
                .filter_map(Result::ok)
                .map(|found| found.as_str().to_lowercase())
                .collect()
        })
        .unwrap_or_default();
    if words.is_empty() {
        return cleaned
            .split(|c: char| c.is_whitespace() || c == '_' || c == '-')
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
            .join("-");
    }
    words.join("-")
}

/// `FormatString._toSnakeCase`.
fn snake_case(value: &str) -> String {
    let mut out = String::new();
    let mut previous: Option<char> = None;
    let mut gap = false;
    for c in value.chars() {
        if c.is_whitespace() || c == '-' {
            gap = true;
            previous = None;
            continue;
        }
        if gap {
            out.push('_');
            gap = false;
        }
        if previous.is_some_and(char::is_lowercase) && c.is_uppercase() {
            out.push('_');
        }
        out.push(c);
        previous = Some(c);
    }
    if gap {
        out.push('_');
    }
    out.to_lowercase()
}

impl Transform {
    /// `Transform.resolve`: the first match (every match with `g`) written by the format; a
    /// value that does not match is written by the format's else branches, if it has any.
    pub fn resolve(&self, value: &str) -> String {
        let mut out = String::new();
        let mut last = 0;
        let mut matched = false;
        for captures in self.regex.captures_iter(value).filter_map(Result::ok) {
            let Some(whole) = captures.get(0) else {
                continue;
            };
            matched = true;
            out.push_str(&value[last..whole.start()]);
            let groups: Vec<&str> = (0..captures.len())
                .map(|at| captures.get(at).map_or("", |group| group.as_str()))
                .collect();
            out.push_str(&self.replace(&groups));
            last = whole.end();
            if !self.global {
                break;
            }
        }
        out.push_str(&value[last..]);
        let has_else = self.format.iter().any(|format| {
            matches!(
                format,
                Format::Group {
                    else_value: Some(_),
                    ..
                }
            )
        });
        if !matched && has_else {
            return self.replace(&[]);
        }
        out
    }

    fn replace(&self, groups: &[&str]) -> String {
        self.format
            .iter()
            .map(|format| match format {
                Format::Text(text) => text.clone(),
                Format::Group { index, .. } => {
                    format.resolve(groups.get(*index).copied().unwrap_or(""))
                }
            })
            .collect()
    }
}

/// What markers write.
fn written(markers: &[Marker], out: &mut String) {
    for marker in markers {
        match marker {
            Marker::Text(text) => out.push_str(text),
            Marker::Placeholder(placeholder) => written(&placeholder.children, out),
            Marker::Choice(options) => out.push_str(options.first().map_or("", String::as_str)),
            Marker::Variable(variable) => written(&variable.children, out),
        }
    }
}

/// `Marker.appendChild`: text after text is one text.
fn append(children: &mut Vec<Marker>, child: Marker) {
    if let (Marker::Text(text), Some(Marker::Text(last))) = (&child, children.last_mut()) {
        last.push_str(text);
    } else {
        children.push(child);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Dollar,
    Colon,
    Comma,
    CurlyOpen,
    CurlyClose,
    Backslash,
    Forwardslash,
    Pipe,
    Int,
    VariableName,
    Format,
    Plus,
    Dash,
    QuestionMark,
    Eof,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: Kind,
    pos: usize,
    len: usize,
}

fn fixed(c: char) -> Option<Kind> {
    Some(match c {
        '$' => Kind::Dollar,
        ':' => Kind::Colon,
        ',' => Kind::Comma,
        '{' => Kind::CurlyOpen,
        '}' => Kind::CurlyClose,
        '\\' => Kind::Backslash,
        '/' => Kind::Forwardslash,
        '|' => Kind::Pipe,
        '+' => Kind::Plus,
        '-' => Kind::Dash,
        '?' => Kind::QuestionMark,
        _ => return None,
    })
}

fn names(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic()
}

/// `Scanner`.
fn scan(value: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = value.char_indices().peekable();
    while let Some((pos, c)) = chars.next() {
        let mut end = pos + c.len_utf8();
        let mut run = |more: &dyn Fn(char) -> bool| {
            while let Some((at, d)) = chars.peek().copied().filter(|(_, d)| more(*d)) {
                end = at + d.len_utf8();
                chars.next();
            }
        };
        let kind = if let Some(kind) = fixed(c) {
            kind
        } else if c.is_ascii_digit() {
            run(&|d| d.is_ascii_digit());
            Kind::Int
        } else if names(c) {
            run(&|d| names(d) || d.is_ascii_digit());
            Kind::VariableName
        } else {
            run(&|d| fixed(d).is_none() && !d.is_ascii_digit() && !names(d));
            Kind::Format
        };
        tokens.push(Token {
            kind,
            pos,
            len: end - pos,
        });
    }
    tokens.push(Token {
        kind: Kind::Eof,
        pos: value.len(),
        len: 0,
    });
    tokens
}

/// `SnippetParser`.
struct Parser<'a> {
    value: &'a str,
    tokens: Vec<Token>,
    at: usize,
}

impl Parser<'_> {
    fn token(&self) -> Token {
        self.tokens[self.at.min(self.tokens.len() - 1)]
    }

    fn advance(&mut self) {
        if self.at < self.tokens.len() - 1 {
            self.at += 1;
        }
    }

    /// The text of the token when it is of the kind (any kind when none is asked for; the
    /// end of the snippet has no text), stepping past it.
    fn accept(&mut self, kind: Option<Kind>) -> Option<String> {
        let token = self.token();
        if kind.is_none_or(|kind| kind == token.kind) {
            let text = self.value[token.pos..token.pos + token.len].to_string();
            self.advance();
            return Some(text);
        }
        None
    }

    fn accepts(&mut self, kind: Kind) -> bool {
        self.accept(Some(kind)).is_some()
    }

    /// `_until`: the raw text up to a token of the kind, escapes resolved.
    fn until(&mut self, kind: Kind) -> Option<String> {
        let start = self.token();
        while self.token().kind != kind {
            match self.token().kind {
                Kind::Eof => return None,
                Kind::Backslash => {
                    self.advance();
                    if !matches!(
                        self.token().kind,
                        Kind::Dollar | Kind::CurlyClose | Kind::Backslash
                    ) {
                        return None;
                    }
                }
                _ => {}
            }
            self.advance();
        }
        let raw = &self.value[start.pos..self.token().pos];
        let mut value = String::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' && matches!(chars.peek(), Some('$' | '}' | '\\')) {
                value.push(chars.next().unwrap_or('\\'));
            } else {
                value.push(c);
            }
        }
        self.advance();
        Some(value)
    }

    fn parse(&mut self, into: &mut Vec<Marker>) -> bool {
        self.escaped(into)
            || self.tabstop_or_variable_name(into)
            || self.complex_placeholder(into)
            || self.complex_variable(into)
            || self.anything(into)
    }

    fn escaped(&mut self, into: &mut Vec<Marker>) -> bool {
        let Some(backslash) = self.accept(Some(Kind::Backslash)) else {
            return false;
        };
        let value = self
            .accept(Some(Kind::Dollar))
            .or_else(|| self.accept(Some(Kind::CurlyClose)))
            .or_else(|| self.accept(Some(Kind::Backslash)))
            .unwrap_or(backslash);
        append(into, Marker::Text(value));
        true
    }

    fn tabstop_or_variable_name(&mut self, into: &mut Vec<Marker>) -> bool {
        let start = self.at;
        if !self.accepts(Kind::Dollar) {
            self.at = start;
            return false;
        }
        let Some(value) = self
            .accept(Some(Kind::VariableName))
            .or_else(|| self.accept(Some(Kind::Int)))
        else {
            self.at = start;
            return false;
        };
        if value.bytes().all(|b| b.is_ascii_digit()) {
            append(into, Marker::Placeholder(Placeholder::new(number(&value))));
        } else {
            append(
                into,
                Marker::Variable(Variable {
                    name: value,
                    children: Vec::new(),
                    transform: None,
                }),
            );
        }
        true
    }

    fn complex_placeholder(&mut self, into: &mut Vec<Marker>) -> bool {
        let start = self.at;
        let index = if self.accepts(Kind::Dollar) && self.accepts(Kind::CurlyOpen) {
            self.accept(Some(Kind::Int))
        } else {
            None
        };
        let Some(index) = index else {
            self.at = start;
            return false;
        };
        let mut placeholder = Placeholder::new(number(&index));
        if self.accepts(Kind::Colon) {
            loop {
                if self.accepts(Kind::CurlyClose) {
                    append(into, Marker::Placeholder(placeholder));
                    return true;
                }
                if self.parse(&mut placeholder.children) {
                    continue;
                }
                // What does not end is text.
                append(into, Marker::Text(format!("${{{index}:")));
                for child in placeholder.children {
                    append(into, child);
                }
                return true;
            }
        } else if placeholder.index > 0. && self.accepts(Kind::Pipe) {
            let mut options = Vec::new();
            loop {
                if self.choice_element(&mut options) {
                    if self.accepts(Kind::Comma) {
                        continue;
                    }
                    if self.accepts(Kind::Pipe) && self.accepts(Kind::CurlyClose) {
                        placeholder.children.push(Marker::Choice(options));
                        append(into, Marker::Placeholder(placeholder));
                        return true;
                    }
                }
                self.at = start;
                return false;
            }
        } else if self.accepts(Kind::Forwardslash) {
            if let Some(transform) = self.transform() {
                placeholder.transform = Some(Rc::new(transform));
                append(into, Marker::Placeholder(placeholder));
                return true;
            }
            self.at = start;
            false
        } else if self.accepts(Kind::CurlyClose) {
            append(into, Marker::Placeholder(placeholder));
            true
        } else {
            self.at = start;
            false
        }
    }

    fn choice_element(&mut self, options: &mut Vec<String>) -> bool {
        let start = self.at;
        let mut value = String::new();
        let mut any = false;
        loop {
            if matches!(self.token().kind, Kind::Comma | Kind::Pipe) {
                break;
            }
            let piece = if let Some(backslash) = self.accept(Some(Kind::Backslash)) {
                self.accept(Some(Kind::Comma))
                    .or_else(|| self.accept(Some(Kind::Pipe)))
                    .or_else(|| self.accept(Some(Kind::Backslash)))
                    .unwrap_or(backslash)
            } else {
                match self.accept(None) {
                    Some(piece) if !piece.is_empty() => piece,
                    _ => {
                        self.at = start;
                        return false;
                    }
                }
            };
            value.push_str(&piece);
            any = true;
        }
        if !any {
            self.at = start;
            return false;
        }
        options.push(value);
        true
    }

    fn complex_variable(&mut self, into: &mut Vec<Marker>) -> bool {
        let start = self.at;
        let name = if self.accepts(Kind::Dollar) && self.accepts(Kind::CurlyOpen) {
            self.accept(Some(Kind::VariableName))
        } else {
            None
        };
        let Some(name) = name else {
            self.at = start;
            return false;
        };
        let mut variable = Variable {
            name,
            children: Vec::new(),
            transform: None,
        };
        if self.accepts(Kind::Colon) {
            loop {
                if self.accepts(Kind::CurlyClose) {
                    append(into, Marker::Variable(variable));
                    return true;
                }
                if self.parse(&mut variable.children) {
                    continue;
                }
                append(into, Marker::Text(format!("${{{}:", variable.name)));
                for child in variable.children {
                    append(into, child);
                }
                return true;
            }
        } else if self.accepts(Kind::Forwardslash) {
            if let Some(transform) = self.transform() {
                variable.transform = Some(Rc::new(transform));
                append(into, Marker::Variable(variable));
                return true;
            }
            self.at = start;
            false
        } else if self.accepts(Kind::CurlyClose) {
            append(into, Marker::Variable(variable));
            true
        } else {
            self.at = start;
            false
        }
    }

    fn transform(&mut self) -> Option<Transform> {
        let mut regex = String::new();
        loop {
            if self.accepts(Kind::Forwardslash) {
                break;
            }
            if let Some(backslash) = self.accept(Some(Kind::Backslash)) {
                regex.push_str(&self.accept(Some(Kind::Forwardslash)).unwrap_or(backslash));
                continue;
            }
            if self.token().kind == Kind::Eof {
                return None;
            }
            regex.push_str(&self.accept(None)?);
        }
        let mut format = Vec::new();
        loop {
            if self.accepts(Kind::Forwardslash) {
                break;
            }
            if let Some(backslash) = self.accept(Some(Kind::Backslash)) {
                let escaped = self
                    .accept(Some(Kind::Backslash))
                    .or_else(|| self.accept(Some(Kind::Forwardslash)))
                    .unwrap_or(backslash);
                push_format_text(&mut format, escaped);
                continue;
            }
            if self.format_string(&mut format) {
                continue;
            }
            if self.token().kind == Kind::Eof {
                return None;
            }
            let text = self.accept(None)?;
            push_format_text(&mut format, text);
        }
        let mut options = String::new();
        loop {
            if self.accepts(Kind::CurlyClose) {
                break;
            }
            if self.token().kind == Kind::Eof {
                return None;
            }
            options.push_str(&self.accept(None)?);
        }
        // JavaScript's flags; one it does not know makes the pattern invalid.
        let mut flags = String::new();
        let mut global = false;
        for flag in options.chars() {
            match flag {
                'g' => global = true,
                'i' | 'm' | 's' => flags.push(flag),
                'u' | 'y' | 'd' | 'v' => {}
                _ => return None,
            }
        }
        let pattern = if flags.is_empty() {
            regex
        } else {
            format!("(?{flags}){regex}")
        };
        let regex = fancy_regex::Regex::new(&pattern).ok()?;
        Some(Transform {
            regex,
            global,
            format,
        })
    }

    fn format_string(&mut self, into: &mut Vec<Format>) -> bool {
        let start = self.at;
        if !self.accepts(Kind::Dollar) {
            return false;
        }
        let complex = self.accepts(Kind::CurlyOpen);
        let Some(index) = self.accept(Some(Kind::Int)) else {
            self.at = start;
            return false;
        };
        let index = index.parse::<usize>().unwrap_or(usize::MAX);
        let group =
            |shorthand: Option<String>, if_value: Option<String>, else_value| Format::Group {
                index,
                shorthand,
                if_value,
                else_value,
            };
        if !complex || self.accepts(Kind::CurlyClose) {
            into.push(group(None, None, None));
            return true;
        }
        if !self.accepts(Kind::Colon) {
            self.at = start;
            return false;
        }
        // An empty if or else is no value, as an empty string is none in JavaScript.
        let filled = |value: Option<String>| value.filter(|value| !value.is_empty());
        if self.accepts(Kind::Forwardslash) {
            let shorthand = self.accept(Some(Kind::VariableName));
            if let Some(shorthand) = shorthand
                && self.accepts(Kind::CurlyClose)
            {
                into.push(group(Some(shorthand), None, None));
                return true;
            }
        } else if self.accepts(Kind::Plus) {
            if let Some(if_value) = filled(self.until(Kind::CurlyClose)) {
                into.push(group(None, Some(if_value), None));
                return true;
            }
        } else if self.accepts(Kind::Dash) {
            if let Some(else_value) = filled(self.until(Kind::CurlyClose)) {
                into.push(group(None, None, Some(else_value)));
                return true;
            }
        } else if self.accepts(Kind::QuestionMark) {
            if let Some(if_value) = filled(self.until(Kind::Colon))
                && let Some(else_value) = filled(self.until(Kind::CurlyClose))
            {
                into.push(group(None, Some(if_value), Some(else_value)));
                return true;
            }
        } else if let Some(else_value) = filled(self.until(Kind::CurlyClose)) {
            into.push(group(None, None, Some(else_value)));
            return true;
        }
        self.at = start;
        false
    }

    fn anything(&mut self, into: &mut Vec<Marker>) -> bool {
        let token = self.token();
        if token.kind == Kind::Eof {
            return false;
        }
        let text = self.value[token.pos..token.pos + token.len].to_string();
        append(into, Marker::Text(text));
        self.advance();
        true
    }
}

fn push_format_text(format: &mut Vec<Format>, text: String) {
    if let Some(Format::Text(last)) = format.last_mut() {
        last.push_str(&text);
    } else {
        format.push(Format::Text(text));
    }
}

/// `Number(value)` of digits.
fn number(digits: &str) -> f64 {
    digits.parse().unwrap_or(f64::INFINITY)
}

/// `SnippetParser.escape`: text that a snippet writes as it is.
pub fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '$' | '}' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A parsed snippet.
#[derive(Clone, Debug, Default)]
pub struct Snippet {
    pub children: Vec<Marker>,
}

/// One stop of a snippet: where it is, and what it is.
#[derive(Clone, Debug)]
pub struct Stop {
    pub index: f64,
    /// Bytes: from the start of the snippet's text, or of the file once it is in one.
    pub range: Range<usize>,
    /// The stops around this one, by their place among the snippet's stops.
    pub parents: Vec<usize>,
    pub choice: Option<Vec<String>>,
    pub transform: Option<Rc<Transform>>,
    /// The stop wrote text of its own.
    pub filled: bool,
}

impl Stop {
    pub fn is_final(&self) -> bool {
        self.index == 0.
    }
}

type Defaults = BTreeMap<u64, Option<Vec<Marker>>>;

impl Snippet {
    /// `SnippetParser.parse`: the snippet of a template. With `insert_final` a snippet that
    /// has stops but no `$0` gets one at its end; `enforce_final` gives every snippet one.
    pub fn parse(template: &str, insert_final: bool, enforce_final: bool) -> Self {
        let mut parser = Parser {
            value: template,
            tokens: scan(template),
            at: 0,
        };
        let mut children = Vec::new();
        while parser.parse(&mut children) {}
        let mut snippet = Self { children };
        snippet.fill_defaults();
        let stops = snippet.stops();
        if (enforce_final || (insert_final && !stops.is_empty()))
            && !stops.iter().any(Stop::is_final)
        {
            snippet
                .children
                .push(Marker::Placeholder(Placeholder::new(0.)));
        }
        snippet
    }

    /// The first stop of an index that has a value gives it to the others of that index.
    fn fill_defaults(&mut self) {
        fn collect(markers: &[Marker], defaults: &mut Defaults) {
            for marker in markers {
                match marker {
                    Marker::Placeholder(placeholder) => {
                        let key = placeholder.index.to_bits();
                        if placeholder.is_final() {
                            defaults.insert(key, None);
                        } else if !defaults.contains_key(&key) && !placeholder.children.is_empty() {
                            defaults.insert(key, Some(placeholder.children.clone()));
                        }
                        collect(&placeholder.children, defaults);
                    }
                    Marker::Variable(variable) => collect(&variable.children, defaults),
                    Marker::Text(_) | Marker::Choice(_) => {}
                }
            }
        }
        fn filled(
            placeholder: &Placeholder,
            defaults: &Defaults,
            stack: &mut HashSet<u64>,
        ) -> Option<Placeholder> {
            let values = defaults.get(&placeholder.index.to_bits())?.as_ref()?;
            let mut clone = Placeholder::new(placeholder.index);
            clone.transform = placeholder.transform.clone();
            for child in values {
                let mut child = child.clone();
                if let Marker::Placeholder(inner) = &child {
                    let key = inner.index.to_bits();
                    if defaults.contains_key(&key) && !stack.contains(&key) {
                        stack.insert(key);
                        if let Some(inner) = filled(inner, defaults, stack) {
                            child = Marker::Placeholder(inner);
                        }
                        stack.remove(&key);
                    }
                }
                append(&mut clone.children, child);
            }
            Some(clone)
        }
        fn fill(markers: &mut [Marker], defaults: &Defaults, seen: &mut HashSet<u64>) {
            for marker in markers {
                match marker {
                    Marker::Placeholder(placeholder) => {
                        let key = placeholder.index.to_bits();
                        let first = !placeholder.is_final()
                            && !placeholder.children.is_empty()
                            && seen.insert(key);
                        if !first
                            && !placeholder.is_final()
                            && let Some(clone) = filled(placeholder, defaults, &mut HashSet::new())
                        {
                            *placeholder = clone;
                            continue;
                        }
                        fill(&mut placeholder.children, defaults, seen);
                    }
                    Marker::Variable(variable) => fill(&mut variable.children, defaults, seen),
                    Marker::Text(_) | Marker::Choice(_) => {}
                }
            }
        }
        let mut defaults = Defaults::new();
        collect(&self.children, &mut defaults);
        fill(&mut self.children, &defaults, &mut HashSet::new());
    }

    /// What the snippet writes.
    pub fn text(&self) -> String {
        let mut out = String::new();
        written(&self.children, &mut out);
        out
    }

    /// The stops in the order they are written.
    pub fn stops(&self) -> Vec<Stop> {
        fn walk(markers: &[Marker], at: &mut usize, parents: &[usize], stops: &mut Vec<Stop>) {
            for marker in markers {
                match marker {
                    Marker::Text(text) => *at += text.len(),
                    Marker::Choice(options) => *at += options.first().map_or(0, String::len),
                    Marker::Variable(variable) => walk(&variable.children, at, parents, stops),
                    Marker::Placeholder(placeholder) => {
                        let own = stops.len();
                        let start = *at;
                        stops.push(Stop {
                            index: placeholder.index,
                            range: start..start,
                            parents: parents.to_vec(),
                            choice: placeholder.choice().cloned(),
                            transform: placeholder.transform.clone(),
                            filled: false,
                        });
                        let mut inner = vec![own];
                        inner.extend_from_slice(parents);
                        walk(&placeholder.children, at, &inner, stops);
                        stops[own].range = start..*at;
                        stops[own].filled = *at > start;
                    }
                }
            }
        }
        let mut stops = Vec::new();
        walk(&self.children, &mut 0, &[], &mut stops);
        stops
    }

    /// A snippet that is no more than text with the cursor after it: no stop, or only the
    /// last one at its very end (`OneSnippet.isTrivialSnippet`).
    pub fn is_trivial(&self) -> bool {
        let stops = self.stops();
        match stops.as_slice() {
            [] => true,
            [only] => {
                only.is_final()
                    && only.range.is_empty()
                    && only.range.start == self.text().len()
                    && matches!(self.children.last(), Some(Marker::Placeholder(_)))
            }
            _ => false,
        }
    }

    /// `SnippetSession.adjustWhitespace`: the lines after the first get the whitespace the
    /// line they land on begins with (`leading`), and all of it is written as the file
    /// indents. Text inside a choice is left alone. Without `adjust` (a completion that
    /// keeps its whitespace) only the line ends are made the file's.
    pub fn adjust_whitespace(&mut self, leading: &str, indent: Indent, adjust: bool) {
        fn walk(
            markers: &mut [Marker],
            at: &mut usize,
            last: &mut Option<char>,
            leading: &str,
            indent: Option<Indent>,
        ) {
            for marker in markers {
                match marker {
                    Marker::Text(text) => {
                        let mut lines: Vec<String> = split_lines(text);
                        if let Some(indent) = indent {
                            if *at == 0 {
                                lines[0] = indent.normalize(&lines[0]);
                            } else if matches!(last, Some('\n' | '\r')) {
                                lines[0] = indent.normalize(&format!("{leading}{}", lines[0]));
                            }
                            for line in lines.iter_mut().skip(1) {
                                *line = indent.normalize(&format!("{leading}{line}"));
                            }
                        }
                        *text = lines.join("\n");
                        *at += text.len();
                        if let Some(c) = text.chars().last() {
                            *last = Some(c);
                        }
                    }
                    Marker::Choice(options) => {
                        if let Some(first) = options.first() {
                            *at += first.len();
                            if let Some(c) = first.chars().last() {
                                *last = Some(c);
                            }
                        }
                    }
                    Marker::Placeholder(placeholder) => {
                        walk(&mut placeholder.children, at, last, leading, indent);
                    }
                    Marker::Variable(variable) => {
                        walk(&mut variable.children, at, last, leading, indent);
                    }
                }
            }
        }
        let indent = adjust.then_some(indent);
        walk(&mut self.children, &mut 0, &mut None, leading, indent);
    }

    /// `TextmateSnippet.resolveVariables`: a variable that has a value writes it (through
    /// its transform); one that has none keeps its default.
    pub fn resolve_variables(&mut self, variables: &Variables) {
        fn walk(markers: &mut [Marker], variables: &Variables, before: &mut String) {
            for marker in markers {
                match marker {
                    Marker::Text(text) => {
                        let last = split_lines(text).pop().unwrap_or_default();
                        *before = leading_whitespace(&last).to_string();
                    }
                    Marker::Choice(_) => {}
                    Marker::Placeholder(placeholder) => {
                        walk(&mut placeholder.children, variables, before);
                    }
                    Marker::Variable(variable) => {
                        let mut value = variables.resolve(&variable.name, before);
                        if let Some(transform) = &variable.transform {
                            value = Some(transform.resolve(value.as_deref().unwrap_or("")));
                        }
                        match value {
                            Some(value) => variable.children = vec![Marker::Text(value)],
                            None => walk(&mut variable.children, variables, before),
                        }
                    }
                }
            }
        }
        let mut before = variables.line_leading.clone();
        walk(&mut self.children, variables, &mut before);
    }
}

fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut line));
            }
            '\n' => lines.push(std::mem::take(&mut line)),
            c => line.push(c),
        }
    }
    lines.push(line);
    lines
}

/// The blanks and tabs a line begins with.
pub fn leading_whitespace(line: &str) -> &str {
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

/// How a file indents: the width of a step, and whether it is written in blanks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub size: usize,
    pub insert_spaces: bool,
}

impl Indent {
    /// `normalizeIndentation` (`core/misc/indentation.ts`): the whitespace a line begins
    /// with, written as the file indents.
    pub fn normalize(self, line: &str) -> String {
        let size = self.size.max(1);
        let first = line
            .find(|c: char| c != ' ' && c != '\t')
            .unwrap_or(line.len());
        let mut columns = 0;
        for c in line[..first].chars() {
            if c == '\t' {
                columns = columns + size - columns % size;
            } else {
                columns += 1;
            }
        }
        let mut out = String::new();
        if !self.insert_spaces {
            out.push_str(&"\t".repeat(columns / size));
            columns %= size;
        }
        out.push_str(&" ".repeat(columns));
        out.push_str(&line[first..]);
        out
    }
}

/// What a snippet's variables stand for where it is inserted (`snippetVariables.ts`).
#[derive(Clone, Debug, Default)]
pub struct Variables {
    /// The selected text, and whether it runs over lines.
    pub selected: Option<String>,
    pub selected_multiline: bool,
    /// The whitespace the line of the selection's start begins with, up to the selection.
    pub line_leading: String,
    pub current_line: String,
    pub current_word: Option<String>,
    /// Zero-based.
    pub line: usize,
    /// The cursor's place among the cursors.
    pub cursor: usize,
    /// The file's path, with slashes.
    pub path: String,
    pub clipboard: Option<String>,
    pub line_comment: Option<String>,
    pub block_comment: Option<(String, String)>,
    pub now: Option<Clock>,
    /// A number below one, as `Math.random()` gives.
    pub random: Option<f64>,
}

/// Local time.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    pub year: i32,
    /// 1 to 12.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millisecond: u32,
    /// 0 is Sunday.
    pub weekday: u32,
    pub unix_milliseconds: i64,
    /// East of UTC.
    pub offset_minutes: i32,
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

impl Variables {
    /// The value of a variable; none for one this place has no value for, which keeps its
    /// default. `before` is the whitespace of the snippet's line the variable is on.
    fn resolve(&self, name: &str, before: &str) -> Option<String> {
        let file = self.path.rsplit('/').next().unwrap_or("");
        let directory = self
            .path
            .rsplit_once('/')
            .map_or("", |(directory, _)| directory);
        match name {
            "SELECTION" | "TM_SELECTED_TEXT" => {
                let value = self.selected.clone().filter(|value| !value.is_empty())?;
                if !self.selected_multiline {
                    return Some(value);
                }
                // The lines after the first move with the variable.
                let common = before
                    .bytes()
                    .zip(self.line_leading.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                let extra = &before[common..];
                let mut out = String::new();
                for (at, line) in value.split_inclusive('\n').enumerate() {
                    if at > 0 {
                        out.push_str(extra);
                    }
                    out.push_str(line);
                }
                Some(out)
            }
            "TM_CURRENT_LINE" => Some(self.current_line.clone()),
            "TM_CURRENT_WORD" => self.current_word.clone().filter(|word| !word.is_empty()),
            "TM_LINE_INDEX" => Some(self.line.to_string()),
            "TM_LINE_NUMBER" => Some((self.line + 1).to_string()),
            "CURSOR_INDEX" => Some(self.cursor.to_string()),
            "CURSOR_NUMBER" => Some((self.cursor + 1).to_string()),
            "TM_FILENAME" => Some(file.to_string()),
            "TM_FILENAME_BASE" => Some(match file.rfind('.') {
                Some(dot) if dot > 0 => file[..dot].to_string(),
                _ => file.to_string(),
            }),
            "TM_DIRECTORY" => Some(directory.to_string()),
            "TM_DIRECTORY_BASE" => Some(directory.rsplit('/').next().unwrap_or("").to_string()),
            "TM_FILEPATH" | "RELATIVE_FILEPATH" => Some(self.path.clone()),
            "CLIPBOARD" => self.clipboard.clone().filter(|text| !text.is_empty()),
            "LINE_COMMENT" => self.line_comment.clone(),
            "BLOCK_COMMENT_START" => self.block_comment.clone().map(|(start, _)| start),
            "BLOCK_COMMENT_END" => self.block_comment.clone().map(|(_, end)| end),
            "RANDOM" => self.random.map(|random| {
                let digits = format!("{random}");
                digits[digits.len().saturating_sub(6)..].to_string()
            }),
            "RANDOM_HEX" => self
                .random
                .map(|random| format!("{:06x}", (random * 16_777_216.) as u32 & 0xff_ffff)),
            "UUID" => self.random.map(|random| {
                // A version 4 identifier from the one number: its bits, mixed.
                let mut state = random.to_bits() | 1;
                let mut next = || {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state
                };
                let (a, b) = (next(), next());
                format!(
                    "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
                    (a >> 32) as u32,
                    (a >> 16) as u16,
                    a as u16 & 0x0fff,
                    (b >> 48) as u16 & 0x3fff | 0x8000,
                    b & 0xffff_ffff_ffff
                )
            }),
            _ => {
                let now = self.now?;
                Some(match name {
                    "CURRENT_YEAR" => now.year.to_string(),
                    "CURRENT_YEAR_SHORT" => format!("{:02}", now.year.rem_euclid(100)),
                    "CURRENT_MONTH" => format!("{:02}", now.month),
                    "CURRENT_DATE" => format!("{:02}", now.day),
                    "CURRENT_HOUR" => format!("{:02}", now.hour),
                    "CURRENT_MINUTE" => format!("{:02}", now.minute),
                    "CURRENT_SECOND" => format!("{:02}", now.second),
                    "CURRENT_MILLISECOND" => format!("{:03}", now.millisecond),
                    "CURRENT_DAY_NAME" => DAYS[now.weekday as usize % 7].to_string(),
                    "CURRENT_DAY_NAME_SHORT" => DAYS[now.weekday as usize % 7][..3].to_string(),
                    "CURRENT_MONTH_NAME" => MONTHS[(now.month as usize + 11) % 12].to_string(),
                    "CURRENT_MONTH_NAME_SHORT" => {
                        MONTHS[(now.month as usize + 11) % 12][..3].to_string()
                    }
                    "CURRENT_SECONDS_UNIX" => now.unix_milliseconds.div_euclid(1000).to_string(),
                    "CURRENT_MILLISECONDS_UNIX" => now.unix_milliseconds.to_string(),
                    "CURRENT_TIMEZONE_OFFSET" => {
                        let minutes = now.offset_minutes.abs();
                        format!(
                            "{}{:02}:{:02}",
                            if now.offset_minutes < 0 { '-' } else { '+' },
                            minutes / 60,
                            minutes % 60
                        )
                    }
                    _ => return None,
                })
            }
        }
    }
}

/// `nodeAcceptEdit` (`model/intervalTree.ts`): where a tracked range is after the text from
/// `start` to `end` became `inserted` bytes. A range that `grows` takes in what is typed at
/// its edges (`AlwaysGrowsWhenTypingAtEdges`); one that does not leaves it outside
/// (`NeverGrowsWhenTypingAtEdges`).
pub fn accept_edit(
    range: &mut Range<usize>,
    grows: bool,
    start: usize,
    end: usize,
    inserted: usize,
) {
    const DEFINED: u8 = 0;
    const STAY: u8 = 2;
    let (start_sticks, end_sticks) = (grows, !grows);
    let deleting = end - start;
    let common = deleting.min(inserted);
    let (node_start, node_end) = (range.start, range.end);
    let before = |marker: usize, sticks: bool, check: usize, semantics: u8| match marker.cmp(&check)
    {
        Ordering::Less => true,
        Ordering::Greater => false,
        Ordering::Equal => semantics == STAY || (semantics == DEFINED && sticks),
    };
    let semantics = if deleting > 0 { STAY } else { DEFINED };
    let mut start_done = before(node_start, start_sticks, start, semantics);
    let mut end_done = before(node_end, end_sticks, start, semantics);
    if common > 0 {
        let semantics = if deleting > inserted { STAY } else { DEFINED };
        start_done = start_done || before(node_start, start_sticks, start + common, semantics);
        end_done = end_done || before(node_end, end_sticks, start + common, semantics);
    }
    if !start_done && before(node_start, start_sticks, end, DEFINED) {
        range.start = start + inserted;
        start_done = true;
    }
    if !end_done && before(node_end, end_sticks, end, DEFINED) {
        range.end = start + inserted;
        end_done = true;
    }
    let moved = |at: usize| (at + inserted).saturating_sub(deleting);
    if !start_done {
        range.start = moved(node_start);
    }
    if !end_done {
        range.end = moved(node_end);
    }
    if range.start > range.end {
        range.end = range.start;
    }
}

/// `Placeholder.compareByIndex`: by number, the last stop (`$0`) after all others.
fn compare_by_index(a: &Stop, b: &Stop) -> Ordering {
    if a.index == b.index {
        Ordering::Equal
    } else if a.is_final() {
        Ordering::Greater
    } else if b.is_final() {
        Ordering::Less
    } else {
        a.index.partial_cmp(&b.index).unwrap_or(Ordering::Equal)
    }
}

/// The stops of one number together, in the order the keys walk them.
fn grouped(stops: &[Stop]) -> Vec<Vec<usize>> {
    let mut order: Vec<usize> = (0..stops.len()).collect();
    order.sort_by(|a, b| compare_by_index(&stops[*a], &stops[*b]));
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for at in order {
        match groups.last_mut() {
            Some(group) if stops[group[0]].index == stops[at].index => group.push(at),
            _ => groups.push(vec![at]),
        }
    }
    groups
}

/// One snippet in the file (`OneSnippet`): its stops where they are now, and the ones the
/// cursor is on.
#[derive(Clone, Debug)]
pub struct OneSnippet {
    stops: Vec<Stop>,
    groups: Vec<Vec<usize>>,
    /// The group the cursor is on; none before the first step.
    at: Option<usize>,
    /// The stops that grow with what is typed at their edges: those of the group and the
    /// ones around them.
    active: HashSet<usize>,
    /// The whitespace of the line the snippet went onto.
    leading: String,
    nesting: f64,
    trivial: bool,
}

impl OneSnippet {
    /// A snippet whose text was written at `offset`.
    pub fn new(snippet: &Snippet, offset: usize, leading: impl Into<String>) -> Self {
        let mut stops = snippet.stops();
        for stop in &mut stops {
            stop.range = stop.range.start + offset..stop.range.end + offset;
        }
        Self {
            groups: grouped(&stops),
            stops,
            at: None,
            active: HashSet::new(),
            leading: leading.into(),
            nesting: 1.,
            trivial: snippet.is_trivial(),
        }
    }

    pub fn has_placeholder(&self) -> bool {
        !self.stops.is_empty()
    }

    pub fn is_trivial(&self) -> bool {
        self.trivial
    }

    pub fn is_at_first(&self) -> bool {
        self.at.is_none_or(|at| at == 0) || self.groups.is_empty()
    }

    pub fn is_at_last(&self) -> bool {
        self.at.map_or(-1, |at| at as isize) == self.groups.len() as isize - 1
    }

    /// The stops of the group the cursor is on that have a transform, with the range each
    /// is to be rewritten in: the caller writes `Transform::resolve` of the text there
    /// (later lines with `leading` before them) before it steps on.
    pub fn transforms(&self) -> Vec<(Range<usize>, Rc<Transform>)> {
        let Some(at) = self.at else {
            return Vec::new();
        };
        self.groups[at]
            .iter()
            .filter_map(|stop| {
                let stop = &self.stops[*stop];
                Some((stop.range.clone(), stop.transform.clone()?))
            })
            .collect()
    }

    pub fn leading(&self) -> &str {
        &self.leading
    }

    /// `OneSnippet.move`: on to the next group (`Some(true)`), back to the one before
    /// (`Some(false)`) or again on this one (`None`); the ranges to select. A group whose
    /// stops were emptied by the typing is passed over.
    pub fn step(&mut self, forward: Option<bool>) -> Vec<Range<usize>> {
        if self.groups.is_empty() {
            return Vec::new();
        }
        let mut could_skip = false;
        match (forward, self.at) {
            (Some(true), None) => {
                self.at = Some(0);
                could_skip = true;
            }
            (Some(true), Some(at)) if at + 1 < self.groups.len() => {
                self.at = Some(at + 1);
                could_skip = true;
            }
            (Some(false), Some(at)) if at > 0 => {
                self.at = Some(at - 1);
                could_skip = true;
            }
            _ => {}
        }
        let Some(at) = self.at else {
            return Vec::new();
        };
        self.active.clear();
        let mut selections = Vec::new();
        for stop in &self.groups[at] {
            could_skip = could_skip && self.collapsed(*stop);
            selections.push(self.stops[*stop].range.clone());
            self.active.insert(*stop);
            self.active
                .extend(self.stops[*stop].parents.iter().copied());
        }
        if could_skip {
            return self.step(forward);
        }
        selections
    }

    /// `_hasPlaceholderBeenCollapsed`: the stop, or one around it, wrote text that is gone.
    fn collapsed(&self, stop: usize) -> bool {
        std::iter::once(stop)
            .chain(self.stops[stop].parents.iter().copied())
            .any(|stop| self.stops[stop].range.is_empty() && self.stops[stop].filled)
    }

    /// An edit of the file: the text from `start` to `end` became `inserted` bytes.
    pub fn apply_edit(&mut self, start: usize, end: usize, inserted: usize) {
        for (at, stop) in self.stops.iter_mut().enumerate() {
            let grows = self.active.contains(&at) && !stop.is_final();
            accept_edit(&mut stop.range, grows, start, end, inserted);
        }
    }

    /// `computePossibleSelections`: the ranges of each group but the last stop's.
    fn possible_selections(&self) -> Vec<(u64, Vec<Range<usize>>)> {
        self.groups
            .iter()
            .filter(|group| !self.stops[group[0]].is_final())
            .map(|group| {
                (
                    self.stops[group[0]].index.to_bits(),
                    group
                        .iter()
                        .map(|stop| self.stops[*stop].range.clone())
                        .collect(),
                )
            })
            .collect()
    }

    /// The options of the stop the cursor is on, with its range.
    pub fn active_choice(&self) -> Option<(Range<usize>, Vec<String>)> {
        let stop = &self.stops[*self.groups.get(self.at?)?.first()?];
        Some((stop.range.clone(), stop.choice.clone()?))
    }

    /// The stops as they are painted: the range, and whether it is the last stop.
    pub fn painted(&self) -> Vec<(Range<usize>, bool)> {
        self.stops
            .iter()
            .map(|stop| (stop.range.clone(), stop.is_final()))
            .collect()
    }

    /// `OneSnippet.merge`: each stop the cursor is on is replaced by one of the snippets
    /// just written into it; their stops are numbered to come right after it.
    pub fn merge(&mut self, others: &mut VecDeque<OneSnippet>) {
        self.nesting *= 10.;
        let Some(at) = self.at else {
            return;
        };
        let mut nested: BTreeMap<usize, Vec<Stop>> = BTreeMap::new();
        for target in self.groups[at].clone() {
            let Some(other) = others.pop_front() else {
                break;
            };
            let base = self.stops[target].index;
            let last = other
                .stops
                .iter()
                .fold(None::<f64>, |last, stop| match last {
                    Some(last) if last >= stop.index => Some(last),
                    _ => Some(stop.index),
                })
                .unwrap_or(0.);
            let stops = other
                .stops
                .into_iter()
                .map(|mut stop| {
                    stop.index = if stop.is_final() {
                        base + (last + 1.) / self.nesting
                    } else {
                        base + stop.index / self.nesting
                    };
                    stop
                })
                .collect();
            nested.insert(target, stops);
        }
        let old = std::mem::take(&mut self.stops);
        let mut place: Vec<Option<usize>> = vec![None; old.len()];
        for (at, stop) in old.iter().enumerate() {
            if stop
                .parents
                .iter()
                .any(|parent| nested.contains_key(parent))
            {
                continue;
            }
            let outer = |place: &[Option<usize>]| -> Vec<usize> {
                stop.parents
                    .iter()
                    .filter_map(|parent| place[*parent])
                    .collect()
            };
            if let Some(inner) = nested.get(&at) {
                let first = self.stops.len();
                let outer = outer(&place);
                for stop in inner {
                    let mut stop = stop.clone();
                    stop.parents = stop
                        .parents
                        .iter()
                        .map(|parent| first + parent)
                        .chain(outer.iter().copied())
                        .collect();
                    self.stops.push(stop);
                }
                continue;
            }
            place[at] = Some(self.stops.len());
            let mut stop = stop.clone();
            stop.parents = outer(&place);
            self.stops.push(stop);
        }
        self.active.clear();
        self.groups = grouped(&self.stops);
    }
}

/// The snippets of one insertion, one for each cursor (`SnippetSession`).
#[derive(Clone, Debug)]
pub struct Session {
    snippets: Vec<OneSnippet>,
}

impl Session {
    pub fn new(snippets: Vec<OneSnippet>) -> Self {
        Self { snippets }
    }

    pub fn has_placeholder(&self) -> bool {
        self.snippets
            .first()
            .is_some_and(OneSnippet::has_placeholder)
    }

    pub fn is_at_first(&self) -> bool {
        self.snippets.first().is_none_or(OneSnippet::is_at_first)
    }

    pub fn is_at_last(&self) -> bool {
        self.snippets.first().is_none_or(OneSnippet::is_at_last)
    }

    pub fn snippets(&self) -> &[OneSnippet] {
        &self.snippets
    }

    /// The ranges to select after a step of every snippet.
    pub fn step(&mut self, forward: Option<bool>) -> Vec<Range<usize>> {
        self.snippets
            .iter_mut()
            .flat_map(|snippet| snippet.step(forward))
            .collect()
    }

    pub fn apply_edit(&mut self, start: usize, end: usize, inserted: usize) {
        for snippet in &mut self.snippets {
            snippet.apply_edit(start, end, inserted);
        }
    }

    pub fn merge(&mut self, others: Vec<OneSnippet>) {
        let mut others: VecDeque<OneSnippet> = others.into();
        for snippet in &mut self.snippets {
            snippet.merge(&mut others);
        }
    }

    pub fn active_choice(&self) -> Option<(Range<usize>, Vec<String>)> {
        self.snippets.first()?.active_choice()
    }

    /// `isSelectionWithinPlaceholders`: every selection is inside a stop of one number, a
    /// stop for each.
    pub fn within_placeholders(&self, selections: &[Range<usize>]) -> bool {
        if !self.has_placeholder() || selections.len() < self.snippets.len() {
            return false;
        }
        let contains = |outer: &Range<usize>, inner: &Range<usize>| {
            outer.start <= inner.start && inner.end <= outer.end
        };
        let mut all: Vec<(u64, Vec<Range<usize>>)> = Vec::new();
        for (at, snippet) in self.snippets.iter().enumerate() {
            let mut possible = snippet.possible_selections();
            if at == 0 {
                for (index, ranges) in &mut possible {
                    ranges.sort_by_key(|range| (range.start, range.end));
                    if selections
                        .iter()
                        .any(|selection| contains(&ranges[0], selection))
                    {
                        all.push((*index, Vec::new()));
                    }
                }
            }
            if all.is_empty() {
                return false;
            }
            for (index, ranges) in &mut all {
                if let Some((_, own)) = possible.iter().find(|(own, _)| own == index) {
                    ranges.extend(own.iter().cloned());
                }
            }
        }
        let mut selections = selections.to_vec();
        selections.sort_by_key(|range| (range.start, range.end));
        all.into_iter().any(|(_, mut ranges)| {
            ranges.sort_by_key(|range| (range.start, range.end));
            ranges.len() == selections.len()
                && ranges
                    .iter()
                    .zip(&selections)
                    .all(|(range, selection)| contains(range, selection))
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    /// One range, as a list of ranges.
    fn one(range: Range<usize>) -> Vec<Range<usize>> {
        std::iter::once(range).collect()
    }

    /// Monaco's own parser, whitespace fitting and variables on these templates (run under
    /// Node): the template, the whitespace of the line, the indentation (size, blanks),
    /// whether whitespace is fitted, whether a last stop is enforced; then the text and the
    /// stops (number, from, to in bytes, options).
    const PARSED: &str = r##"
["access {\n        \t$0\n        }","",4,true,true,false,"access {\n            \n        }",[[0,21,21,null]]]
["access {\n        \t$0\n        }","",4,true,true,true,"access {\n            \n        }",[[0,21,21,null]]]
["access {\n        \t$0\n        }","        ",4,true,true,false,"access {\n                    \n                }",[[0,29,29,null]]]
["access {\n        \t$0\n        }","        ",4,true,true,true,"access {\n                    \n                }",[[0,29,29,null]]]
["access {\n        \t$0\n        }","\t ",4,false,true,false,"access {\n\t\t\t\t\n\t\t\t }",[[0,13,13,null]]]
["access {\n        \t$0\n        }","\t ",4,false,true,true,"access {\n\t\t\t\t\n\t\t\t }",[[0,13,13,null]]]
["access {\n        \t$0\n        }","    ",2,true,false,false,"access {\n        \t\n        }",[[0,18,18,null]]]
["admin-state ","",4,true,true,false,"admin-state ",[]]
["admin-state ","",4,true,true,true,"admin-state ",[[0,12,12,null]]]
["admin-state ","        ",4,true,true,false,"admin-state ",[]]
["admin-state ","        ",4,true,true,true,"admin-state ",[[0,12,12,null]]]
["admin-state ","\t ",4,false,true,false,"admin-state ",[]]
["admin-state ","\t ",4,false,true,true,"admin-state ",[[0,12,12,null]]]
["admin-state ","    ",2,true,false,false,"admin-state ",[]]
["plain $ text","",4,true,true,false,"plain $ text",[]]
["plain $ text","",4,true,true,true,"plain $ text",[[0,12,12,null]]]
["plain $ text","        ",4,true,true,false,"plain $ text",[]]
["plain $ text","        ",4,true,true,true,"plain $ text",[[0,12,12,null]]]
["plain $ text","\t ",4,false,true,false,"plain $ text",[]]
["plain $ text","\t ",4,false,true,true,"plain $ text",[[0,12,12,null]]]
["plain $ text","    ",2,true,false,false,"plain $ text",[]]
["a ${1:name} b ${2} c $0 \\$5","",4,true,true,false,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","",4,true,true,true,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","        ",4,true,true,false,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","        ",4,true,true,true,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","\t ",4,false,true,false,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","\t ",4,false,true,true,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["a ${1:name} b ${2} c $0 \\$5","    ",2,true,false,false,"a name b  c  $5",[[1,2,6,null],[2,9,9,null],[0,12,12,null]]]
["foo${1:bar}baz$1","",4,true,true,false,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","",4,true,true,true,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","        ",4,true,true,false,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","        ",4,true,true,true,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","\t ",4,false,true,false,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","\t ",4,false,true,true,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["foo${1:bar}baz$1","    ",2,true,false,false,"foobarbazbar",[[1,3,6,null],[1,9,12,null],[0,12,12,null]]]
["$1 ${1:foo}","",4,true,true,false,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","",4,true,true,true,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","        ",4,true,true,false,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","        ",4,true,true,true,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","\t ",4,false,true,false,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","\t ",4,false,true,true,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["$1 ${1:foo}","    ",2,true,false,false,"foo foo",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1:a${2:b}c} $2 $1","",4,true,true,false,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","",4,true,true,true,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","        ",4,true,true,false,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","        ",4,true,true,true,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","\t ",4,false,true,false,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","\t ",4,false,true,true,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1:a${2:b}c} $2 $1","    ",2,true,false,false,"abc b abc",[[1,0,3,null],[2,1,2,null],[2,4,5,null],[1,6,9,null],[2,7,8,null],[0,9,9,null]]]
["${1|one,two,three|} $0","",4,true,true,false,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","",4,true,true,true,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","        ",4,true,true,false,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","        ",4,true,true,true,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","\t ",4,false,true,false,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","\t ",4,false,true,true,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one,two,three|} $0","    ",2,true,false,false,"one ",[[1,0,3,["one","two","three"]],[0,4,4,null]]]
["${1|one\\,x,two\\|y|}","",4,true,true,false,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","",4,true,true,true,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","        ",4,true,true,false,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","        ",4,true,true,true,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","\t ",4,false,true,false,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","\t ",4,false,true,true,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|one\\,x,two\\|y|}","    ",2,true,false,false,"one,x",[[1,0,5,["one,x","two|y"]],[0,5,5,null]]]
["${1|unterminated","",4,true,true,false,"${1|unterminated",[]]
["${1|unterminated","",4,true,true,true,"${1|unterminated",[[0,16,16,null]]]
["${1|unterminated","        ",4,true,true,false,"${1|unterminated",[]]
["${1|unterminated","        ",4,true,true,true,"${1|unterminated",[[0,16,16,null]]]
["${1|unterminated","\t ",4,false,true,false,"${1|unterminated",[]]
["${1|unterminated","\t ",4,false,true,true,"${1|unterminated",[[0,16,16,null]]]
["${1|unterminated","    ",2,true,false,false,"${1|unterminated",[]]
["${1:open","",4,true,true,false,"${1:open",[]]
["${1:open","",4,true,true,true,"${1:open",[[0,8,8,null]]]
["${1:open","        ",4,true,true,false,"${1:open",[]]
["${1:open","        ",4,true,true,true,"${1:open",[[0,8,8,null]]]
["${1:open","\t ",4,false,true,false,"${1:open",[]]
["${1:open","\t ",4,false,true,true,"${1:open",[[0,8,8,null]]]
["${1:open","    ",2,true,false,false,"${1:open",[]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","",4,true,true,false,"pe1-main_fileName.sros.cfg:7",[]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","",4,true,true,true,"pe1-main_fileName.sros.cfg:7",[[0,28,28,null]]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","        ",4,true,true,false,"pe1-main_fileName.sros.cfg:7",[]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","        ",4,true,true,true,"pe1-main_fileName.sros.cfg:7",[[0,28,28,null]]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","\t ",4,false,true,false,"pe1-main_fileName.sros.cfg:7",[]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","\t ",4,false,true,true,"pe1-main_fileName.sros.cfg:7",[[0,28,28,null]]]
["${TM_FILENAME}:${TM_LINE_NUMBER}","    ",2,true,false,false,"pe1-main_fileName.sros.cfg:7",[]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","",4,true,true,false,"PE1-MAIN_FILENAME.SROS",[]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","",4,true,true,true,"PE1-MAIN_FILENAME.SROS",[[0,22,22,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","        ",4,true,true,false,"PE1-MAIN_FILENAME.SROS",[]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","        ",4,true,true,true,"PE1-MAIN_FILENAME.SROS",[[0,22,22,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","\t ",4,false,true,false,"PE1-MAIN_FILENAME.SROS",[]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","\t ",4,false,true,true,"PE1-MAIN_FILENAME.SROS",[[0,22,22,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/upcase}/}","    ",2,true,false,false,"PE1-MAIN_FILENAME.SROS",[]]
["${UNKNOWN:default} $UNKNOWN2 x","",4,true,true,false,"default  x",[]]
["${UNKNOWN:default} $UNKNOWN2 x","",4,true,true,true,"default  x",[[0,10,10,null]]]
["${UNKNOWN:default} $UNKNOWN2 x","        ",4,true,true,false,"default  x",[]]
["${UNKNOWN:default} $UNKNOWN2 x","        ",4,true,true,true,"default  x",[[0,10,10,null]]]
["${UNKNOWN:default} $UNKNOWN2 x","\t ",4,false,true,false,"default  x",[]]
["${UNKNOWN:default} $UNKNOWN2 x","\t ",4,false,true,true,"default  x",[[0,10,10,null]]]
["${UNKNOWN:default} $UNKNOWN2 x","    ",2,true,false,false,"default  x",[]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","",4,true,true,false,"for (i = 0; i < n; i++) {\n    \n}",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,30,30,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","",4,true,true,true,"for (i = 0; i < n; i++) {\n    \n}",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,30,30,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","        ",4,true,true,false,"for (i = 0; i < n; i++) {\n            \n        }",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,38,38,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","        ",4,true,true,true,"for (i = 0; i < n; i++) {\n            \n        }",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,38,38,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","\t ",4,false,true,false,"for (i = 0; i < n; i++) {\n\t\t\n\t }",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,28,28,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","\t ",4,false,true,true,"for (i = 0; i < n; i++) {\n\t\t\n\t }",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,28,28,null]]]
["for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}","    ",2,true,false,false,"for (i = 0; i < n; i++) {\n\t\n}",[[1,5,6,null],[1,12,13,null],[2,16,17,null],[1,19,20,null],[0,27,27,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","",4,true,true,false,"a\n    b\n        cd\n    e\nf",[[1,17,24,null],[0,26,26,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","",4,true,true,true,"a\n    b\n        cd\n    e\nf",[[1,17,24,null],[0,26,26,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","        ",4,true,true,false,"a\n            b\n                cd\n            e\n        f",[[1,33,48,null],[0,58,58,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","        ",4,true,true,true,"a\n            b\n                cd\n            e\n        f",[[1,33,48,null],[0,58,58,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","\t ",4,false,true,false,"a\n\t\tb\n\t\t\tcd\n\t\te\n\t f",[[1,10,15,null],[0,19,19,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","\t ",4,false,true,true,"a\n\t\tb\n\t\t\tcd\n\t\te\n\t f",[[1,10,15,null],[0,19,19,null]]]
["a\n\tb\n\t\tc${1:d\n\te}\nf","    ",2,true,false,false,"a\n\tb\n\t\tcd\n\te\nf",[[1,8,12,null],[0,14,14,null]]]
["\tlead $1\n  two","",4,true,true,false,"    lead \n  two",[[1,9,9,null],[0,15,15,null]]]
["\tlead $1\n  two","",4,true,true,true,"    lead \n  two",[[1,9,9,null],[0,15,15,null]]]
["\tlead $1\n  two","        ",4,true,true,false,"    lead \n          two",[[1,9,9,null],[0,23,23,null]]]
["\tlead $1\n  two","        ",4,true,true,true,"    lead \n          two",[[1,9,9,null],[0,23,23,null]]]
["\tlead $1\n  two","\t ",4,false,true,false,"\tlead \n\t   two",[[1,6,6,null],[0,14,14,null]]]
["\tlead $1\n  two","\t ",4,false,true,true,"\tlead \n\t   two",[[1,6,6,null],[0,14,14,null]]]
["\tlead $1\n  two","    ",2,true,false,false,"\tlead \n  two",[[1,6,6,null],[0,12,12,null]]]
["$10 $2 $1","",4,true,true,false,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","",4,true,true,true,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","        ",4,true,true,false,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","        ",4,true,true,true,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","\t ",4,false,true,false,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","\t ",4,false,true,true,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["$10 $2 $1","    ",2,true,false,false,"  ",[[10,0,0,null],[2,1,1,null],[1,2,2,null],[0,2,2,null]]]
["${1:${1:x}}","",4,true,true,false,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","",4,true,true,true,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","        ",4,true,true,false,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","        ",4,true,true,true,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","\t ",4,false,true,false,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","\t ",4,false,true,true,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["${1:${1:x}}","    ",2,true,false,false,"x",[[1,0,1,null],[1,0,1,null],[1,0,1,null],[1,0,1,null],[0,1,1,null]]]
["x${0:end}y ${1}","",4,true,true,false,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","",4,true,true,true,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","        ",4,true,true,false,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","        ",4,true,true,true,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","\t ",4,false,true,false,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","\t ",4,false,true,true,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["x${0:end}y ${1}","    ",2,true,false,false,"xendy ",[[0,1,4,null],[1,6,6,null]]]
["\\\\ \\} \\{ \\$1","",4,true,true,false,"\\ } \\{ $1",[]]
["\\\\ \\} \\{ \\$1","",4,true,true,true,"\\ } \\{ $1",[[0,9,9,null]]]
["\\\\ \\} \\{ \\$1","        ",4,true,true,false,"\\ } \\{ $1",[]]
["\\\\ \\} \\{ \\$1","        ",4,true,true,true,"\\ } \\{ $1",[[0,9,9,null]]]
["\\\\ \\} \\{ \\$1","\t ",4,false,true,false,"\\ } \\{ $1",[]]
["\\\\ \\} \\{ \\$1","\t ",4,false,true,true,"\\ } \\{ $1",[[0,9,9,null]]]
["\\\\ \\} \\{ \\$1","    ",2,true,false,false,"\\ } \\{ $1",[]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","",4,true,true,false,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","",4,true,true,true,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","        ",4,true,true,false,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","        ",4,true,true,true,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","\t ",4,false,true,false,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","\t ",4,false,true,true,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${1/(a)/${1:+yes}/g} ${1:aXa}","    ",2,true,false,false,"aXa aXa",[[1,0,3,null],[1,4,7,null],[0,7,7,null]]]
["${2:two} ${1:one${2}}","",4,true,true,false,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","",4,true,true,true,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","        ",4,true,true,false,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","        ",4,true,true,true,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","\t ",4,false,true,false,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","\t ",4,false,true,true,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["${2:two} ${1:one${2}}","    ",2,true,false,false,"two onetwo",[[2,0,3,null],[1,4,10,null],[2,7,10,null],[0,10,10,null]]]
["täst ${1:ünï} ende $0","",4,true,true,false,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","",4,true,true,true,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","        ",4,true,true,false,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","        ",4,true,true,true,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","\t ",4,false,true,false,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","\t ",4,false,true,true,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["täst ${1:ünï} ende $0","    ",2,true,false,false,"täst ünï ende ",[[1,6,11,null],[0,17,17,null]]]
["$","",4,true,true,false,"$",[]]
["$","",4,true,true,true,"$",[[0,1,1,null]]]
["$","        ",4,true,true,false,"$",[]]
["$","        ",4,true,true,true,"$",[[0,1,1,null]]]
["$","\t ",4,false,true,false,"$",[]]
["$","\t ",4,false,true,true,"$",[[0,1,1,null]]]
["$","    ",2,true,false,false,"$",[]]
["${","",4,true,true,false,"${",[]]
["${","",4,true,true,true,"${",[[0,2,2,null]]]
["${","        ",4,true,true,false,"${",[]]
["${","        ",4,true,true,true,"${",[[0,2,2,null]]]
["${","\t ",4,false,true,false,"${",[]]
["${","\t ",4,false,true,true,"${",[[0,2,2,null]]]
["${","    ",2,true,false,false,"${",[]]
["${}","",4,true,true,false,"${}",[]]
["${}","",4,true,true,true,"${}",[[0,3,3,null]]]
["${}","        ",4,true,true,false,"${}",[]]
["${}","        ",4,true,true,true,"${}",[[0,3,3,null]]]
["${}","\t ",4,false,true,false,"${}",[]]
["${}","\t ",4,false,true,true,"${}",[[0,3,3,null]]]
["${}","    ",2,true,false,false,"${}",[]]
["${1","",4,true,true,false,"${1",[]]
["${1","",4,true,true,true,"${1",[[0,3,3,null]]]
["${1","        ",4,true,true,false,"${1",[]]
["${1","        ",4,true,true,true,"${1",[[0,3,3,null]]]
["${1","\t ",4,false,true,false,"${1",[]]
["${1","\t ",4,false,true,true,"${1",[[0,3,3,null]]]
["${1","    ",2,true,false,false,"${1",[]]
["$a$1","",4,true,true,false,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","",4,true,true,true,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","        ",4,true,true,false,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","        ",4,true,true,true,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","\t ",4,false,true,false,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","\t ",4,false,true,true,"",[[1,0,0,null],[0,0,0,null]]]
["$a$1","    ",2,true,false,false,"",[[1,0,0,null],[0,0,0,null]]]
["${foo:bar${1:baz}}","",4,true,true,false,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","",4,true,true,true,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","        ",4,true,true,false,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","        ",4,true,true,true,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","\t ",4,false,true,false,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","\t ",4,false,true,true,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["${foo:bar${1:baz}}","    ",2,true,false,false,"barbaz",[[1,3,6,null],[0,6,6,null]]]
["a\r\n\tb\rc","",4,true,true,false,"a\n    b\nc",[]]
["a\r\n\tb\rc","",4,true,true,true,"a\n    b\nc",[[0,9,9,null]]]
["a\r\n\tb\rc","        ",4,true,true,false,"a\n            b\n        c",[]]
["a\r\n\tb\rc","        ",4,true,true,true,"a\n            b\n        c",[[0,25,25,null]]]
["a\r\n\tb\rc","\t ",4,false,true,false,"a\n\t\tb\n\t c",[]]
["a\r\n\tb\rc","\t ",4,false,true,true,"a\n\t\tb\n\t c",[[0,9,9,null]]]
["a\r\n\tb\rc","    ",2,true,false,false,"a\n\tb\nc",[]]
["${TM_SELECTED_TEXT:nothing}","",4,true,true,false,"nothing",[]]
["${TM_SELECTED_TEXT:nothing}","",4,true,true,true,"nothing",[[0,7,7,null]]]
["${TM_SELECTED_TEXT:nothing}","        ",4,true,true,false,"nothing",[]]
["${TM_SELECTED_TEXT:nothing}","        ",4,true,true,true,"nothing",[[0,7,7,null]]]
["${TM_SELECTED_TEXT:nothing}","\t ",4,false,true,false,"nothing",[]]
["${TM_SELECTED_TEXT:nothing}","\t ",4,false,true,true,"nothing",[[0,7,7,null]]]
["${TM_SELECTED_TEXT:nothing}","    ",2,true,false,false,"nothing",[]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","",4,true,true,false,"Router",[]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","",4,true,true,true,"Router",[[0,6,6,null]]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","        ",4,true,true,false,"Router",[]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","        ",4,true,true,true,"Router",[[0,6,6,null]]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","\t ",4,false,true,false,"Router",[]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","\t ",4,false,true,true,"Router",[[0,6,6,null]]]
["${TM_CURRENT_WORD/(.)(.*)/${1:/upcase}$2/}","    ",2,true,false,false,"Router",[]]
["${TM_CURRENT_LINE/\\s+/_/g}","",4,true,true,false,"_router_\"Base\"_{",[]]
["${TM_CURRENT_LINE/\\s+/_/g}","",4,true,true,true,"_router_\"Base\"_{",[[0,16,16,null]]]
["${TM_CURRENT_LINE/\\s+/_/g}","        ",4,true,true,false,"_router_\"Base\"_{",[]]
["${TM_CURRENT_LINE/\\s+/_/g}","        ",4,true,true,true,"_router_\"Base\"_{",[[0,16,16,null]]]
["${TM_CURRENT_LINE/\\s+/_/g}","\t ",4,false,true,false,"_router_\"Base\"_{",[]]
["${TM_CURRENT_LINE/\\s+/_/g}","\t ",4,false,true,true,"_router_\"Base\"_{",[[0,16,16,null]]]
["${TM_CURRENT_LINE/\\s+/_/g}","    ",2,true,false,false,"_router_\"Base\"_{",[]]
["${TM_FILENAME/(.*)\\..+$/$1/}","",4,true,true,false,"pe1-main_fileName.sros",[]]
["${TM_FILENAME/(.*)\\..+$/$1/}","",4,true,true,true,"pe1-main_fileName.sros",[[0,22,22,null]]]
["${TM_FILENAME/(.*)\\..+$/$1/}","        ",4,true,true,false,"pe1-main_fileName.sros",[]]
["${TM_FILENAME/(.*)\\..+$/$1/}","        ",4,true,true,true,"pe1-main_fileName.sros",[[0,22,22,null]]]
["${TM_FILENAME/(.*)\\..+$/$1/}","\t ",4,false,true,false,"pe1-main_fileName.sros",[]]
["${TM_FILENAME/(.*)\\..+$/$1/}","\t ",4,false,true,true,"pe1-main_fileName.sros",[[0,22,22,null]]]
["${TM_FILENAME/(.*)\\..+$/$1/}","    ",2,true,false,false,"pe1-main_fileName.sros",[]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","",4,true,true,false,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","",4,true,true,true,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[[0,133,133,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","        ",4,true,true,false,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","        ",4,true,true,true,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[[0,133,133,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","\t ",4,false,true,false,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","\t ",4,false,true,true,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[[0,133,133,null]]]
["${TM_FILENAME_BASE/(.*)/${1:/pascalcase} ${1:/camelcase} ${1:/kebabcase} ${1:/snakecase} ${1:/capitalize} ${1:/downcase}/}","    ",2,true,false,false,"Pe1MainFileNameSros pe1MainFileNameSros pe1-main-file-name-sros pe1_main_file_name.sros Pe1-main_fileName.sros pe1-main_filename.sros",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","",4,true,true,false,"hasnot",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","",4,true,true,true,"hasnot",[[0,6,6,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","        ",4,true,true,false,"hasnot",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","        ",4,true,true,true,"hasnot",[[0,6,6,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","\t ",4,false,true,false,"hasnot",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","\t ",4,false,true,true,"hasnot",[[0,6,6,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:?has:hasnot}/}","    ",2,true,false,false,"hasnot",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","",4,true,true,false,"else",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","",4,true,true,true,"else",[[0,4,4,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","        ",4,true,true,false,"else",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","        ",4,true,true,true,"else",[[0,4,4,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","\t ",4,false,true,false,"else",[]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","\t ",4,false,true,true,"else",[[0,4,4,null]]]
["${TM_CURRENT_WORD/^(nope)$/${1:-else}/}","    ",2,true,false,false,"else",[]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","",4,true,true,false,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","",4,true,true,true,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[[0,68,68,null]]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","        ",4,true,true,false,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","        ",4,true,true,true,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[[0,68,68,null]]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","\t ",4,false,true,false,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","\t ",4,false,true,true,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[[0,68,68,null]]]
["${CLIPBOARD} ${LINE_COMMENT} ${BLOCK_COMMENT_START:none} ${TM_DIRECTORY} ${TM_FILEPATH} ${TM_LINE_INDEX} ${CURSOR_NUMBER}","    ",2,true,false,false,"clip # none /home/deploy /home/deploy/pe1-main_fileName.sros.cfg 6 1",[]]
"##;

    /// `nodeAcceptEdit` on random ranges and edits: the range (from, to), whether it grows,
    /// the edit (from, to, bytes written), and the range afterwards.
    const EDITS: &str = "
0 0 1 10 12 0 0 0
8 10 1 8 9 1 8 10
0 4 1 2 2 1 0 5
0 4 1 4 7 4 0 4
0 0 1 2 5 4 0 0
4 6 1 2 5 4 4 7
8 10 1 4 6 3 9 11
0 4 1 12 15 3 0 4
8 8 1 4 7 3 8 8
0 0 1 10 14 2 0 0
0 4 1 6 6 2 0 4
4 6 1 10 12 1 4 6
8 8 1 4 5 0 7 7
4 4 1 12 12 3 4 4
4 4 1 4 7 4 4 4
8 8 1 12 14 1 8 8
0 2 1 12 13 3 0 2
8 8 1 8 9 1 8 8
4 8 1 8 10 2 4 8
0 4 1 0 2 2 0 4
8 10 1 12 14 4 8 10
8 8 1 0 3 1 6 6
8 8 1 0 3 2 7 7
4 6 1 8 9 2 4 6
4 8 1 0 2 3 5 9
0 0 1 6 7 4 0 0
8 10 1 8 10 0 8 8
8 10 1 12 14 1 8 10
4 8 1 12 14 3 4 8
8 12 1 12 15 4 8 12
0 0 1 2 5 4 0 0
8 8 1 2 6 4 8 8
0 2 1 2 4 1 0 2
8 10 1 8 9 3 8 12
8 10 1 8 9 0 8 9
9 11 1 10 12 4 9 11
4 8 1 6 8 3 4 9
0 4 1 0 4 3 0 3
8 12 1 4 7 3 8 12
4 6 1 8 10 1 4 6
0 4 1 12 13 3 0 4
4 6 1 12 15 3 4 6
8 10 1 12 13 4 8 10
0 4 1 4 5 1 0 4
4 6 1 0 4 4 4 6
4 4 1 12 14 1 4 4
0 0 1 8 10 2 0 0
8 10 1 12 12 1 8 10
8 12 1 6 6 0 8 12
8 12 1 8 12 0 8 8
8 12 1 6 8 1 7 11
4 4 1 12 14 0 4 4
0 4 1 10 12 0 0 4
4 8 1 6 10 3 4 8
4 8 1 2 4 3 4 9
8 10 1 12 12 0 8 10
8 10 1 6 6 0 8 10
0 0 1 2 3 1 0 0
4 8 1 8 12 3 4 8
8 12 1 2 3 0 7 11
8 12 1 4 6 1 7 11
0 2 1 2 2 3 0 5
0 4 1 4 8 0 0 4
0 4 1 0 0 0 0 4
0 0 1 4 5 2 0 0
4 8 1 2 3 1 4 8
0 2 1 4 7 0 0 2
4 8 1 0 2 3 5 9
8 8 1 12 13 0 8 8
0 1 1 0 3 4 0 1
4 4 1 6 10 1 4 4
0 2 1 4 7 4 0 2
0 2 1 12 12 1 0 2
8 12 1 12 13 4 8 12
0 0 1 10 13 3 0 0
4 8 1 8 10 0 4 8
0 4 1 10 14 1 0 4
0 2 1 2 2 2 0 4
4 8 0 4 6 1 4 7
8 8 1 4 8 1 5 5
8 8 1 8 11 4 8 8
0 0 1 12 14 1 0 0
0 2 1 0 3 2 0 2
8 10 1 0 0 2 10 12
4 8 1 4 6 0 4 6
4 4 1 4 4 2 4 6
0 0 1 12 12 2 0 0
4 8 1 12 13 4 4 8
4 8 1 10 12 0 4 8
0 0 1 10 12 4 0 0
0 0 1 10 14 0 0 0
0 0 1 8 11 1 0 0
8 10 1 6 8 1 7 9
0 4 1 2 2 0 0 4
0 2 1 6 8 3 0 2
0 0 1 10 10 3 0 0
4 6 1 4 4 0 4 6
4 8 1 6 9 0 4 6
0 4 1 6 9 4 0 4
4 6 1 2 4 2 4 6
8 12 0 10 13 4 8 12
0 4 1 6 8 3 0 4
4 4 1 4 5 2 4 4
4 6 1 8 12 4 4 6
0 4 1 2 5 1 0 3
0 2 1 2 5 0 0 2
4 8 1 12 16 1 4 8
8 10 1 6 10 2 8 8
0 0 1 4 7 4 0 0
8 12 1 8 9 4 8 15
4 4 1 2 3 1 4 4
8 10 1 8 9 2 8 11
8 10 1 10 11 3 8 10
0 4 1 4 6 1 0 4
4 6 1 12 13 2 4 6
4 8 1 8 11 2 4 8
4 4 1 4 7 2 4 4
1 1 1 6 7 4 1 1
0 4 1 2 5 4 0 4
0 0 1 2 4 4 0 0
0 2 1 8 8 0 0 2
4 4 1 12 16 2 4 4
0 0 1 8 12 2 0 0
0 4 1 2 5 1 0 3
8 12 1 8 11 0 8 9
4 8 1 6 9 3 4 8
0 2 1 8 12 4 0 2
4 8 1 4 6 0 4 6
8 8 1 12 13 0 8 8
4 8 1 10 14 4 4 8
4 4 1 10 11 3 4 4
8 8 1 12 15 2 8 8
8 10 1 6 10 3 8 9
4 4 1 0 1 1 4 4
4 8 1 12 13 0 4 8
4 6 1 6 8 1 4 6
0 4 1 4 8 2 0 4
4 8 1 6 7 0 4 7
0 0 1 2 3 2 0 0
4 6 1 12 13 3 4 6
4 8 1 4 6 4 4 10
0 2 1 2 2 1 0 3
0 4 1 12 13 2 0 4
0 2 1 12 13 3 0 2
8 8 1 6 6 2 10 10
4 8 1 0 4 4 4 8
0 0 1 12 16 2 0 0
8 10 1 12 15 0 8 10
4 8 1 8 8 2 4 10
4 8 1 6 8 0 4 6
4 4 1 0 0 0 4 4
0 0 1 0 1 4 0 0
0 4 1 12 15 3 0 4
8 8 1 4 6 4 10 10
0 0 1 2 3 2 0 0
0 2 1 12 12 3 0 2
4 6 1 8 10 0 4 6
8 12 1 2 4 0 6 10
0 2 1 10 14 1 0 2
8 12 1 4 4 0 8 12
4 4 1 4 8 4 4 4
8 10 1 6 8 0 6 8
4 6 1 0 2 1 3 5
4 4 1 4 6 4 4 4
4 6 1 0 0 2 6 8
0 4 1 8 8 2 0 4
8 8 1 0 4 0 4 4
4 8 1 8 12 1 4 8
8 12 1 4 5 3 10 14
8 10 1 0 2 2 8 10
8 8 1 2 3 4 11 11
0 2 1 4 5 0 0 2
0 2 1 12 14 0 0 2
4 6 1 10 10 2 4 6
0 4 1 10 14 3 0 4
8 12 1 4 4 1 9 13
4 4 1 12 16 0 4 4
4 8 1 12 15 3 4 8
4 6 1 6 6 4 4 10
4 6 1 2 3 4 7 9
0 0 1 4 8 1 0 0
8 8 1 6 10 3 8 8
0 4 1 0 4 4 0 4
0 4 1 12 13 1 0 4
0 4 1 6 6 4 0 4
4 8 1 12 15 1 4 8
4 4 1 6 8 2 4 4
0 0 1 12 15 1 0 0
8 12 1 0 0 3 11 15
0 4 1 0 3 1 0 2
4 6 1 4 6 4 4 8
0 2 1 4 6 1 0 2
4 7 1 6 10 4 4 7
0 0 1 10 14 4 0 0
4 6 1 10 11 2 4 6
0 0 1 0 1 2 0 0
8 12 1 10 12 3 8 13
0 2 1 12 13 2 0 2
4 4 1 10 13 0 4 4
0 2 1 4 5 4 0 2
8 10 1 12 16 2 8 10
0 0 1 6 8 0 0 0
4 8 1 4 8 0 4 4
4 9 1 4 8 2 4 7
4 6 1 8 12 1 4 6
4 6 1 12 16 4 4 6
8 10 1 0 0 4 12 14
8 10 1 2 6 2 6 8
4 8 1 8 8 0 4 8
8 12 1 6 9 0 6 9
4 4 1 6 10 3 4 4
8 12 1 6 8 0 6 10
4 8 1 4 7 0 4 5
4 8 1 2 6 4 4 8
4 6 1 4 8 0 4 4
0 4 1 0 0 0 0 4
8 8 1 0 2 0 6 6
8 12 1 8 12 2 8 10
0 2 1 4 8 4 0 2
0 2 1 4 8 0 0 2
0 2 1 2 2 3 0 5
0 0 1 12 15 4 0 0
0 4 1 10 10 1 0 4
4 4 1 12 13 2 4 4
8 8 1 0 3 0 5 5
4 4 1 2 4 0 2 2
0 4 1 4 8 3 0 4
4 6 1 0 2 1 3 5
4 8 1 6 8 2 4 8
4 6 1 0 2 2 4 6
4 4 1 6 9 1 4 4
0 0 1 4 5 4 0 0
4 6 1 8 8 1 4 6
8 10 1 2 5 1 6 8
4 6 1 12 14 4 4 6
8 10 1 2 2 2 10 12
0 0 1 2 3 2 0 0
0 2 1 8 11 1 0 2
0 0 1 4 6 1 0 0
0 4 1 6 6 0 0 4
";

    fn variables() -> Variables {
        Variables {
            path: "/home/deploy/pe1-main_fileName.sros.cfg".into(),
            line: 6,
            current_word: Some("router".into()),
            current_line: "    router  \"Base\" {".into(),
            clipboard: Some("clip".into()),
            line_comment: Some("#".into()),
            ..Variables::default()
        }
    }

    #[test]
    fn snippets_are_written_as_monaco_writes_them() {
        let mut checked = 0;
        for line in PARSED.lines().filter(|line| !line.trim().is_empty()) {
            let row: Value = serde_json::from_str(line).unwrap();
            let template = row[0].as_str().unwrap();
            let leading = row[1].as_str().unwrap();
            let indent = Indent {
                size: row[2].as_u64().unwrap() as usize,
                insert_spaces: row[3].as_bool().unwrap(),
            };
            let mut snippet = Snippet::parse(template, true, row[5].as_bool().unwrap());
            snippet.adjust_whitespace(leading, indent, row[4].as_bool().unwrap());
            let mut variables = variables();
            variables.line_leading = leading.to_string();
            snippet.resolve_variables(&variables);
            assert_eq!(snippet.text(), row[6].as_str().unwrap(), "text of {line}");
            let stops: Vec<Value> = snippet
                .stops()
                .iter()
                .map(|stop| {
                    serde_json::json!([
                        stop.index as u64,
                        stop.range.start,
                        stop.range.end,
                        stop.choice
                    ])
                })
                .collect();
            assert_eq!(Value::Array(stops), row[7], "stops of {line}");
            checked += 1;
        }
        assert!(checked > 250, "{checked}");
    }

    #[test]
    fn a_stop_moves_with_an_edit_as_a_decoration_of_monaco_does() {
        let mut checked = 0;
        for line in EDITS.lines().filter(|line| !line.trim().is_empty()) {
            let n: Vec<usize> = line.split(' ').map(|n| n.parse().unwrap()).collect();
            let mut range = n[0]..n[1];
            accept_edit(&mut range, n[2] == 1, n[3], n[4], n[5]);
            assert_eq!(range, n[6]..n[7], "{line}");
            checked += 1;
        }
        assert_eq!(checked, 240);
    }

    fn session(template: &str, offset: usize) -> (String, Session) {
        let snippet = Snippet::parse(template, true, false);
        let session = Session::new(vec![OneSnippet::new(&snippet, offset, "")]);
        (snippet.text(), session)
    }

    #[test]
    fn the_keys_walk_the_stops_by_their_numbers_and_end_on_the_last() {
        let (text, mut session) = session("for (${1:i} = 0; $1 < ${2:n}; $1++) {\n\t$0\n}", 10);
        assert_eq!(text, "for (i = 0; i < n; i++) {\n\t\n}");
        assert!(session.has_placeholder() && session.is_at_first() && !session.is_at_last());
        // The three stops of number one are selected together.
        assert_eq!(session.step(Some(true)), [15..16, 22..23, 29..30]);
        assert!(session.within_placeholders(&[15..16, 22..23, 29..30]));
        assert!(session.within_placeholders(&[16..16, 23..23, 30..30]));
        assert!(!session.within_placeholders(&one(16..16)));
        assert!(!session.within_placeholders(&[12..12, 23..23, 30..30]));
        // Typing over them (the first, then the second, then the third) keeps each in place.
        session.apply_edit(15, 16, 3);
        session.apply_edit(24, 25, 3);
        session.apply_edit(33, 34, 3);
        assert_eq!(session.step(None), [15..18, 24..27, 33..36]);
        assert_eq!(session.step(Some(true)), one(30..31));
        assert!(!session.is_at_first() && !session.is_at_last());
        assert_eq!(session.step(Some(false)), [15..18, 24..27, 33..36]);
        assert_eq!(session.step(Some(true)), one(30..31));
        assert_eq!(session.step(Some(true)), one(43..43));
        assert!(session.is_at_last());
        // The last stop is no place to stay in.
        assert!(!session.within_placeholders(&one(43..43)));
        // Beyond the last there is nothing.
        assert_eq!(session.step(Some(true)), one(43..43));
    }

    #[test]
    fn a_stop_whose_text_was_deleted_is_passed_over() {
        let (_, mut session) = session("${1:one} ${2:two} ${3:three}", 0);
        assert_eq!(session.step(Some(true)), one(0..3));
        // The second stop's text goes, with the blank after it.
        session.apply_edit(4, 8, 0);
        assert_eq!(session.step(Some(true)), one(4..9));
        assert_eq!(session.step(Some(false)), one(0..3));
    }

    #[test]
    fn a_snippet_written_into_a_stop_takes_its_place_among_the_stops() {
        let (_, mut session) = session("a ${1:one} b ${2:two} c", 0);
        assert_eq!(session.step(Some(true)), one(2..5));
        // "one" is replaced by the text of "x(${1:y}, ${2:z})$0".
        let nested = Snippet::parse("x(${1:y}, ${2:z})$0", true, true);
        assert!(!nested.is_trivial());
        session.apply_edit(2, 5, nested.text().len());
        session.merge(vec![OneSnippet::new(&nested, 2, "")]);
        assert_eq!(session.step(None), one(4..5));
        assert_eq!(session.step(Some(true)), one(7..8));
        assert_eq!(session.step(Some(true)), one(9..9));
        assert_eq!(session.step(Some(true)), one(12..15));
        assert_eq!(session.step(Some(true)), one(17..17));
        assert!(session.is_at_last());
        // Text and a lone last stop at the end are trivial: nothing to merge.
        assert!(Snippet::parse("access {}$0", true, true).is_trivial());
        assert!(Snippet::parse("plain", true, false).is_trivial());
        assert!(!Snippet::parse("access {\n\t$0\n}", true, true).is_trivial());
    }

    #[test]
    fn choices_and_escapes() {
        let (text, mut session) = session("${1|one,two|} $0", 3);
        assert_eq!(text, "one ");
        assert_eq!(session.step(Some(true)), one(3..6));
        assert_eq!(
            session.active_choice(),
            Some((3..6, vec!["one".to_string(), "two".to_string()]))
        );
        assert_eq!(escape("a$b}c\\d"), "a\\$b\\}c\\\\d");
        assert_eq!(
            Snippet::parse(&escape("${1:x} $0 \\"), true, false).text(),
            "${1:x} $0 \\"
        );
    }
}
