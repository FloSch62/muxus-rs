//! The Monarch grammars of Nokia SR OS and SR Linux configs
//! (`client/src/editor/sr-language/grammar.ts`): highlighting that works before and without the
//! language server: comments, strings, addresses, ports and the first word of a line. srpls
//! adds what only the YANG model knows (container, list, leaf, key) as semantic tokens on top.
//!
//! SR OS is MD-CLI braces, flat paths and classic CLI; SR Linux is braces and `set /` lines.
//! A string left open and the `persistent-indices` block the router keeps for itself (kept
//! quiet, as a comment) run on over the lines after them: that is the state a line is read in.

use std::ops::Range;
use std::sync::LazyLock;

use fancy_regex::Regex;
use muxus_core::sr_language::SrLanguageId;

use crate::features::sftp::editor::general_text::{GeneralTextHighlighter, LineState, LineToken};

/// Monaco leaves longer lines untokenized (`maxTokenizationLineLength`).
const MAX_TOKENIZATION_LINE_LENGTH: usize = 20_000;

/// The state's lowest bit: inside a string. The bits above it count the open braces of a
/// quiet block.
const IN_STRING: LineState = 1;

/// A rule tried at the start of a line only: the token of each group, and whether its last
/// group opens a quiet block.
struct StartRule {
    regex: Regex,
    /// The token of the whole match, for a rule without groups.
    whole: Option<&'static str>,
    /// The tokens of the groups, from the first; "" is plain text.
    groups: &'static [&'static str],
    quiet: bool,
}

/// What a rule of the values makes of its match.
#[derive(Clone, Copy)]
enum Value {
    Token(&'static str),
    /// A word that is nothing in particular: read over, so that no rule matches inside it.
    Plain,
}

struct Grammar {
    start: Vec<StartRule>,
    values: Vec<(Regex, Value)>,
}

fn anchored(pattern: &str) -> Regex {
    Regex::new(&format!("^(?:{pattern})")).expect("the SR grammar's rules compile")
}

fn start(
    pattern: &str,
    whole: Option<&'static str>,
    groups: &'static [&'static str],
    quiet: bool,
) -> StartRule {
    StartRule {
        regex: Regex::new(pattern).expect("the SR grammar's rules compile"),
        whole,
        groups,
        quiet,
    }
}

/// Addresses, then port, connector, MDA and SAP ids (1/1/c1/1:100, esat-1/1/1) and SR Linux
/// interfaces (ethernet-1/1.0, lag1), then the plain values (`ADDRESS_RULES`, `ID_RULES`,
/// `VALUE_RULES`), and the words nothing is made of.
fn shared_values() -> Vec<(Regex, Value)> {
    [
        (r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}(?:/[0-9]{1,2})?\b", "number"),
        (
            r"(?i)\b[0-9a-f]{1,4}(?::[0-9a-f]{0,4}){2,7}(?:/[0-9]{1,3})?(?![A-Za-z0-9_:])",
            "number",
        ),
        (r"(?i)\b(?:[0-9a-f]{2}:){5}[0-9a-f]{2}\b", "number"),
        (
            r#"\b(?:esat-|pxc-)?[0-9]+/[0-9]+(?:/c?[0-9]+){0,3}(?::[A-Za-z0-9_.*-]+)?(?=[\s{}"]|$)"#,
            "type",
        ),
        (
            r"\b(?:ethernet|lag|mgmt|irb|lo|system|vhn|enp[A-Za-z0-9_]*)-?[0-9]+(?:/[0-9]+){0,3}(?:\.[0-9]+)?\b",
            "type",
        ),
        (r"\blag-[0-9]+(?::[A-Za-z0-9_.*-]+)?\b", "type"),
        (r"\b(?:enable|disable|true|false|up|down)\b", "keyword"),
        (r"\b[0-9]+(?:\.[0-9]+)?\b", "number"),
    ]
    .into_iter()
    .map(|(pattern, token)| (anchored(pattern), Value::Token(token)))
    .chain([(anchored(r"[a-zA-Z_][A-Za-z0-9_.-]*"), Value::Plain)])
    .collect()
}

static SROS: LazyLock<Grammar> = LazyLock::new(|| {
    let mut values = vec![(anchored("#.*$"), Value::Token("comment"))];
    values.extend(shared_values());
    Grammar {
        start: vec![
            start(r"^\s*#.*$", Some("comment"), &[], false),
            // The indices the router keeps for itself: not for editing, so kept quiet.
            start(
                r"^(\s*)(persistent-indices)(\s*)(\{)",
                None,
                &["", "comment", "", "comment"],
                true,
            ),
            start(r"^(\s*)(/?configure)\b", None, &["", "keyword"], false),
            start(
                r"^(\s*)(exit)(\s+all)?(\s*)$",
                None,
                &["", "keyword", "keyword", ""],
                false,
            ),
            start(
                r"^(\s*)((?:no\s+)?shutdown)(\s*)$",
                None,
                &["", "keyword", ""],
                false,
            ),
            start(
                r"^(\s*)(/)(\S+)",
                None,
                &["", "delimiter", "keyword"],
                false,
            ),
            start(
                r"^(\s*)([a-z][A-Za-z0-9_-]*)",
                None,
                &["", "attribute.name"],
                false,
            ),
        ],
        values,
    }
});

static SRLINUX: LazyLock<Grammar> = LazyLock::new(|| Grammar {
    start: vec![
        start(r"^\s*(?:#|//|!).*$", Some("comment"), &[], false),
        start(
            r"^(\s*)(set|delete|insert|replace)(\s+)(/)",
            None,
            &["", "keyword", "", "delimiter"],
            false,
        ),
        start(
            r"^(\s*)(info|enter|commit|diff|discard)\b",
            None,
            &["", "keyword"],
            false,
        ),
        start(
            r"^(\s*)([a-z][A-Za-z0-9_-]*)",
            None,
            &["", "attribute.name"],
            false,
        ),
    ],
    values: shared_values(),
});

fn grammar(language: SrLanguageId) -> &'static Grammar {
    match language {
        SrLanguageId::Sros => &SROS,
        SrLanguageId::Srlinux => &SRLINUX,
    }
}

/// Add a token, joined to the one before it when that has its name and ends where it starts.
fn push(tokens: &mut Vec<LineToken>, range: Range<usize>, token: &'static str) {
    if range.is_empty() || token.is_empty() {
        return;
    }
    if let Some((last, name)) = tokens.last_mut()
        && *name == token
        && last.end == range.start
    {
        last.end = range.end;
        return;
    }
    tokens.push((range, token));
}

fn char_len(text: &str) -> usize {
    text.chars().next().map_or(1, char::len_utf8)
}

/// The tokens of one line (without its line break) read in `state`, plain text left out, and
/// the state the next line is read in.
pub fn tokenize_line(
    language: SrLanguageId,
    line: &str,
    state: LineState,
) -> (Vec<LineToken>, LineState) {
    let mut tokens = Vec::new();
    if line.encode_utf16().count() > MAX_TOKENIZATION_LINE_LENGTH {
        return (tokens, state);
    }
    let grammar = grammar(language);
    let mut string = state & IN_STRING != 0;
    let mut quiet = state >> 1;
    let mut pos = 0;
    while pos < line.len() {
        let rest = &line[pos..];
        if string {
            // `[^\\"]+`, `\\.` and the quote that closes it.
            let text = rest.find(['\\', '"']).unwrap_or(rest.len());
            if text > 0 {
                push(&mut tokens, pos..pos + text, "string");
                pos += text;
            } else if rest.starts_with('"') {
                push(&mut tokens, pos..pos + 1, "string");
                string = false;
                pos += 1;
            } else if rest.len() > 1 {
                let escaped = 1 + char_len(&rest[1..]);
                push(&mut tokens, pos..pos + escaped, "string.escape");
                pos += escaped;
            } else {
                // A backslash the line ends on: no rule takes it.
                pos += 1;
            }
            continue;
        }
        if quiet > 0 {
            let run = match rest.as_bytes()[0] {
                b'{' => {
                    quiet += 1;
                    1
                }
                b'}' => {
                    quiet -= 1;
                    1
                }
                _ => rest.find(['{', '}']).unwrap_or(rest.len()),
            };
            push(&mut tokens, pos..pos + run, "comment");
            pos += run;
            continue;
        }
        if pos == 0
            && let Some(end) = start_of_line(grammar, line, &mut tokens, &mut quiet)
        {
            pos = end;
            continue;
        }
        match rest.as_bytes()[0] {
            b'"' => {
                push(&mut tokens, pos..pos + 1, "string");
                string = true;
                pos += 1;
                continue;
            }
            b'{' | b'}' => {
                push(&mut tokens, pos..pos + 1, "delimiter.curly");
                pos += 1;
                continue;
            }
            // SR OS has no rule for them; they are brackets of both languages all the same,
            // and take their pair's color.
            b'[' | b']' => {
                push(&mut tokens, pos..pos + 1, "delimiter.square");
                pos += 1;
                continue;
            }
            _ => {}
        }
        let found = grammar.values.iter().find_map(|(regex, value)| {
            let end = regex.find(rest).ok().flatten()?.end();
            (end > 0).then_some((end, *value))
        });
        match found {
            Some((end, Value::Token(token))) => {
                push(&mut tokens, pos..pos + end, token);
                pos += end;
            }
            Some((end, Value::Plain)) => pos += end,
            None => pos += char_len(rest),
        }
    }
    (tokens, (quiet << 1) | LineState::from(string))
}

/// The first rule that takes the start of the line: where its match ends.
fn start_of_line(
    grammar: &Grammar,
    line: &str,
    tokens: &mut Vec<LineToken>,
    quiet: &mut LineState,
) -> Option<usize> {
    for rule in &grammar.start {
        let Some(found) = rule.regex.captures(line).ok().flatten() else {
            continue;
        };
        let whole = found.get(0)?;
        if whole.end() == 0 {
            continue;
        }
        if let Some(token) = rule.whole {
            push(tokens, whole.range(), token);
        }
        for (index, token) in rule.groups.iter().enumerate() {
            if let Some(group) = found.get(index + 1) {
                push(tokens, group.range(), token);
            }
        }
        if rule.quiet {
            *quiet += 1;
        }
        return Some(whole.end());
    }
    None
}

fn sros_line(line: &str, state: LineState) -> (Vec<LineToken>, LineState) {
    tokenize_line(SrLanguageId::Sros, line, state)
}

fn srlinux_line(line: &str, state: LineState) -> (Vec<LineToken>, LineState) {
    tokenize_line(SrLanguageId::Srlinux, line, state)
}

/// The highlighter of `sros` or `srlinux`; none for any other language.
pub fn highlighter(language: &str) -> Option<GeneralTextHighlighter> {
    Some(match SrLanguageId::parse(language)? {
        SrLanguageId::Sros => GeneralTextHighlighter::of("sros", sros_line),
        SrLanguageId::Srlinux => GeneralTextHighlighter::of("srlinux", srlinux_line),
    })
}

#[cfg(test)]
mod tests {
    use muxus_ui::gpui_kit::base::input::{InputEdit, Rope};

    use super::*;

    fn tokens(language: SrLanguageId, line: &str) -> Vec<(&str, &'static str)> {
        tokenize_line(language, line, 0)
            .0
            .into_iter()
            .map(|(range, token)| (&line[range], token))
            .collect()
    }

    fn sros(line: &str) -> Vec<(&str, &'static str)> {
        tokens(SrLanguageId::Sros, line)
    }

    fn srlinux(line: &str) -> Vec<(&str, &'static str)> {
        tokens(SrLanguageId::Srlinux, line)
    }

    #[test]
    fn reads_the_first_word_of_an_sr_os_line() {
        assert_eq!(
            sros("configure {"),
            [("configure", "keyword"), ("{", "delimiter.curly")]
        );
        assert_eq!(
            sros("    router \"Base\" {"),
            [
                ("router", "attribute.name"),
                ("\"Base\"", "string"),
                ("{", "delimiter.curly")
            ]
        );
        assert_eq!(
            sros("/configure router \"Base\" autonomous-system 65000"),
            [
                ("/configure", "keyword"),
                ("\"Base\"", "string"),
                ("65000", "number")
            ]
        );
        assert_eq!(
            sros("/show router interface"),
            [("/", "delimiter"), ("show", "keyword")]
        );
        assert_eq!(sros("    exit all"), [("exit all", "keyword")]);
        assert_eq!(sros("        no shutdown"), [("no shutdown", "keyword")]);
        // Only a whole line is an exit or a shutdown.
        assert_eq!(
            sros("exit-policy drop"),
            [("exit-policy", "attribute.name")]
        );
    }

    #[test]
    fn reads_comments_addresses_ports_and_values_of_sr_os() {
        assert_eq!(
            sros("# TiMOS-B-24.7.R1 both/x86_64"),
            [("# TiMOS-B-24.7.R1 both/x86_64", "comment")]
        );
        assert_eq!(
            sros("    address 10.0.0.1/24 # the loopback"),
            [
                ("address", "attribute.name"),
                ("10.0.0.1/24", "number"),
                ("# the loopback", "comment")
            ]
        );
        assert_eq!(
            sros("    prefix 2001:db8::1/64"),
            [("prefix", "attribute.name"), ("2001:db8::1/64", "number")]
        );
        assert_eq!(
            sros("    mac 00:1A:2b:3c:4d:5e"),
            [("mac", "attribute.name"), ("00:1A:2b:3c:4d:5e", "number")]
        );
        assert_eq!(
            sros("    port 1/1/c1/1 {"),
            [
                ("port", "attribute.name"),
                ("1/1/c1/1", "type"),
                ("{", "delimiter.curly")
            ]
        );
        assert_eq!(
            sros("    sap esat-1/1/1:100 create"),
            [("sap", "attribute.name"), ("esat-1/1/1:100", "type")]
        );
        // A port id ends at a space, a brace, a quote or the line's end.
        assert_eq!(
            sros("    weight 1/2,"),
            [
                ("weight", "attribute.name"),
                ("1", "number"),
                ("2", "number")
            ]
        );
        assert_eq!(
            sros("    admin-state enable"),
            [("admin-state", "attribute.name"), ("enable", "keyword")]
        );
        assert_eq!(
            sros("    sap lag-1:10 lag-2"),
            [
                ("sap", "attribute.name"),
                ("lag-1", "type"),
                ("10", "number"),
                ("lag-2", "type")
            ]
        );
        // A word is taken whole: nothing is made of what it holds.
        assert_eq!(
            sros("    description upstream-10.0.0.1"),
            [("description", "attribute.name")]
        );
    }

    #[test]
    fn reads_sr_linux_lines() {
        assert_eq!(
            srlinux("set / interface ethernet-1/1 admin-state enable"),
            [
                ("set", "keyword"),
                ("/", "delimiter"),
                ("ethernet-1/1", "type"),
                ("enable", "keyword")
            ]
        );
        assert_eq!(
            srlinux("    interface ethernet-1/1.0 {"),
            [
                ("interface", "attribute.name"),
                ("ethernet-1/1.0", "type"),
                ("{", "delimiter.curly")
            ]
        );
        assert_eq!(
            srlinux("    export-policy [ a b ]"),
            [
                ("export-policy", "attribute.name"),
                ("[", "delimiter.square"),
                ("]", "delimiter.square")
            ]
        );
        for comment in ["# a note", "// a note", "! a note", "   # a note"] {
            assert_eq!(srlinux(comment), [(comment, "comment")]);
        }
        // SR Linux has comments at the start of a line only.
        assert_eq!(
            srlinux("    description lo0 # not a comment"),
            [("description", "attribute.name"), ("lo0", "type")]
        );
        assert_eq!(srlinux("commit now"), [("commit", "keyword")]);
        assert_eq!(
            srlinux("    mgmt0 system0 lag1 irb0.1"),
            [
                ("mgmt0", "attribute.name"),
                ("system0", "type"),
                ("lag1", "type"),
                ("irb0.1", "type")
            ]
        );
    }

    #[test]
    fn a_string_runs_on_until_its_quote() {
        let (first, state) = tokenize_line(SrLanguageId::Sros, "description \"two \\\" lines", 0);
        assert_eq!(
            first,
            [
                (0..11, "attribute.name"),
                (12..17, "string"),
                (17..19, "string.escape"),
                (19..25, "string")
            ]
        );
        assert_eq!(state, IN_STRING);
        let (second, state) = tokenize_line(SrLanguageId::Sros, "of text\" 10", state);
        assert_eq!(second, [(0..8, "string"), (9..11, "number")]);
        assert_eq!(state, 0);
    }

    #[test]
    fn the_routers_own_indices_are_kept_quiet() {
        let lines = [
            "    persistent-indices {",
            "        description \"Persistent indices are maintained by the system.\"",
            "        vrtr-id { router-name \"1\" vrtr-id 2 }",
            "    }",
            "    router \"Base\" {",
        ];
        let mut state = 0;
        let mut read = Vec::new();
        for line in lines {
            let (tokens, next) = tokenize_line(SrLanguageId::Sros, line, state);
            read.push(
                tokens
                    .into_iter()
                    .map(|(_, token)| token)
                    .collect::<Vec<_>>(),
            );
            state = next;
        }
        assert_eq!(read[0], ["comment", "comment"]);
        assert_eq!(read[1], ["comment"]);
        assert_eq!(read[2], ["comment"]);
        assert_eq!(read[3], ["comment"]);
        assert_eq!(read[4], ["attribute.name", "string", "delimiter.curly"]);
        assert_eq!(state, 0);
    }

    #[test]
    fn an_edit_that_opens_a_string_reads_the_lines_after_it_again() {
        let mut highlighter = highlighter("sros").unwrap();
        let before = Rope::from("description x\nport 1/1/1\nrouter 10\n");
        highlighter.sync(None, &before);
        assert_eq!(
            highlighter.line_tokens(1),
            [(0..4, "attribute.name"), (5..10, "type")]
        );
        // A quote typed at the end of the first line.
        let after = Rope::from("description x\"\nport 1/1/1\nrouter 10\n");
        let point = muxus_ui::gpui_kit::base::input::Point::new;
        let edit = InputEdit {
            start_byte: 13,
            old_end_byte: 13,
            new_end_byte: 14,
            start_position: point(0, 13),
            old_end_position: point(0, 13),
            new_end_position: point(0, 14),
        };
        highlighter.sync(Some(&edit), &after);
        assert_eq!(highlighter.line_tokens(1), [(0..10, "string")]);
        assert_eq!(highlighter.line_tokens(2), [(0..9, "string")]);
        // And closed again: the lines are what they were.
        let closed = Rope::from("description x\"\"\nport 1/1/1\nrouter 10\n");
        let edit = InputEdit {
            start_byte: 14,
            old_end_byte: 14,
            new_end_byte: 15,
            start_position: point(0, 14),
            old_end_position: point(0, 14),
            new_end_position: point(0, 15),
        };
        highlighter.sync(Some(&edit), &closed);
        assert_eq!(
            highlighter.line_tokens(1),
            [(0..4, "attribute.name"), (5..10, "type")]
        );
        assert_eq!(
            highlighter.line_tokens(2),
            [(0..6, "attribute.name"), (7..9, "number")]
        );
    }

    #[test]
    fn other_languages_have_no_sr_highlighter() {
        assert!(highlighter("yaml").is_none());
        assert_eq!(
            muxus_ui::gpui_kit::base::input::InputHighlighter::language(
                &highlighter("srlinux").unwrap()
            )
            .as_ref(),
            "srlinux"
        );
    }
}
