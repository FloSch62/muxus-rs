# Parity: terminal performance

How fast a terminal tab takes output, against xterm.js 6.1 in the Electron build
(`client/src/components/TerminalViewImpl.tsx` feeding xterm's write buffer). The
target: within 2× of xterm.js (`seq 1 2000000` in 2 s or less, a 50 MB `cat` in
3 s or less) with frames still painting during the flood, and no feature loss.

The engine is `rio-vt` since the port of 0.18: "Engine rio-vt" below has what was measured
when it replaced `par-term-emu-core-rust`, both built from one tree. The sections from
"Results" to "Back on the published engine (0.84)" are the record of the work on that earlier
engine. What they say about the view, the output pump and `hack/perf.sh` still holds; what
they say about the engine's insides (its grid, its cell, its parser) describes code that is no
longer in the tree.

```bash
# The emulator alone, per stream (no UI), release:
CARGO_TARGET_DIR=target-release cargo run --release -p muxus-term --example throughput -- --runs 3
# What a filled emulator holds, and what a settled resize costs it (one stream per process):
CARGO_TARGET_DIR=target-release cargo run --release -p muxus-term --example throughput -- log --resize
# What the first rows of a scrollback cost (page faults, memory, the longest single write):
CARGO_TARGET_DIR=target-release cargo run --release -p muxus-term --example throughput -- --fill --size 137x50
# The app end to end (headless GNOME Shell, lavapipe):
hack/perf.sh --binary target-release/release/muxus
```

The `throughput` example feeds six streams in 16 KiB pieces (what the app's
output pump hands a terminal) into a 200×50 terminal with 10 000 lines of
scrollback: `seq` (the output of `seq 1 2000000`), `log` (the 50 MB of plain log
lines `hack/perf.sh` cats), `ansi-log` (50 MB of colored log lines: dim, bold,
256-color and truecolor SGRs, underlines, lines that wrap, wide characters and
emoji), `ls` (a colored `ls -la`), and `htop` and `vim` (full-screen redraws on
the alternate screen: cursor addressing, meters, a full-width header,
scroll-region scrolling, delete-line, erase-line). Each runs straight into the
engine and through `Emulator::write` (the Muxus stream filter and its
bookkeeping, what a tab runs).

## Status

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| `seq 1 2000000` within 2× of xterm.js | xterm.js `WriteBuffer`, `InputHandler.print` | done | 1.03–1.08 s in the app (xterm.js: 1.04 s), was 22.4 s |
| 50 MB `cat` within 3 s | same | done | 1.06–1.65 s in the app, was 9.8 s |
| Frames during a flood | xterm.js render debouncer | done | frame gaps while output flows: p95 22 ms (`seq`), 34 ms (`cat`); the longest output batch on the UI thread is 0.3–0.8 ms, also while a scrollback first fills ("The first rows of a scrollback") |
| Idle CPU after a flood | xterm.js | done | below what `hack/perf.sh` can resolve (under 0.3% of a core over 3 s), one tab and ten tabs |
| Memory | xterm.js `CircularList` of `BufferLine`s | done | A cell is 8 bytes in the engine (xterm.js: 12). Rows are held at full width as they were written and packed once the terminal has rested (`Emulator::compact_scrollback`, called by the view). Measured with `throughput <stream> --resize` (an emulator filled at 200×50 with 10 000 lines of scrollback, release, the memory it asked the system for), as written and packed: plain log 17.0 and 1.5 MB, colored log 38.5 and 1.5 MB, `ls -la` 16.3 and 1.3 MB, `seq` 16.3 and 1.0 MB. See "Engine rio-vt" |
| Engine benchmark | none | done | `crates/muxus-term/examples/throughput` |
| Benchmark of the app | none | done | `hack/perf.sh`, now with the process's CPU per step |
| Same behaviour as xterm.js | all of the above | done | `hack/term-oracle.mjs` over the corpus of `tests/it/engine_states.rs`: 90 of 103 cases read as in xterm.js, 88 of the 92 without a picture (the engine before: 56 of 102). 481 + 7 tests in `muxus-term`, 44 in the view. See "Engine rio-vt" |

## Results

### The emulator without UI

`throughput --runs 3` (best of three), release, the same machine. "Before" is
the crates.io engine 0.60.0 with the previous stream filter; "after" is this
tree (the engine with compact scrollback, as the emulator sets it up).

| Stream | MB | Engine before | Engine after | Emulator before | Emulator after |
|---|---|---|---|---|---|
| `seq` | 16.9 | 0.8 MB/s | 53.0 MB/s | 0.7 MB/s | 52.7 MB/s (×75) |
| `log` | 52.4 | 9.2 MB/s | 89.9 MB/s | 8.1 MB/s | 88.6 MB/s (×11) |
| `ansi-log` | 52.4 | 11.9 MB/s | 75.8 MB/s | 9.8 MB/s | 64.2 MB/s (×6.6) |
| `ls` | 21.0 | 6.2 MB/s | 80.6 MB/s | 5.8 MB/s | 72.3 MB/s (×12) |
| `htop` | 21.0 | 56.5 MB/s | 177.3 MB/s | 35.8 MB/s | 115.1 MB/s (×3.2) |
| `vim` | 21.0 | 7.9 MB/s | 126.1 MB/s | 7.1 MB/s | 105.1 MB/s (×15) |

The before engine was slower still without scrollback (`seq` at 0.3 MB/s): the
alternate screen and scroll regions rotated every cell of the region on each
scrolled line.

### In the app

`hack/perf.sh`, release build, headless GNOME Shell with lavapipe (software
rendering, so frame times are pessimistic), one plain bash tab, on a laptop
shared with other builds (runs vary; the ranges are from four runs):

| Run | Before | After |
|---|---|---|
| `seq 1 2000000` (16.9 MB) | 22.4 s, 0.8 MB/s | 1.03–1.08 s, 16 MB/s |
| `cat` of 50 MB of log lines | 9.8 s, 5.4 MB/s | 1.06–1.65 s, 32–50 MB/s |
| frame gaps while output flows, p95 / worst | 52 ms / 211 ms (`seq`), 50 ms / 50 ms (`cat`) | 22 ms / 23 ms (`seq`), 34 ms / 35 ms (`cat`) |
| longest output batch on the UI thread | 34 ms | under 1 ms (8 ms in one run) |
| CPU of the app process during the flood | | 127–136% (`seq`), 75–127% (`cat`): the UI thread plus the pty reader and session threads |
| CPU after the flood, ten idle tabs | | under 0.3% |
| resident memory, one tab / ten tabs | 194 / 198 MiB | 187 / 189 MiB |

`seq` is now bound by `seq` itself: it writes each line with its own `write`
into the pty, which costs it about 0.9 s of system time, and the app keeps up
(the pty reader hands the window about 300 bytes per event, some 33 000 events
a second). The frame gaps above were taken by timing the painted frames between
which output arrived; `hack/perf.sh`'s once-a-second ticks give the same numbers
(p95 23–24 ms and 34–40 ms) but also carry the first frame after the idle prompt
(up to 65 ms) into the `seq` row.

## What changed

### The engine: `par-term-emu-core`

`par-term-emu-core` (MIT; 0.60.0 when this work was done) was vendored and patched in through
`[patch.crates-io]` in the root `Cargo.toml` until upstream took these changes in 0.82.0 (see
"Back on the published engine" below); `par-term-emu-core-rust` (the crate `muxus-term`
depends on) re-exports it unchanged. The profile (a sampling
profiler over the benchmark streams) showed where the time went; each change
answers one finding:

| Finding (share of the profile) | Change |
|---|---|
| `seq`: 87% scrolling one line. The screen was one flat `Vec<Cell>`: every scrolled line drained the top row out (moving the other 49 rows), copied it into a fresh allocation, and evicted the oldest scrollback line with `Vec::remove(0)` on a 10 000-entry `Vec` | The screen is one boxed row per line (`Grid::screen`), the scrollback a `VecDeque`. Scrolls, scroll regions, IL and DL rotate row pointers; a line leaving the screen moves into the scrollback by pointer; eviction is O(1) |
| `seq` then: 75% blanking the evicted 8 KB row (cold memory) to reuse it | Compact scrollback (`Terminal::set_compact_scrollback`, off by default, on in Muxus): a line enters the scrollback without its trailing default cells, so only its written cells are copied and the screen row is blanked up to its written part (`Grid::row_used`, kept by every mutator). Wrapped lines keep their full width. A short line reads exactly like one padded with default cells, the form scrollback lines already took after the screen got wider |
| `log`: per character, three colors packed, the row marked damaged, the debug level checked, CR and LF run through the combining-mark tables | Printable ASCII is collected by `print` and written a row segment at a time (`Terminal::write_ascii_run`, `Grid::write_ascii`): the pen is packed once and the row marked once per segment. Every other parser callback writes the pending run first, and so does the end of every parse pass. Charsets, insert mode, left/right margins, autowrap off and trace logging keep the per-character path. C0 controls skip the grapheme checks |
| Every scrolled line stamped all 50 rows' damage twice | A full-screen damage mark stamps one generation for all rows (`all_rows_gen`); the queries read `max(row, all)` |
| `vim`: EL marked the row damaged once per erased cell | Erases (EL, ECH, ED, row clears) reset a span with one mark, and with the default background only the written part |
| ANSI streams: the OSC length guard and the kitty APC pre-filter copied every byte | Both skip to the next ESC (or APC terminator) with `memchr` and copy runs at once; the guard copies nothing unless it drops a byte |
| Every scrolled line rebuilt the zone list | Zone eviction returns early when no zone reaches below the floor |

Behaviour kept: the engine's own 1890 tests pass (the two kitty file tests that
need a checkout outside the temp directory included). New tests in
`src/terminal/tests/fast_paths.rs`: property tests that random streams (text,
controls, wide and combining characters, SGR, cursor addressing, scroll
regions, IL/DL/SU/SD, autowrap and insert mode, left/right margins, DEC
graphics, hyperlinks, protection, erases, the alternate screen, reports), cut at
random points, leave the terminal exactly as the per-character path does; that
compact scrollback reads like full-width lines; that cells past a row's written
part are blank after any stream and resize; and the wrap flag and damage cases
below. `src/terminal/apc_filter.rs` checks the APC runs against one byte at a
time. Beyond the tests, the final state of both screens (cells, attributes,
wrap flags, scrollback padded to the width, cursor) after each of the six
benchmark streams hashes identically for the crates.io engine and this one,
with compact scrollback on and off.

One deliberate difference: a line's wrap flag now moves with the line when a
scroll region scrolls or IL/DL shift lines (it stayed at its screen position,
describing whatever line moved there; xterm keeps `isWrapped` on the line).

**Upstream.** The changes are self-contained and meant to be offered to
`par-term-emu-core-rust`: `src/grid/{mod,scroll,edit,erase,zone}.rs`,
`src/terminal/{write,perform,action,apc_filter}.rs`, the OSC guard and
`set_compact_scrollback` in `src/terminal/mod.rs` (its flag in
`src/terminal/state.rs` since 0.79.0), `memchr` in `Cargo.toml`, and
`src/terminal/tests/fast_paths.rs`. Local to this copy and not for upstream: the
PTY backend (`pty_session`, which Muxus does not use; the feature now stops the
build) and the design notes are left out.

### `muxus-term`

- `Emulator::new` turns on compact scrollback.
- `StreamFilter` (the profile showed half of `Emulator::write` in it for colored
  output): text, string payloads and CSI parameters are copied in runs found with
  `memchr` instead of byte by byte; an SGR is only re-serialized when it holds
  one of the colors it rewrites (an allocation-free check runs first; 31% of the
  colored-log profile was formatting unchanged SGRs); the CSI buffer keeps its
  capacity; a DECSET/DECRST only splits the output when it holds a mode the
  emulator follows (mouse protocols and encodings, alternate screens), so the
  cursor toggles of full-screen programs no longer cut the stream into pieces.
  Tests: the bulk runs against stepping byte by byte on random streams cut at
  random points, the rewrite check against the rewrite on random parameter
  lists, long CSI and OSC sequences split anywhere.
- `Emulator::write` no longer allocates the title on every write.

### `muxus-term-view`

- Painting builds a text run (and its font, with the fallback list) per style
  change instead of per cell. A test checks that the cheap run key agrees with
  comparing the runs.

Measured in the app with timing probes (since removed): building a frame's rows
takes about 1.4 ms during a flood (every row is new each frame), painting
0.5–6 ms (new lines are shaped as they arrive; GPUI reuses shaped lines across
frames), and feeding the emulator about half of the UI thread during `seq`.

### `hack/perf.sh`

- Samples the app process's CPU time from `/proc` (found by its executable and
  scratch `HOME`, never another Muxus) and reports it per step, right after
  `seq` and with ten idle tabs.
- Steps are built from the ticks that lie mostly inside them, and the tick that
  covers the opening of the nine tabs (a stall of 300–400 ms, every run) is no
  longer counted as a `cat` frame gap.

## Left on the table

- **The pty event size.** During `seq` the local transport delivers about 300
  bytes per event and the window takes some 33 000 updates a second. Merging
  queued output before it reaches the UI thread (in `muxus-local`/
  `muxus-session`, or a short coalescing wait in the app's output pump) would cut
  the CPU of a flood; the wall time is already the writer's.
- **Opening tabs stalls frames** for 300–400 ms (nine local shells in
  `hack/perf.sh`), in `muxus-app`.
- Four items stood here about the engine before rio-vt: parsing a character at a time, rows
  built again for every frame, the 40-byte cell, and a reflow that costs in proportion to the
  scrollback. "Engine rio-vt" answers them with numbers: the streams, the rows a write
  changed, memory, and the resize.

## Attribution

- rio-vt (MIT, © Raphael Amorim and the Rio contributors): the engine, a crates.io dependency
  used as published.
- par-term-emu-core (MIT, © 2025 Paul Robello) was the engine until the port of 0.18. The
  changes listed above went upstream in its 0.82.0.

## Integration pass

- **Fewer output updates.** The window's pump (`ui/terminal.rs`) gathers streaming output over
  one or two event-loop turns before it hands a piece to the emulator (only while the previous
  update is under 2 ms old, so an echo after a pause goes in at once). A `seq` flood went from
  ~35 k UI updates a second to ~1 k. A timer-based merge (1–4 ms waits) was tried and dropped:
  waiting backs the session up and `seq` took 1.5–2.9 s.
- **Opening tabs.** `hack/perf.sh` now reports the longest time the UI thread was busy in one
  go while the nine tabs open (a 4 ms heartbeat's lateness); the frame gap it reported before
  was mostly idle time. Hidden tabs opened together dial 20 ms apart, because each local shell
  forks the app process: 59–70 ms → 35 ms.

## After the end-to-end pass (interface zoom, scrollback snapshots)

`hack/perf.sh`, release, two runs (the first on a machine still busy, load 3–5): `seq 1 2000000`
1.06–1.07 s; `cat` of 50 MB 1.41–1.74 s (1.24–1.34 s before; the quiet run is within noise of
it); worst p95 frame gap 20.6–26.5 ms; opening nine tabs blocks the UI thread for 5.6–27.1 ms
at most; RSS 195 MiB with one tab, 197 MiB with ten; CPU idle 0.0%, ten idle tabs 0.0%. Right
after `seq` the process uses 2.5% of a core (0.0% before): the tab stores its scrollback
snapshot 1.5 s after the output stops (`ui/terminal.rs`, `persist_snapshot`). Zoomed sizes cost
one multiplication per `px`; the terminal's cell layout stays in layout space.

## Rebased onto engine 0.79.0

The vendored engine moved from 0.60.0 to 0.79.0, as the release as published followed by one
commit per patch (`vendor/par-term-emu-core/PATCHES.md`). Upstream did not touch the paths this
work changed: the grid's scrolling, printing and resize code and the cell are as in 0.60.0 but
for three fixes (a full-screen erase clears the wrap flags, a snapshot truncates scrollback rows
wider than the grid, the styled scrollback export keeps the newest lines and joins wrapped rows
in order), and nothing in 0.79.0 does what a patch does. The rest of `Terminal` moved out of
`terminal/mod.rs` into topic files (`state.rs`, `host_config.rs`, …), which only moved the
patches' host-config flags into `terminal/state.rs`. Every patch was re-applied but the
trimming of the tmux parser's par-mux roster notifications (Muxus never turns tmux control mode
on).

Checked: the engine's 1928 tests and the patches' 66 pass, as do the emulator's 357, the
view's 19 and `cargo xtask ci`. The final state after every benchmark stream hashes the same
on 0.60.0 and on 0.79.0 with the patches: both screens' cells with their widths and wrap flags,
the scrollback padded to the width and the cursor, for the engine with compact scrollback on
and off, for the emulator, and for the emulator after a resize to 150 columns and then to
200×43.

Release builds of `throughput` on both engines, run in turns on a shared machine (load 6–17).
Instructions are user-space instructions of one run (`perf stat`, the stream's generation
included, so the engine's own share fell a little more); MB/s are the lowest and highest best
of three over three rounds:

| Stream | Instructions, engine | Instructions, emulator | Engine MB/s | Emulator MB/s |
|---|---|---|---|---|
| `seq` | 5.08 → 4.99 G (−1.7%) | 5.10 → 5.01 G (−1.7%) | 73–76 → 76–78 | 75–76 → 74–78 |
| `log` | 6.52 → 6.31 G (−3.3%) | 6.53 → 6.32 G (−3.2%) | 121–154 → 152–158 | 147–154 → 152–156 |
| `ansi-log` | 7.26 → 7.08 G (−2.4%) | 9.12 → 8.94 G (−2.0%) | 100–112 → 108–114 | 86–88 → 87–92 |
| `ls` | 3.35 → 3.27 G (−2.6%) | 3.58 → 3.49 G (−2.5%) | 108–128 → 106–128 | 111–115 → 92–98 |
| `htop` | 2.92 → 2.86 G (−1.9%) | 3.79 → 3.73 G (−1.5%) | 261–272 → 260–266 | 160–168 → 161–173 |
| `vim` | 2.72 → 2.69 G (−1.0%) | 3.34 → 3.31 G (−0.8%) | 187–192 → 171–186 | 148–157 → 151–154 |

The `ls` emulator row is the machine's load: run on its own in turns (three rounds, best of
ten) it reads 86.5–87.7 → 82.4–94.2 MB/s, and its instruction count fell like the others'.

`throughput <stream> --resize` (one stream per process, three rounds): resident memory of the
filled emulator plain log 37.1–37.3 → 37.1 MB, colored log 46.9–47.0 → 46.6–46.9 MB, `ls -la`
23.2–23.3 → 23.1 MB, `seq` 4.6 → 4.4–4.5 MB; the settled resize to 150 columns and back
0.9–1.3 / 0.4–0.6 ms → 0.9–1.0 / 0.4 ms (plain log) and 5.5–7.4 / 6.9–8.8 ms → 6.0–8.8 /
7.1–8.6 ms (colored log).

### … and 0.80.0

0.80.0 changes none of the patched code either: it bounds iTerm2 multipart transfers (a restart
fails the transfer it supersedes, at most eight run at once), writes the styled export's SGR
parameters in place, and adds an OpenTelemetry module that is inert without its feature
(`PATCHES.md`, "Kept as upstream has it"). The series went on unchanged; only the manifest edits
were redone, as the published manifest is now the normalized one. The engine's 1932 tests and
the patches' 66 pass, as do the emulator's 357, the view's 19 and `cargo xtask ci`, and the
final states after the benchmark streams and resizes hash the same as on 0.79.0 (so as on
0.60.0).

Instructions of one feed alone (a run with three feeds minus a run with one, so the stream's
generation cancels out), user space, release:

| Stream | Engine 0.60.0 → 0.79.0 → 0.80.0 | Emulator 0.60.0 → 0.79.0 → 0.80.0 |
|---|---|---|
| `seq` | 4.60 → 4.51 → 4.60 G | 4.61 → 4.53 → 4.61 G |
| `log` | 5.08 → 4.87 → 5.12 G | 5.09 → 4.88 → 5.14 G |
| `ansi-log` | 6.36 → 6.18 → 6.33 G | 8.22 → 8.04 → 8.19 G |
| `ls` | 2.39 → 2.30 → 2.39 G | 2.61 → 2.52 → 2.62 G |
| `htop` | 1.70 → 1.64 → 1.69 G | 2.57 → 2.51 → 2.56 G |
| `vim` | 2.10 → 2.07 → 2.12 G | 2.72 → 2.69 → 2.74 G |

0.80.0 is within 1% of the 0.60.0 copy on every stream. The dip on 0.79.0 was the compiler, not
the engine: the hot paths are the same source in 0.79.0 and 0.80.0, and a profile of `log`
shows the same work split differently between functions (on 0.80.0 `Grid::write_ascii` is
inlined into `Terminal::flush_print_run`, and freeing evicted rows moved out of
`Grid::rotate_region` into its own function). Throughput in turns with the 0.79.0 build (two
rounds, load 7–8) follows the counts, `log` a little slower than on 0.79.0 and the rest within
the noise: `seq` 66–79 → 71–76 MB/s, `log` 134–159 →
118–135 (engine) and 130–141 → 132–134 (emulator), `ansi-log` 101–110 → 101–111, `htop`
254–256 → 228–252, `vim` 167–174 → 170–182. Resident memory of a filled emulator: plain log
37.2–37.5 MB, colored log 46.9 MB, `ls -la` 23.2–23.4 MB, `seq` 4.4–4.9 MB (0.79.0 in the same
runs: 37.1, 46.9, 23.1, 4.4–4.5); resizes to 150 columns and back as before.

## Full-screen color redraws and kitty animation (Windows, over SSH)

Two programs that write as fast as the terminal takes it, run in a release build on Windows 11
over SSH into WSL (a 1600×1000 window, 149×44 cells, 20 s a run, three runs): DOOM-fire-zig
(every frame a full screen of `▀` cells with 256-color foreground and background, 60–120 KB a
frame) and kitty-doom (a 320×200 RGB image placed with `a=T,c=,r=,C=1`, then every frame as
`a=f,r=1` plus `a=a,c=1`, 257 KB a frame). Each was patched to print the frames and bytes it
got out in the run. The Electron build (xterm.js 6.1 with the image addon) is the reference;
without a terminal the pty takes 604 and 393 frames a second.

| | Before | After | Electron |
|---|---|---|---|
| DOOM-fire-zig | 147–154 fps, 17 MB/s, 42 frames painted a second | 464–485 fps, 54–56 MB/s, 71 frames painted | 587–606 fps, 73–75 MB/s |
| kitty-doom | 316–328 fps, drawn at 320×200 px at the bottom left | 327–331 fps, drawn over all 149×44 cells, 154–156 frames painted | 293–299 fps, but only the first frame shown (`a=f` is not supported) |
| GPU memory during kitty-doom | grew 48 MB/s (1.45 GB after 30 s), never freed | 39 MB throughout | |

What changed:

- **The grid is painted in layers** (`paint_frame`): one for the cells' backgrounds, one for
  the text and drawn glyphs. Outside a layer every quad is placed in GPUI's bounds tree to find
  its draw order; DOOM-fire's screen is some 13 000 quads, and painting took 16.4 ms a frame.
  In layers it takes 0.8 ms. Images with a negative kitty z-index above `i32::MIN / 2` go
  between the two layers, as kitty draws them.
- **The output pump yields without a timer on Windows** (`yield_to_event_loop`): the 1 ms
  timer it waited on every 12 ms of output fires at the next 15.6 ms timer tick there, and the
  UI thread sat idle (0.73 of a core used) while output waited. GPUI's Windows loop paints and
  takes input once its tasks have run 10 ms, so the task only goes to the back of the queue.
  Frame gaps while output flows stay under 25 ms.
- **A drawn glyph's placeholder space extends the text run** before it (`paint_text`): a
  screen of differently colored `▀` built a run, and a font, per cell.
- **kitty frames edit the image in place** (in the engine since 0.82.0) and **the view makes a
  placement's sprite again when its pixels change, retiring the old one from the atlas**. The
  view used to keep every sprite it ever made, one per frame. Images painted larger than their
  pixels are stretched by the GPU (bilinear, with a one-pixel border repeating the edge)
  instead of being scaled on the CPU for every frame.

What is left: the UI thread now spends most of its time parsing (the emulator takes
DOOM-fire's stream at 72 MB/s on its own, `throughput` with a captured stream), and that keeps
DOOM-fire below xterm.js; parsing off the UI thread would be the next step. kitty-doom is bound
by the program and the pty.

With rio-vt as the engine the kitty-doom row no longer holds: rio-vt answers the animation
actions (`a=f`, `a=a`, `a=c`) with `EINVAL:unsupported action`, as xterm.js's image addon does,
so kitty-doom shows its first frame only, as in the Electron build. The layers, the pump and
the text runs are the view's and are as described. Neither program was run again on Windows
for the new engine.

## Back on the published engine (0.84)

Upstream took the patch series in `par-term-emu-core-rust` 0.82.0 (the throughput rework, the
running terminal's scrollback size, image removal from the scrollback, xterm.js's buffer
resize, kitty animation frames and the sequence fixes), so the vendored copy and the
`[patch.crates-io]` entry are gone and `muxus-term` depends on 0.84.1 from crates.io. Upstream
keeps the resize and the per-code-point emoji widths behind switches; `Emulator::new` turns on
both (`set_xterm_resize`, `set_codepoint_widths`). Two changes stayed local and are dropped:

- **The 32-byte cell.** A cell is 40 bytes again. `throughput <stream> --resize` (two runs a
  stream): plain log 37.2 → 46.2 MB, colored log 46.9 → 57.8–57.9 MB, `ls -la` 23.3 → 28.8 MB,
  `seq` 4.7 → 5.5–5.6 MB, the numbers from before that change.
- **The PTY backend left out.** It sits behind upstream's `pty_session` feature, which Muxus
  does not enable (`muxus-term` turns the default features off), so it is not built.

The emulator's tests and `cargo xtask ci` pass. Throughput was not compared run for run: the
machine was loaded (load average 4–10) when `throughput --runs 3` ran.

## Engine rio-vt

`muxus-term` runs on `rio-vt` (=0.6.0, the newest release on 2026-12-27; MIT), the terminal
core of the Rio terminal, in place of `par-term-emu-core-rust` (=0.98.0 at the end). It is used
as published: no patch, no fork, no copy in the tree. `src/engine.rs` with `engine/resize.rs`
and `engine/images.rs` is the only code that names its types; what the engine lacks or does
differently from xterm.js is built there, in the stream filter and in the emulator
(`terminal.md`, "Emulator decisions" and "What still differs from xterm.js").

The three sections that follow were measured with both engines built from one tree (the new one
behind a cargo feature, since removed with the old engine), release, through `Emulator` with
the stream filter in front unless a column says "engine", on a 24-core machine that other
builds kept busy (load 7 to 12), so times scatter and instruction counts do not.

### The six streams

Instructions of one feed alone (`perf stat -e instructions:u`, a run with three feeds minus a
run with one, halved; `throughput`):

| Stream | Engine 0.98.0 → rio-vt | Emulator 0.98.0 → rio-vt |
|---|---|---|
| `seq` | 5.07 → 1.67 G | 5.08 → 1.64 G (÷3.1) |
| `log` | 5.48 → 0.96 G | 5.50 → 0.96 G (÷5.7) |
| `ansi-log` | 6.84 → 2.64 G | 8.64 → 4.37 G (÷2.0) |
| `ls` | 2.56 → 0.66 G | 2.78 → 0.86 G (÷3.2) |
| `htop` | 1.75 → 0.71 G | 2.61 → 1.13 G (÷2.3) |
| `vim` | 2.18 → 0.79 G | 2.80 → 1.48 G (÷1.9) |

Wall time, `throughput --runs 5` (best of five), MB/s:

| Stream | MB | Engine 0.98.0 → rio-vt | Emulator 0.98.0 → rio-vt |
|---|---|---|---|
| `seq` | 16.9 | 66.6 → 198.7 | 69.8 → 228.9 |
| `log` | 52.4 | 120.5 → 702.1 | 113.1 → 618.0 |
| `ansi-log` | 52.4 | 80.1 → 247.2 | 67.5 → 160.8 |
| `ls` | 21.0 | 82.0 → 258.4 | 75.1 → 192.8 |
| `htop` | 21.0 | 242.8 → 416.4 | 150.2 → 229.1 |
| `vim` | 21.0 | 156.5 → 345.6 | 125.6 → 195.6 |

No stream is slower. On the colored and the full-screen streams the stream filter and the
emulator's bookkeeping are now the larger share (`ansi-log`: 2.64 G in the engine, 4.37 G
through the emulator).

### Memory of a full scrollback, and a resize

`throughput <stream> --resize`, one stream per process, three runs each: the resident memory an
emulator added once it was filled at 200×50 with 10 000 lines of scrollback (the default
limit), and a settled resize to 150 columns and back. rio-vt holds the rows of the scrollback
at full width, 8 bytes a cell, as they were written, and packs them when told to
(`Emulator::compact_scrollback`, 256 rows a block, each block in well under a millisecond);
the view tells it once a terminal has rested for the time after which the app stores the
tab's snapshot plus a second, a block at a time with a pause after each, and a block is
unpacked again by whoever reads one of its rows (drawing it, searching, copying, a resize).

| Stream | 0.98.0 | rio-vt as written | rio-vt packed (time to pack) |
|---|---|---|---|
| `seq` | 5.4–5.7 MB | 17.2–17.3 MB | 2.1–2.2 MB (8.5–9.9 ms) |
| `log` | 46.4–46.5 MB | 17.7–17.9 MB | 2.6 MB (8.1–8.2 ms) |
| `ansi-log` | 57.9–58.2 MB | 39.7–39.8 MB | 3.0–3.2 MB (9.6–14.4 ms) |
| `ls` | 28.9–29.1 MB | 17.0–17.2 MB | 2.3–2.4 MB (9.0–9.5 ms) |
| `htop` | 2.3–2.4 MB | 1.1–1.4 MB | nothing to pack |
| `vim` | 2.7–2.9 MB | 2.5–2.7 MB | nothing to pack |

The one stream that holds more while it is written is `seq`, whose lines are a few characters
long: the engine before stored a line's written cells only. Packed, every stream holds less.

| Stream | Resize to 150 columns / back, 0.98.0 | rio-vt as written | rio-vt from packed |
|---|---|---|---|
| `seq` | 0.9–1.5 / 0.5–0.6 ms | 0.7–0.9 / 0.6–1.1 ms | 8.2–9.9 / 0.5–0.8 ms |
| `log` | 0.9–1.1 / 0.5–0.9 ms | 0.5–0.7 / 0.4–0.5 ms | 6.8–8.8 / 0.5–0.9 ms |
| `ansi-log` | 6.4–10.4 / 7.8–15.4 ms | 4.1–5.3 / 2.2–2.7 ms | 12.6–16.0 / 2.2–2.9 ms |
| `ls` | 1.1–1.5 / 0.6–0.8 ms | 0.5–1.0 / 0.7–1.0 ms | 8.1–9.5 / 0.5–0.8 ms |
| `htop`, `vim` | 0.1 ms or less | 0.2 ms or less | the same |

The first resize of a packed scrollback unpacks all of it (7 to 16 ms, once per settled
resize); the rows stay unpacked until the terminal has rested again.

### What a frame costs the view

`throughput --frames --chunk N`: after every write of N bytes, the rows of the 50-row screen
the emulator names as changed (`Emulator::take_changed_rows`), the time to read the cells of
those rows, and the time to read the whole screen. The engine before named no rows, so every
write changed all 50.

| Stream, write size | Rows named, 0.98.0 → rio-vt | Reading them, µs | Reading the whole screen, µs |
|---|---|---|---|
| `seq`, 4096 | 50 → 50 | 82.1 → 63.0 | 79.7 → 60.6 |
| `log`, 4096 | 50 → 50 | 168.7 → 146.0 | 159.8 → 142.6 |
| `ansi-log`, 4096 | 50 → 50 | 185.1 → 147.2 | 178.6 → 146.1 |
| `ls`, 4096 | 50 → 50 | 126.9 → 113.5 | 125.5 → 109.3 |
| `htop`, 4096 | 50 → 21.6 | 212.7 → 85.0 | 78.1 → 53.6 |
| `vim`, 4096 | 50 → 49.8 | 122.9 → 100.0 | 75.5 → 54.1 |
| `htop`, 64 | 50 → 1.3 | 179.0 → 5.0 | 80.5 → 55.7 |
| `vim`, 64 | 50 → 8.9 | 127.5 → 19.8 | 78.5 → 54.8 |

A stream that scrolls changes every row, so nothing is saved there; a full-screen program that
redraws a part of its screen, or an echo, is where the rows are. The view keeps the rows of
its last frame and builds only the named ones again while nothing else that a row is drawn
from has changed (the size, the theme and settings, the selection, the search, the links
under the pointer, the scroll position, the blink phase, the focus). That it shows the same
as building every row: the view test `the_rows_a_write_did_not_change_are_kept` holds every
row of each frame against one built at that moment, and
`the_rows_named_as_changed_are_all_that_changed` (`tests/it/engine_states.rs`) checks over the
corpus and the six streams, fed in pieces of several sizes, that no row outside the named
ones differs from what it was. During a synchronized update (`CSI ? 2026 h`) the view keeps
showing the frame from before it, as xterm.js holds its renderer back, for a second at most.

### The first rows of a scrollback

A row of the engine is its columns times 8 bytes whatever is written on it, kept in pages of
256 rows that the engine maps from the system one at a time. A row that scrolls into a
scrollback that is not full yet is new memory, and the system hands every 4 KiB of it over at
the first touch (a page fault): twice while a scrollback fills for the first time (the row is
read, then written, both in the engine's `Performer::print_str`), once after the scrollback
was packed, when its rows are written again. In a full scrollback the row that leaves at the
top is the row that comes in at the bottom, and the system is asked for nothing.

The first lines of `seq` are six bytes each, so a 16 KiB piece of them carried some 2 700 rows
into one update of the UI thread: at 137 columns 3 MiB of rows and 1 640 page faults. The
release app under Xvfb while `seq 1 2000000` floods a new tab (137×50, 10 000 lines of
scrollback), with `perf record` on the UI thread (`-e page-faults:u -c 1` and `-e cycles:u`,
both with call graphs) and, in a build made for the profile, a line for every batch with its
bytes, its line feeds, the page faults of the thread and its time:

| Batch | Bytes | Line feeds | Page faults | Time |
|---|---|---|---|---|
| the scrollback grows to 1 530 lines | 7 141 | 1 314 | 793 | 5.3 ms |
| to 4 250 | 16 316 | 2 720 | 1 642 | 8.5 ms |
| to 6 517 | 13 602 | 2 267 | 1 363 | 5.8 ms |
| to 7 199 | 4 095 | 682 | 410 | 2.1 ms |
| to 9 908 | 16 251 | 2 709 | 1 653 | 7.9 ms |
| to 10 000, full | 16 311 | 2 338 | 56 | 0.47 ms |
| every batch after | 16 KiB | 1 820–2 340 | 0 | 0.31–0.39 ms |

In the 8.5 ms batch the thread's own code ran for about a millisecond (five samples of
`cycles:u` at 5 kHz); the rest is the kernel answering the faults. 99.3 % of the faults
sampled in that batch, and 94.8 % of those of the whole fill, are in
`rio_vt::performer::handler::Performer::print_str`, under `Processor::advance` in
`Emulator::write` (`TerminalView::feed`, `AppShell::on_output`). The engine maps a page of rows
when the first of them is needed and touches a row when it is written; the memory is the
engine's, nothing outside it can touch a row earlier, and touching it earlier would cost the
same fault. So the rows cannot be had without their faults and a fill costs what it costs.
What the app decides is how much of it one update of the UI thread takes.

`Emulator::new_rows_per_write` names the line feeds a write should carry while a row that
scrolls off takes new memory: as many as make 128 KiB of rows (119 at 137 columns, never fewer
than 16). It names them while the scrollback is below its limit or still holds rows from
before it was packed (`compact_scrollback` notes how far those reach), and none on the
alternate screen, without a scrollback, or once the scrollback is full of rows written since.
The output pump (`take_piece` in `muxus-app`'s `ui/terminal.rs`) ends a piece after that many
line feeds, as it ends one after 16 KiB, and takes the rest with its next piece; the 12 ms
after which it hands the thread back are as they were. A flood is in that state for its first
10 000 lines; after them its pieces are the 16 KiB of before.

The emulator alone, `throughput --fill --size 137x50` (10 000 lines of `seq` a step, release,
three runs; a first-touched page costs 1.8 to 2.0 µs there and 2.3 to 5.6 µs in the app):

| 10 000 lines into | Page faults | Memory added | Time for all of them | Longest write, 16 KiB pieces | Longest write, pieces ended as above |
|---|---|---|---|---|---|
| an empty scrollback | 5 440–5 465 | 10.7 MiB | 9.1–10.3 ms | 2.6–2.9 ms (4 writes) | 0.15–0.24 ms (85 writes) |
| the full scrollback | 0 | none | 0.7–0.9 ms | 0.25–0.32 ms (5 writes) | 0.20–0.23 ms (5 writes) |
| the scrollback after it was packed | 2 622 | 10.2 MiB | 6.0–7.3 ms | 1.6–1.7 ms | 0.11–0.13 ms (85 writes) |
| the scrollback, full again | 0 | none | 0.6–1.4 ms | 0.14–0.35 ms | 0.14–0.28 ms |
| the scrollback after a clear | 5 254 | 10.3 MiB | 7.9–8.8 ms | 1.9–2.2 ms | 0.17–0.30 ms (85 writes) |

The faults and the time of a fill are the same either way: the pump divides them and adds
nothing. At 80×24 the fill is 3 182 faults and 6.3 MiB (longest write 1.4 ms, 0.15 ms in 50
writes); at 200×50, 7 899 faults and 15.5 MiB (3.8 ms, 0.15 ms in 125 writes). In the app the
fill of a tab is now 85 pieces of 119 line feeds with 73 faults at most, 0.14 to 0.52 ms each
(the build with the line for every batch, four runs), in place of five of up to 8.5 ms.

The tests: `a_write_is_told_how_many_new_rows_it_may_bring` (`muxus-term`) and
`a_piece_of_output_ends_after_the_line_feeds_the_terminal_names` (`muxus-app`). Not changed:
the stored history of a restored tab is replayed as one write beside the pump, as it was with
the engine before, so its rows take their faults in that one update, once for a tab.

### The app

`hack/perf.sh --binary <release app>` on Xvfb with software rendering (a tab of 137×50 with
10 000 lines of scrollback), three binaries by turns, seven runs each, at a load of 4 to 6 on
the 24 cores: the engine before (the app as it was built to compare the engines, before the
rest of 0.18 was merged; no later tree has that engine), rio-vt on the tree with 0.18 merged
and pieces of 16 KiB, and that tree with the pieces of the section before.

| | 0.98.0 | rio-vt, pieces of 16 KiB | rio-vt, now |
|---|---|---|---|
| `seq 1 2000000`, wall | 3.29–4.98 s, median 3.52 | 3.47–4.34 s, median 3.60 | 3.46–4.89 s, median 3.82 |
| 50 MB `cat`, wall | 4.79–5.87 s, median 5.35 | 1.37–1.92 s, median 1.62 | 1.46–2.99 s, median 1.53 |
| Frames during `seq` / `cat`, a second | 26.2–28.2 / 27.0–31.8 | 26.0–28.2 / 27.0–31.0 | 25.2–28.0 / 20.0–31.0 |
| Longest output batch on the UI thread, `seq` | 0.6–1.7 ms | 3.5–5.0 ms | 0.3–0.8 ms |
| Longest output batch on the UI thread, `cat` | 0.6–2.5 ms | 0.2–0.3 ms | 0.3–0.5 ms |
| Opening nine tabs, longest UI block | 25.8–58.6 ms, median 35.4 | 26.6–66.5 ms, median 37.2 | 18.8–59.5 ms, median 31.1 |
| Peak RSS during `seq` | 255.8–260.0 MiB | 269.9–272.1 MiB | 273.8–275.5 MiB |
| … above the idle app | 4.0–4.6 MiB | 13.0–13.8 MiB | 12.9–13.5 MiB |
| … and the `cat` above that | 44.5–45.9 MiB | 3.6–4.3 MiB | 3.5–3.7 MiB |
| RSS, one tab after `seq` and `cat` | 301.1–305.9 MiB | 274.0–275.7 MiB | 277.4–279.3 MiB |
| RSS, ten tabs | 303.9–308.1 MiB | 249.1–267.3 MiB | 269.1–271.2 MiB |
| CPU while idle, one tab (one core) | 1.8–2.5 % | 1.8–2.1 % | 1.4–2.9 % |
| CPU, ten idle tabs | 1.8–2.5 % | 2.1–2.9 % | 2.1–3.2 % |

`seq` is bound by `seq` itself and the pty, as before, so it does not move; the `cat` takes a
third of the time. Ten more runs of the last binary alone: `seq` 3.25–4.19 s, `cat`
1.38–2.02 s, the longest batch 0.3–0.5 ms during `seq` and 0.2–0.7 ms during `cat`.

The longest batch during `seq` was the first rows of the scrollback: 3.5 to 5.0 ms in these
runs and up to 12.8 ms in the busier series before them (28 runs, none under 3.5 ms). It is
0.3 to 0.8 ms now, against 0.6 to 1.7 ms with the engine before.

A batch is timed by the clock on the wall, so on a machine that runs other programs a batch
now and then takes milliseconds in which the thread does not run: of 26 runs with the new
pieces one has a batch of 5.0 ms in which the thread ran for 0.2 ms, and of 26 runs with the
engine before five have one of 3.6 to 6.0 ms. `hack/perf.sh` therefore prints, beside the
longest batch, the CPU time of the thread in it and how often the thread lost its core in it,
taken away by the system or given up to wait (`longest batch 0.4 ms (0.3 ms on the CPU,
preempted 1, waited 0)`). It also looks for that batch in every tick that touches a step: it
used to leave out a tick that lay mostly before the step, and in two of seven runs that was
the tick with the fill.

The peak during `seq` is 13 MiB above the idle app where it was 4 MiB, and the 9 MiB between
them are the rows: 10 050 rows of 137 columns at 8 bytes are 10.5 MiB whatever is written on
them (the emulator alone adds 10.7 MiB for them, the first row of the table before), where the
engine before kept the cells a line had written, a few hundred bytes for a line of `seq`. The
same layout is why the `cat`, whose lines are a hundred characters long, adds 4 MiB with
rio-vt and 45 MiB with the engine before. The memory is the engine's, and nothing of ours
lowers it while output flows: rows get smaller only by being packed, under `seq` the 10 000
rows are written anew some 50 times a second, packing them takes 6 to 10 ms, and the rows
written next take their pages again (the third row of that table). The view packs them once the tab
has rested for 2.5 s; from then on the process holds 25 to 30 MiB less with one tab and 35 to
40 MiB less with ten.

What the resident memory is made of (`/proc/<pid>/status`, in runs of their own): the memory
the app asked the system for is 78.1 MiB idle and 82.2 MiB after `seq` with the engine
before, and 78.4–79.1 MiB and 91.2–92.2 MiB with rio-vt, the same in its two binaries; 19.1 MiB
are shared with the X server; the rest, 157 to 163 MiB, are pages of files, the program and
its libraries. Those differ by 3 MiB from one build to the next and by as much between two
runs of one build (159.5 and 161.9 MiB), which is what lies between the last two columns. The
CPU of idle tabs does not differ beyond what the sampling resolves (0.36 % a step).

### On the tree of 0.18

The numbers of "The six streams", "Memory of a full scrollback, and a resize" and "What a
frame costs the view" are of the engine's branch before the rest of 0.18 was merged into it.
Measured again the same way on the tree with all of it (tmux, the data layer, files, the
editor, settings, hosts, workloads, source control, the launcher, web pages, WSL), at a load
of 4 to 7, first number as given above, second number now:

Instructions of one feed are the same to the last digit printed, through the engine and
through the emulator, for all six streams. Wall time, best of five, MB/s (the machine was
less busy; the binary of the earlier measurement, run again in the same hour, reads
238, 802, 175, 386, 414 and 297 MB/s through the emulator):

| Stream | Engine | Emulator |
|---|---|---|
| `seq` | 198.7 → 244.0 | 228.9 → 257.0 |
| `log` | 702.1 → 919.0 | 618.0 → 892.6 |
| `ansi-log` | 247.2 → 247.1 | 160.8 → 170.1 |
| `ls` | 258.4 → 492.0 | 192.8 → 381.5 |
| `htop` | 416.4 → 752.6 | 229.1 → 386.7 |
| `vim` | 345.6 → 618.8 | 195.6 → 278.9 |

Memory of a full scrollback, as written and packed:

| Stream | As given above | The same count on this tree | The memory asked for (time to pack) |
|---|---|---|---|
| `seq` | 17.2–17.3 / 2.1–2.2 MB | 17.4 / 2.3–2.4 MB | 16.3 / 1.0 MB (7.3–7.6 ms) |
| `log` | 17.7–17.9 / 2.6 MB | 18.2 / 3.0–3.1 MB | 17.0 / 1.5 MB (7.9–8.4 ms) |
| `ansi-log` | 39.7–39.8 / 3.0–3.2 MB | 40.0–40.1 / 3.3–3.5 MB | 38.5 / 1.5 MB (9.5–9.6 ms) |
| `ls` | 17.0–17.2 / 2.3–2.4 MB | 17.4 / 2.7–2.9 MB | 16.3 / 1.3 MB (8.4–8.7 ms) |
| `htop` | 1.1–1.4 MB | 1.5 MB | 0.2 MB |
| `vim` | 2.5–2.7 MB | 2.8–2.9 MB | 1.6 MB |

The count used above is all the resident memory the process gained while the emulator was
filled, and about 1 MB of that is the example's own code, read from its file as it first
runs. That part moves by a few hundred kB with every build (`seq`: 17.1–17.2 MB on the tree
one merge earlier, 17.4 MB on this one, the code of the emulator being the same in both), so
the example now counts the memory the process asked the system for (`RssAnon`), which is the
emulator's and repeats to the last digit. The figures of the engine before were taken with
the first count and are left as they were.

| Stream | Resize to 150 columns / back, as written | From packed |
|---|---|---|
| `seq` | 0.7–0.9 / 0.6–1.1 → 0.5 / 0.5–0.6 ms | 8.2–9.9 / 0.5–0.8 → 5.0–5.7 / 0.3–0.6 ms |
| `log` | 0.5–0.7 / 0.4–0.5 → 0.4 / 0.3 ms | 6.8–8.8 / 0.5–0.9 → 5.1–5.6 / 0.3–0.4 ms |
| `ansi-log` | 4.1–5.3 / 2.2–2.7 → 4.4–4.7 / 1.4–1.7 ms | 12.6–16.0 / 2.2–2.9 → 10.2–11.7 / 0.8–1.6 ms |
| `ls` | 0.5–1.0 / 0.7–1.0 → 0.5 / 0.5 ms | 8.1–9.5 / 0.5–0.8 → 6.3–7.1 / 0.4–0.5 ms |
| `htop`, `vim` | 0.2 ms or less → the same | the same |

| Stream, write size | Rows named | Reading them, µs | Reading the whole screen, µs |
|---|---|---|---|
| `seq`, 4096 | 50 | 63.0 → 56.8 | 60.6 → 56.0 |
| `log`, 4096 | 50 | 146.0 → 140.4 | 142.6 → 141.2 |
| `ansi-log`, 4096 | 50 | 147.2 → 135.2 | 146.1 → 136.0 |
| `ls`, 4096 | 50 | 113.5 → 105.7 | 109.3 → 108.2 |
| `htop`, 4096 | 21.6 | 85.0 → 79.6 | 53.6 → 52.5 |
| `vim`, 4096 | 49.8 | 100.0 → 93.9 | 54.1 → 54.1 |
| `htop`, 64 | 1.3 | 5.0 → 4.9 | 55.7 → 55.5 |
| `vim`, 64 | 8.9 | 19.8 → 18.9 | 54.8 → 56.0 |

The tests: 481 in `muxus-term` and 7 in its `tests/it` (479 and 7), 44 in the view (44),
2 185 in the library of `muxus-app` and 176 in its other test binaries (1 339 and 67 before the
rest of 0.18 was merged). The corpus reads as it did: 90 of the 103 cases as in xterm.js with
the same 13 differing, 9 of the 28 answers, 332 of 403 with 300 random resizes, and the states
the engine writes for it are byte for byte those of the engine's branch.

### Pictures

The release app with each engine on Xvfb, dark theme, 2840×1760 device pixels at scale 2
(cells of 8 × 19.5 px), the same bytes fed to both, compared with `hack/compare.py`:

| Scene | Pixels that differ | Why |
|---|---|---|
| Prompt and colored `ls` | 0 | |
| Full-screen program | 0 | |
| Hyperlink | 0 | |
| The picture of `kitty-graphics.png` | 0 | |
| Wide, combining and emoji | 27 | The engine before dropped the Devanagari vowel sign U+0947; rio-vt keeps it, as xterm.js does |
| Sixel | 11 415 | The text after the picture, see below |
| iTerm2 | 11 781 | the same |
| kitty | 75 831 | the same, and the caption beside a picture placed with `c=` and `r=` |
| Picture scrolled half out | 7 334 | the same |
| After a deletion | 108 765 | the same, and the engine before answered a delete with `OK`, which the demo shell shows as typed text; xterm.js's addon answers nothing, and neither does rio-vt |
| Narrowed, widened again | 30 862 / 4 712 / 4 712 | the same; both rewrap the lines alike and keep the picture |

The pictures themselves are drawn on the same pixels by both. What differs is where the text
goes on after one: the engine before put the cursor on the row below the picture, one row
further than xterm.js. Here the cursor stays on the last row the picture reaches into, in the
picture's first column after a Sixel and in the first column after an iTerm2 or kitty picture,
as the image addon leaves it (`ImageStorage.addImage`, `KittyGraphicsHandler`). With rows that
are not whole pixels (19.5 px here, the usual case on a scaled display) the engine is given the
cell rounded up to whole pixels and the emulator moves the cursor on to the row the addon's
count gives (a 240×120 px picture: 7 rows of 19.5 px, 6 of 20).

### What is built on rio-vt

In `engine.rs` and its modules, the stream filter (`filter.rs`) and the emulator
(`terminal.rs`):

- **The resize of xterm.js** (`engine/resize.rs`): the line the cursor is on is left out of
  the rewrap, a taller screen takes lines back from the scrollback and a shorter one drops
  the rows below the cursor first, the viewport follows `ydisp`, and a map of where every line
  went carries the failed-command marks, the running command and the current search match
  through a rewrap. Text that xterm.js drops in some corners is kept.
- **The saved cursor** as xterm.js keeps it (`savedY`, one per screen), `?1048`, and the
  alternate screens `?47` and `?1047`, which the engine lacks.
- **ED 2** scrolling the screen into the scrollback, **ED 0 and 1**, **CBT** at a cursor that
  waits to wrap, **SU and DL** dropping the lines that leave the top where the engine would
  keep them in the scrollback, reverse video (`?5`), DECNKM (`?66`).
- **Answers** as xterm.js gives them in the Electron app: DA1, DA2, XTVERSION, DECRQSS, DECRQM
  mode by mode, the cursor position, and who has the focus when a program turns the focus
  reports on. The engine would answer as Rio.
- **SGR 21** as a double underline, **SGR 53 and 55**: the engine keeps no overline, so the
  emulator keeps it in a bit of the engine's style flags that the engine does not use (the
  test `the_overline_bit_is_none_of_the_engines_flags` fails when a release takes the bit);
  SGR 6 does not blink, as in xterm.js.
- **Images** (`engine/images.rs`): the engine keeps where a picture is and hands its pixels
  out once; the store with the addon's limit, the placements as the view paints them, kitty's
  Unicode placeholders, and the rows a picture takes when a cell is not whole pixels.
- **The rows a write changed** and whether a synchronized update is open, for the view.
- Widths as Unicode 11 gives them: the engine's grapheme clustering (`?2027`) and its left
  and right margins (`?69`) are never switched on and are reported as unknown.

### A new release of rio-vt

`rio-vt` is pinned to one version (`=0.6.0`) because its API is Rio's own internals: public
fields of its grid, cursor, style table and graphics state, which a release may move. A new
release is taken in `engine.rs` and its modules alone:

1. Change the pin in `crates/muxus-term/Cargo.toml` and make `muxus-term` compile.
2. Run its tests. They hold what is built on top (the overline bit, the image rows, the
   resize, the answers).
3. Write the states before and after and diff them, and ask the oracle in which direction a
   difference goes:

   ```bash
   MUXUS_TERM_STATES=/tmp/states/engine.txt cargo test -p muxus-term --test it engine_states:: -- --ignored
   node hack/term-oracle.mjs /tmp/states
   ```

   `tests/it/engine_states.rs` writes the emulator's state after each step of its corpus
   (cells with styles and wrap flags, cursor, modes, replies, events, images) and the hash of
   the lines after a tenth of each stream and two resizes; `hack/term-oracle.mjs` runs the
   same streams through the xterm.js build of the Muxus checkout (its second argument, when
   run from a worktree) and names the cases whose text, wrap flags, cursor or answers differ.
   `MUXUS_TERM_RESIZES=300` adds that many made-up resize cases.
4. Run `throughput` for the six streams with `perf stat` as above.

On rio-vt 0.6.0, 90 of the 103 cases read as in xterm.js (the engine before: 56 of 102, the
case added since being DECRQM). Of the 92 cases without a picture 88 do; the four that do
not, and what a user sees of them, are in `terminal.md`. The eleven picture cases run without
the image addon in the oracle, which needs a browser, so only two of them can agree; the
pictures were compared in the app instead (above). No case that read as in xterm.js on 0.98.0
reads differently now. Of 300 made-up resizes 242 end as in xterm.js cell for cell, and 276
when the wrap mark of a buffer's first line is left out (0.98.0: 159 and 188); the rest are
the wrap marks and the kept text named in `terminal.md`.

rio-vt builds one C++ library, simdutf (UTF-8 validation and base64), in a build script: a
build needs a C++ compiler, the Linux binary links `libstdc++` (symbols up to `GLIBCXX_3.4.21`,
GCC 5), and `hack/cross-check.sh` compiles it for Windows and macOS with `zig c++`. Its
`parking_lot` dependency is asked for with the `nightly` feature, which only switches code on
for WebAssembly with atomics and builds on the stable toolchain for every target checked
here (Linux, `x86_64-pc-windows-gnu`, `x86_64-apple-darwin`, Rust 1.100.0). The crates
`rio-vt`, `rio-graphics` and `rio-unicode` are published without a license file, and the
`simdutf` crate without that of the C++ library: `packaging/licenses` has both texts and
`packaging/third_party_licenses.py` adds them to the list a package ships.

## The session's side of a flood (0.16.3 to 0.18)

Upstream's work between 0.16.3 and 0.18 on large amounts of output is on the server side of
the terminal: `ws/local-terminal.ts` and `transports/output-burst.ts` (a local shell's output
gathered for a millisecond, flow control for node-pty), `terminal-socket.ts` (`GATHER_BYTES`,
128 KiB frames), `session-logging/terminal-text-normalizer.ts` (30 to 50 percent less CPU) and
the history store ("recorded for less"). Each was measured here before anything changed. The
app end to end (`hack/perf.sh`) was not run for this pass: it needs the release app and a
desktop session, and the changes are below the window's pump.

### The session pump

`crates/muxus-session/tests/it/flood_throughput.rs` (ignored unless asked for) opens a local
`/bin/sh` through `Backend::open_session` in a sandbox, reads as fast as it can, and prints
MB/s and the number of pieces the window was handed, with session logging off and on:

```bash
hack/cargo-gate.sh test --release -p muxus-session --test it -- --ignored --nocapture --test-threads 1 flood_throughput
```

Release, best of three per run, one run before and two after:

| Stream | Logging | Before | After (two runs) | Pieces before | Pieces after |
|---|---|---|---|---|---|
| `seq 1 2000000` (13.9 MB) | off | 12.6 MB/s | 15.7 / 13.8 MB/s | 108 212 (156 B each) | 20 405 / 22 044 |
| `seq 1 2000000` | on | 9.2 MB/s | 10.0 / 10.1 MB/s | 133 443 | 19 341 / 20 513 |
| `cat` of 52.9 MB | off | 89.0 MB/s | 83.4 / 107.6 MB/s | 13 499 (3 921 B each) | 8 419 / 6 914 |
| `cat` of 52.9 MB | on | 20.4 MB/s | 31.2 / 33.6 MB/s | 13 678 | 1 689 / 1 344 |

"After" is `terminal::link::TransportOutput`: output a transport has already queued is joined
into one piece of at most 64 KiB before it is recorded and handed to the window. Nothing waits
for more output, so an echo is as prompt as before; upstream's 1 ms gathering of a local
shell's output was not taken over, because a wait backs the session up (the window's pump
tried it, see "Integration pass"). `seq` is bound by the shell that writes it a line at a time
(about 156 bytes a piece from the pty), which is why its rate moves little while the pieces
drop to a fifth; with logging on, a `cat` is recorded in an eighth of the pieces and half
again as fast.

Flow control for a local shell needed nothing: the pty reader thread writes into a bounded
channel, so a session that waits for the window stops the reader and the shell with it.

### Recording a flood

Before: a 48 MiB `yes | head -c` in a local shell with history on ended in "Session logging
suspended: the history write queue is full.", as upstream did before 0.16.3. After: the pump waits for the history writer while its queue is half full, and the
recording is complete (`a_flooding_local_shell_is_recorded_in_full_instead_of_suspending_logging`,
48 MiB in about 3 s in a debug build). The recorder hands history a batch as soon as 256 KiB are
waiting, besides its 250 ms timer, so the queue shows a flood as it comes.

### The text normalizer

`logging::normalizer` turns output into the text of a log file and of the history's search
index, for every recorded byte. A stand-alone harness over the file (`rustc -O`, 50 MB per
stream, best of three, the same checksums before and after), in MB/s:

| Stream | 512-byte pieces: before → after | 16 KiB pieces: before → after |
|---|---|---|
| plain log lines | 38.5 → 174.7 | 35.8 → 191.3 |
| colored log lines (SGR, wide characters) | 50.4 → 172.9 | 50.2 → 150.3 |
| `seq` | 29.5 → 64.6 | 35.3 → 69.8 |
| progress lines (carriage-return redraws) | 61.1 → 549.1 | 62.0 → 559.8 |

It appended a character at a time; it now takes the plain text between two controls as one
run and reconciles the line once per run (upstream's change in 0.16.5, 30 to 50 percent there).
With it came upstream's bounds from 0.16.4: cursor positions beyond 4096 are clamped and a CSI
longer than 4096 bytes is dropped, so one escape sequence cannot make a recorder allocate a
line of millions of blanks.

### Idle sessions

An idle session sets no timer: the pumps wait on their channels, the window's room is polled
only while the session is paused (every 50 ms), history only while it is behind, the
recorder's 250 ms timer runs once per batch, and anti-idle only where a host asks for it. One
timer was left and is gone: the writer thread of a session log file woke every 250 ms whether
or not anything was to be written.

## The terminal's port of 0.16 to 0.18 (before and after)

`hack/perf.sh` with the release binary of the base commit (97eeb59) and of the terminal
branch with the port branch merged (the session's gathering of output included), run by
turns on the shared machine while other builds ran, so single runs scatter:

| | Before (5 runs) | After (3 runs) |
|---|---|---|
| `seq 1 2000000`, wall | 3.44 / 3.53 / 3.63 / 3.78 / 5.16 s | 3.23 / 3.27 / 4.33 s |
| 50 MB `cat`, wall | 4.81 / 5.04 / 5.52 / 5.59 / 5.86 s | 2.76 / 5.45 / 6.03 s |
| Frames during `seq` | 25.5 to 28.0 /s | 25.2 to 27.0 /s |
| Frames during `cat` | 27.6 to 31.5 /s | 25.4 to 31.5 /s |
| Worst frame gap during `cat` | 49 to 81 ms | 34 to 72 ms |
| Idle, focused, cursor blinking | 2.0 frames/s, gaps of 496 ms | the same from the second second on |
| CPU while idle (one core) | 1.4 to 2.9 % | 1.8 to 2.9 % |
| RSS, one tab / ten tabs | 301 to 304 / 304 to 306 MiB | 304 to 305 / 306 to 308 MiB |
| Opening 9 tabs, longest UI block | 29 to 39 ms (once 100) | 20 to 66 ms |

Nothing moved beyond what the runs scatter by themselves. What the port changed on this path:

- A cell is 8 px wide at 14 px JetBrains Mono, not 8.4 (see `terminal.md`, cell metrics), so
  the same pane holds about 5% more columns and a frame that many more cells.
- Output on the alternate screen no longer marks a tab's stored output as changed, so a
  full-screen program that redraws starts no snapshot.
- An idle terminal draws only the blink of its cursor (two frames a second, the painted rows
  reused), and nothing while the cursor is hidden, scrolled out of view or the session has
  ended. In the first half second of the idle window this branch draws three frames more than
  the base (five against two), about half a second after the first prompt; the cause was not
  looked for (the port branch is merged into the binary that was measured).
- Typed keys showing sooner and floods costing less are the session's doing in 0.18 (what
  arrives together is handed on together): see "The session's side of a flood".

## Closing the list against xterm.js

The work after the port of 0.18 that made the terminal read and show everything as xterm.js
does (`terminal.md`, "What still differs from xterm.js"), against the tree it started from
(b6c5123). Same machine, same binary flags, `hack/cargo-gate.sh rustc --release -p muxus-term
--example throughput`.

How it was compared, at the end: the corpus (134 cases of text) the same as xterm.js in Node,
whole and cut into pieces of 1 and of 2 bytes; the 235 cases with the image addon in a browser the
same in grid and pictures at cells of 8x18 (ratio 1), 8x18.4 and 8x20 (ratio 1.25), with the one
reply that is kept on purpose (`CSI # R`); 15123 of 15123 made-up cases of resizes, marks, mixed
writes and options at a scrollback of 50 lines the same (10 of them up to the step where xterm.js
breaks its own buffer); 12115 of 12116 made-up cases of random bytes and random sequences the
same, whole and in pieces of 1 and 3 bytes (the one left is a random Sixel string, which xterm.js
in Node cannot read without the addon; the same content is equal in the browser).

### The six streams

Instructions of one feed through the emulator (`perf stat -e instructions:u`, three feeds minus
one, halved), in G:

| stream   | before | now    |          |
| -------- | ------ | ------ | -------- |
| seq      | 1.6433 | 1.6368 | -0.40 %  |
| log      | 0.9614 | 0.9657 | +0.45 %  |
| ansi-log | 4.3659 | 4.0973 | -6.15 %  |
| ls       | 0.8631 | 0.8223 | -4.73 %  |
| htop     | 1.1343 | 1.0628 | -6.30 %  |
| vim      | 1.4796 | 1.4502 | -1.99 %  |

What paid for the filter's new rules: only the pieces of a write that are not ASCII are read as
UTF-8, whole control sequences and plain text skip the filter's byte-by-byte reader, and a write
of plain text goes to the engine past the hooks.

### Memory and a resize

`throughput <stream> --resize`, 200x50 with 10000 lines of scrollback: resident MB of the filled
emulator, a resize to three quarters of the width and back (ms), the scrollback packed (MB, ms),
the resize again from the packed scrollback (ms). Before: three runs; now: one.

| stream   |        | resident | narrower | wider   | packed | pack     | narrower  | wider   |
| -------- | ------ | -------- | -------- | ------- | ------ | -------- | --------- | ------- |
| seq      | before | 16.3     | 0.5-0.6  | 0.5-0.8 | 1.0    | 7.9-8.1  | 6.2-8.3   | 0.5-0.6 |
|          | now    | 16.3     | 0.1      | 0.4     | 1.0    | 7.7      | 6.9       | 0.3     |
| log      | before | 17.0     | 0.4-0.5  | 0.4-0.5 | 1.5    | 8.1-8.5  | 6.0-6.6   | 0.5-0.6 |
|          | now    | 17.0     | 0.1      | 0.2     | 1.5    | 8.6      | 6.8       | 0.2     |
| ansi-log | before | 38.5     | 4.5-5.6  | 1.7-2.0 | 1.5    | 9.2-10.2 | 10.9-11.9 | 1.1-1.7 |
|          | now    | 34.8     | 2.2      | 1.4     | 2.7    | 19.8     | 22.5      | 1.5     |
| ls       | before | 16.3     | 0.5      | 0.5-0.7 | 1.3    | 8.2-8.6  | 7.0-7.8   | 0.4-0.5 |
|          | now    | 16.3     | 0.1      | 0.3     | 1.3    | 8.3      | 7.2       | 0.2     |
| htop     | before | 0.2      | 0.2      | 0.0     | 0.6    | 0.0      | 0.0       | 0.0     |
|          | now    | 0.2      | 0.2      | 0.0     | 0.6    | 0.0      | 0.0       | 0.0     |
| vim      | before | 1.6      | 0.1      | 0.0     | 0.8    | 0.0      | 0.0       | 0.0     |
|          | now    | 1.6      | 0.1      | 0.0     | 0.8    | 0.0      | 0.0       | 0.0     |

`--fill --size 137x50`: 5461 page faults and 10988 KiB into an empty scrollback (before 5465 and
11004), none into the full one, as before.

Two things were found and closed on the way. The one line more than the scrollback that the
engine is given (`Hooks::keep_extra`) left rio-vt's ring of rows a thousand rows short of full,
and those cost 1.1 to 1.6 MB of cells once the scrollback had filled (17.9 for 16.3 MB): the
screen now starts a row taller and is cut back, which leaves the ring the one row. And a wrap
mark is written only where it changes, since a row reached for to be written counts as written
up to there.

Open, the three numbers of `ansi-log` in the table that are worse (packed MB, pack ms, the
resize from the packed scrollback): they are the state the first resize leaves, not the resize.
Both trees hold the same 9293 lines after the width went to three quarters and back. The engine's
own rewrap, which ran before, moved every row into fresh pages on the way: 17.4 MB resident
afterwards, which pack to 1.5 MB in 9.5 ms. xterm.js's rewrap as ported changes rows in place and
swaps them: 33.9 MB afterwards, as before the resize, which pack to 2.7 MB in 18 ms. A scrollback
that was never resized packs to 2.3 MB in 20 ms on both trees, and a resize from that packed
state takes 22.0 ms now and 23.8 ms before. To close it the rows would be moved into fresh pages
after a rewrap that changed many lines (`Storage::take_all` and `replace_inner` are there for
it), at a cost per resize that was not measured.
