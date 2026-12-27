//! The emulator's state after a corpus of short streams, written out to compare two versions of
//! the engine (rio-vt: a new release against the pinned one) with each other and with xterm.js
//! (`hack/term-oracle.mjs`):
//!
//! ```text
//! MUXUS_TERM_STATES=/tmp/states/engine.txt cargo test -p muxus-term --test it engine_states:: -- --ignored
//! node hack/term-oracle.mjs /tmp/states
//! ```
//!
//! `MUXUS_TERM_RESIZES=500` adds that many made-up resize cases to the corpus (see
//! `random_resizes`), for a new engine release or a change to the resize, and
//! `MUXUS_TERM_MARKS=500` as many for the wrap marks (`random_marks`).
//! `MUXUS_TERM_SCROLLBACK=0` runs the cases with that scrollback instead of 50 lines; the oracle
//! reads the same variable. `MUXUS_TERM_CELL=8x18.4` and `MUXUS_TERM_DPR=1.25` give the cell in
//! CSS pixels and the pixels of the display for one of them, which the rows and columns of a
//! picture depend on: what the header of the browser oracle's files says it measured
//! (`hack/term-oracle-browser.mjs`, which runs xterm.js with its image addon, and
//! `hack/term-oracle-compare.mjs`, which compares its files with these).
//!
//! `engine.txt` holds every step of every case in full (cells with their styles and wrap flags,
//! cursor, modes, replies, events, images), and the hash of the lines after a tenth of each
//! `throughput` stream and two resizes: diff the files of two engine versions. `engine.txt.grid`
//! is the text grid alone, `engine.txt.replies` what the terminal answered in each step and
//! `engine.txt.corpus` the streams, all three for the oracle. `engine.txt.images` is what the
//! terminal holds of pictures and where, in the lines the browser oracle writes.

#[path = "../../examples/throughput/streams.rs"]
mod streams;

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use base64::Engine as _;
use muxus_term::buffer::TextBuffer;
use muxus_term::palette::terminal_scheme;
use muxus_term::style::{CellStyle, StyledCell};
use muxus_term::terminal::{
    ChangedRows, Emulator, EmulatorConfig, EmulatorEvent, PictureProtocol, PictureTile,
};

/// The cell the cases run with, in CSS pixels, and the pixels of the display for one of them:
/// 8 by 16 at 1, or what `MUXUS_TERM_CELL` and `MUXUS_TERM_DPR` say.
fn cell() -> ((f64, f64), f64) {
    let number = |text: &str| text.parse::<f64>().expect("a number of pixels");
    let cell = std::env::var("MUXUS_TERM_CELL").map_or((8.0, 16.0), |cell| {
        let (width, height) = cell.split_once('x').expect("a cell as WIDTHxHEIGHT");
        (number(width), number(height))
    });
    let ratio = std::env::var("MUXUS_TERM_DPR").map_or(1.0, |ratio| number(&ratio));
    (cell, ratio)
}

fn emulator(cols: u16, rows: u16, scrollback: usize) -> Emulator {
    let mut term = Emulator::new(
        EmulatorConfig {
            cols,
            rows,
            scrollback,
        },
        &terminal_scheme(None, &[]).theme,
    );
    let ((width, height), ratio) = cell();
    term.set_pixel_ratio(ratio);
    term.set_cell_size(width, height);
    term
}

/// What the terminal holds of pictures and where, in the lines `hack/term-oracle-browser.mjs`
/// writes for xterm.js's image addon (its header has the format): the two files compare line
/// for line, but for what the addon wrote to the console.
fn pictures(term: &Emulator, out: &mut String) {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let size = |(width, height): (f64, f64)| format!("{width}x{height}");
    let _ = writeln!(
        out,
        "  view cell={} canvas={} buffer={}",
        size(term.cell_size()),
        size(term.canvas_size()),
        if term.is_alt_screen() {
            "alternate"
        } else {
            "normal"
        }
    );
    let pictures = term.pictures();
    let letter = |id: u64| {
        let at = pictures.iter().position(|picture| picture.id == id)?;
        Some(LETTERS.get(at).map_or('+', |letter| char::from(*letter)))
    };
    for picture in &pictures {
        let bitmap = format!("{}x{}", picture.width, picture.height);
        let cell = size(picture.cell);
        let _ = write!(
            out,
            "  img {} id={} proto={} buf={} layer={} z={} cols={} rows={} tiles={} marker={} orig={bitmap} origcell={cell} actual={bitmap} actualcell={cell}",
            letter(picture.id).unwrap_or('?'),
            picture.id,
            match picture.protocol {
                PictureProtocol::Sixel => "sixel",
                PictureProtocol::Iterm => "iterm",
                PictureProtocol::Kitty => "kitty",
            },
            if picture.alternate {
                "alternate"
            } else {
                "normal"
            },
            if picture.bottom { "bottom" } else { "top" },
            picture.z,
            picture.columns,
            picture.rows,
            picture.tiles,
            picture.line,
        );
        if let Some((id, current)) = picture.kitty {
            let _ = write!(out, " kitty={id} current={}", u8::from(current));
        }
        out.push('\n');
    }
    for image in term.kitty_pictures() {
        let _ = writeln!(
            out,
            "  kimg i={} format={} size={}x{} bytes={} o={} shown={}",
            image.id,
            image.format,
            image.width,
            image.height,
            image.bytes,
            if image.compression.is_empty() {
                "-"
            } else {
                &image.compression
            },
            image
                .shown
                .map_or_else(|| "-".to_string(), |id| id.to_string()),
        );
    }
    let mut rows = |lines: &[(usize, Vec<PictureTile>)], keyword: &str| {
        for (line, tiles) in lines {
            let mut mask = vec!['.'; term.cols()];
            // The stretches of one picture with tiles that follow one another: where each
            // starts, its mark, its first tile and its cells.
            let mut runs: Vec<(usize, char, u32, u32)> = Vec::new();
            let mut last: Option<(usize, Option<u64>)> = None;
            for tile in tiles.iter().filter(|tile| tile.col < term.cols()) {
                let mark = match tile.picture {
                    None => '~',
                    Some(id) => letter(id).unwrap_or('?'),
                };
                mask[tile.col] = mark;
                let follows = last == Some((tile.col.wrapping_sub(1), tile.picture))
                    && runs
                        .last()
                        .is_some_and(|(_, _, first, count)| first + count == tile.tile);
                match runs.last_mut() {
                    Some(run) if follows => run.3 += 1,
                    _ => runs.push((tile.col, mark, tile.tile, 1)),
                }
                last = Some((tile.col, tile.picture));
            }
            let (Some(first), Some(end)) = (runs.first(), runs.last()) else {
                continue;
            };
            let runs: Vec<String> = runs
                .iter()
                .map(|(col, mark, tile, count)| format!("{col}:{mark}{tile}+{count}"))
                .collect();
            let _ = writeln!(
                out,
                "  {keyword} {line} |{}| first={} last={} runs={}",
                mask.iter().collect::<String>(),
                first.2,
                end.2 + end.3 - 1,
                runs.join(",")
            );
        }
    };
    rows(&term.picture_lines(), "row");
    rows(term.hidden_picture_lines(), "other");
}

fn events(term: &mut Emulator, out: &mut String) {
    for event in term.take_events() {
        match event {
            EmulatorEvent::Reply(bytes) => {
                let _ = writeln!(out, "  reply {:?}", String::from_utf8_lossy(&bytes));
            }
            other => {
                let _ = writeln!(out, "  event {other:?}");
            }
        }
    }
}

fn dump(term: &Emulator, out: &mut String, full: bool) {
    let cursor = term.cursor();
    let _ = writeln!(
        out,
        "  size {}x{} scrollback {} trimmed {} cursor {:?} alt {} appcursor {} paste {} focus {} kitty {} mouse {:?}/{:?} title {:?} offset {}",
        term.cols(),
        term.rows(),
        term.scrollback_len(),
        term.lines_trimmed(),
        (
            cursor.line,
            cursor.col,
            cursor.visible,
            cursor.shape,
            cursor.blink
        ),
        term.is_alt_screen(),
        term.application_cursor(),
        term.bracketed_paste(),
        term.focus_reporting(),
        term.kitty_keyboard_flags(),
        term.mouse_protocol(),
        term.mouse_encoding(),
        term.title(),
        term.display_offset(),
    );
    let total = term.scrollback_len() + term.rows();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for line in 0..total {
        let cells = term.styled_line(line).unwrap_or_default();
        let wrapped = term.is_wrapped(line);
        let mut text = String::new();
        let mut styles = String::new();
        let mut last = CellStyle::default();
        let mut last_link = None;
        for (col, cell) in cells.iter().enumerate() {
            match cell.width {
                0 => {
                    text.push('<');
                    text.push_str(&cell.text);
                }
                _ if cell.text.is_empty() => text.push('.'),
                _ => text.push_str(&cell.text.replace(' ', "_")),
            }
            if cell.style != last || cell.hyperlink != last_link {
                let _ = write!(styles, " {col}:{:?}", cell.style);
                if let Some(id) = cell.hyperlink {
                    let _ = write!(styles, " link={:?}", term.hyperlink_url(id));
                }
                last = cell.style;
                last_link = cell.hyperlink;
            }
        }
        let row = format!(
            "{line:>4} {} |{text}| n={}{styles}",
            if wrapped { 'w' } else { ' ' },
            cells.len()
        );
        row.hash(&mut hasher);
        if full {
            let short = row
                .replace("CellStyle ", "")
                .replace("underline_color: None, ", "")
                .replace("underline: None, ", "")
                .replace("bold: false, ", "")
                .replace("dim: false, ", "")
                .replace("italic: false, ", "")
                .replace("blink: false, ", "")
                .replace("inverse: false, ", "")
                .replace("invisible: false, ", "")
                .replace("strikethrough: false, ", "")
                .replace("overline: false", "");
            let _ = writeln!(out, "  {short}");
        }
    }
    let _ = writeln!(out, "  lines-hash {:016x}", hasher.finish());
    if term.has_pictures() {
        pictures(term, out);
    }
    let _ = writeln!(out, "  failed {:?}", term.failed_command_lines());
}

struct Case {
    name: &'static str,
    cols: u16,
    rows: u16,
    /// Steps: bytes to write, or a resize.
    steps: Vec<Step>,
}

enum Step {
    Write(Vec<u8>),
    Resize(u16, u16),
    /// The setting "Scrollback lines" changes (xterm.js's `options.scrollback`).
    Scrollback(usize),
    /// "Clear scrollback" (xterm.js's `clear()`).
    Clear,
}

fn w(text: &str) -> Step {
    Step::Write(text.as_bytes().to_vec())
}

fn r(cols: u16, rows: u16) -> Step {
    Step::Resize(cols, rows)
}

fn s(lines: usize) -> Step {
    Step::Scrollback(lines)
}

fn case(name: &'static str, cols: u16, rows: u16, steps: Vec<Step>) -> Case {
    Case {
        name,
        cols,
        rows,
        steps,
    }
}

fn kitty(args: &str, side: usize) -> String {
    let pixels = base64::engine::general_purpose::STANDARD.encode(vec![200u8; side * side * 4]);
    format!("\x1b_G{args},f=32,s={side},v={side};{pixels}\x1b\\")
}

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

fn iterm() -> String {
    let size = base64::engine::general_purpose::STANDARD
        .decode(PNG)
        .unwrap()
        .len();
    format!("\x1b]1337;File=inline=1;size={size}:{PNG}\x07")
}

fn lines(count: usize) -> String {
    (0..count).map(|n| format!("line {n}\r\n")).collect()
}

fn corpus() -> Vec<Case> {
    let long = "The quick brown fox jumps over the lazy dog and keeps running";
    vec![
        case(
            "wrap-basic",
            20,
            6,
            vec![
                w(long),
                w("\r\nnext"),
                r(30, 6),
                r(12, 6),
                r(20, 4),
                r(20, 9),
            ],
        ),
        case(
            "pending-wrap-cr-lf",
            10,
            4,
            vec![w("0123456789"), w("\r\nab"), w("0123456789"), w("X")],
        ),
        case(
            "pending-wrap-home",
            10,
            4,
            vec![w("0123456789\x1b[HX"), w("\r\n0123456789\x1b[2;5HY")],
        ),
        case(
            "pending-wrap-decstbm",
            10,
            4,
            vec![w("0123456789\x1b[1;3rX"), w("\x1b[r")],
        ),
        case(
            "pending-wrap-decom",
            10,
            4,
            vec![w("\x1b[2;3r0123456789\x1b[?6hX\x1b[?6l\x1b[r")],
        ),
        case("pending-wrap-ed0", 10, 4, vec![w("0123456789\x1b[JX")]),
        case("pending-wrap-ed1", 10, 4, vec![w("0123456789\x1b[1JX")]),
        case(
            "pending-wrap-el",
            10,
            4,
            vec![w("0123456789\x1b[KX"), w("\r\n0123456789\x1b[1KY")],
        ),
        case(
            "pending-wrap-autowrap-off",
            10,
            4,
            vec![w("0123456789\x1b[?7lXY\x1b[?7hZW")],
        ),
        case(
            "pending-wrap-altscreen",
            10,
            4,
            vec![w("0123456789\x1b[?1049hA\x1b[?1049lB")],
        ),
        case(
            "pending-wrap-cursor-moves",
            10,
            4,
            vec![
                w("0123456789\x1b[DX"),
                w("\r\n0123456789\x1b[CY"),
                w("\r\n0123456789\x1b[AZ"),
            ],
        ),
        case(
            "pending-wrap-resize",
            10,
            4,
            vec![w("0123456789"), r(12, 4), w("X"), r(8, 4), w("Y")],
        ),
        case(
            "pending-wrap-tab-bs",
            10,
            4,
            vec![w("0123456789\tX"), w("\r\n0123456789\x08Y")],
        ),
        case(
            "decsc-decrc-pending-wrap",
            10,
            4,
            vec![w("0123456789\x1b7\x1b[2;2Hq\x1b8X")],
        ),
        case(
            "decsc-decrc-sgr-charset",
            20,
            4,
            vec![w(
                "\x1b[1;31m\x1b(0\x1b7\x1b[0m\x1b(Bqqq\x1b8qqq\x1b[0m\x1b(B",
            )],
        ),
        case(
            "decsc-decrc-origin",
            20,
            6,
            vec![w(
                "\x1b[2;4r\x1b[?6h\x1b[2;3H\x1b7\x1b[?6l\x1b[1;1HA\x1b8B\x1b[?6l\x1b[r",
            )],
        ),
        case(
            "decrc-nothing-saved",
            20,
            4,
            vec![w("\x1b[1;31mabc\r\ndef\x1b8X")],
        ),
        case("csi-s-u", 20, 4, vec![w("ab\x1b[scd\r\nef\x1b[uX")]),
        case(
            "alt-1049-decsc-inside",
            20,
            4,
            vec![w("abc\x1b[?1049h\x1b[2;2H\x1b7zz\x1b[?1049lX"), w("\x1b8Y")],
        ),
        case(
            "alt-1049-twice",
            20,
            4,
            vec![w("abc\x1b[?1049hfull\x1b[?1049hQ"), w("\x1b[?1049lR")],
        ),
        case(
            "alt-47-1047-1048",
            20,
            4,
            vec![
                w("abc\x1b[?47hone\x1b[?47l1"),
                w("\x1b[?1047htwo\x1b[?1047l2"),
                w("\x1b[?1048h\r\nq\x1b[?1048l3"),
            ],
        ),
        case(
            "alt-cursor-style",
            20,
            4,
            vec![w(
                "\x1b[4 q\x1b[?25l\x1b[?1049h\x1b[2 q\x1b[?25h\x1b[?1049l",
            )],
        ),
        case(
            "ind-nel-ri-region",
            20,
            6,
            vec![
                w(&lines(5)),
                w("\x1b[2;4r\x1b[4;1H\x1bDind\x1bEnel\x1b[2;1H\x1bMri"),
                w("\x1b[6;1H\x1bDbelow\x1b[1;1H\x1bMabove\x1b[r"),
            ],
        ),
        case(
            "cuu-cud-region",
            20,
            6,
            vec![
                w(&lines(5)),
                w("\x1b[2;4r\x1b[3;1H\x1b[9AA\x1b[9BB\x1b[6;1H\x1b[9AC\x1b[1;1H\x1b[9BD\x1b[r"),
            ],
        ),
        case("vt-ff", 20, 6, vec![w("a\x0bb\x0cc\r\nd")]),
        case("rep", 10, 4, vec![w("a\x1b[3bX"), w("\r\nb\x1b[1000bY")]),
        case(
            "cht-cbt",
            30,
            4,
            vec![w("a\x1b[2IX\x1b[1ZY\x1b[99IZ\x1b[99ZW")],
        ),
        case(
            "tabs",
            30,
            4,
            vec![
                w("\x1b[3g\x1b[1;5H\x1bH\x1b[1;11H\x1bH\ra\tb\tc\td"),
                w("\r\n\x1b[?5W1\t2\t3"),
            ],
        ),
        case(
            "decslrm",
            20,
            6,
            vec![
                w("\x1b[?69h\x1b[5;10sabcdefghijklmnop"),
                w("\x1b[2;1H\x1b[2@X\x1b[?69l"),
                w("\r\nafter"),
            ],
        ),
        case("sync-complete", 20, 4, vec![w("a\x1b[?2026hb\x1b[?2026lc")]),
        case(
            "sync-open",
            20,
            4,
            vec![
                w("a\x1b[?2026hbc"),
                w("def"),
                w("\x1b[?2026$p"),
                w("\x1b[?2026lg"),
            ],
        ),
        case(
            "sync-query",
            20,
            4,
            vec![
                w("\x1b[?2026$p\x1b[?2026h\x1b[?2026$p"),
                w("\x1b[?2026l\x1b[?2026$p"),
            ],
        ),
        case(
            "wide-last-col",
            6,
            4,
            vec![w("abcde中x"), w("\r\nabcd中中y")],
        ),
        case("emoji", 20, 4, vec![w("a❤️b👨‍💻c🇩🇪d✈️e☺f"), w("\r\n1️⃣x👍🏽y")]),
        case(
            "combining",
            20,
            4,
            vec![
                w("e\u{301}a\u{308}\u{301}o"),
                w(&format!("\r\nz{}x", "\u{301}".repeat(40))),
            ],
        ),
        case(
            "jamo",
            20,
            4,
            vec![
                w("\u{1100}\u{1161}\u{11a8}x한y"),
                w("\r\n\u{1100}x\u{1161}y"),
            ],
        ),
        case(
            "wide-overwrite",
            10,
            4,
            vec![
                w("中中中中\x1b[1;2HX\x1b[1;6HY"),
                w("\x1b[2;1H中中中\x1b[2;2H\x1b[P"),
                w("\x1b[3;1H中中中\x1b[3;2H\x1b[@"),
            ],
        ),
        case(
            "sgr-colors",
            30,
            4,
            vec![
                w(
                    "\x1b[31ma\x1b[38;5;200mb\x1b[38;2;1;2;3mc\x1b[38;5;300md\x1b[38;2;300;0;0me\x1b[37mf\x1b[40mg\x1b[0mh",
                ),
                w(
                    "\r\n\x1b[38:2::9:8:7mi\x1b[58:5:9m\x1b[4:3mj\x1b[0m\x1b[4:5mk\x1b[21ml\x1b[0m\x1b[53mm\x1b[9mn\x1b[2mo\x1b[8mp\x1b[5mq\x1b[7mr\x1b[0m",
                ),
            ],
        ),
        case(
            "sgr-private",
            30,
            4,
            vec![w("\x1b[>4;2ma\x1b[?4mb\x1b[>4mc\x1b[=1md")],
        ),
        case(
            "csi-private-forms",
            30,
            4,
            vec![w(
                "a\x1b[?5W\x1b[>0q\x1b[=c\x1b[>c\x1b[c\x1b[?1;2J\x1b[>2Kb\x1b[<1Tc\x1b[?2Kd",
            )],
        ),
        case(
            "erase-wrapped",
            10,
            6,
            vec![w("0123456789abcdefghij0123\x1b[2;3H\x1b[J"), r(20, 6)],
        ),
        case(
            "erase-wrapped-ed1",
            10,
            6,
            vec![w("0123456789abcdefghij0123\x1b[2;3H\x1b[1J"), r(20, 6)],
        ),
        case(
            "erase-el-ech",
            10,
            4,
            vec![w(
                "0123456789\r\n\x1b[41m\x1b[K\x1b[0mab\x1b[3X\x1b[1;4H\x1b[1K\x1b[1;8H\x1b[0K",
            )],
        ),
        case(
            "decsca-decsed",
            10,
            4,
            vec![
                w("ab\x1b[1\"qCD\x1b[0\"qef\x1b[?2Jg"),
                w("\r\nab\x1b[1\"qCD\x1b[0\"qef\x1b[?2K"),
                w("\x1b[H\x1b[2K"),
            ],
        ),
        case(
            "ed2-scrolls",
            20,
            4,
            vec![
                w("one\r\ntwo\x1b[2Jthree"),
                w("\x1b[3J"),
                w("\x1b[?1049hx\x1b[2Jy\x1b[?1049l"),
            ],
        ),
        case(
            "osc8",
            30,
            4,
            vec![w(
                "\x1b]8;;https://a.example/x;y\x1b\\link\x1b]8;;\x1b\\ plain \x1b]8;id=1;https://b.example\x07two\x1b]8;;\x07",
            )],
        ),
        case(
            "titles",
            30,
            4,
            vec![w(
                "\x1b]0;both\x07\x1b]2;title\x1b\\\x1b]1;icon\x07\x1b[22t\x1b]2;pushed\x07\x1b[23t\x07",
            )],
        ),
        case(
            "reports",
            30,
            6,
            vec![
                w(
                    "\x1b[c\x1b[>c\x1b[=c\x1b[5n\x1b[6n\x1b[?6n\x1b[>q\x1b[?u\x1b[18t\x1b[14t\x1b[16t\x1b[?25$p\x1b[?7$p\x1b[4$p\x1b[20$p\x1b[?1049$p\x1b[?2004$p\x1b[?1$p\x1b[?12$p\x1b[?69$p\x1b[?1004$p\x1b[?2027$p\x1b[?2031$p\x1b[?996n\x1b[?15n\x1b[?26n\x1b[x\x1b[1x",
                ),
                w("\x1b[3;5H\x1b[6n\x1b[2;4r\x1b[?6h\x1b[2;2H\x1b[6n\x1b[?6n\x1b[?6l\x1b[r"),
                w("\x1bP$qm\x1b\\\x1bP$qr\x1b\\\x1bP$q q\x1b\\\x1bP+q544e\x1b\\\x1bP$qs\x1b\\"),
                w("\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07\x1b]4;1;?\x07\x1b]52;c;?\x07\x1b[#R"),
            ],
        ),
        // Without mode 12 (the cursor's blinking), which xterm.js answers from an option.
        case(
            "decrqm",
            30,
            6,
            vec![
                w(
                    "\x1b[?1$p\x1b[?3$p\x1b[?6$p\x1b[?7$p\x1b[?8$p\x1b[?9$p\x1b[?25$p\x1b[?47$p\x1b[?66$p\x1b[?67$p\x1b[?69$p\x1b[?1000$p\x1b[?1002$p\x1b[?1003$p\x1b[?1004$p\x1b[?1005$p\x1b[?1006$p\x1b[?1007$p\x1b[?1015$p\x1b[?1016$p\x1b[?1042$p\x1b[?1047$p\x1b[?1048$p\x1b[?1049$p\x1b[?2004$p\x1b[?2026$p\x1b[?2027$p\x1b[?9001$p\x1b[?70000$p\x1b[2$p\x1b[4$p\x1b[12$p\x1b[20$p\x1b[99$p",
                ),
                w(
                    "\x1b[?1;6;66;2004h\x1b[?7;25l\x1b[4h\x1b[?1003h\x1b[?1016h\x1b[?1049h\x1b[?1$p\x1b[?6$p\x1b[?7$p\x1b[?9$p\x1b[?25$p\x1b[?47$p\x1b[?66$p\x1b[?1000$p\x1b[?1003$p\x1b[?1006$p\x1b[?1016$p\x1b[?1047$p\x1b[?1049$p\x1b[?2004$p\x1b[4$p",
                ),
            ],
        ),
        case(
            "kitty-keyboard",
            30,
            4,
            vec![
                w(
                    "\x1b[?u\x1b[>1u\x1b[?u\x1b[>8u\x1b[?u\x1b[<u\x1b[?u\x1b[=5;1u\x1b[?u\x1b[<9u\x1b[?u",
                ),
                w("\x1b[?1049h\x1b[?u\x1b[>3u\x1b[?u\x1b[?1049l\x1b[?u"),
            ],
        ),
        case(
            "modes",
            30,
            4,
            vec![
                w("\x1b[?1h\x1b[?2004h\x1b[?1004h\x1b[?1000h\x1b[?1006h\x1b[?25l\x1b[5 q"),
                w("\x1b[?1l\x1b[?1003h\x1b[?1016h"),
                w("\x1bc"),
            ],
        ),
        case(
            "ris-split",
            20,
            4,
            vec![w("abc\x1b[31m\x1bc\x1b["), w("32mgreen")],
        ),
        case(
            "scroll-region-scrollback",
            20,
            6,
            vec![
                w(&lines(10)),
                w("\x1b[2;5r\x1b[5;1H\r\na\r\nb\r\nc\x1b[r\x1b[6;1H\r\nd\r\ne"),
            ],
        ),
        case(
            "il-dl-su-sd",
            20,
            6,
            vec![
                w(&lines(5)),
                w("\x1b[2;1H\x1b[2L\x1b[4;1H\x1b[M\x1b[2S\x1b[T"),
                w("\x1b[3;5r\x1b[4;1H\x1b[L\x1b[2S\x1b[r"),
            ],
        ),
        case(
            "ich-dch-insert",
            20,
            4,
            vec![w("abcdef\x1b[1;3H\x1b[2@\x1b[1;6H\x1b[P\x1b[4hXY\x1b[4lZ")],
        ),
        case(
            "charsets",
            20,
            4,
            vec![w("\x1b(0lqk\x1b(B lqk \x1b)0\x0elqk\x0flqk")],
        ),
        case(
            "decaln-misc",
            10,
            4,
            vec![w("\x1b#8\x1b[2;2Hx\x1b[1;1H\x1b[4;1H\n")],
        ),
        case("lnm-c1", 20, 4, vec![w("a\nb\x1b[20hc\nd\x1b[20le\nf")]),
        case("bell-bs-cr", 20, 4, vec![w("abc\x08\x08X\rY\x07\x07")]),
        case(
            "resize-cursor-wrapped-line",
            20,
            6,
            vec![
                w("short\r\n"),
                w(long),
                r(12, 6),
                w("!"),
                r(40, 6),
                w("?"),
                r(20, 6),
            ],
        ),
        case(
            "prompt-first-row-wider",
            20,
            6,
            vec![
                w("line 0\r\nline 1\r\n$ abcdefghijklmnopqrstuvwxyz0123"),
                w("\x1b[3;5H"),
                r(40, 6),
                w("#"),
            ],
        ),
        case(
            "prompt-first-row-narrower",
            20,
            6,
            vec![
                w("line 0\r\nline 1\r\n$ abcdefghijklmnopqrstuvwxyz0123"),
                w("\x1b[3;5H"),
                r(12, 6),
                w("#"),
            ],
        ),
        case(
            "prompt-end-wider",
            20,
            6,
            vec![
                w("line 0\r\nline 1\r\n$ abcdefghijklmnopqrstuvwxyz0123"),
                r(40, 6),
                w("#"),
            ],
        ),
        case(
            "prompt-end-narrower",
            20,
            6,
            vec![
                w("line 0\r\nline 1\r\n$ abcdefghijklmnopqrstuvwxyz0123"),
                r(12, 6),
                w("#"),
            ],
        ),
        case(
            "prompt-short-narrower",
            20,
            6,
            vec![
                w("line 0\r\nline 1\r\n$ abcdefghijkl"),
                r(12, 6),
                w("#"),
                r(20, 6),
            ],
        ),
        case(
            "resize-cursor-mid",
            20,
            6,
            vec![
                w(&lines(4)),
                w(long),
                w("\x1b[2;3H"),
                r(10, 6),
                w("#"),
                r(25, 6),
            ],
        ),
        case(
            "resize-scrollback",
            20,
            4,
            vec![
                w(&format!("{}{long}\r\n{long}{long}\r\n$ ", lines(8))),
                r(11, 4),
                r(33, 7),
                r(20, 2),
                r(20, 12),
                r(7, 3),
                r(20, 4),
            ],
        ),
        case(
            "resize-saved-cursor",
            20,
            6,
            vec![
                w(&lines(3)),
                w(long),
                w("\x1b7\r\nmore"),
                r(10, 6),
                w("\x1b8S"),
                r(30, 6),
            ],
        ),
        case(
            "resize-alt",
            20,
            6,
            vec![
                w(&lines(8)),
                w("\x1b[?1049h\x1b[H0123456789abcdefghij\r\nrow2\r\nrow3\r\nrow4\r\nrow5\r\nrow6"),
                r(10, 4),
                w("X"),
                r(25, 8),
                w("\x1b[?1049l"),
                w("back"),
            ],
        ),
        case(
            "resize-alt-saved",
            20,
            6,
            vec![
                w("\x1b[?1049h\x1b[6;18H\x1b7"),
                r(10, 3),
                w("\x1b8X\x1b[?1049l"),
            ],
        ),
        case(
            "resize-shorter-taller",
            20,
            10,
            vec![
                w(&lines(8)),
                w("$ "),
                r(20, 4),
                w("ls"),
                r(20, 10),
                r(20, 3),
                r(20, 20),
            ],
        ),
        case(
            "resize-wide-chars",
            10,
            6,
            vec![
                w("\x1b[31;44m中中中中中中中中\x1b[0m\r\nab中中中中中x"),
                r(7, 6),
                r(9, 6),
                r(16, 6),
            ],
        ),
        case(
            "resize-marks",
            20,
            6,
            vec![
                w("\x1b]133;A\x07$ false\r\n\x1b]133;C\x07out\r\n\x1b]133;D;1\x07\x1b]133;A\x07$ "),
                w(long),
                w("\r\n\x1b]133;D;2\x07\x1b]133;A\x07$ "),
                r(10, 6),
                r(30, 6),
            ],
        ),
        case(
            "osc7-133",
            30,
            4,
            vec![w(
                "\x1b]7;file://host/tmp/a%20b\x07\x1b]133;A\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07\x1b]133;D;0\x07\x1b]633;P;Cwd=/x\x07",
            )],
        ),
        case(
            "sixel",
            20,
            6,
            vec![
                w("a\r\n\x1bPq#0;2;100;0;0#0~~~~-~~~~\x1b\\b"),
                w("\r\n\r\n\r\n\r\n\r\n\r\nz"),
                r(10, 6),
            ],
        ),
        case(
            "sixel-tall",
            20,
            6,
            vec![w(&format!(
                "\x1bPq#0;2;0;100;0#0{}\x1b\\X",
                "!30~-".repeat(8)
            ))],
        ),
        case(
            "kitty-basic",
            20,
            6,
            vec![
                w(&format!("x\r\n{}y", kitty("a=T", 2))),
                w(&format!("\r\n{}z", kitty("a=T,i=7,c=4,r=2", 4))),
                w(&format!("\r\n{}q", kitty("a=T,i=8,C=1,z=-5", 4))),
                w("\r\n\r\n\r\n\r\n\r\n\r\n\r\n"),
                r(12, 6),
            ],
        ),
        case(
            "kitty-alt-screen",
            20,
            6,
            vec![
                w(&format!("p{}", kitty("a=T,i=1", 2))),
                w(&format!("\x1b[?1049h{}", kitty("a=T,i=2", 2))),
                w("\x1b[?1049l"),
                w("\x1b[?1049h"),
                w("\x1b[?1049l"),
            ],
        ),
        case(
            "kitty-delete",
            20,
            6,
            vec![
                w(&format!(
                    "{}\r\n\r\n{}\x1b[5;10H{}",
                    kitty("a=T,i=1", 2),
                    kitty("a=T,i=2", 2),
                    kitty("a=T,i=3", 2)
                )),
                w("\x1b_Ga=d,d=x,x=1\x1b\\"),
                w("\x1b_Ga=d,d=y,y=5\x1b\\"),
                w("\x1b_Ga=d,d=p,x=1,y=3\x1b\\"),
                w("\x1b_Ga=d,d=a\x1b\\"),
            ],
        ),
        case(
            "kitty-delete-id",
            20,
            6,
            vec![
                w(&format!("{}{}", kitty("a=T,i=1", 2), kitty("a=T,i=2", 2))),
                w("\x1b_Ga=d,d=i,i=1\x1b\\"),
                w("\x1b_Ga=d,d=I,i=2\x1b\\"),
            ],
        ),
        case(
            "kitty-query-frames",
            20,
            6,
            vec![
                w(&kitty("a=q,i=31", 1)),
                w(&kitty("a=t,i=5", 2)),
                w("\x1b_Ga=p,i=5,c=2,r=1\x1b\\"),
                w(&kitty("a=f,i=5,r=1", 2)),
                w(&kitty("a=f,i=5", 2)),
                w("\x1b_Ga=a,i=5,c=2\x1b\\"),
            ],
        ),
        case(
            "kitty-chunked",
            20,
            6,
            vec![w(
                "\x1b_Ga=T,i=9,f=32,s=1,v=1,m=1;/////\x1b\\\x1b_Gm=0;w==\x1b\\k",
            )],
        ),
        case(
            "kitty-scroll-region",
            20,
            6,
            vec![
                w(&format!("{}\x1b[2;1H{}", lines(5), kitty("a=T,i=1", 2))),
                w("\x1b[2;4r\x1b[4;1H\r\n\r\n\x1b[r"),
                w("\x1b[2S"),
                w("\x1b[6;1H\r\n\r\n"),
            ],
        ),
        case(
            "iterm",
            20,
            6,
            vec![
                w(&format!("i{}j", iterm())),
                w(&format!(
                    "\r\n\x1b]1337;File=inline=1;width=3;height=2;preserveAspectRatio=0:{PNG}\x07k"
                )),
                w("\r\n\r\n\r\n\r\n\r\n\r\n"),
            ],
        ),
        case(
            "image-erase",
            20,
            6,
            vec![
                w(&format!(
                    "{}\r\n\r\n{}",
                    kitty("a=T,i=1", 2),
                    kitty("a=T,i=2", 2)
                )),
                w("\x1b[2J"),
                w("\x1b[3J"),
                w(&kitty("a=T,i=3", 2)),
                w("\x1bc"),
            ],
        ),
        case("scrollback-limit", 20, 4, vec![w(&lines(200)), w(long)]),
        case(
            "long-osc",
            20,
            4,
            vec![
                w(&format!("a\x1b]2;{}\x07b", "t".repeat(5000))),
                w(&format!(
                    "\x1b]8;;https://x.example/{}\x07c\x1b]8;;\x07",
                    "u".repeat(3000)
                )),
            ],
        ),
        case(
            "dcs-apc-pm-sos",
            20,
            4,
            vec![w(
                "a\x1bPunknown\x1b\\b\x1b_unknown\x1b\\c\x1b^pm\x1b\\d\x1bXsos\x1b\\e",
            )],
        ),
        case(
            "decfra-deccra",
            20,
            6,
            vec![
                w("\x1b[88;1;1;3;10$x"),
                w("\x1b[1;1;2;5;1;4;8;1$v"),
                w("\x1b[2;2;3;4$z"),
                w("\x1b[27;1;1;1;3$x"),
            ],
        ),
        case(
            "decdhl-decscnm",
            20,
            4,
            vec![w("\x1b[?5h\x1b#3top\r\n\x1b#4top\x1b[?5l")],
        ),
        case(
            "utf8-invalid",
            20,
            4,
            vec![
                Step::Write(b"a\xffb\xc3(c\xe2\x82d\xf0\x9f\x98".to_vec()),
                Step::Write(b"\x80e".to_vec()),
            ],
        ),
        case(
            "c1-8bit",
            20,
            4,
            vec![Step::Write(b"a\xc2\x9b31mb\xc2\x85c".to_vec())],
        ),
        // The character sets: the national ones, the four places and the shifts between
        // them, what DECSC keeps, and REP through a set.
        case(
            "charset-national",
            24,
            4,
            vec![
                w("\x1b(A#a\x1b(4[]|\x1b(K@[\\]{|}~\x1b(B#[\r\n"),
                w("\x1b(C[\\]\x1b(5{|}\x1b(R#@\x1b(Q@[\x1b(Y#\\\x1b(E@[\x1b(6\\]\x1b(Z#@\r\n"),
                w("\x1b(H@[\x1b(7\\]\x1b(=#@_\x1b(0_`a~\x1b(1q\x1b(B"),
            ],
        ),
        case(
            "charset-shifts",
            24,
            3,
            vec![
                w("\x1b)0\x1b*A\x1b+K"),
                w("q\x0eq\x0fq\x1bnq#\x1boq@\x1b~q\x1b}#\x1b|@\x0fq"),
            ],
        ),
        case(
            "charset-places",
            24,
            3,
            vec![w(
                "\x1b-0\x0eq\x0f\x1b.A\x1bn#\x0f\x1b/Aq#\x1b(0q\x1b%@q\x1b(0\x0eq\x1b%Gq\x1b(#0q",
            )],
        ),
        case(
            "charset-saved",
            24,
            3,
            vec![
                w("\x1b)0\x1b7\x1b(A\x1b)B\x1b+K\x1bo@\x1b8#\x0eq\x0f\x1bo@\x0f\r\n"),
                w("\x1b(0\x1b[!pq#\x0eq\x1b8\x0eq\x0fq\r\n"),
                w("\x1b(0\x1b)0\x1b[?2hq\x0eq\x0f\x1b[?1049h\x1b(A#\x1b[?1049l#"),
            ],
        ),
        case(
            "charset-rep",
            24,
            3,
            vec![w(
                "\x1b(4]\x1b[2b[\x1b[b\x1b(0_\x1b[bq\x1b[2b\x1b(Be\u{301}\x1b(4\x1b[b\x1b(B",
            )],
        ),
        // What xterm.js has no handler for, where the engine has one.
        case(
            "esc-unknown",
            20,
            3,
            vec![w(
                "ab\x1b6c\x1b9d\x1bVe\x1bWf\x1bZg\x1b[1;1H\x1b6X\x1b[1;20H\x1b9Y",
            )],
        ),
        case(
            "csi-unknown",
            20,
            5,
            vec![
                w("abc\x1b[62;1\"p\x1b[>4;1m\x1b[#{\x1b[=c\x1b[?3hd\x1b[?3le\x1b[3 Xf"),
                w("\x1b[1^g\x1b[2:3eh\x1b[2:3bi\x1b[1;2:3Hj\x1b[?T\x1b[>Sk"),
            ],
        ),
        // A character that is not ASCII inside a sequence ends it, and is dropped.
        case(
            "non-ascii-in-sequences",
            24,
            4,
            vec![
                Step::Write(b"a\x1b\xc3\xa93S\x1b[?\xc2\xad47h\x1b(\xc3\xa9B".to_vec()),
                Step::Write(
                    b"\r\nb\x1bP\xc3\xa9q\x1b\\c\x1b_\xc3\xa9x\x1b\\d\x1b^\xc3\xa9\x1b\\e".to_vec(),
                ),
                Step::Write(
                    b"\r\nf\x1b[1?\xc3\xa9hg\x1b[1 \xc3\xa9qh\x1b]0;\xc3\xa9\x07i\x1b[2b".to_vec(),
                ),
            ],
        ),
        // Controls inside a sequence act at once, and a private marker after one counts
        // only where xterm.js reads the sequence by its table: begun at the end of a write.
        case(
            "controls-in-sequences",
            12,
            6,
            vec![
                w("abc\r\ndef\x1b[\x08?1J|\x1b[?\x081Jg\r\n"),
                w("hij\x1b[\x7f?1Kk\x1b["),
                w("\x08?1Kl\x1b"),
                w("[\x08?1Km\r\n"),
                w("nop\x1b[1\x08\x08Xq\x1b[1"),
                w("\rr\x1b]0;t\x1b[\x08?2Ks\x1b^x\x1b[\x08?1Kt"),
            ],
        ),
        // A sequence xterm.js passes over leaves the character printed last as it is, and
        // so does a string that is dropped before it ends.
        case(
            "rep-after-nothing",
            30,
            3,
            vec![
                w("a\x1b[1?h\x1b[2bb\x1b[5=m\x1b[bc\x1b[1 2q\x1b[b\r\n"),
                w("d\x1b^zz\x1b[2be\x1bXy\x07y\x1b\\\x1b[bf\x1bP\x1b[2bg\x1b_\x18\x1b[b\r\n"),
                Step::Write(
                    b"v\x1b]0;t\xc2\x9b3bw\x1b^\xc2\x9c\x1b[2bx\x1bPq\xc2\x9c\x1b[b".to_vec(),
                ),
            ],
        ),
        case(
            "sos-pm-bel",
            20,
            3,
            vec![w("a\x1b^x\x07y\x1b\\b\x1bXq\x07r\x18c\x1b^\r\n\x08\x1b\\d")],
        ),
        // What the emulator does on top of the engine, held against xterm.js itself.
        case(
            "decsc-scroll",
            10,
            3,
            vec![
                w("a\r\nb\r\nc\x1b7\r\nd\r\ne\x1b8X"),
                w("\r\n\r\n\r\nf\x1b8Y"),
            ],
        ),
        case(
            "decsc-scroll-full",
            10,
            3,
            vec![w(&"l\r\n".repeat(60)), w("m\x1b7\r\n\r\nz\x1b8X")],
        ),
        case(
            "dl-su-first-row",
            20,
            5,
            vec![
                w("line 0\r\nline 1\r\nline 2\r\nline 3\r\nline 4"),
                w("\x1b[1;4H\x1b[MX"),
                w("\x1b[1;3r\x1b[S\x1b[r"),
                w("\x1b[5;1H\n"),
            ],
        ),
        case(
            "alt-47-mixed-1049",
            20,
            4,
            vec![
                w("ab\x1b7cd\x1b[?47hxyz\x1b[?1049lX"),
                w("\r\nq\x1b[?1049hinside\x1b[?47lY"),
                w("\x1b[31m\x1b[?1047hr\x1b[32m\x1b[?1047lg"),
            ],
        ),
        case(
            "pending-wrap-cht-ed1",
            10,
            4,
            vec![w("0123456789\x1b[IX"), w("\x1b[2;10Hy\x1b[1Jz")],
        ),
        case(
            "resize-rewrap-below-wider",
            10,
            6,
            vec![
                w("line 0\r\nline 1\r\nline 2\r\nline 3\r\n"),
                w("The quick brown fox jumps over the lazy dog and keeps running"),
                w("\x1b[2;3H"),
                r(20, 6),
                w("#"),
                r(25, 6),
            ],
        ),
        case(
            "resize-blank-below",
            20,
            8,
            vec![
                w("old 0\r\nold 1\r\nold 2\r\n\x1b[2J\x1b[H"),
                w("The quick brown fox jumps over the lazy dog\r\n$ "),
                r(10, 8),
                w("#"),
                r(30, 8),
                w("#"),
            ],
        ),
        case(
            "resize-rewrap-below-no-scrollback",
            20,
            10,
            vec![
                w("ab\r\nThe quick brown fox jumps over the lazy dog and keeps running"),
                w("\x1b[1;3H"),
                r(10, 10),
                w("#"),
                r(40, 10),
                w("#"),
            ],
        ),
        // The cursor's line is left out of a rewrap only while no line below it takes more
        // rows: xterm.js finds the line by a count those rows move.
        case(
            "resize-cursor-line-with-longer-below",
            20,
            6,
            vec![
                w("old 0\r\nold 1\r\nold 2\r\nold 3\r\nold 4\r\nold 5\r\n"),
                w("The quick brown fox jumps over\r\nthe lazy dog and runs far away\r\n$ "),
                w("\x1b[3;5H"),
                r(12, 6),
                w("#"),
                r(20, 6),
                w("#"),
            ],
        ),
        // ED 2 scrolls the rows down to the last one with text, no further.
        case(
            "ed2-scrolls-the-text-only",
            20,
            6,
            vec![
                w("one\r\ntwo\r\n\x1b[5;3H\x1b[2J"),
                w("c"),
                w("\x1b[2J\x1b[2J"),
                w("d"),
            ],
        ),
        // Rows cut from the bottom take the end of a wrapped line with them.
        case(
            "resize-shorter-cuts-a-wrapped-line",
            20,
            6,
            vec![
                w("The quick brown fox jumps over the lazy dog and runs\x1b[1;4H"),
                r(20, 2),
                w("#"),
                r(12, 4),
                w("#"),
            ],
        ),
        // VPR goes down past the end of the scroll region, and in origin mode counts the row
        // it comes to from the region's first.
        case(
            "vpr-leaves-the-region",
            10,
            6,
            vec![
                w("\x1b[2;3r\x1b[2;1Hab\x1b[3e#"),
                w("\x1b[2;1H\x1b[1B\x1b[1B#"),
                w("\x1b[2;4r\x1b[?6h\x1b[1e#\x1b[1e#\x1b[9e#"),
            ],
        ),
        // A run of soft hyphens prints nothing and still mends the wide character the cursor
        // is on; among other characters a soft hyphen is not there at all.
        case(
            "soft-hyphen-alone",
            10,
            3,
            vec![
                w("ab中cd中\x1b[4G"),
                w("\u{ad}"),
                w("x\u{ad}y\u{ad}\u{301}"),
                w("\x1b[8G\u{ad}\u{ad}\rq\u{ad}"),
            ],
        ),
        // DECRC brings back which character set was shifted in, and leaves the sets alone
        // while the cursor was never saved.
        case(
            "shift-out-saved",
            10,
            3,
            vec![
                w("\x1b(0\x1b8q\x1b(B"),
                w("\x1b)0\x0e\x1b7\x0fq\x1b8q"),
                w("\x0f\x1b[!p\x1b8q\x1b[?1049h\x1b[?1049lq"),
            ],
        ),
        // Without autowrap the last column is written over and over: a wide character before
        // it keeps its left half, one that does not fit is left out, and what joins after
        // that goes to the cell before the cursor, which is two columns wide from then on.
        case(
            "nowrap-edge",
            6,
            3,
            vec![
                w("\x1b[?7labcd中e"),
                w("f"),
                w("\r\nabcd中\x1b[6G中"),
                w("\r\nabcd中中"),
                w("g中h中\u{301}\u{301}\x1b[2b"),
                w("\x1b[2;1Habcd中e\0f\x1b[2;5H中\x7f中"),
                w("\x1b[1;1Habcd中e\x1b[?7h\x1b[1;5Hq"),
                w("\x1b[?7l\x1b[3;1Habcd中e\x1b[?7h\x1b[3;4H中"),
            ],
        ),
        // A cursor two past the last column, after a character without a width, comes back by
        // one with a line feed and still wraps.
        case(
            "linefeed-past-the-edge",
            5,
            4,
            vec![
                w("=====\x1b[m\u{301}\npq"),
                w("\r\n=====\x1b[m\u{301}\x1b[m\u{301}\x1b[6n"),
                w("\r\n=====\npq"),
            ],
        ),
        // A wide character that is inserted where it has no room wraps, and the row below the
        // scroll region still continues the region's last.
        case(
            "insert-wraps-in-a-region",
            8,
            5,
            vec![
                w("abcdefghijklmnopqrstuvwxyzABCD"),
                w("\x1b[2;3r\x1b[4h\x1b[3;1H1234567中"),
                w("\x1b[4l\x1b[r\x1b[5;1H#"),
            ],
        ),
        // A wide character that does not fit after the right half of another takes that one
        // away as it wraps.
        case(
            "wide-wraps-off-a-right-half",
            6,
            3,
            vec![w("abcd中\x1b[6G中"), w("\x1b[1;6H\x1b[4h中")],
        ),
        // In origin mode xterm.js counts the row a relative move comes to from the first row
        // of the scroll region, as it does for an absolute one: every such move takes the
        // cursor down by as many rows as are above the region, as far as the region's last.
        case(
            "origin-relative-moves",
            10,
            8,
            vec![
                w("\x1b[3;7r\x1b[?6h"),
                w("\x1b[2Ca"),
                w("\x1b[1;1H\x1b[1Db"),
                w("\x1b[1;1H\x1b[2ac"),
                w("\x1b[3;1H\x1b[1Ad"),
                w("\x1b[1;1H\x1b[1Be"),
                w("\x1b[3;1H\x1b[1Ff"),
                w("\x1b[1;1H\x1b[1Eg"),
                w("\x1b[1;1H\x1b[1eh"),
                w("\x1b[2;1H\x1b[2Gi\x1b[2;1H\x1b[2`j\x1b[1;1H\x1b[2dk"),
                w("\x1b[1;1H\tl\x1b[1;1H\x1b[1Im\x1b[1;5H\x1b[1Zn\x1b[1;5H\x08o"),
            ],
        ),
        // RI, ED 2 and a line feed bring a cursor that is past the last column back onto it.
        case(
            "past-the-edge-and-back",
            6,
            4,
            vec![
                w("\x1b[2;1Habcdef\x1bMg"),
                w("\x1b[1;1Habcdef\x1bMh"),
                w("\r\nabcdef\x1b[m\u{301}\x1b[2J\x1b[6n"),
                w("\x1b[1;1Habcdef\x1b[m\u{301}\x1b[J\x1b[6n"),
            ],
        ),
        // Each screen has its tab stops, the alternate one the first ones whenever it is
        // entered; DECST8C does nothing; a stop set while the cursor waits to wrap is past
        // the row; and a resize sets stops again from the last one on.
        case(
            "tab-stops-of-each-screen",
            20,
            4,
            vec![
                w("\x1b[3g\x1b[5G\x1bH\r\ta\x1b[?1049h\r\tb\x1b[3G\x1bH\r\tc"),
                w("\x1b[?1049l\r\n\td\x1b[?47h\r\n\te\x1b[?47l"),
                w("\r\n\x1b[3g\x1b[?5W\tf"),
                w("\r\n01234567890123456789\x1bH\x1b[3g\x1b[12G\x1bH\r\tg\th"),
                r(26, 4),
                w("\r\ti\tj\tk"),
                w("\x1b[2J\x1b[3J\x1b[H\x1b[3g\x1b[4G\x1bH"),
                r(10, 4),
                w("\r\tl\tm\x1b[3g"),
                r(10, 5),
                w("\r\tn\to"),
            ],
        ),
        // A cursor that waits past the last column keeps that column through a resize when
        // the new width has it, and waits no more; the saved cursor likewise.
        case(
            "past-the-edge-through-a-resize",
            10,
            4,
            vec![
                w("0123456789"),
                r(10, 5),
                w("a\r\n0123456789\x1b7\x1b[H"),
                r(14, 5),
                w("\x1b8b\r\n0123456789abcd"),
                r(16, 5),
                w("e\r\n0123456789abcdef\x1b[s\x1b[?1049h\x1b[2;1H0123456789abcdef\x1b7"),
                r(20, 4),
                w("f\x1b8g\x1b[?1049l\x1b[uh"),
            ],
        ),
        // DECALN in origin mode fills from the first row of the scroll region down, and its
        // `E`s are the pen's: a selective erase leaves them where the pen protects, and
        // SGR 0 ends the protection as a soft reset does.
        case(
            "decaln-with-the-pen",
            8,
            5,
            vec![
                w("abcdefghijkl\x1b[3;4r\x1b[?6h\x1b[1\"q\x1b#8x"),
                w("\x1b[?2K\x1b[?6l\x1b[1;1H\x1b[?2K"),
                w("\x1b[r\x1b[1\"q\x1b[mab\x1b[1\"qcd\x1b[!pef\x1b[?2K"),
                w("\x1b[1\"q\x1b#8\x1b[0\"q\x1b[2;3H\x1b[?1J\x1b[?0J\x1b[2Jz"),
            ],
        ),
        // A character inserted where the line wraps shifts the next row, and half a wide
        // character it shifts to the edge there is an empty cell.
        case(
            "insert-wraps-onto-a-wide-character",
            2,
            5,
            vec![
                w("\x1b[5;1H\u{4e2d}\x1b[4;1Hhi\x1b[4hj"),
                w("k"),
                w("\x1b[2;1H\u{4e2d}\x1b[1;1Hab\u{4e2d}"),
            ],
        ),
    ]
}

/// A PNG of one colour, half transparent, as a browser and the engine both read it.
fn png(width: u32, height: u32) -> Vec<u8> {
    use std::io::Write as _;
    let chunk = |out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
    };
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    // Eight bits a channel, RGBA.
    header.extend([8, 6, 0, 0, 0]);
    let mut row = vec![0x80; width as usize * 4 + 1];
    row[0] = 0;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    for _ in 0..height {
        packed.write_all(&row).unwrap();
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &packed.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

fn base64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// A PNG through iTerm2's OSC 1337, with more arguments if there are any.
fn iip(width: u32, height: u32, arguments: &str) -> String {
    let file = png(width, height);
    let more = if arguments.is_empty() {
        String::new()
    } else {
        format!(";{arguments}")
    };
    format!(
        "\x1b]1337;File=inline=1;size={}{more}:{}\x07",
        file.len(),
        base64(&file)
    )
}

/// A red Sixel picture of that many pixels.
fn sixel(width: u32, height: u32) -> String {
    let bands = vec![format!("!{width}~"); height.div_ceil(6) as usize];
    format!("\x1bPq#0;2;100;0;0#0{}\x1b\\", bands.join("-"))
}

/// A Sixel string with other data.
fn sixel_of(params: &str, data: &str) -> String {
    format!("\x1bP{params}q{data}\x1b\\")
}

/// RGBA pixels through kitty's protocol.
fn kitty_rgba(width: u32, height: u32, keys: &str) -> String {
    let pixels = base64(&vec![0xc8; (width * height * 4) as usize]);
    format!("\x1b_G{keys},f=32,s={width},v={height};{pixels}\x1b\\")
}

/// A PNG through kitty's protocol.
fn kitty_file(width: u32, height: u32, keys: &str) -> String {
    format!("\x1b_G{keys},f=100;{}\x1b\\", base64(&png(width, height)))
}

fn kitty_command(keys: &str) -> String {
    format!("\x1b_G{keys}\x1b\\")
}

fn cup(row: u16, col: u16) -> String {
    format!("\x1b[{row};{col}H")
}

/// A case whose every step is a write.
fn written(name: &str, cols: u16, rows: u16, steps: &[&str]) -> Case {
    stepped(name, cols, rows, steps.iter().map(|step| w(step)).collect())
}

/// A case with a name that is made up.
fn stepped(name: &str, cols: u16, rows: u16, steps: Vec<Step>) -> Case {
    case(
        Box::leak(name.to_string().into_boxed_str()),
        cols,
        rows,
        steps,
    )
}

/// Pictures as xterm.js's image addon shows them: where they go and what they leave of the
/// text, where the cursor is after one, what erasing, scrolling, a resize and the other screen
/// do to them, and what the three protocols take. The browser oracle runs these with the addon
/// (`hack/term-oracle-browser.mjs`), at cells of whole pixels and of others.
fn picture_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |name: &str, cols: u16, rows: u16, steps: &[&str]| {
        cases.push(written(&format!("pic-{name}"), cols, rows, steps));
    };
    written_pictures(&mut add);
    picture_cases_more(&mut add);
    large_pictures(&mut add);
    // A Sixel string with text in it that is no Sixel data.
    add(
        "sixel-odd-data",
        11,
        4,
        &["中abcde中fghijk\x1bPq$中xyza中bcdefghijklmn中中opqr\x1b[1Tstu"],
    );
    // A resize with pictures on the screen.
    let resized = |name: &str, cols: u16, rows: u16, steps: Vec<Step>| {
        stepped(&format!("pic-{name}"), cols, rows, steps)
    };
    cases.extend(resized_pictures(&resized));
    cases
}

/// Adds a case of writes: its name, the size of the screen and what is written, step by step.
type AddCase<'a> = dyn FnMut(&str, u16, u16, &[&str]) + 'a;
/// Makes a case of its name, the size of the screen and its steps.
type MakeCase<'a> = dyn Fn(&str, u16, u16, Vec<Step>) -> Case + 'a;

/// The cases of [`picture_cases`] whose every step is a write, each given to `add`.
fn written_pictures(add: &mut AddCase<'_>) {
    // The cursor after a picture: in the middle of the screen, at its right edge, on its
    // last row.
    type Picture = fn(u32, u32) -> String;
    let protocols: [(&str, Picture); 3] = [
        ("sixel", sixel),
        ("iterm", |width, height| iip(width, height, "")),
        ("kitty", |width, height| kitty_rgba(width, height, "a=T")),
    ];
    for (protocol, picture) in protocols {
        add(
            &format!("{protocol}-cursor-mid"),
            20,
            6,
            &[&format!("ab{}", picture(20, 30)), "X"],
        );
        add(
            &format!("{protocol}-right-edge"),
            20,
            6,
            &[&format!("{}{}", cup(1, 19), picture(40, 30)), "X"],
        );
        add(
            &format!("{protocol}-last-col-fit"),
            20,
            6,
            &[&format!("{}{}", cup(1, 18), picture(24, 18)), "X"],
        );
        add(
            &format!("{protocol}-bottom"),
            20,
            6,
            &[&format!("top\r\n{}{}", cup(6, 3), picture(20, 48)), "X"],
        );
    }
    add(
        "sixel-decset80",
        20,
        6,
        &[
            &format!("{}\x1b[?80h{}", cup(3, 5), sixel(20, 30)),
            "X",
            &format!("\x1b[?80l{}", sixel(8, 6)),
            "Y",
        ],
    );
    add(
        "kitty-c1-mid",
        20,
        6,
        &[&format!("ab{}", kitty_rgba(20, 30, "a=T,C=1")), "X"],
    );
    add(
        "kitty-c1-bottom",
        20,
        6,
        &[
            &format!("top\r\n{}{}", cup(6, 3), kitty_rgba(20, 48, "a=T,C=1")),
            "X",
        ],
    );
    // Text and erasing over the cells of a picture.
    add(
        "text-over",
        20,
        6,
        &[
            &format!("{}{}XY", sixel(40, 36), cup(2, 3)),
            &format!("{}\x1b[K", cup(1, 2)),
            &format!("{}\x1b[1X", cup(2, 1)),
            &format!("{} ", cup(2, 5)),
        ],
    );
    add(
        "erase-ed0",
        20,
        6,
        &[
            &format!("ab\r\n{}", sixel(40, 36)),
            &format!("{}\x1b[J", cup(2, 3)),
        ],
    );
    add(
        "erase-ed1",
        20,
        6,
        &[
            &format!("ab\r\n{}", sixel(40, 36)),
            &format!("{}\x1b[1J", cup(2, 3)),
        ],
    );
    add(
        "erase-ed2-text",
        20,
        6,
        &[&format!("ab\r\n{}\r\ncd", sixel(40, 36)), "\x1b[2J"],
    );
    add(
        "erase-ed2-only-picture",
        20,
        6,
        &[&sixel(40, 36), "\x1b[2J", "x\x1b[2J"],
    );
    add(
        "erase-el2",
        20,
        6,
        &[&sixel(40, 36), &format!("{}\x1b[2K", cup(1, 1))],
    );
    add(
        "ich-dch",
        20,
        6,
        &[
            &sixel(40, 18),
            &format!("{}\x1b[2@", cup(1, 1)),
            &format!("{}\x1b[2P", cup(1, 4)),
            &format!("{}\x1b[18@", cup(1, 1)),
        ],
    );
    add(
        "il-dl",
        20,
        6,
        &[
            &format!("a\r\n{}", sixel(24, 36)),
            &format!("{}\x1b[L", cup(1, 1)),
            &format!("{}\x1b[M", cup(3, 1)),
            &format!("{}\x1b[M", cup(3, 1)),
        ],
    );
    add(
        "dl-marker-row",
        20,
        6,
        &[
            &format!("a\r\n{}", sixel(24, 54)),
            &format!("{}\x1b[M", cup(4, 1)),
            &format!("{}{}", cup(6, 1), sixel(8, 6)),
        ],
    );
    add(
        "su-sd",
        20,
        6,
        &[
            &format!("a\r\n\r\n{}", sixel(24, 36)),
            "\x1b[S",
            "\x1b[T",
            "\x1b[2S",
            "\x1b[S",
        ],
    );
    add(
        "ri-top",
        20,
        6,
        &[&sixel(24, 36), &format!("{}\x1bM", cup(1, 1))],
    );
    add(
        "region-scroll",
        20,
        6,
        &[
            &format!("a\r\n{}\x1b[2;5r", sixel(24, 36)),
            &format!("{}\n", cup(5, 1)),
            "\n",
            "\x1b[r",
        ],
    );
    add(
        "scroll-trim",
        20,
        6,
        &[&sixel(24, 54), &"\n".repeat(53), "\n", "\n", "\n", "\n"],
    );
    add(
        "scroll-trim-kitty",
        20,
        6,
        &[&kitty_rgba(24, 36, "a=T,i=4"), &"\n".repeat(54), "\n", "\n"],
    );
    // kitty's ids and placements.
    let small = |keys: &str| kitty_rgba(2, 2, keys);
    add(
        "kitty-resend-same-id",
        20,
        6,
        &[
            &small("a=T,i=1"),
            &format!("\r\n\r\n{}", small("a=T,i=1")),
            &format!("\r\n\r\n{}", small("a=t,i=1")),
        ],
    );
    add(
        "kitty-place-twice",
        20,
        6,
        &[
            &small("a=t,i=5"),
            &kitty_command("a=p,i=5"),
            &format!("\r\n\r\n{}", kitty_command("a=p,i=5,p=7")),
            &kitty_command("a=d,d=i,i=5"),
            &format!("{}{}", kitty_command("a=p,i=5"), kitty_command("a=d,d=a")),
            &format!("{}{}", kitty_command("a=p,i=5"), kitty_command("a=d,d=A")),
            &kitty_command("a=p,i=5"),
        ],
    );
    add(
        "kitty-no-id",
        20,
        6,
        &[
            &small("a=T"),
            &format!("\r\n{}", small("a=T")),
            &kitty_command("a=d,d=i,i=1"),
        ],
    );
    add(
        "kitty-number",
        20,
        6,
        &[&small("a=T,I=3"), &small("a=T,i=2,I=3")],
    );
    add("kitty-c-only", 20, 6, &[&small("a=T,c=4")]);
    add("kitty-r-only", 20, 6, &[&small("a=T,r=2")]);
    add("kitty-cr", 20, 6, &[&small("a=T,c=5,r=3")]);
    add(
        "kitty-offset",
        20,
        6,
        &[
            &kitty_rgba(8, 18, "a=T,X=1,Y=1"),
            &format!("\r\n\r\n{}", kitty_rgba(8, 18, "a=T,X=20,Y=40,c=2,r=1")),
        ],
    );
    add(
        "kitty-crop",
        20,
        6,
        &[&kitty_rgba(40, 40, "a=T,x=4,y=4,w=10,h=20")],
    );
    add(
        "kitty-frac",
        20,
        8,
        &[
            &kitty_rgba(8, 55, "a=T"),
            &format!("{}{}", cup(1, 5), kitty_rgba(8, 37, "a=T")),
            &format!("{}{}", cup(1, 10), kitty_rgba(8, 92, "a=T")),
        ],
    );
    add(
        "kitty-quiet",
        20,
        6,
        &[
            &small("a=T,i=3,q=1"),
            &small("a=T,i=4,q=2"),
            &kitty_command("a=p,i=99"),
            &kitty_command("a=p,i=99,q=2"),
        ],
    );
    add(
        "picture-over-picture",
        20,
        6,
        &[
            &sixel(24, 36),
            &format!("{}{}", cup(1, 1), sixel(16, 18)),
            &format!("{}{}", cup(2, 1), sixel(24, 18)),
            &format!("{}{}", cup(4, 1), sixel(8, 6)),
        ],
    );
    add(
        "kitty-auto-id-collision",
        20,
        6,
        &[&small("a=T"), &format!("\r\n\r\n{}", small("a=T,i=1"))],
    );
    // The sizes iTerm2's protocol takes.
    for (name, arguments) in [
        ("auto", ""),
        ("w3", "width=3"),
        ("h2", "height=2"),
        ("w3h2", "width=3;height=2"),
        ("w3h2-stretch", "width=3;height=2;preserveAspectRatio=0"),
        ("w50pct", "width=50%"),
        ("h50pct", "height=50%"),
        ("w30px", "width=30px"),
        ("h30px", "height=30px"),
        (
            "w100pct-h100pct-stretch",
            "width=100%;height=100%;preserveAspectRatio=0",
        ),
        ("h5", "height=5"),
        ("h3", "height=3"),
        ("w3-auto", "width=3;height=auto"),
    ] {
        add(
            &format!("iterm-{name}"),
            20,
            8,
            &[&format!("i{}", iip(16, 16, arguments)), "X"],
        );
    }
    add("iterm-big-wide", 20, 6, &[&iip(400, 50, ""), "X"]);
    add("iterm-big-tall", 20, 6, &[&iip(50, 400, ""), "X"]);
    add(
        "iterm-frac",
        20,
        8,
        &[
            &iip(8, 55, ""),
            &format!("{}{}", cup(1, 5), iip(8, 37, "")),
            &format!("{}{}", cup(1, 10), iip(8, 92, "")),
        ],
    );
    add(
        "iterm-not-inline",
        20,
        6,
        &[&iip(16, 16, "").replace("inline=1", "inline=0"), "X"],
    );
    let no_size = format!("\x1b]1337;File=inline=1:{}\x07", base64(&png(16, 16)));
    add("iterm-no-size", 20, 6, &[&no_size, "X"]);
    add(
        "iterm-row-exact",
        20,
        8,
        &[&iip(8, 36, ""), &format!("{}{}", cup(1, 5), iip(8, 37, ""))],
    );
    add(
        "sixel-frac",
        20,
        20,
        &[&sixel(8, 276), &format!("{}{}", cup(1, 5), sixel(8, 54))],
    );
    add(
        "sixel-raster",
        20,
        6,
        &[&sixel_of("", "\"1;1;20;40#0;2;0;100;0#0!10~"), "X"],
    );
    add(
        "sixel-transparent",
        20,
        6,
        &[&sixel_of("0;1;0", "#0;2;0;100;0#0!10~"), "X"],
    );
    add(
        "sixel-bg-fill",
        20,
        6,
        &[
            &format!("\x1b[41m{}", sixel_of("", "#1;2;0;100;0#1!3~")),
            "X",
        ],
    );
}

/// RGBA pixels through kitty's protocol, packed with zlib.
fn kitty_packed(width: u32, height: u32, keys: &str) -> String {
    use std::io::Write as _;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    packed
        .write_all(&vec![0xc8; (width * height * 4) as usize])
        .unwrap();
    let data = base64(&packed.finish().unwrap());
    format!("\x1b_G{keys},f=32,o=z,s={width},v={height};{data}\x1b\\")
}

/// A file through iTerm2's protocol in pieces.
fn iip_parts(file: &[u8], arguments: &str, pieces: usize) -> String {
    let encoded = base64(file);
    let mut out = format!(
        "\x1b]1337;MultipartFile=inline=1;size={}{arguments}\x07",
        file.len()
    );
    for part in encoded.as_bytes().chunks(encoded.len().div_ceil(pieces)) {
        out += &format!(
            "\x1b]1337;FilePart={}\x07",
            std::str::from_utf8(part).unwrap()
        );
    }
    out + "\x1b]1337;FileEnd\x07"
}

/// More of [`picture_cases`]: what the three protocols refuse and answer, the other screen,
/// resets, and text in the cells of a picture.
fn picture_cases_more(add: &mut AddCase<'_>) {
    let small = |keys: &str| kitty_rgba(2, 2, keys);
    // Sixel strings that are no picture, end early or say another size than they have.
    add(
        "sixel-empty",
        20,
        6,
        &[
            &format!("a{}X", sixel_of("", "")),
            &format!("\r\nb{}Y", sixel_of("", "--")),
            &format!("\r\nc{}Z", sixel_of("", "\"1;1;16;18")),
        ],
    );
    add(
        "sixel-cancel",
        20,
        6,
        &[
            "a\x1bPq#0;2;100;0;0#0!8~\x18X",
            "\r\nb\x1bPq#0;2;100;0;0#0!8~\x1aY",
            "\r\nc\x1bPq#0;2;100;0;0#0!8~\x1b[4mZ",
            "\r\nd\x1bPq#0;2;100;0;0#0!8~\x07\x1b\\W",
        ],
    );
    add(
        "sixel-raster-clip",
        20,
        6,
        &[
            &format!("{}X", sixel_of("", "\"1;1;16;6#0!40~")),
            &format!("\r\n{}Y", sixel_of("", "\"1;1;40;40#0!3~")),
            &format!("\r\n{}Z", sixel_of("", "\"1;1;0;0#0!30~-!30~")),
        ],
    );
    add(
        "sixel-decset80-big",
        20,
        6,
        &[
            &format!("a\r\nb\x1b[?80h{}X", sixel(400, 300)),
            &format!("\x1b[4;4H{}Y", sixel(16, 90)),
            &format!("\x1b[?80l{}Z", sixel(16, 90)),
        ],
    );
    add(
        "sixel-in-region",
        20,
        8,
        &[
            &format!(
                "0\r\n1\r\n2\r\n3\r\n4\r\n5\x1b[2;5r\x1b[5;3H{}X",
                sixel(16, 60)
            ),
            &format!("\x1b[?6h\x1b[3;1H{}Y", sixel(16, 90)),
            "\x1b[?6l\x1b[r",
        ],
    );
    add(
        "picture-after-full-row",
        10,
        6,
        &[
            &format!("0123456789{}X", sixel(16, 18)),
            &format!("\r\n0123456789{}Y", iip(16, 18, "")),
            &format!("\r\n0123456789{}Z", kitty_rgba(16, 18, "a=T")),
        ],
    );
    add(
        "picture-modes",
        10,
        8,
        &[
            &format!("\x1b[?7lab{}X", sixel(160, 18)),
            &format!("\r\ncd{}Y", iip(160, 18, "")),
            &format!("\x1b[?7h\x1b[20h\r\nef{}Z", sixel(16, 36)),
            &format!("gh{}W", iip(16, 36, "")),
            &format!("\x1b[20l\x1b[4hij\x1b[1;1H{}V", kitty_rgba(16, 18, "a=T")),
        ],
    );
    add(
        "xtsmgraphics",
        20,
        4,
        &[
            "\x1b[?1;1S",
            "\x1b[?1;2S",
            "\x1b[?1;3;16S",
            "\x1b[?1;1S",
            "\x1b[?1;4S",
            "\x1b[?1;3;0S",
            "\x1b[?1;3;5000S",
            "\x1b[?1;1S\x1b[?1;2S\x1b[?1;1S",
            "\x1b[?2;1S",
            "\x1b[?2;4S",
            "\x1b[?2;3;100;100S",
            "\x1b[?2;2S",
            "\x1b[?3;1S",
            "\x1b[?1S",
            "\x1b[?S",
            "\x1b[?1;5S",
            "\x1b[?1;3S",
            "\x1b[!p\x1b[?1;1S",
        ],
    );
    add(
        "answers-with-pictures",
        20,
        4,
        &[
            "\x1b[c",
            "\x1b[14t",
            "\x1b[14;2t",
            "\x1b[16t",
            "\x1b[18t",
            "\x1b[?80$p",
            "\x1b[?80h\x1b[?80$p",
            "\x1b[?80l\x1b[?80$p",
            "\x1b[?1070$p\x1b[?8452$p",
            "\x1b]1337;ReportCellSize\x07",
            "\x1b]1337;ReportCellSize\x1b\\",
        ],
    );
    // The answers xterm.js takes from its options and from the theme.
    add(
        "answers-cursor",
        20,
        4,
        &[
            "\x1b[?12$p\x1bP$q q\x1b\\",
            "\x1b[4 q\x1b[?12$p\x1bP$q q\x1b\\",
            "\x1b[?12l\x1b[?12$p\x1bP$q q\x1b\\",
            "\x1b[0 q\x1b[?12$p\x1bP$q q\x1b\\",
            "\x1b[?12h\x1b[?12$p\x1bP$q q\x1b\\",
            "\x1b[?12l\x1b[!p\x1b[?12$p",
            "\x1bc\x1b[?12$p\x1bP$q q\x1b\\",
        ],
    );
    add(
        "answers-colors",
        20,
        4,
        &[
            "\x1b[?996n\x1b[?2031$p",
            "\x1b]11;#ffffff\x07\x1b[?996n",
            "\x1b[?2031h\x1b]111\x07",
            "\x1b]10;#000000;#ffffff;#ff0000\x07",
            "\x1b]4;1;#123456;2;?;3;#654321\x07",
            "\x1b]104;1;3\x07",
            "\x1b]104\x07",
            "\x1b]110\x07\x1b]112\x07",
            "\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x07",
            "\x1b[!p\x1b]111\x07",
            "\x1b[?2031l\x1b]11;#000000\x07",
            "\x1b[?2031h\x1bc\x1b]11;#ffffff\x07\x1b[?996n",
        ],
    );
    // What kitty's protocol refuses, and what it answers.
    add(
        "kitty-refused",
        20,
        6,
        &[
            &kitty_command("a=T,i=1,f=32,s=1,v=1"),
            "\x1b_Ga=T,i=2,f=32,s=1,v=1;!!!!\x1b\\",
            "\x1b_Ga=T,i=3,f=32,s=2,v=2;AAAAAA==\x1b\\",
            "\x1b_Ga=T,i=4,f=7,s=1,v=1;AAAAAA==\x1b\\",
            "\x1b_Ga=T,i=5,f=24,s=1,v=1;AAAA\x1b\\X",
            "\x1b_Ga=T,i=6,f=32;AAAAAA==\x1b\\",
            "\x1b_Ga=T,i=7,f=100;AAAAAA==\x1b\\",
            "\x1b_Ga=x,i=8\x1b\\",
            &small("a=T,i=9,I=9"),
            &small("a=T,i=0"),
            "\x1b_Ga=T,i=10,f=32,s=1,v=1,t=f;L3RtcC94\x1b\\",
            "\x1b_Ga=T,i=11,f=32,s=1,v=1,o=z;AAAAAA==\x1b\\",
            "\x1b_Ga=q,i=12,f=32,s=1,v=1;AAAAAA==\x1b\\",
            "\x1b_Ga=q,i=13,f=32,s=1,v=1;AAAA\x1b\\",
            "\x1b_Gi=14,f=32,s=1,v=1;AAAAAA==\x1b\\",
            "\x1b_G\x1b\\\x1b_G;\x1b\\\x1b_Ga\x1b\\\x1b_Ga=T,i=15,s=x;AAAA\x1b\\",
        ],
    );
    add(
        "kitty-files",
        20,
        8,
        &[
            &format!("{}X", kitty_file(16, 18, "a=T,i=1")),
            &format!("\r\n{}Y", kitty_file(16, 18, "a=T,i=2,c=3,r=2")),
            &format!("\r\n{}Z", kitty_packed(16, 18, "a=T,i=3")),
            &kitty_file(16, 18, "a=q,i=4"),
            &kitty_file(16, 18, "a=t,i=5,s=3,v=3"),
            &kitty_command("a=p,i=5,c=1"),
        ],
    );
    add(
        "kitty-chunks",
        20,
        6,
        &[
            "\x1b_Ga=T,i=1,f=32,s=1,v=1,m=1;AAAA\x1b\\",
            "a",
            "\x1b_Gm=0;AA==\x1b\\b",
            "\x1b_Ga=T,i=2,f=32,s=1,v=1,m=1;AAAA\x1b\\\x1b_Ga=d,d=a\x1b\\\x1b_Gm=0;AA==\x1b\\c",
            "\x1b_Ga=T,i=3,f=32,s=1,v=2,m=1;AAAA\x1b\\\x1b_Gm=1;AAAA\x1b\\\x1b_Gm=0;AAA=\x1b\\d",
            "\x1b_Ga=T,i=4,f=32,s=1,v=1,m=1;AAAA\x1b\\",
            &format!("{}e", small("a=T,i=5")),
            "\x1b_Gm=0;AA==\x1b\\f",
            "\x1b_Ga=T,i=6,f=32,s=1,v=1,m=1;AAAAAA==\x1b\\\x1b_Gm=0;\x1b\\g",
        ],
    );
    add(
        "kitty-layers",
        20,
        6,
        &[
            &format!("abcdef\x1b[1;1H{}", kitty_rgba(16, 18, "a=T,i=1,z=-1,C=1")),
            &kitty_rgba(24, 18, "a=T,i=2,z=3,C=1"),
            &kitty_rgba(8, 18, "a=T,i=3,z=-1073741825,C=1"),
            "\x1b[1;2HXY",
            &kitty_command("a=d,d=z,z=3"),
            &kitty_command("a=d,d=c"),
            &kitty_command("a=d,d=n,i=1"),
            &kitty_command("a=d,d=r,x=1,y=3"),
            &kitty_command("a=d"),
        ],
    );
    add(
        "kitty-placements",
        20,
        6,
        &[
            &small("a=t,i=1"),
            &kitty_command("a=p,i=1,p=1"),
            &format!("\r\n{}", kitty_command("a=p,i=1,p=2,c=3")),
            &kitty_command("a=d,d=i,i=1,p=1"),
            &kitty_command("a=p,i=1,p=2"),
            &kitty_command("a=p,I=1"),
            &kitty_command("a=p,i=1,U=1"),
            &kitty_command("a=p,i=1,P=1,Q=2"),
            &kitty_command("a=p,i=1,x=1,y=1,w=1,h=1,z=2"),
        ],
    );
    // What iTerm2's protocol takes besides a PNG in one piece.
    let file = png(16, 18);
    add(
        "iterm-multipart",
        20,
        6,
        &[
            &format!("{}X", iip_parts(&file, "", 3)),
            &format!("\r\n{}Y", iip_parts(&file, ";width=3", 1)),
            "\x1b]1337;FilePart=AAAA\x07\x1b]1337;FileEnd\x07Z",
            &format!(
                "\x1b]1337;MultipartFile=inline=1;size={}\x07\x1b]1337;FileEnd\x07W",
                file.len()
            ),
        ],
    );
    let encoded = base64(&file);
    add(
        "iterm-refused",
        20,
        6,
        &[
            &format!("\x1b]1337;File=inline=1;size=5:{encoded}\x07X"),
            &format!(
                "\x1b]1337;File=inline=1:{}!{}\x07Y",
                &encoded[..8],
                &encoded[8..]
            ),
            "\x1b]1337;File=inline=1:aGVsbG8gd29ybGQ=\x07Z",
            &format!("\x1b]1337;File=:{encoded}\x07W"),
            &format!("\x1b]1337;File:{encoded}\x07V"),
            &format!("\x1b]1337;File=inline=1;width=0:{encoded}\x07U"),
            &format!("\x1b]1337;File=inline=1;width=x:{encoded}\x07T"),
            &format!("\x1b]1337;Fill=inline=1:{encoded}\x07S"),
            "\x1b]1337;File=inline=1:\x07R",
            "\x1b]1337\x07Q\x1b]1337;\x07P",
        ],
    );
    add(
        "iterm-arguments",
        20,
        8,
        &[
            &format!("\x1b]1337;File=name=eC5wbmc=;inline=1;unknown=7:{encoded}\x07X"),
            &format!("\r\n\x1b]1337;File=inline=1;width=auto;height=auto:{encoded}\x1b\\Y"),
            &format!("\r\n\x1b]1337;File=inline=1;width=5;preserveAspectRatio=0:{encoded}\x07Z"),
            &format!("\r\n\x1b]1337;File=inline=1;doNotMoveCursor=1:{encoded}\x07W"),
            &format!("\r\n\x1b]1337;File=inline=1;width=150%:{encoded}\x07V"),
            &format!("\r\n\x1b]1337;File=inline=1:{encoded}\x18U"),
        ],
    );
    let other = |format| {
        let picture = image::RgbImage::from_pixel(20, 30, image::Rgb([200, 100, 50]));
        let mut file = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(picture)
            .write_to(&mut file, format)
            .unwrap();
        base64(&file.into_inner())
    };
    let (gif, webp, jpeg) = (
        other(image::ImageFormat::Gif),
        other(image::ImageFormat::WebP),
        other(image::ImageFormat::Jpeg),
    );
    add(
        "iterm-other-files",
        20,
        8,
        &[
            &format!("\x1b]1337;File=inline=1:{gif}\x07X"),
            &format!("\x1b]1337;File=inline=1:{webp}\x07Y"),
            &format!("\x1b]1337;File=inline=1:{jpeg}\x07Z"),
            "\x1b]1337;File=inline=1:Qk0=\x07W",
        ],
    );
    add(
        "kitty-other-files",
        20,
        8,
        &[
            &format!("\x1b_Ga=T,f=100;{gif}\x1b\\X"),
            &format!("\x1b_Ga=T,f=100;{webp}\x1b\\Y"),
            &format!("\x1b_Ga=T,f=100;{jpeg}\x1b\\Z"),
        ],
    );
    // Erasing the scrollback, the resets, and the other screen.
    add(
        "erase-scrollback",
        20,
        6,
        &[
            &format!("{}{}", sixel(24, 36), "\r\n".repeat(7)),
            &sixel(16, 18),
            "\x1b[3J",
            &format!("\r\n{}", sixel(8, 18)),
            &format!("{}\x1b[3J", "\r\n".repeat(8)),
        ],
    );
    add(
        "resets",
        20,
        6,
        &[
            &format!("{}\r\n{}", sixel(24, 18), small("a=T,i=7")),
            "\x1b[!p",
            &format!("\r\n{}", sixel(8, 18)),
            &kitty_command("a=p,i=7"),
            "\x1bc",
            &format!("{}{}", sixel(8, 18), kitty_command("a=p,i=7")),
            &format!("\x1b[?80h\x1b[!p\x1b[3;3H{}X", sixel(8, 18)),
        ],
    );
    add(
        "other-screen",
        20,
        6,
        &[
            &format!("p\r\n{}", sixel(24, 36)),
            &format!("\x1b[?1049h{}", sixel(16, 54)),
            "\x1b[6;1H\n\n",
            "\n",
            &format!("\x1b[1;5H{}", iip(16, 18, "")),
            "\x1b[2J",
            "\x1b[?1049l",
            &format!("\x1b[?47h\x1b[2;2H{}", sixel(8, 18)),
            "\x1b[?47l",
            &format!("\x1b[?1047h{}\x1b[?1047l", sixel(8, 18)),
            "\x1b[?1049h",
        ],
    );
    // Text in the cells of a picture, and what moves or fills them.
    add(
        "text-in-tiles",
        20,
        6,
        &[
            &format!("{}\x1b[1;2H\u{4e16}", sixel(64, 36)),
            "\x1b[2;2H\u{301}",
            "\x1b[2;4Ha\u{301}",
            "\x1b[1;7H\x1b[4:3mU\x1b[m",
            "\x1b[2;7H\x1b[41m\x1b[K\x1b[m",
            "\x1b[1;1H\x1b[2b",
            "\x1b[2;1H\x1b[4hin\x1b[4l",
            "\x1b[1;8H\t|",
        ],
    );
    add(
        "fills-over-tiles",
        20,
        6,
        &[
            &sixel(80, 54),
            "\x1b[1;2H\x1b[3X",
            "\x1b[2;5H\x1b[1K",
            "\x1b[3;1H\x1b[?2K",
            "\x1b[1;1H\x1b[?J",
            "\x1b#8",
        ],
    );
    add(
        "rectangles-over-tiles",
        20,
        6,
        &[
            &sixel(80, 54),
            "\x1b[2;2;2;4$z",
            "\x1b[88;1;6;3;8$x",
            "\x1b[1;1;1;3;1;3;8;1$v",
        ],
    );
    add(
        "colored-cells",
        20,
        6,
        &[
            &format!("\x1b[44m\x1b[2J\x1b[1;1H{}\x1b[m", sixel(24, 36)),
            "\x1b[1;2H\x1b[1X",
            &format!(
                "\x1b[3;1H\x1b[7m{}\x1b[m",
                sixel_of("", "#1;2;0;100;0#1!3~")
            ),
            &format!(
                "\x1b[4;1H\x1b[38;5;196;48;2;1;2;3m{}\x1b[m",
                sixel_of("", "#1;2;0;100;0#1!3~")
            ),
        ],
    );
}

/// Pictures that need the room of others, and ones too large to take.
fn large_pictures(add: &mut AddCase<'_>) {
    add(
        "storage-room",
        20,
        6,
        &[
            &kitty_file(2500, 2500, "a=T,i=1,C=1"),
            &kitty_file(2500, 2500, "a=T,i=2,C=1"),
            &kitty_file(2500, 2500, "a=T,i=3,C=1"),
            &kitty_command("a=p,i=1,C=1"),
        ],
    );
    add(
        "too-large",
        20,
        6,
        &[
            &kitty_file(5000, 4000, "a=T,i=1"),
            &format!("{}X", iip(5000, 4000, "")),
            &format!("{}Y", sixel_of("", "\"1;1;5000;5000#0~")),
            &kitty_file(4096, 4096, "a=T,i=2,C=1"),
        ],
    );
}

/// The cases of [`picture_cases`] with a resize.
fn resized_pictures(resized: &MakeCase<'_>) -> Vec<Case> {
    vec![
        resized(
            "resize-narrow-wide",
            20,
            6,
            vec![w(&sixel(48, 36)), r(4, 6), r(20, 6)],
        ),
        resized(
            "resize-clipped-wider",
            20,
            6,
            vec![
                w(&format!("{}{}", cup(1, 18), sixel(48, 36))),
                r(30, 6),
                r(10, 6),
            ],
        ),
        resized(
            "resize-rows",
            20,
            6,
            vec![
                w(&format!("a\r\nb\r\nc\r\n{}", sixel(24, 36))),
                r(20, 3),
                r(20, 6),
            ],
        ),
        resized(
            "resize-reflow",
            20,
            6,
            vec![
                w(&format!("abcdefghij{}kl", sixel(32, 18))),
                r(12, 6),
                r(20, 6),
            ],
        ),
        resized(
            "resize-reflow-wrapped",
            10,
            6,
            vec![
                w(&format!("abcdefghijklmn{}", sixel(24, 18))),
                r(8, 6),
                r(20, 6),
            ],
        ),
        resized(
            "reflow-other-line",
            10,
            6,
            vec![
                w(&format!("abcdefgh{}ijklmnop\r\n\r\nz", iip(24, 18, ""))),
                r(6, 6),
                r(20, 6),
            ],
        ),
        // A wider screen takes rows away above a picture, a narrower one adds some.
        resized(
            "resize-rows-above",
            10,
            8,
            vec![
                w(&format!(
                    "abcdefghijklmnopqrstuvwxy\r\n{}\r\nz",
                    sixel(16, 18)
                )),
                r(30, 8),
                w("\x1b[3;1H\x1b[J"),
                r(10, 8),
                r(4, 8),
                w(&sixel(8, 18)),
                r(30, 8),
            ],
        ),
        // The cells after the text of a wrapped line that takes no more rows when narrower.
        resized(
            "resize-tiles-after-text",
            20,
            6,
            vec![
                w(&format!(
                    "{}\x1b[2;12H{}\x1b[4;1Hz",
                    "a".repeat(22),
                    sixel(32, 18)
                )),
                r(12, 6),
                r(20, 6),
                r(30, 6),
            ],
        ),
        // The cells of a picture that is gone.
        resized(
            "resize-without-picture",
            20,
            6,
            vec![
                w(&format!("a\r\n{}\x1b[4;1H\x1b[M", sixel(48, 54))),
                r(4, 6),
                r(20, 6),
            ],
        ),
        resized(
            "resize-other-screen",
            20,
            6,
            vec![
                w(&format!("p{}\x1b[?1049h{}", sixel(48, 36), sixel(48, 36))),
                r(4, 6),
                r(20, 3),
                r(30, 8),
                w(&format!("\x1b[8;1H{}", sixel(8, 18))),
                r(30, 4),
                w("\x1b[?1049l"),
            ],
        ),
        resized(
            "resize-no-scrollback-screen",
            20,
            6,
            vec![
                w(&format!(
                    "{}\x1b[5;1H{}",
                    sixel(48, 36),
                    kitty_rgba(48, 36, "a=T")
                )),
                r(20, 4),
                r(20, 8),
                r(12, 8),
            ],
        ),
        resized(
            "reflow-picture-mid",
            10,
            6,
            vec![
                w(&format!("abcd{}efghijkl\r\n\r\nz", iip(16, 18, ""))),
                r(6, 6),
                r(20, 6),
            ],
        ),
    ]
}

/// Resize cases made up by a fixed sequence of numbers, the same on every run: lines of every
/// length, now and then a cleared screen, a cursor moved off the last line or a saved cursor,
/// then a few changes of size with a mark written after each. `MUXUS_TERM_RESIZES` says how many
/// to add to the corpus.
fn random_resizes(count: usize) -> Vec<Case> {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    (0..count)
        .map(|index| {
            let cols = 8 + below(30) as u16;
            let rows = 3 + below(10) as u16;
            let mut text = String::new();
            for line in 0..below(16) as usize {
                let len = below(u64::from(cols) * 3) as usize;
                text.extend((0..len).map(|i| char::from(b'a' + ((line + i) % 26) as u8)));
                text.push_str("\r\n");
            }
            if below(4) == 0 {
                text.push_str("\x1b[2J\x1b[H");
            }
            text.push_str("$ ");
            let mut steps = vec![w(&text)];
            if below(3) == 0 {
                let (row, col) = (1 + below(u64::from(rows)), 1 + below(u64::from(cols)));
                steps.push(w(&format!("\x1b[{row};{col}H")));
            }
            if below(3) == 0 {
                steps.push(w("\x1b7"));
                if below(2) == 0 {
                    steps.push(w("\r\nmore\r\n"));
                }
            }
            for mark in 0..2 + below(3) {
                steps.push(r(4 + below(40) as u16, 2 + below(12) as u16));
                steps.push(w(&mark.to_string()));
                if below(4) == 0 {
                    steps.push(w("\x1b8!"));
                }
            }
            let name = Box::leak(format!("random-resize-{index}").into_boxed_str());
            case(name, cols, rows, steps)
        })
        .collect()
}

/// Cases for the wrap marks, made up by a fixed sequence of numbers: a small screen, text that
/// wraps on it, and between the pieces of text everything that moves rows or the cursor or
/// erases: line feeds, cursor moves, erasing, inserted and deleted cells and lines, scrolls
/// within margins, the other screen, a saved cursor. `MUXUS_TERM_MARKS` says how many to add to
/// the corpus; `MUXUS_TERM_MIXED` adds cases of the same kind with changes of size between the
/// pieces, down to the narrowest and lowest screen xterm.js has.
/// What comes between the writes of a random case.
#[derive(Clone, Copy, PartialEq)]
enum Random {
    /// Nothing.
    Marks,
    /// Resizes.
    Mixed,
    /// Resizes, another scrollback setting, "Clear scrollback".
    Options,
    /// Nothing; the writes have bytes in them that are no UTF-8 (`MUXUS_TERM_BYTES`).
    Bytes,
    /// Nothing; the writes have sequences in them that are put together at random, most of
    /// which mean nothing (`MUXUS_TERM_SEQUENCES`).
    Sequences,
}

fn random_marks(count: usize, kind: Random) -> Vec<Case> {
    let resized = !matches!(kind, Random::Marks | Random::Bytes | Random::Sequences);
    let mut state = 0xD1B5_4A32_D192_ED03_u64;
    let mut below = move |limit: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % limit
    };
    (0..count)
        .map(|index| {
            let cols = 4 + below(8) as u16;
            let rows = 3 + below(4) as u16;
            let (c, r) = (u64::from(cols), u64::from(rows));
            let mut steps = Vec::new();
            let mut letter = 0_u8;
            for _ in 0..3 + below(4) {
                let mut text = String::new();
                for _ in 0..2 + below(6) {
                    let op = below(66);
                    let n = 1 + below(3);
                    match op {
                        // Text is most of it: a row and a half on average, a few wide.
                        0..=15 => {
                            for _ in 0..1 + below(c * 2 + 2) {
                                if below(12) == 0 {
                                    text.push('中');
                                } else {
                                    text.push(char::from(b'a' + letter % 26));
                                    letter += 1;
                                }
                            }
                        }
                        // Exactly to the end of the row.
                        16 | 17 => text.push_str(&format!(
                            "\x1b[{}G{}",
                            1 + below(c),
                            "=".repeat(cols as usize)
                        )),
                        18 | 19 => text.push_str("\r\n"),
                        20 | 21 => text.push('\n'),
                        22 => text.push('\r'),
                        23 => text.push_str(&"\x08".repeat(1 + below(c + 2) as usize)),
                        24..=26 => {
                            text.push_str(&format!("\x1b[{};{}H", 1 + below(r), 1 + below(c)))
                        }
                        27 => text.push_str(&format!("\x1b[{n}A")),
                        28 => text.push_str(&format!("\x1b[{n}B")),
                        29 => text.push_str(&format!("\x1b[{}K", below(3))),
                        30 => text.push_str(&format!("\x1b[{}J", below(4))),
                        31 => text.push_str(&format!("\x1b[{n}X")),
                        32 => text.push_str(&format!("\x1b[{n}@")),
                        33 => text.push_str(&format!("\x1b[{n}P")),
                        34 => text.push_str(&format!("\x1b[{n}L")),
                        35 => text.push_str(&format!("\x1b[{n}M")),
                        36 => text.push_str(&format!("\x1b[{n}S")),
                        37 => text.push_str(&format!("\x1b[{n}T")),
                        38 => text.push_str(["\x1bM", "\x1bD", "\x1bE"][below(3) as usize]),
                        39 => {
                            let top = 1 + below(r);
                            let bottom = top + below(r - top + 1);
                            if below(3) == 0 {
                                text.push_str("\x1b[r");
                            } else {
                                text.push_str(&format!("\x1b[{top};{bottom}r"));
                            }
                        }
                        40 => text.push_str(
                            ["\x1b[?7l", "\x1b[?7h", "\x1b[4h", "\x1b[4l"][below(4) as usize],
                        ),
                        41 => text.push_str(
                            ["\x1b[?45h", "\x1b[?45l", "\x1b[?6h", "\x1b[?6l"][below(4) as usize],
                        ),
                        42 => text.push_str(
                            [
                                "\x1b[?1049h",
                                "\x1b[?1049l",
                                "\x1b[?47h",
                                "\x1b[?47l",
                                "\x1b[?1047h",
                                "\x1b[?1047l",
                            ][below(6) as usize],
                        ),
                        43 => text.push_str(["\x1b7", "\x1b8"][below(2) as usize]),
                        44 => text.push_str(&format!("\x1b[{}b", 1 + below(c * 2))),
                        45 => text.push_str(["\x1b#8", "\t", "\x1b[6n"][below(3) as usize]),
                        46 => text.push_str(&format!("\x1b[{}G", 1 + below(c))),
                        47 => text.push_str(&format!("\x1b[{}d", 1 + below(r))),
                        // Characters of no width, and wide ones outside the first plane.
                        48 => text.push_str(
                            ["e\u{301}", "\u{301}", "\u{200d}", "a\u{fe0f}"][below(4) as usize],
                        ),
                        49 => {
                            text.push_str(["😀", "❤\u{fe0f}", "a b", "\u{a0}é"][below(4) as usize])
                        }
                        50 => text.push_str(
                            &[
                                "\x1bH".to_owned(),
                                "\x1b[g".to_owned(),
                                "\x1b[3g".to_owned(),
                                format!("\x1b[{n}I"),
                                format!("\x1b[{n}Z"),
                            ][below(5) as usize],
                        ),
                        51 => text.push_str(&format!(
                            "\x1b[{n}{}",
                            ["a", "e", "E", "F", "C", "D", "`"][below(7) as usize]
                        )),
                        52 => text.push_str(&format!(
                            "\x1b[{n}{}",
                            [" @", " A", "'}", "'~"][below(4) as usize]
                        )),
                        53 => text.push_str(
                            &[
                                format!("\x1b[?{}J", below(3)),
                                format!("\x1b[?{}K", below(3)),
                                "\x1b[1\"q".to_owned(),
                                "\x1b[0\"q".to_owned(),
                            ][below(4) as usize],
                        ),
                        54 => text.push_str(
                            ["\x1b(0qqx\x1b(B", "\x0e", "\x0f", "\x1b)0"][below(4) as usize],
                        ),
                        55 => text.push_str(
                            ["\x1b[!p", "\x1b[!p", "\x1b[!p", "\x1bc"][below(4) as usize],
                        ),
                        56 => text.push_str(
                            ["\x1b[41m", "\x1b[m", "\x1b[7m", "\x1b[1;4m"][below(4) as usize],
                        ),
                        57 => text.push_str(
                            [
                                "\x7f",
                                "\0",
                                "\x1b\x1b[C",
                                "\x1b[3\x18",
                                "\x0b",
                                "\x0c",
                                "\x1b[?5W",
                            ][below(7) as usize],
                        ),
                        58 => text.push_str(
                            &[
                                format!("\x1b[{};{}f", 1 + below(r), 1 + below(c)),
                                "\x1b[s".to_owned(),
                                "\x1b[u".to_owned(),
                            ][below(3) as usize],
                        ),
                        59 => text.push_str(&format!("\x1b[{n}b")),
                        // Where the cursor says it is.
                        60 => text.push_str(["\x1b[6n", "\x1b[?6n"][below(2) as usize]),
                        // Characters xterm.js gives another width than the engine, a soft
                        // hyphen, a byte order mark.
                        61 => text.push_str(
                            [
                                "\u{1ac0}",
                                "\u{2630}",
                                "\u{1734}",
                                "\u{ad}",
                                "\u{feff}",
                                "1\u{fe0f}\u{20e3}",
                            ][below(6) as usize],
                        ),
                        // C1 controls as UTF-8: CSI, IND, NEL, ST and one that does nothing.
                        62 => text.push_str(
                            &[
                                format!("\u{9b}{n}C"),
                                "\u{84}".to_owned(),
                                "\u{85}".to_owned(),
                                "\u{9c}".to_owned(),
                                "\u{81}".to_owned(),
                                format!("\u{9b}{n}b"),
                            ][below(6) as usize],
                        ),
                        // What ends a run of text without being a sequence.
                        63 => text.push_str(
                            ["\x1b\x7f[C", "\x1b\r[D", "\x1bXab\x1b\\", "\x1b]0;t\x07"]
                                [below(4) as usize],
                        ),
                        _ => text.push_str(&"\u{301}".repeat(1 + below(3) as usize)),
                    }
                }
                if kind == Random::Sequences {
                    // Escapes, control sequences and strings of any make, anywhere, and the
                    // characters a character set stands in for.
                    let mut bytes = text.into_bytes();
                    for _ in 0..1 + below(4) {
                        let mut sequence = Vec::new();
                        match below(8) {
                            0 | 1 => {
                                sequence.push(0x1b);
                                for _ in 0..[0, 0, 1, 1, 1, 2][below(6) as usize] {
                                    sequence.push(b" #%()*+-./"[below(10) as usize]);
                                }
                                sequence.push(if below(4) == 0 {
                                    0x30 + below(0x4f) as u8
                                } else {
                                    b"0456789ABCDEFGHKMQRYZ=><cno|}~@G\\"[below(33) as usize]
                                });
                            }
                            2..=4 => {
                                sequence.extend_from_slice(b"\x1b[");
                                sequence.extend_from_slice(
                                    [&b""[..], b"", b"", b"", b"?", b"?", b">", b"<", b"="]
                                        [below(9) as usize],
                                );
                                let params = [
                                    "", "0", "1", "2", "3", "4", "5", "6", "7", "12", "20", "25",
                                    "45", "47", "66", "1048", "1049", "2:3", "38;5;1",
                                ];
                                for index in 0..below(4) {
                                    if index > 0 {
                                        sequence.push(b';');
                                    }
                                    sequence.extend_from_slice(
                                        params[below(params.len() as u64) as usize].as_bytes(),
                                    );
                                }
                                if below(4) == 0 {
                                    sequence.push(b" !\"$'#*+&"[below(9) as usize]);
                                }
                                sequence.push(0x40 + below(0x3f) as u8);
                            }
                            5 => sequence.push([0x0e, 0x0f][below(2) as usize]),
                            6 => {
                                sequence.push(0x1b);
                                sequence.push(b"P_^X]"[below(5) as usize]);
                                for _ in 0..below(5) {
                                    sequence.push(b"0;1$q+qabm \x07"[below(12) as usize]);
                                }
                                sequence.extend_from_slice(
                                    [&b"\x1b\\"[..], b"\x07", b"\x18", b""][below(4) as usize],
                                );
                            }
                            _ => {
                                for _ in 0..1 + below(4) {
                                    sequence.push(b"#[]{}|~_`@^\\ajqx"[below(16) as usize]);
                                }
                            }
                        }
                        let at = below(bytes.len() as u64 + 1) as usize;
                        bytes.splice(at..at, sequence);
                    }
                    steps.push(Step::Write(bytes));
                    continue;
                }
                if kind == Random::Bytes {
                    // Bytes that are no UTF-8, anywhere: in the text, in a character, in a
                    // sequence. And a byte gone from somewhere.
                    let mut bytes = text.into_bytes();
                    for _ in 0..1 + below(4) {
                        let fragment: &[u8] = [
                            &[0xff][..],
                            &[0x80],
                            &[0x9b],
                            &[0xc2],
                            &[0xc0, 0xaf],
                            &[0xe2, 0x82],
                            &[0xe4, 0xb8],
                            &[0xf0, 0x9f, 0x98],
                            &[0xed, 0xa0, 0x80],
                            &[0xf5, 0x80, 0x80, 0x80],
                            &[0xc2, 0xad],
                            &[0xef, 0xbb],
                        ][below(12) as usize];
                        let at = below(bytes.len() as u64 + 1) as usize;
                        bytes.splice(at..at, fragment.iter().copied());
                    }
                    if below(3) == 0 {
                        bytes.remove(below(bytes.len() as u64) as usize);
                    }
                    steps.push(Step::Write(bytes));
                    continue;
                }
                steps.push(w(&text));
                if kind == Random::Options {
                    // The window, the scrollback setting and "Clear scrollback" between the
                    // writes.
                    match below(5) {
                        0 | 1 => steps.push(self::r(2 + below(14) as u16, 1 + below(8) as u16)),
                        2 => steps.push(s([0, 1, 2, 3, 5, 8, 20, 50, 1000][below(9) as usize])),
                        3 => steps.push(Step::Clear),
                        _ => {}
                    }
                } else if resized && below(2) == 0 {
                    steps.push(self::r(2 + below(14) as u16, 1 + below(8) as u16));
                }
            }
            let kind = match kind {
                Random::Marks => "marks",
                Random::Bytes => "bytes",
                Random::Sequences => "sequences",
                Random::Mixed => "mixed",
                Random::Options => "options",
            };
            let name = Box::leak(format!("random-{kind}-{index}").into_boxed_str());
            case(name, cols, rows, steps)
        })
        .collect()
}

/// The corpus, and the random cases asked for.
fn cases() -> Vec<Case> {
    let mut cases = corpus();
    cases.extend(picture_cases());
    if let Ok(count) = std::env::var("MUXUS_TERM_RESIZES") {
        cases.extend(random_resizes(count.parse().expect("a number of cases")));
    }
    if let Ok(count) = std::env::var("MUXUS_TERM_MARKS") {
        let count = count.parse().expect("a number of cases");
        cases.extend(random_marks(count, Random::Marks));
    }
    if let Ok(count) = std::env::var("MUXUS_TERM_MIXED") {
        let count = count.parse().expect("a number of cases");
        cases.extend(random_marks(count, Random::Mixed));
    }
    if let Ok(count) = std::env::var("MUXUS_TERM_OPTIONS") {
        let count = count.parse().expect("a number of cases");
        cases.extend(random_marks(count, Random::Options));
    }
    if let Ok(count) = std::env::var("MUXUS_TERM_BYTES") {
        let count = count.parse().expect("a number of cases");
        cases.extend(random_marks(count, Random::Bytes));
    }
    if let Ok(count) = std::env::var("MUXUS_TERM_SEQUENCES") {
        let count = count.parse().expect("a number of cases");
        cases.extend(random_marks(count, Random::Sequences));
    }
    cases
}

/// The scrollback the cases run with: 50 lines, or what `MUXUS_TERM_SCROLLBACK` says (the
/// oracle reads the same variable).
fn scrollback() -> usize {
    std::env::var("MUXUS_TERM_SCROLLBACK")
        .map_or(50, |lines| lines.parse().expect("a number of lines"))
}

/// The bytes a write is cut into before it is written, piece by piece, where
/// `MUXUS_TERM_PIECES` says so (the oracle reads the same variable): xterm.js reads a write
/// on its own, and so what it does with a character or a sequence that lies across two.
fn pieces() -> Option<usize> {
    let size = std::env::var("MUXUS_TERM_PIECES").ok()?;
    Some(size.parse().expect("a number of bytes")).filter(|size| *size > 0)
}

/// The grid alone, in a form xterm.js can be dumped in too.
fn grid(term: &Emulator, out: &mut String) {
    let cursor = term.cursor();
    let _ = writeln!(out, "  cur {} {}", cursor.line, term.cursor_x());
    for line in 0..term.scrollback_len() + term.rows() {
        let cells = term.styled_line(line).unwrap_or_default();
        let mut text = String::new();
        for cell in &cells {
            match cell.width {
                0 => {
                    text.push('<');
                    text.push_str(&cell.text);
                }
                _ if cell.text.is_empty() => text.push('.'),
                _ => text.push_str(&cell.text.replace(' ', "_")),
            }
        }
        // Short scrollback lines read as padded.
        for _ in cells.len()..term.cols() {
            text.push('.');
        }
        let _ = writeln!(
            out,
            "  {}|{text}|",
            if term.is_wrapped(line) { 'w' } else { ' ' }
        );
    }
}

/// A step that is no write.
fn apply(term: &mut Emulator, step: &Step) {
    match step {
        Step::Write(bytes) => term.write(bytes),
        Step::Resize(cols, rows) => term.resize(*cols, *rows),
        Step::Scrollback(lines) => term.set_scrollback_limit(*lines),
        Step::Clear => term.clear(),
    }
}

/// The grid after every step, what the terminal answered in it (as hex), and its pictures.
fn run_grid(case: &Case, out: &mut String, replies: &mut String, images: &mut String) {
    let mut term = emulator(case.cols, case.rows, scrollback());
    let pieces = pieces();
    for (index, step) in case.steps.iter().enumerate() {
        match (step, pieces) {
            (Step::Write(bytes), Some(size)) => {
                bytes.chunks(size).for_each(|piece| term.write(piece));
            }
            (step, _) => apply(&mut term, step),
        }
        let answered: String = term
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                EmulatorEvent::Reply(bytes) => Some(bytes),
                _ => None,
            })
            .flatten()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        if !answered.is_empty() {
            let _ = writeln!(replies, "{}\t{index}\t{answered}", case.name);
        }
        let _ = writeln!(out, " step {index}");
        grid(&term, out);
        let _ = writeln!(images, " step {index}");
        pictures(&term, images);
    }
}

fn run(case: &Case, split: bool, out: &mut String, full: bool) {
    let mut term = emulator(case.cols, case.rows, scrollback());
    for (index, step) in case.steps.iter().enumerate() {
        match step {
            Step::Write(bytes) => {
                if split {
                    for byte in bytes {
                        term.write(std::slice::from_ref(byte));
                    }
                } else {
                    term.write(bytes);
                }
                let _ = writeln!(out, " step {index} write {} bytes", bytes.len());
            }
            Step::Resize(cols, rows) => {
                term.resize(*cols, *rows);
                let _ = writeln!(out, " step {index} resize {cols}x{rows}");
            }
            Step::Scrollback(lines) => {
                term.set_scrollback_limit(*lines);
                let _ = writeln!(out, " step {index} scrollback {lines}");
            }
            Step::Clear => {
                term.clear();
                let _ = writeln!(out, " step {index} clear");
            }
        }
        events(&mut term, out);
        dump(&term, out, full);
    }
}

/// What a frame that keeps the rows it built holds: the rows of the screen, built again only
/// where the emulator says they changed.
struct Kept {
    rows: Vec<Vec<StyledCell>>,
    rebuilt: usize,
    frames: usize,
}

impl Kept {
    fn new() -> Self {
        Self {
            rows: Vec::new(),
            rebuilt: 0,
            frames: 0,
        }
    }

    /// Build what changed, then hold the kept rows against the emulator's.
    fn follow(&mut self, term: &mut Emulator, what: &str) {
        let first = term.scrollback_len();
        let read = |term: &Emulator, row: usize| term.styled_line(first + row).unwrap_or_default();
        match term.take_changed_rows() {
            ChangedRows::All => {
                self.rows = (0..term.rows()).map(|row| read(term, row)).collect();
                self.rebuilt += term.rows();
            }
            ChangedRows::Rows(rows) => {
                self.rebuilt += rows.len();
                for row in rows {
                    self.rows[row] = read(term, row);
                }
            }
        }
        self.frames += 1;
        for (row, kept) in self.rows.iter().enumerate() {
            assert!(
                *kept == read(term, row),
                "{what}: row {row} changed and was not named"
            );
        }
    }
}

/// A made-up stream of what full-screen programs and shells send, one sequence a piece.
fn random_pieces(count: usize, cols: u64, rows: u64) -> Vec<String> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = move |below: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % below
    };
    (0..count)
        .map(|_| {
            let n = next(4) + 1;
            match next(40) {
                0..=9 => format!("\x1b[{};{}H", next(rows) + 1, next(cols) + 1),
                10..=17 => "word ".repeat(n as usize),
                18 => "\u{4e16}\u{754c}e\u{301}".to_string(),
                19 => format!("\x1b[3{}m", next(8)),
                20 => format!("\x1b[4{};1;4m", next(8)),
                21 => "\x1b[0m".to_string(),
                22 => format!("\x1b[{}K", next(3)),
                23 => format!("\x1b[{}J", next(3)),
                24 => format!("\x1b[{n}L"),
                25 => format!("\x1b[{n}M"),
                26 => format!("\x1b[{n}@"),
                27 => format!("\x1b[{n}P"),
                28 => format!("\x1b[{n}X"),
                29 => format!("\x1b[{n}S"),
                30 => format!("\x1b[{n}T"),
                31 => format!(
                    "\x1b[{};{}r",
                    next(rows / 2) + 1,
                    rows / 2 + next(rows / 2) + 1
                ),
                32 => "\r\n".repeat(n as usize),
                33 => "\x1b7".to_string(),
                34 => "\x1b8".to_string(),
                35 => ["\x1b[?1049h", "\x1b[?1049l", "\x1b[?47h", "\x1b[?47l"][next(4) as usize]
                    .to_string(),
                36 => "\x1bM".to_string(),
                37 => format!("\t\x1b[{n}b"),
                38 => "\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\".to_string(),
                _ => [
                    "\x1b[?25l",
                    "\x1b[?25h",
                    "\x1b[?5h",
                    "\x1b[?5l",
                    "\x1b[4h",
                    "\x1b[4l",
                ][next(6) as usize]
                    .to_string(),
            }
        })
        .collect()
}

/// The emulator names the rows of the screen a write changed, so that the view builds those
/// again and keeps the others. A row that changed without being named would stay on the
/// glass as it was: every corpus case, a made-up stream and the benchmark's streams are
/// followed piece by piece, and the kept rows held against the emulator's after each.
#[test]
fn the_rows_named_as_changed_are_all_that_changed() {
    let mut kept_rows = 0;
    for case in cases() {
        let mut term = emulator(case.cols, case.rows, scrollback());
        let mut kept = Kept::new();
        kept.follow(&mut term, case.name);
        for step in &case.steps {
            match step {
                Step::Write(bytes) => {
                    for piece in bytes.chunks(5) {
                        term.write(piece);
                        kept.follow(&mut term, case.name);
                    }
                }
                step => {
                    apply(&mut term, step);
                    kept.follow(&mut term, case.name);
                }
            }
        }
        kept_rows += kept.frames * usize::from(case.rows)
            - kept.rebuilt.min(kept.frames * usize::from(case.rows));
    }
    let mut term = emulator(60, 16, 50);
    let mut kept = Kept::new();
    for piece in random_pieces(20_000, 60, 16) {
        term.write(piece.as_bytes());
        kept.follow(&mut term, "made-up stream");
    }
    kept_rows += kept.frames * 16 - kept.rebuilt;
    for (name, data) in [
        ("seq", streams::seq()),
        ("ansi-log", streams::ansi_log()),
        ("ls", streams::ls_la()),
        ("htop", streams::htop(200, 50)),
        ("vim", streams::vim(200, 50)),
    ] {
        let mut term = emulator(200, 50, 1000);
        let mut kept = Kept::new();
        for piece in data[..data.len() / 40].chunks(997) {
            term.write(piece);
            let _ = term.take_events();
            kept.follow(&mut term, name);
        }
        kept_rows += kept.frames * 50 - kept.rebuilt;
    }
    // The engine names rows: most of them were kept.
    assert!(kept_rows > 100_000, "{kept_rows} rows were kept");
}

#[test]
#[ignore = "writes the states to the file MUXUS_TERM_STATES names; see the module comment"]
fn write_the_states() {
    let path = std::env::var("MUXUS_TERM_STATES").expect("MUXUS_TERM_STATES names the file");
    let mut out = String::new();
    for case in cases() {
        let _ = writeln!(out, "== {} ({}x{})", case.name, case.cols, case.rows);
        run(&case, false, &mut out, true);
        let mut whole = String::new();
        run(&case, false, &mut whole, false);
        let mut split = String::new();
        run(&case, true, &mut split, false);
        let _ = writeln!(out, " split-equals-whole {}", whole == split);
        if whole != split {
            let _ = writeln!(out, " -- split run:");
            run(&case, true, &mut out, true);
        }
    }
    // The benchmark streams, at the benchmark's size and at a resize.
    for name in ["seq", "log", "ansi-log", "ls", "htop", "vim"] {
        let data = match name {
            "seq" => streams::seq(),
            "log" => streams::plain_log(),
            "ansi-log" => streams::ansi_log(),
            "ls" => streams::ls_la(),
            "htop" => streams::htop(200, 50),
            _ => streams::vim(200, 50),
        };
        // A tenth is plenty for a state comparison in a debug build.
        let data = &data[..data.len() / 10];
        let mut term = emulator(200, 50, 10_000);
        for chunk in data.chunks(16 * 1024) {
            term.write(chunk);
            let _ = term.take_events();
        }
        let _ = writeln!(out, "== stream {name}");
        dump(&term, &mut out, false);
        term.resize(150, 50);
        dump(&term, &mut out, false);
        term.resize(200, 43);
        dump(&term, &mut out, false);
    }
    std::fs::write(&path, out).unwrap();
    let mut grids = String::new();
    let mut replies = String::new();
    let mut list = String::new();
    let mut images = String::new();
    for case in cases() {
        let _ = writeln!(grids, "== {}", case.name);
        let _ = writeln!(images, "== {}", case.name);
        run_grid(&case, &mut grids, &mut replies, &mut images);
        let steps: Vec<String> = case
            .steps
            .iter()
            .map(|step| match step {
                Step::Write(bytes) => {
                    format!(
                        "w:{}",
                        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
                    )
                }
                Step::Resize(cols, rows) => format!("r:{cols}x{rows}"),
                Step::Scrollback(lines) => format!("s:{lines}"),
                Step::Clear => "c:".to_owned(),
            })
            .collect();
        let _ = writeln!(
            list,
            "{}\t{}\t{}\t{}",
            case.name,
            case.cols,
            case.rows,
            steps.join(";")
        );
    }
    std::fs::write(format!("{path}.grid"), grids).unwrap();
    std::fs::write(format!("{path}.replies"), replies).unwrap();
    std::fs::write(format!("{path}.corpus"), list).unwrap();
    std::fs::write(format!("{path}.images"), images).unwrap();
}
