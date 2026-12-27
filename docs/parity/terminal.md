# Parity: terminal

The terminal emulator and its view: the native counterpart of xterm.js 6.1 and its addons
(clipboard, fit, image, search, serialize, unicode11, web-links, webgl) as wrapped by
`client/src/components/TerminalViewImpl.tsx` and `client/src/terminal/`.

Crates:

- `muxus-term` (L2, no GPUI): the emulator (the engine `rio-vt` behind a stream filter),
  schemes, keyboard and mouse encoding, selection, search, links, keyword highlighting,
  serialization and every pure helper of `client/src/terminal/`.
- `muxus-term-view` (L5, GPUI): `TerminalView`, which paints an emulator on the cell grid and
  drives it from any `muxus_core::stream::TransportChannels`.

Tests: `hack/cargo-gate.sh test -p muxus-term -p muxus-term-view --lib --tests` (481 in muxus-term, 7 in its `tests/it`, 44 in the view; the view's pointer, IME and settings tests run in GPUI's headless windows). Example:
`MUXUS_TERM_FONTS=<dir with ttf> cargo run -p muxus-term-view --example shell`.

## Emulator decisions

`rio-vt` (=0.6.0, the terminal core of the Rio terminal, with its `graphics` feature) is the
engine, used as published; `muxus_term::engine` is the only module that names its types.
`terminal-perf.md` ("Engine rio-vt") has what was measured when it replaced
`par-term-emu-core-rust` and how a new release is taken. Muxus-specific and xterm-specific
behaviour sits in `muxus_term::filter::StreamFilter`, a streaming pre-parser that splits the
output at the sequences Muxus handles itself, and in the emulator on top of the engine:

- **Default colors.** The engine keeps ANSI white and black apart from the default colors and a
  written space apart from a blank cell (xterm's "has content": trailing written spaces survive
  selection and trimming, erased cells do not), so the filter rewrites no color.
- **ED 2** scrolls the screen into the scrollback (`scrollOnEraseInDisplay`) instead of blanking
  it, the rows down to the last one with text, as xterm.js counts them. **ED 0 and 1**, **CBT**
  and **SU/DL** are the emulator's where the engine does them differently: a cursor that waits
  to wrap is past its line for an erase and stays for a tab back, and lines that SU or DL push
  off the top are gone instead of entering the scrollback.
- **The saved cursor** is xterm.js's: one per screen, kept on its line through a resize
  (`savedY`); `?1048`, `?47` and `?1047`, which the engine lacks, are done with it.
- **OSC 7/133/633** feed the ported `CwdTracker`/`CommandTracker`; **OSC 52** is write-only
  (queries answered empty on the same transport); **OSC 10/11/12** are answered from the theme and
  set overrides, **OSC 4/104** the palette on top of the theme, **OSC 5/105** (and OSC 4
  256–260) xterm's special colors (bold, underline, blink, reverse, italic: answered and saved,
  not painted, as in xterm with its `colorBDMode`-style switches off); **XTPUSHCOLORS/XTPOPCOLORS/
  XTREPORTCOLORS** (`CSI # P/Q/R`) save and restore those colors on xterm's ten-slot stack (RIS
  empties it); **XTWINOPS** answers only 14/16/18 t like xterm with Muxus's `windowOptions`;
  **DECSET 9/1000/1002/1003/1006/1016** drive xterm's mouse protocols; **DECSCUSR** overrides the
  cursor preference; **OSC 7501** (program status) is parsed and passed on as
  `EmulatorEvent::ProgramStatus`, its support query answered inline. An OSC reply first flushes
  the engine's own pending answers, so a query fenced with DA1 is answered in order.
- **Who the terminal says it is.** DA1 (`CSI ? 62 ; 4 ; 9 ; 22 c`, the image addon's), DA2
  (`CSI > 0 ; 276 ; 0 c`), XTVERSION (`xterm.js(<version>)`), DECRQSS, the cursor position and
  DECRQM for every mode are answered as xterm.js answers them in the Electron app, so a program
  finds the same terminal in both. The engine would answer as Rio, with Rio's modes. A program
  that turns focus reports on (`?1004h`) is told at once who has the focus, and DECNKM (`?66`)
  switches the application keypad.
- **SGR 21** is a double underline, **SGR 53/55** the overline (kept by the emulator: the engine
  has none), SGR 6 does not blink.
- Unicode 11 widths (the unicode11 addon): the engine's grapheme clustering (`?2027`) is never
  switched on, so a character keeps the width `wcwidth` gives it; nor are its left and right
  margins (`?69`), with which `CSI s` would not save the cursor. Kitty keyboard flags come from
  the engine.
- **What xterm.js's parser does with a sequence** is done before the engine sees it
  (`filter.rs`): only the ESC and CSI sequences xterm.js has a handler for go on (`CSI Ps ^` as
  its scroll down; XTMODKEYS, DECSCL, DECBI and the like are dropped as there); a private marker
  counts where its reader lets it, a sequence with a faulty part ends without acting, C0
  controls inside a sequence act at once, a character that is not ASCII ends a sequence the way
  its table says, SOS and PM strings are swallowed up to ESC, CAN, SUB or ST, and a write is read
  in pieces of 131072 bytes as xterm.js reads it. Invalid UTF-8 shows nothing; C1 controls sent
  as UTF-8 act.
- **Character sets** are xterm.js's own (`engine/charsets.rs`, its `Charsets.ts` tables): the
  national sets, G0 to G3 with SO, SI, LS2, LS3 and LS1R, the list DECSC keeps with its length,
  REP printing through the set again, `?2h` (DECANM) putting the four back. `?3` (DECCOLM) does
  nothing, as in the Electron app, which leaves `windowOptions.setWinLines` off.
- **`?45`** (reverse wraparound) is done; **`?12`** changes nothing, as in the Electron app
  (xterm.js acts on it only with `quirks.allowSetCursorBlink`, which Muxus leaves off); DECRQM 12
  and DECRQSS `SP q` answer from the cursor preferences as xterm.js does from its options.
- **A change of width** is xterm.js's `Buffer.resize` ported (`engine/resize.rs`), also for the
  screen behind a full-screen program, and what is marked on lines (failed commands, command
  marks, the saved cursor's line, pictures) follows them through it in both cases. A scrollback
  of 0 lines is not rewrapped, a scrollback setting changed while the terminal runs trims or
  keeps lines as xterm.js's ring does.
- **Pictures** are kept the way `@xterm/addon-image` keeps them (`engine/images`), with the
  options the Electron app gives the addon, at cells that are not whole pixels too.

## What still differs from xterm.js

Compared with `hack/term-oracle.mjs` (xterm.js in Node), `hack/term-oracle-browser.mjs` (headless
Chromium with `@xterm/addon-image` as the Electron app loads it) and
`hack/term-oracle-compare.mjs`, on the corpus of `tests/it/engine_states.rs` (235 cases: 134 of
text, 101 of pictures) and on made-up cases (`MUXUS_TERM_RESIZES`, `_MARKS`, `_MIXED`,
`_OPTIONS`, `_BYTES`, `_SEQUENCES`, each also cut into pieces of a few bytes with
`MUXUS_TERM_PIECES`, and at scrollbacks of 0, 1, 2, 3, 50, 1000 and 10000 lines). The numbers are
in `terminal-perf.md`, "Closing the list against xterm.js".

What is left, each with why it stays:

- **A buffer xterm.js itself breaks.** A narrower width with a full scrollback and the cursor
  above the last line can leave xterm.js's screen reaching past the end of its buffer: it counts
  one line too few in `_reflowSmaller`, names the fault in `Buffer.resize` ("the cursor
  position invariant ... can be violated during reflow") and from then on reads lines through
  `CircularList.get`, which wraps round, so one line is there twice and another not at all. The
  engine is the same as xterm.js up to that step (10 of the made-up cases reach it) and then
  keeps every line once: rio-vt's grid is one ring of rows with each row in one place, and
  holding a row twice would need a change in rio-vt itself.
- **XTPUSHCOLORS, XTPOPCOLORS and XTREPORTCOLORS** (`CSI # P`, `Q`, `R`) are done and answered;
  xterm.js has no handler for them. They were in this app before the port and are kept on
  purpose (the one line of the corpus that differs: `reports`, step 3). Taking their arm out of
  `filter.rs` (`csi_known`) makes them ignored as in xterm.js.

Not differences, for whoever looks for them here:

- **kitty animation** (`a=f`, `a=a`, `a=c`) is answered with `EINVAL:unsupported action`, as the
  image addon answers it: `kitten icat` of a GIF shows its first picture only, as in the Electron
  app.
- **The rules xterm.js follows under Windows' ConPTY** do not apply: the client never sets
  `windowsPty`.

Speed and memory (`terminal-perf.md`): the rows of the scrollback are held at full width until
a terminal has rested (a flood of short lines peaks 8 to 16 MiB higher than before rio-vt, and
lower afterwards), the first resize of a packed scrollback unpacks it (7 to 22 ms), and one
output batch takes 4 to 9 ms while a tab's scrollback fills for the first time. Open: a change of
width no longer moves the scrollback into fresh pages (the engine's own rewrap did, xterm.js's
ported one changes rows in place), so a scrollback of long styled lines keeps the memory it had
through a resize where it shrank to half before.

## Status

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| Built-in schemes, exact colors, host overrides, font/background color overrides | `terminal/palette.ts` | done | All 15 schemes; `ResolvedPalette` adds the 256-color table and opaque selection. |
| Custom schemes: validation, copy, Muxus export, Windows Terminal and iTerm2 import, merge | `terminal/custom-schemes.ts` | done | The WeakMap conversion cache is not needed (conversion is pure). |
| Key encoding (legacy xterm, kitty keyboard protocol, KP_Enter fix, keydown/keypress flow) | `terminal/keyboard-input.ts`, xterm `Keyboard.ts`, `KittyKeyboard.ts`, `CoreBrowserTerminal._keyDown` | done | Ported from xterm.js; GPUI keystrokes are mapped to DOM `key`/`code`/`keyCode`. Win32 input mode (off in Muxus) is not ported. |
| Option+Left/Right word jumps on macOS (ESC b / ESC f; Kitty event-type encodings untouched) | `terminal/keyboard-input.ts` (c6d0a8f) | done | `normalize_terminal_keyboard_input`; the terminal-keyboard tests are ported. Not run on a Mac. |
| Program status (OSC 7501): parsing, records, clears by id, eviction, prompt/RIS/session end, summary, labels, support query | `terminal/program-status.ts` (783bb5f) | done | `muxus_term::program_status`; `program-status.test.ts` ported (parsing, records, summary, wiring). The query is answered only while `TerminalSettings::program_status` is on. The tab marks are the app's (`docs/parity/ui-shell.md`). |
| Box Drawing and Block Elements (U+2500–259F) drawn on the cell grid, clipped to the cell, edges on whole device pixels | `TerminalViewImpl` box-drawing face (1bb4f3c, e4312ab), xterm `customGlyphs` | done | `muxus-term-view/src/box_drawing.rs` draws them as the WebGL renderer does (xterm's definitions, MIT), with Muxus' pixel-rounding patch; nothing reaches the next row. Lines and blocks are quads; arcs and diagonals are antialiased paths. The shades ░▒▓ are 25/50/75 % fills instead of xterm's 2×2 dither. |
| Muxus key bindings (copy, paste, find, select all, clear, zoom, page scroll) | `keymap/bindings.ts`, `keymap/commands.ts` | done | The app's window keymap (`ui/shortcuts.rs` over `keymap/*`, rebindable) runs the `terminal.*` commands on the focused terminal (`run_ui_command`); Shift+PageUp/PageDown and Cmd+A on macOS are xterm's own keys in the view. The view's GPUI actions in the `Terminal` key context remain for embedding (the example binds them). |
| Terminal fit, cell metrics | `terminal/terminal-fit.ts`, xterm `DomRenderer`, `FitAddon` | done | As 0.18 measures: the font height is the rounded ascent plus the rounded descent (18 px for 14 px JetBrains Mono), and the width of a character is rounded down to whole device pixels, which the 0.16 patch of xterm makes the DOM renderer do as the GPU renderer always did (cells 8 px wide, not 8.4; rows of 39 device pixels at scale 2 with line height 1.1, as in `terminal-search.png`). Scrollbar width reserved, 90 ms resize settle except the first fit. |
| Font catalog and fallback stack | `terminal/font-catalog.ts`, `state/prefs.ts` (`terminalFontStack`) | done | Font enumeration (`listLocalFontFamilies`) is the app's. |
| Keyword highlighting: matching, limits, rule order, decorations | `terminal/keyword-matching.ts`, `keyword-highlighting.ts` | done | JavaScript regexes are translated to `fancy-regex` (ASCII `\d \w \b`, lookaround); with `i`, a back-reference compares letters the way a JavaScript RegExp without `u` does (`muxus_core::js::regexp_canonicalize`). Not highlighted on the alternate screen, as with xterm decorations. 0.16 to 0.18: a match is decorated in the frame that shows its text (here by construction: the decorations are resolved while the rows of a frame are built), whole words end at any letter or digit (`\p{L}\p{N}_`), and letters are folded without a locale. |
| Slow regex handling | `terminal/keyword-match-client.ts`, `keyword-match-worker.ts` | done (replaced) | No worker: the regex engine's backtrack limit pauses a catastrophic pattern for the session and notifies listeners (`subscribe_slow_keyword_patterns`), the behaviour the worker watchdog produced. |
| Highlight profiles (file format v1/v2, JSON rule editor) and built-in Nokia profiles | `highlight-profiles.ts`, `builtin-highlight-profiles.ts` | done | All built-in profile tests pass on the translated regexes. |
| Paste safety, line-number gutter, pacing helpers, bracketed paste data | `terminal/paste-safety.ts`, `paste-line-numbers.ts`, `paste-pacing.ts`, `shared/src/paste-pacing.ts` | done | Shared pacing types come from `muxus-core`. The paste preview dialog and paced sending are app/session work; the view emits `ConfirmPaste`. `host_paste_pacing` takes the host's prompt waiting. |
| Invisible and look-alike characters in pastes | `terminal/paste-safety.ts` (`flagPasteCharacters`, `replaceFlaggedCharacters`) | done | Positions in UTF-16 units as the TypeScript; a single line with one asks for the preview when `pasteWarnLookalikes` is on. `\p{L}` is `char::is_alphabetic`. |
| Per-host keys, implicit CR and local echo | `terminal/input-modes.ts`, `TerminalViewImpl.tsx` (`sendKeyboardInput`, `echoInput`, `convertEol`) | done | `TerminalSettings::input_modes`: keystrokes go out with the host's Backspace and Enter; local echo feeds `local_echo_text` to the emulator; implicit CR is the emulator's LNM (`Emulator::set_implicit_cr`, kept across a reset). Pastes use the host's Enter outside bracketed paste. |
| Typed input (saved text at the paste pace) | `terminal/typed-input.ts` | done | `typed_input::typed_input`; all of `typed-input.test.ts`. |
| Send text file (content checks) | `terminal/send-text-file.ts` | done | `send_text_file::{text_file_content, text_file_outcome}`; asking for the file and typing it are the app's. |
| Clipboard paste queue (ordering, limits, abort) and image paste targets | `terminal/clipboard-paste.ts` | done | Executor-agnostic futures. Image upload (SFTP/local) is the app's: the view emits `ClipboardWithoutText`. |
| OSC 52 write-only clipboard | `terminal/osc52-clipboard*.ts` | done | |
| Selection: character, word, line, column, select all, copy text, copy on select | xterm `SelectionService`, `terminal/selection-text.ts` | done | Written trailing spaces kept by construction (the TS repairs an xterm cache bug). Selection follows scrollback trimming. Auto-scroll while dragging is per mouse move, not timed. |
| Right-click (copy/paste, paste, menu), macOS word selection | `terminal/right-click.ts`, `TerminalViewImpl.onContextMenu`, xterm `rightClickSelect` | done | With the menu preference on macOS, a right click without a selection first selects the word under the pointer (`rightClickSelectsWord`), and the menu gets it. The menu itself is the app's (`ContextMenu` event). View test `a_right_click_on_macos_selects_the_word_for_the_menu`. Not run on a Mac. 0.17: a right click goes to a program that reads the mouse and to nothing else; Shift gives it to Muxus on Windows and Linux (`TerminalView::mouse_reporting`); with a picture and no text on the clipboard it pastes the picture's path (`ClipboardWithoutText`); a right click on a selection is not sent to the program; a selection made with Shift stays while the pointer moves and when the program repeats its mouse modes. |
| Web links, file links, OSC 8 hyperlinks, activation gestures | `terminal/web-links.ts`, `file-links.ts`, `file-link-activation.ts`, WebLinksAddon | done | Path resolution (`resolve_terminal_file_path`) and opening the editor/browser are the app's (`OpenFile`, `OpenUrl`). OSC 8 links open with the same gesture (xterm's default confirm dialog is not reproduced). 0.17/0.18: a file link opens at the place it names (`path:12:7`, `path(12,7)`, `path#L12`, Markdown links, file URLs, compiler output; `OpenFile { position }`), an OSC 8 link opens as a file where it names one and its hover says where it leads, every hover says which click opens the link, and a press on a link is kept from a program that reads the mouse. file-links, web-links and links tests ported. |
| Alt+click moves the cursor | xterm `altClickMovesCursor`, `MoveToCell.ts`, `SelectionService._handleMouseUp` | done | `muxus_term::move_to_cell` (left/right arrows along the shell line on the normal buffer; rows, then columns on the alternate screen; application cursor keys), sent as typed input when a quick (< 500 ms) Alt+click selects at most one character, the viewport is at the bottom and Alt is not the link gesture (`alt_click_moves_cursor`). Like xterm, a leftward move on one row of the alternate screen sends nothing. |
| Dropped paths quoting, drop intent and overlay text | `terminal/drop-paths.ts`, `file-drop.ts`, `TerminalFileDrop.tsx` | done | GPUI's external file drops on a terminal (`ui/sftp.rs` `render_session_body`, `features/sftp/terminal_drop.rs`): the dashed overlay with the intent's icon and text while files are over it, Shift at the drop inserts the shell-quoted local paths (local shells always), otherwise SSH uploads into the shell's directory. Differences: the overlay shows the intent without Shift, since GPUI's external drags report no modifiers until the drop; an SSH shell that reported no directory says "the home folder" instead of its path. DOM drag tracking (`isExternalFileDrag`, `trackInternalDrags`) has nothing to port: GPUI tells file drops from its own drags. |
| Send BREAK | `terminal/send-break.ts` | done | `supports_break`/`can_send_break`; `TerminalView::send_break` sends `TransportInput::Break`. The command and multi-exec rule live in the app. 0.18: serial and Telnet lines only (SSH has none); also the last row of **Send special key**. |
| Shell integration (failed-command marks, cwd from OSC 7 / 133 / 633) | `terminal/shell-integration.ts` | done | Marks on absolute lines, painted in the overview ruler's left lane. |
| SSH session summary | `terminal/ssh-session-summary.ts` | done | Uses `muxus_core::protocol::SshSessionSummary`. |
| Scrollback snapshots (serialize, ladder, dividers, legacy migration, body budget) | `terminal/scrollback-snapshots.ts`, SerializeAddon | done | Serializer ported from SerializeAddon, so stored data replays in both apps. Differences: no closing SGR to the live pen (the emulator does not hand it out); nothing is stored while a full-screen program runs (the emulator hands out the active screen only). Fetch/PUT and timers are the app's. 0.16/0.18: the divider resets the colors before it sets its own (`\x1b[0;90m`) and a divider that is stripped leaves the colors it set to the row that follows; `SnapshotChanges` (`watchSnapshotChanges`) counts output on the normal buffer and the switches between the buffers only, so a full-screen program that redraws stores nothing. The `saving` map of `snapshot-writer.ts` and the save at dispose are n/a: a tab's snapshot is fetched once, at its first mount, before any save of it. |
| Export as text / HTML, recent lines | `TerminalViewImpl` (`bufferText`, `recentLines`, `serializeAsHTML`), `terminal/buffer-text.ts` (v0.15 74aab72) | done | `Emulator::buffer_text` (`buffer::buffer_text`: soft-wrapped rows are joined back into one line, buffer-text.test.ts ported), `recent_lines`, `serialize::serialize_as_html`. 0.16: the two rows are **Save output as text…** and **Save output as HTML…** in the terminal's menu and the top bar's, and the commands `terminal.save-output` and `terminal.save-output-html` (`AppShell::save_terminal_output(tab_id, html, cx)`, also for a tab in the background; the tab menu's rows and the launcher entries are the shell's). |
| Search (literal, case, whole word, regex; next/previous; incremental; counts) | SearchAddon | done | 0.18's own search (`terminal/find.ts`, `muxus_term::find`; find.test.ts ported): it reads the scrollback itself and starts at the newest match, Enter goes to the older one and Shift+Enter to the newer; matches are marked by the lines they are on and marked again once output has rested, and the current one follows its line through a reflow. Whole word also finds later matches on a line where the first candidate is not a whole word. Closing Find and Copy drop the selection unless Find made it (`clear_selection`), so the next right click pastes. |
| Search box UI and overview-ruler marks | `TerminalViewImpl` search Paper | done | The kit's widgets: Paper (elevation 8, divider border, 8px corners) 8px from the top and 12px from the right, at most as wide as the pane and wrapping its buttons below the field in a narrow one, `TextField` 240px with the 17px search icon and the caption count, borderless small toggle buttons (Aa, W, .*; 12px, weight 550) and small icon buttons (KeyboardArrowUp/Down, Close) with the client's tooltips. Enter / Shift+Enter / Escape as in the client. Ruler marks as xterm draws them. Compared with `terminal-search.png` and `terminal-search-dark.png` through `MUXUS_SCENE=search`: the text grid and the marks land on the same device pixels (rows within one pixel, where Chromium snaps baselines to 38/40 px by turns); the box is 834×93 device pixels against 832×92. |
| Rendering: colors, bold-as-bright, dim, inverse, invisible, blink, underline styles, strikethrough, overline, wide characters, contrast floor | xterm `DomRendererRowFactory` | done | Ligatures follow the font (JetBrains Mono `calt`), as in the DOM renderer. Double/dotted/dashed underlines are drawn with quads. |
| Cursor: block/bar/underline, blink (500 ms), inactive outline, DECSCUSR | xterm DOM renderer | done | |
| Scrollbar (overlay slider, hover/scroll reveal, fade, dragging, track presses) | xterm `Viewport`, VS Code `ScrollableElement`/`ScrollbarState`/`AbstractScrollbar` | done | `scrollbar.rs`: the slider is VS Code's (at least 20px, the floored share of the content, rounded position over a track as tall as the rows); a press on the slider drags it, a press on the track centres the slider on the pointer and drags on, positions round to whole rows (`Viewport._handleScroll`), Windows snaps back past 140px sideways. Foreground at 20% / 40% under the pointer / 50% while dragged. The kit's scrollbar (`muxus_ui::widgets::scrollbar`) is Chrome's (track presses page) and drives a `ScrollHandle`, so it is not used here. View test `the_scrollbar_drags_and_jumps_to_a_press_on_its_track`. |
| Mouse reporting (X10, VT200, drag, any; default, SGR, SGR-pixels), wheel to arrows on the alternate screen | xterm `MouseService`, `MouseStateService` | done | UTF-8 (1005) and urxvt (1015) encodings are ignored as in xterm. |
| Focus reporting, bracketed paste, application cursor | xterm | done | |
| IME composition | xterm `CompositionHelper` | done | Through GPUI's input handler: the composition is drawn over the cursor cell as xterm's composition view (white on black, the terminal font, at most to the right edge, its end shown when longer), the IME reads it back (`text_for_range`, caret at its end) and places its window at the cursor; committed text goes to the session as typed. View test `an_ime_composition_shows_at_the_cursor_and_is_sent_when_committed`. Not tried with a real IME (IBus, fcitx, macOS). |
| Kitty graphics, Sixel, iTerm2 images | ImageAddon | done | All three placed by the engine (tests), kitty verified against `kitty-graphics-dark.png`. Images keep their line in the scrollback and are scaled bilinearly like the addon's canvas: scaled down on the CPU (a filter that averages), stretched by the GPU's bilinear sampling with a one-pixel border repeating the edge (no atlas neighbour bleeds in). After a picture the text goes on where the addon puts it: on the last row the picture reaches into, in its first column after a Sixel and in the first column after an iTerm2 or kitty picture, also when a cell is not whole pixels (`an_image_ends_on_the_last_row_it_reaches_into_when_a_cell_is_not_whole_pixels`). Kitty animation frames (`a=f`, `a=a`, `a=c`) are answered with "unsupported action" as the addon answers them, and the first picture stays (the engine before rio-vt played them; see "What still differs from xterm.js"). A placement's sprite is made again when its pixels change (the picture sent again under its number), and replaced sprites leave the atlas (`TerminalView::retired_images`). The z-index places an image as kitty does (`ImageLayer`): under the cells' backgrounds below `i32::MIN / 2`, between the backgrounds and the text for the other negative values, over the text from 0. Deliberately not as the addon, which puts every negative z under the backgrounds, where colored cells hide it (presenterm's slides place their images at `z=-2`). Storage limit as the addon's `storageLimit`: 64 MB while the tab is shown in the focused pane, 16 MB in the background (`TerminalView::set_active`, set by the app); the oldest images go first (`Emulator::set_image_storage_limit`; the store is the emulator's, `engine/images.rs`, and an image that leaves it leaves the scrollback too). 0.17: the frames of `hack/terminal-graphics.test.mjs` (a full-screen program crops and moves a picture) pass against the engine and against what the view paints at a display scale of 125% (`a_picture_a_full_screen_program_crops_and_moves_stays_whole`, `a_picture_that_is_cropped_and_moved_covers_the_cells_it_asked_for`). `MUXUS_SCENE=graphics` with the reference's own picture fed through the kitty protocol covers the same 1150×719 device pixels as in `kitty-graphics.png` and `kitty-graphics-dark.png` (0.4% and 0.3% of its pixels differ). |
| Bell | xterm `onBell` | done | `TerminalViewEvent::Bell`; how to signal it is the app's. |
| Zoom (Ctrl+wheel, actions, percent) | `TerminalViewImpl.applyZoom` | done | |
| Live preference changes | `TerminalViewImpl` effects | done | Font, size, line height, theme, cursor, links, OSC 52, keyword rules and the scrollback size apply live; a smaller scrollback drops the oldest lines as xterm trims them (`Emulator::set_scrollback_limit`); one changed while a full-screen program runs applies when the program leaves. |
| Scrollback reflow on resize | xterm buffer reflow (`Buffer.resize`, `_reflowLarger`, `_reflowSmaller`, `BufferReflow.ts`) | done | The engine rewraps the scrollback and the screen as one buffer; xterm.js's rules are laid over it in `muxus-term/src/engine/resize.rs` (the cursor's line taken out of the rewrap, the screen laid over the rewrapped buffer by xterm.js's count of rows, a map of where each line went for the marks). Checked against xterm.js itself with `hack/term-oracle.mjs`: the resize cases of the corpus and 300 made-up ones (`terminal-perf.md`). The scrollback and the screen reflow as one buffer, so a line running from the scrollback onto the screen rewraps as one, a wider window joins what the old width wrapped and pulls the lines back down, a narrower one wraps them, and the cursor (and the saved cursor) follows its line; the logical line the cursor is on is left to the program (`reflowCursorLine` off) and cut at the new width. A taller screen pulls lines back from the scrollback while the cursor is on the last line; a shorter one drops the lines below the cursor first. A pending wrap ends at a resize, as xterm clamps its cursor. The viewport moves by xterm's `ydisp` rules: at the bottom it stays there, scrolled back it keeps its index (one line up per row the screen gains). Failed-command marks and the running command follow their lines and are disposed with a row a join empties, as xterm's markers; images keep their lines; the selection is cleared on a size change. The alternate screen resizes as xterm's alternate buffer (no reflow, top rows dropped to keep the cursor's row); its rows are cut to the width where xterm.js leaves them long. Emulator tests `the_screen_and_the_scrollback_reflow_as_one_buffer`, `a_taller_screen_brings_lines_back_from_the_scrollback`, `a_scrolled_back_viewport_keeps_its_index_through_a_rewrap_as_xterm_does`, `a_mark_on_a_row_that_joins_the_line_above_is_disposed`. |
| WebGL renderer preference | `@xterm/addon-webgl` | n/a | GPUI renders on the GPU; the preference has nothing to switch, so settings does not show it (it is still stored, see `settings.md`). |
| Terminal registry / handle | `terminal/terminal-registry.ts` | n/a | Replaced by the `TerminalView` entity API. |
| Session lifecycle (connect, reconnect, notices, type-ahead, transfer, logging) | `TerminalViewImpl` socket effect, `connection-recovery.ts` | done | In the app (`ui/terminal.rs`, `session/recovery.rs`, `muxus_session`): see `app.md` (session end, reconnect, auto-reconnect, tmux/screen reattach, scrollback kept across restarts, tab transfer) and `session.md` (transferable sessions, session logging, login sequences). The view offers `write_output`, `send_input`, `InputAfterExit` and `Exited`. 0.18: what is said about an ended session stands on rows made below the cursor (`ENDED_SESSION_ROOM`, `ended_session_line`), whole in a narrow pane and below what a full-screen program left; the words of the reconnect line reconnect or diagnose with a plain click (`recovery-links.ts`: `TerminalView::set_line_actions`, `TerminalViewEvent::LineAction`; its tests ported); Ctrl+C stops an attempt to connect or the wait before the next one (`cancel_connecting`), and turning automatic reconnect off says so in a waiting tab; a pause and the log file are carried over an automatic reconnect (`Connect.logging`). |
| Send special key, Detach console | `terminal/special-keys.ts`, `components/TerminalMenu.tsx` (0.17) | done | `muxus_term::special_keys` (special-keys.test.ts ported); `AppShell::{special_key_menu, special_key_rows, send_special_key, can_send_special_key, is_libvirt_console}`: one row with the keys beside it in the terminal's menu and the top bar's, sent to one tab and never mirrored; Ctrl+] reads **Detach console** on a libvirt serial console. The commands run through `run_ui_command`; their launcher and shortcut entries and the tab menu's row are the shell's. |
| Option key on macOS | `terminal/mac-option-key.ts` (0.16) | done | `muxus_term::mac_option_key` (tests ported), `muxus_os::keys` tells the left from the right Option key; Option types the layout's characters unless `macOptionAsMeta` names the key held. Compiled for macOS, not run on a Mac. |
| Middle-click paste | `terminal/middle-click.ts` (0.18) | done | `muxus_term::middle_click` (tests ported): pastes on every platform through the question for several lines, the primary selection on Linux (which the terminal's selection now is), unless `middleClickAction` turns it off; only a click that began and ended in the terminal counts. |
| Links to a port of the far host | `terminal/host-links.ts` (0.17) | done | `muxus_term::host_links` (tests ported): the port is forwarded first and the link opens where the forward answers; a forward that fails says so and the link opens as it is. `samePort` is not in `EnvironmentPortRequest` yet. |
| Pinned size note | `terminal/pinned-size.ts` | done | `muxus_term::pinned_size` (tests ported). |
| A terminal held to the size its server gives (`terminal-size`) | `useTerminalDisplay.ts` (`applyServerSize`, `fitTerminal`, `sendWantedSize`, `resetSize`), `TerminalViewImpl.tsx` | done | `TerminalView::apply_server_size`: the grid takes the size and is held to it where it is not the one that fits, the pin set before the resize so that the size is not asked of the transport. While it is held a fit (the pane held still for 90 ms, the tab becoming the active one, zoom, a preference or a scale that changes the cells) resizes nothing: it lets go where the pane fits the size, and otherwise tells the transport what would fit, once per size. A server size that fits lets go too, `reset_size` forgets the pin and what was asked for a new connection without a fit, and a tab behind another one measures nothing. The grid stays in the pane's corner over the terminal's background; a larger one is scrolled to as in a box with `overflow: auto` (scrollbars that take their room, the wheel where xterm would not keep it), and the size is noted bottom right where `pinned_size_noted` says so, with the client's text and hint. `PinnedSize`, `pinned_size()`. Tests in `view.rs`. |
| Name of the far end from a program's title | `terminal/program-title.ts` (0.17) | done (data) | `muxus_term::program_title::{plain_program_title, name_from_title, ProgramTitles}` with program-title.test.ts; the view emits `TitleChanged`. Putting the name on the tab (`programTitle`, `takesProgramTitle` of `tab-titles.ts`) is the shell's, where the tab fields are. |
| Colors a server that keeps the terminal is told | `terminal/terminal-colors.ts` | done (data) | `muxus_term::terminal_colors::{hex_color, theme_colors}` (the `themeColors` tests of rex-replies.test.ts); sent as `colors` by the Rex side. |
| A terminal that leaves questions unanswered | `terminal/rex-replies.ts` | done (replaced) | `Emulator::set_replies_muted` / `TerminalView::set_replies_muted`: the engine and the emulator answer by themselves, so their answers are held back in place of the questions, the answer to a picture included (`isGraphicsReply` has nothing to tell apart: answers never come as input here). Turned on by the Rex and tmux side for a kept target. |
| Idle terminal draws nothing | 0.16 (`4553a089`, hidden caret) | done | No frame while the cursor is hidden, scrolled out of view or the session has ended; the blink is the only repaint of a focused idle terminal and reuses the painted rows (`terminal-perf.md`, idle frames). The Chromium caret fix itself is n/a. |
| Updates of a tab held for the next one, typing target | `components/terminal/tab-updates.ts`, `typing-target.ts` | n/a | One update of the tab store notifies once per turn here; where keys go is GPUI's focus and key contexts (`ui/shortcuts.rs`). |
| Connection diagnostics report text | `terminal/connection-diagnostics.ts` | done | `muxus_app::session::diagnostics` (`format_connection_diagnostics` with `terminal_notice`; D on an ended SSH or Telnet tab); connection-diagnostics-format.test.ts ported. |
| `palette-color-props` test | `tests/unit/client/palette-color-props.test.ts` | n/a | A lint over MUI component props. |

## Attribution

- xterm.js (MIT, © The xterm.js authors, SourceLair, Christopher Jeffrey): key encoding
  (`Keyboard.ts`, `KittyKeyboard.ts`), mouse protocols and encodings (`MouseStateService.ts`,
  `MouseService.ts`), contrast adjustment (`Color.ts`), DOM renderer color rules
  (`DomRendererRowFactory.ts`), cell metrics (`DomRenderer.ts`, `FitAddon.ts`), selection rules
  (`SelectionService.ts`), search (`addon-search`), serializer (`addon-serialize`), URL matching
  (`addon-web-links`), overview ruler geometry (`OverviewRulerRenderer.ts`).
- xterm.js `MoveToCell.ts` (MIT, © 2018 The xterm.js authors): Alt+click cursor moves.
- xterm.js `Charsets.ts`, `EscapeSequenceParser.ts` and `InputHandler.ts` (MIT, © 2016, 2018 The
  xterm.js authors): the tables of the character sets (`engine/charsets.rs`) and the rules of
  what ends, ignores or acts inside a control sequence (`filter.rs`).
- xterm.js `Buffer.ts`, `BufferReflow.ts` and `BufferLine.ts` (MIT, © 2017-2019 The xterm.js
  authors): the rules of the buffer resize, written anew over the engine's rewrap
  (`engine/resize.rs`). The image addon's `ImageStorage.ts` and `KittyGraphicsHandler.ts` (MIT,
  © 2020, 2026 The xterm.js authors): the rows and columns a picture takes (`engine.rs`,
  `engine/images.rs`).
- VS Code `scrollbarState.ts`, `abstractScrollbar.ts` as bundled in xterm.js 6 (MIT, © Microsoft
  Corporation): the scrollbar's slider geometry and track presses.
- rio-vt (MIT, Raphael Amorim and the Rio contributors): the emulator engine, a crates.io
  dependency used as published. Its crates ship no license file and the `simdutf` crate it
  builds not that of the C++ library; both texts are in `packaging/licenses`.


