//! How fast the terminal emulator takes output, without any UI:
//!
//! ```text
//! cargo run --release -p muxus-term --example throughput [-- [STREAM…] [--engine|--emulator]
//!     [--chunk BYTES] [--size COLSxROWS] [--scrollback LINES] [--runs N]
//!     [--resize|--frames|--fill]]
//! ```
//!
//! Feeds each stream in 16 KiB pieces (what the app's output pump hands the emulator) into a
//! 200×50 terminal with 10 000 lines of scrollback, twice: straight into the engine (`rio-vt`),
//! and through [`Emulator::write`] (the Muxus stream filter and its bookkeeping, what a tab
//! runs). Streams: `seq` (`seq 1 2000000`), `log` (the 50 MB of plain log lines
//! `hack/perf.sh` cats), `ansi-log` (50 MB of colored log lines), `ls` (a colored `ls -la`),
//! `htop` and `vim` (full-screen redraws on the alternate screen). The best of `--runs` runs
//! is reported.
//!
//! `--resize` instead fills an emulator with each stream and reports what it holds and what a
//! settled window resize costs it: the resident memory the filled emulator added (run one
//! stream per process for a clean number), and the time to resize it to three quarters of the
//! width and back (the screen and the scrollback reflow as one buffer, as xterm.js does). Then
//! it packs the scrollback as the view does once a terminal has rested, and reports the
//! memory and the resize again.
//!
//! `--frames` reports what a view that draws after every write builds again: the rows of the
//! screen the emulator names as changed ([`Emulator::take_changed_rows`]) and the time to read
//! their cells, beside the time to read every row of the screen.

//!
//! `--fill` reports what the first rows of a scrollback cost, with the lines of `seq`: into an
//! empty scrollback, into the full one, after it was packed and after a clear, each with the
//! page faults of the thread, the resident memory it added, the time and the longest single
//! write. Twice: in pieces of `--chunk` bytes, and with every piece ended after the line feeds
//! the emulator names ([`Emulator::new_rows_per_write`]), as the app's output pump ends them.

mod streams;

use std::time::Instant;

use muxus_term::palette::terminal_scheme;
use muxus_term::terminal::{ChangedRows, Emulator, EmulatorConfig};

struct Options {
    streams: Vec<String>,
    engine: bool,
    emulator: bool,
    chunk: usize,
    cols: usize,
    rows: usize,
    scrollback: usize,
    runs: usize,
    resize: bool,
    frames: bool,
    fill: bool,
}

fn options() -> Options {
    let mut options = Options {
        streams: Vec::new(),
        engine: true,
        emulator: true,
        chunk: 16 * 1024,
        cols: 200,
        rows: 50,
        scrollback: 10_000,
        runs: 1,
        resize: false,
        frames: false,
        fill: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| {
            args.next()
                .unwrap_or_else(|| panic!("{name} needs a value"))
        };
        match arg.as_str() {
            "--engine" => options.emulator = false,
            "--emulator" => options.engine = false,
            "--chunk" => options.chunk = value("--chunk").parse().expect("--chunk BYTES"),
            "--scrollback" => {
                options.scrollback = value("--scrollback").parse().expect("--scrollback LINES")
            }
            "--runs" => options.runs = value("--runs").parse().expect("--runs N"),
            "--resize" => options.resize = true,
            "--frames" => options.frames = true,
            "--fill" => options.fill = true,
            "--size" => {
                let size = value("--size");
                let (cols, rows) = size.split_once('x').expect("--size COLSxROWS");
                options.cols = cols.parse().expect("--size COLSxROWS");
                options.rows = rows.parse().expect("--size COLSxROWS");
            }
            "-h" | "--help" => {
                println!(
                    "throughput [seq|log|ansi-log|ls|htop|vim …] [--engine|--emulator] \
                     [--chunk BYTES] [--size COLSxROWS] [--scrollback LINES] [--runs N] \
                     [--resize|--frames|--fill]"
                );
                std::process::exit(0);
            }
            name => options.streams.push(name.to_string()),
        }
    }
    if options.streams.is_empty() {
        options.streams = ["seq", "log", "ansi-log", "ls", "htop", "vim"]
            .map(String::from)
            .to_vec();
    }
    options
}

fn stream(name: &str, cols: usize, rows: usize) -> Vec<u8> {
    match name {
        "seq" => streams::seq(),
        "log" => streams::plain_log(),
        "ansi-log" => streams::ansi_log(),
        "ls" => streams::ls_la(),
        "htop" => streams::htop(cols, rows),
        "vim" => streams::vim(cols, rows),
        other => panic!("unknown stream {other}"),
    }
}

/// Seconds to feed `data` straight into the engine (`rio-vt`), set up as the emulator sets it
/// up (every character its own width), with nobody listening to what it reports.
fn engine(options: &Options, data: &[u8]) -> f64 {
    use rio_vt::ansi::CursorShape;
    use rio_vt::crosswords::{Crosswords, CrosswordsSize};
    use rio_vt::event::{EventListener, RioEvent, WindowId};
    use rio_vt::performer::handler::Processor;

    #[derive(Clone)]
    struct Nobody;
    impl EventListener for Nobody {
        fn send_event(&self, _event: RioEvent, _id: WindowId) {}
    }

    let (cell_width, cell_height) = (8, 18);
    let size = CrosswordsSize::new_with_dimensions(
        options.cols,
        options.rows,
        cell_width * options.cols as u32,
        cell_height * options.rows as u32,
        cell_width,
        cell_height,
    );
    let mut term = Crosswords::new(
        size,
        CursorShape::Block,
        Nobody,
        WindowId::from(0),
        0,
        options.scrollback,
    );
    term.set_grapheme_clustering(false);
    let mut parser = Processor::default();
    let started = Instant::now();
    for chunk in data.chunks(options.chunk) {
        parser.advance(&mut term, chunk);
        term.reset_damage();
    }
    let took = started.elapsed().as_secs_f64();
    std::hint::black_box(term.history_size());
    took
}

/// Seconds to feed `data` through a Muxus emulator.
fn emulator(options: &Options, data: &[u8]) -> f64 {
    let theme = terminal_scheme(None, &[]).theme.clone();
    let mut emulator = Emulator::new(
        EmulatorConfig {
            cols: options.cols as u16,
            rows: options.rows as u16,
            scrollback: options.scrollback,
        },
        &theme,
    );
    let started = Instant::now();
    for chunk in data.chunks(options.chunk) {
        emulator.write(chunk);
        let _ = emulator.take_events();
    }
    let took = started.elapsed().as_secs_f64();
    std::hint::black_box(emulator.content_generation());
    took
}

/// The process's resident memory in bytes, where `/proc` tells it: the memory it asked for
/// (`RssAnon`), which is what an emulator holds. The whole of it (`VmRSS`) would count the
/// pages of the program's own code that a first run through the emulator reads in as well, a
/// few hundred kB that change with every build.
fn resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find(|line| line.starts_with("RssAnon:"))
        .or_else(|| status.lines().find(|line| line.starts_with("VmRSS:")))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Minor page faults of this thread so far, where `/proc` tells them.
fn page_faults() -> Option<u64> {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").ok()?;
    let fields = stat.rsplit_once(") ")?.1;
    fields.split_whitespace().nth(7)?.parse().ok()
}

/// What writing some lines cost an emulator.
struct Written {
    writes: usize,
    faults: Option<u64>,
    /// Resident KiB the process added (or gave back).
    resident: Option<i64>,
    /// Milliseconds for all the writes, and for the longest of them.
    took: f64,
    longest: f64,
}

/// Write `data` in pieces of `chunk` bytes; with `cut`, a piece also ends after the line feeds
/// the emulator names for it.
fn write_pieces(emulator: &mut Emulator, data: &[u8], chunk: usize, cut: bool) -> Written {
    let (faults, resident) = (page_faults(), resident_bytes());
    let (mut writes, mut longest) = (0, 0.0f64);
    let started = Instant::now();
    let mut rest = data;
    while !rest.is_empty() {
        let mut end = rest.len().min(chunk);
        if cut && let Some(rows) = emulator.new_rows_per_write() {
            let last = rest[..end]
                .iter()
                .enumerate()
                .filter(|(_, byte)| **byte == b'\n')
                .nth(rows.saturating_sub(1));
            if let Some((at, _)) = last {
                end = at + 1;
            }
        }
        let (piece, tail) = rest.split_at(end);
        let write = Instant::now();
        emulator.write(piece);
        let _ = emulator.take_events();
        longest = longest.max(write.elapsed().as_secs_f64() * 1e3);
        writes += 1;
        rest = tail;
    }
    Written {
        writes,
        faults: faults
            .zip(page_faults())
            .map(|(before, after)| after - before),
        resident: resident
            .zip(resident_bytes())
            .map(|(before, after)| (after as i64 - before as i64) / 1024),
        took: started.elapsed().as_secs_f64() * 1e3,
        longest,
    }
}

/// The steps of `--fill`: the lines written in each, and what they cost.
fn fill(options: &Options, cut: bool) -> Vec<(&'static str, usize, Written)> {
    let data = streams::seq();
    let mut lines = data.split_inclusive(|byte| *byte == b'\n');
    let mut next =
        |count: usize| -> Vec<u8> { lines.by_ref().take(count).flatten().copied().collect() };
    let theme = terminal_scheme(None, &[]).theme.clone();
    let mut emulator = Emulator::new(
        EmulatorConfig {
            cols: options.cols as u16,
            rows: options.rows as u16,
            scrollback: options.scrollback,
        },
        &theme,
    );
    let (full, first) = (options.scrollback, options.scrollback + options.rows);
    let mut steps = Vec::new();
    let mut step = |name: &'static str, emulator: &mut Emulator, count: usize| {
        let written = write_pieces(emulator, &next(count), options.chunk, cut);
        steps.push((name, count, written));
    };
    step("an empty scrollback", &mut emulator, first);
    step("the full scrollback", &mut emulator, full);
    while emulator.compact_scrollback(1) {}
    step("after packing it", &mut emulator, full);
    step("full again", &mut emulator, full);
    emulator.clear();
    step("after a clear", &mut emulator, first);
    std::hint::black_box(emulator.content_generation());
    steps
}

/// What an emulator filled with a stream holds and what a resize costs it.
struct Filled {
    /// Resident MB the filled emulator added.
    held: Option<f64>,
    /// Milliseconds to resize it to three quarters of the width, and back.
    resize: (f64, f64),
    /// Milliseconds to pack its scrollback, as the view does once a terminal has rested.
    pack: f64,
    /// Resident MB with the scrollback packed.
    packed: Option<f64>,
    /// The resize again, from the packed scrollback.
    packed_resize: (f64, f64),
}

fn fill_and_resize(options: &Options, data: &[u8]) -> Filled {
    let before = resident_bytes();
    let theme = terminal_scheme(None, &[]).theme.clone();
    let mut emulator = Emulator::new(
        EmulatorConfig {
            cols: options.cols as u16,
            rows: options.rows as u16,
            scrollback: options.scrollback,
        },
        &theme,
    );
    for chunk in data.chunks(options.chunk) {
        emulator.write(chunk);
        let _ = emulator.take_events();
    }
    let added = |before: Option<u64>| {
        before
            .zip(resident_bytes())
            .map(|(before, after)| after.saturating_sub(before) as f64 / 1e6)
    };
    let (cols, rows) = (options.cols as u16, options.rows as u16);
    let there_and_back = |emulator: &mut Emulator| {
        let started = Instant::now();
        emulator.resize(cols * 3 / 4, rows);
        let narrower = started.elapsed().as_secs_f64() * 1e3;
        let started = Instant::now();
        emulator.resize(cols, rows);
        (narrower, started.elapsed().as_secs_f64() * 1e3)
    };
    let held = added(before);
    let resize = there_and_back(&mut emulator);
    let started = Instant::now();
    while emulator.compact_scrollback(1) {}
    let pack = started.elapsed().as_secs_f64() * 1e3;
    let packed = added(before);
    let packed_resize = there_and_back(&mut emulator);
    std::hint::black_box(emulator.content_generation());
    Filled {
        held,
        resize,
        pack,
        packed,
        packed_resize,
    }
}

/// What a view that draws after every write reads from the emulator.
struct Frames {
    writes: usize,
    /// Rows of the screen read in all, the changed ones of every write.
    rows: usize,
    /// Seconds reading them.
    read: f64,
    /// Seconds to read every row of the screen once, at the end of the stream.
    screen: f64,
}

fn frames(options: &Options, data: &[u8]) -> Frames {
    let theme = terminal_scheme(None, &[]).theme.clone();
    let mut emulator = Emulator::new(
        EmulatorConfig {
            cols: options.cols as u16,
            rows: options.rows as u16,
            scrollback: options.scrollback,
        },
        &theme,
    );
    let mut frames = Frames {
        writes: 0,
        rows: 0,
        read: 0.0,
        screen: 0.0,
    };
    for chunk in data.chunks(options.chunk) {
        emulator.write(chunk);
        let _ = emulator.take_events();
        let started = Instant::now();
        let first = emulator.scrollback_len();
        let rows = match emulator.take_changed_rows() {
            ChangedRows::All => (0..emulator.rows()).collect(),
            ChangedRows::Rows(rows) => rows,
        };
        for row in &rows {
            std::hint::black_box(emulator.styled_line(first + row));
        }
        frames.read += started.elapsed().as_secs_f64();
        frames.rows += rows.len();
        frames.writes += 1;
    }
    let first = emulator.scrollback_len();
    let started = Instant::now();
    for _ in 0..200 {
        for row in 0..emulator.rows() {
            std::hint::black_box(emulator.styled_line(first + row));
        }
    }
    frames.screen = started.elapsed().as_secs_f64() / 200.0;
    frames
}

fn best(runs: usize, mut run: impl FnMut() -> f64) -> f64 {
    (0..runs.max(1))
        .map(|_| run())
        .fold(f64::INFINITY, f64::min)
}

fn main() {
    let options = options();
    if options.fill {
        for cut in [false, true] {
            println!(
                "{}x{}, {} lines of scrollback, lines of seq in {} byte pieces{}",
                options.cols,
                options.rows,
                options.scrollback,
                options.chunk,
                if cut {
                    ", ended after the line feeds the emulator names"
                } else {
                    ""
                }
            );
            println!(
                "{:<22} {:>7} {:>7} {:>12} {:>13} {:>8} {:>17}",
                "into", "lines", "writes", "page faults", "resident KiB", "ms", "longest write ms"
            );
            for (name, lines, written) in fill(&options, cut) {
                let count =
                    |value: Option<i64>| value.map_or("-".to_string(), |value| value.to_string());
                println!(
                    "{name:<22} {lines:>7} {:>7} {:>12} {:>13} {:>8.2} {:>17.3}",
                    written.writes,
                    count(written.faults.map(|faults| faults as i64)),
                    count(written.resident),
                    written.took,
                    written.longest,
                );
            }
        }
        return;
    }
    if options.frames {
        println!(
            "{}x{}, {} lines of scrollback, a frame after every {} bytes",
            options.cols, options.rows, options.scrollback, options.chunk
        );
        println!(
            "{:<10} {:>8} {:>13} {:>16} {:>14}",
            "stream", "writes", "rows a write", "read us a write", "the screen us"
        );
        for name in &options.streams {
            let data = stream(name, options.cols, options.rows);
            let frames = frames(&options, &data);
            println!(
                "{name:<10} {:>8} {:>13.1} {:>16.1} {:>14.1}",
                frames.writes,
                frames.rows as f64 / frames.writes as f64,
                frames.read * 1e6 / frames.writes as f64,
                frames.screen * 1e6,
            );
        }
        return;
    }
    if options.resize {
        println!(
            "{}x{}, {} lines of scrollback",
            options.cols, options.rows, options.scrollback
        );
        println!(
            "{:<10} {:>12} {:>12} {:>9} {:>10} {:>8} {:>12} {:>9}",
            "stream",
            "resident MB",
            "narrower ms",
            "wider ms",
            "packed MB",
            "pack ms",
            "narrower ms",
            "wider ms"
        );
        for name in &options.streams {
            let data = stream(name, options.cols, options.rows);
            let filled = fill_and_resize(&options, &data);
            let mb = |mb: Option<f64>| mb.map_or("-".to_string(), |mb| format!("{mb:.1}"));
            println!(
                "{name:<10} {:>12} {:>12.1} {:>9.1} {:>10} {:>8.1} {:>12.1} {:>9.1}",
                mb(filled.held),
                filled.resize.0,
                filled.resize.1,
                mb(filled.packed),
                filled.pack,
                filled.packed_resize.0,
                filled.packed_resize.1,
            );
        }
        return;
    }
    println!(
        "{}x{}, {} lines of scrollback, {} byte pieces, best of {}",
        options.cols, options.rows, options.scrollback, options.chunk, options.runs
    );
    println!(
        "{:<10} {:>8} {:>10} {:>10} {:>12} {:>12}",
        "stream", "MB", "engine s", "engine MB/s", "emulator s", "emulator MB/s"
    );
    for name in &options.streams {
        let data = stream(name, options.cols, options.rows);
        let mb = data.len() as f64 / 1e6;
        let cell = |seconds: Option<f64>| match seconds {
            Some(s) => (format!("{s:.2}"), format!("{:.1}", mb / s)),
            None => ("-".into(), "-".into()),
        };
        let (engine_s, engine_rate) = cell(
            options
                .engine
                .then(|| best(options.runs, || engine(&options, &data))),
        );
        let (emulator_s, emulator_rate) = cell(
            options
                .emulator
                .then(|| best(options.runs, || emulator(&options, &data))),
        );
        println!(
            "{name:<10} {mb:>8.1} {engine_s:>10} {engine_rate:>10} {emulator_s:>12} {emulator_rate:>12}"
        );
    }
}
