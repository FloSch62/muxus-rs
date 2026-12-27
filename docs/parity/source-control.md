# Parity: source control

Upstream commits `7226823b` (read git status, files and commits on local and SSH hosts),
`9e4c6ff4` (a sidebar view that follows the session in front), `8373a710` (stage, discard,
commit, push and stash from the view) and `0dade7ea` (a change badge and per-repository line
totals), all 0.17, and what later commits changed in these files. User guide:
`../muxus/docs/guide/source-control.md`. The state described is v0.18.0.

- Types: `muxus_core::source_control` (`shared/src/source-control.ts`).
- Backend: `crates/muxus-session/src/source_control/` (`git_script.rs` the sh scripts and
  what they print, `mod.rs` where they run and in which order, `routes.rs` the routes as
  `Backend` methods).
- App: `crates/muxus-app/src/features/source_control/` (`model.rs`, `activity.rs`, `hosts.rs`,
  `hub.rs`, `menus.rs`, `rows.rs`, `commit_box.rs`, `repository.rs`, `panel.rs`,
  `diff_view.rs`; `app_locale.rs` and `relative_time.rs` for the age of a commit), and the
  comparison itself in `crates/muxus-app/src/features/compare/` (`diff_editor.rs`,
  `diff_layout.rs`, `diff_scroll.rs`, `rows.rs`, `monaco_diff/`, `palette.rs`), which the
  compare dialog shares.
- Scene: `crates/muxus-app/examples/scenes/source_control.rs`.

```bash
cargo test -p muxus-core -p muxus-session --lib --tests source_control   # types, scripts, parsers, routes on scratch repositories (local and over SSH)
cargo test -p muxus-app --lib --tests source_control                     # model (golden answers of the TypeScript), menus, hosts, activity, comparison; ui_source_control:: in a headless window
# The pictures (MUXUS_THEME=dark; MUXUS_SCENE=panel|inline|states|clean|off|empty|pane):
hack/shot.sh --size 1420x570 --scale 1 --env MUXUS_WINDOW=fullscreen out.png -- target/debug/examples/scenes source_control
python3 hack/compare.py out.png ../muxus/docs/assets/screenshots/source-control.png cmp --scale 1 --crop 47,58,444,512
```

## Backend

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Targets, repositories, heads, changes, stashes, commits, file versions, actions and the answers of the four routes | shared/src/source-control.ts | done | `muxus_core::source_control`; serde shapes tested against the TypeScript's JSON |
| One sh script per reading for every folder of a host: repositories found from the folders, branch and upstream, ahead/behind, changes by area with line counts, renames, conflicts, submodules, stashes, the latest commits, remotes, what is under way (merge, rebase, cherry-pick, revert, bisect) | server/src/source-control/git-script.ts | done | scripts byte-identical to the TypeScript's (fixtures written by the TypeScript); git-script tests ported |
| `GIT_OPTIONAL_LOCKS=0`, no external diff or textconv, the `@@muxus-git:` markers, quoting of paths git escapes | git-script.ts | done | see deviations 1 to 3 |
| A file in one version (a commit, the index, the working tree): text, missing, binary, too large | git-script.ts | done | |
| Actions: stage, unstage, discard (tracked and untracked), commit (all, amend, then push), undo commit, fetch, pull, push and publish, sync, stash (with untracked, with a message), apply, pop, drop, continue, abort; the reading after it in the same script | git-script.ts | done | every action run on a scratch repository |
| What a commit or a stash changed | git-script.ts | done | |
| Where a script runs: this computer's sh, a WSL distribution's sh for a folder on its share, an exec channel of the live SSH connection, the login a system OpenSSH session shares | server/src/source-control/source-control.ts | done | WSL and Windows paths compile only on Windows (deviation 4) |
| One reading of a host at a time for the same question, the actions of a repository one after the other, time limits, remote addresses without their credentials | source-control.ts | done | the state is `SharedState.source_control` |
| `POST /api/source-control/{status,file,action,commit}` | server/src/routes/source-control.ts | done | `Backend::source_control_status`, `_file`, `_action`, `_commit`; what the schemas refused is refused with the same answer |

## The view

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| The session the view follows, its folders (where the terminal is, where the file browser was left), the host's cache key | client/src/source-control.ts | done | `model.rs`; answers compared with the TypeScript's for recorded cases (`tests/fixtures/source-control/golden.json`) |
| Changes grouped by area and named, the two versions a change compares, the name of a comparison's editor tab, commit plans, sync plans, what each action says while it runs, when it fails and when it is done | client/src/source-control.ts | done | deviations 5 and 6 |
| Readings while a view shows them, the rail's count while none does, refresh every N seconds only with the window focused, a reading after each action, one state for every view of the window | components/source-control-status.ts | done | `hub.rs`; a hub in place of the query cache (deviation 7) |
| Running an action: progress, the failure kept until dismissed or the next success, the message of each repository kept while the view is away, toasts | components/source-control-actions.ts | done | `activity.rs`, `hub.rs` |
| The sidebar host of a session and its own choice, "Turn off for this host", "Turn on", addresses typed kept in `sourceControlOffHosts` | components/source-control-hosts.tsx | done | `hosts.rs`; the list in Settings is the settings page's |
| Panel: header with refresh, the session with its folders and menu, the notices (off, no session, no folder, no repository, no git, an error with Retry) | components/SourceControlPanel.tsx | done | sidebar panel and tool pane are one view (`source_control_panel`, `source_control_pane`) |
| Repository: branch with ahead/behind and its tooltip, totals, menu, what is under way with Continue and Abort, changes by area with their buttons, stashes, commits opening to their files | components/SourceControlRepository.tsx | done | |
| Rows: fold rows, change rows with icon, place, line counts and letter, buttons under the pointer, context menus, notices with actions | components/SourceControlRows.tsx | done | deviations 10 and 11 |
| Commit box: message field, Commit / Commit all / the operation's label, the menu (amend, commit and push, undo, stash, …), Ctrl+Enter, asking for a message | components/SourceControlCommitBox.tsx | done | deviation 12 |
| The icon of the rail and the panel | components/source-control-icon.tsx | done | `assets/icons/SourceControl.svg` |
| Questions before discarding, stashing, dropping a stash and aborting | SourceControlPanel.tsx | done | the files' dialogs (`sftp::dialogs`) |

## Comparisons

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Two texts side by side or inline, read-only, inline below 700 px, unchanged stretches folded | components/GitDiffView.tsx (Monaco's diff editor) | done | `features::compare::diff_editor::DiffEditor` (`DiffLook::GIT`): two read-only code editors of the kit on the rows of `compare/rows.rs`. Which lines and letters changed is Monaco's own computation (`compare/monaco_diff`: its `DefaultLinesDiffComputer` ported, the same as Monaco's result for 7448 pairs of texts, `hack/monaco-diff-golden.mjs`), with `ignoreTrimWhitespace` on as upstream leaves it; the rows the two sides are level at are its `computeRangeAlignment`, the marks its `DiffEditorDecorations`, the folded stretches its `UnchangedRegion.fromDiffs` (3 lines kept, 5 hidden at least; a click opens one). A text breaks into lines at `\r\n`, `\r` and `\n` as Monaco's model does |
| Colors of the language, the tints of changed lines and characters, the stripes of the missing side, the shadow of the changed side, indent guides, underlined web addresses (Ctrl or Cmd with a click opens one) | Monaco | done | measured on the reference pictures and on Monaco itself (Pictures, below); deviation 8 |
| A cursor and a selection in each text, the keys of a read-only editor, copying (the cursor's line with nothing selected; Select All copies the whole text with what is folded away, and a selection over a folded stretch takes its lines along) | Monaco | done | the kit's editor; drawn here: the caret (2 px, Monaco's blink), the selection with its rounded corners under the tints, the dots of selected white space. Tests in a window: `tests/it/ui_compare.rs`. Keys: "Keys of the comparison", below, with what is open |
| The box around the cursor's line, the word under the cursor and its other places, what is selected elsewhere, bracket pairs by depth | Monaco (`renderLineHighlight: 'all'`, `occurrencesHighlight`, `selectionHighlight`, `bracketPairColorization`) | done | `diff_editor.rs` |
| Scrolling: both texts together up and down, sideways each as far as its own lines go (Monaco gives the other text the same offset, cut at its own width), no scrolling past the last line; sliders that show under the pointer and while scrolling and can be dragged, the shadow under the top edge | Monaco | done | `diff_scroll.rs`; the other text follows where one was drawn scrolled to |
| The overview ruler of each text (the cursor, the word under it, the selection); in the compare dialog the diff's ruler at the right edge with the changes and the part in view | Monaco (`renderOverviewRuler`: false in the Git comparison, true in the dialog) | done | `diff_editor.rs`, `diff_scroll.rs` |
| Long lines: scrolled sideways in the Git comparison; in the compare dialog they go on in the next row (`wordWrap: 'on'`), a line taken out in the inline view in the rows Monaco breaks it into | Monaco | done | `diff_layout::monaco_breaks` is Monaco's `MonospaceLineBreaksComputer`, held against its own results (`compare/fixtures/line_breaks.json`, `hack/monaco-line-breaks-golden.mjs`); deviation 8 for the lines the kit breaks itself |
| The age of a commit | `commitAge` in source-control-view.ts (`Intl.RelativeTimeFormat(undefined, { numeric: 'auto', style: 'short' })`) | done | `model::commit_age` says it in the locale the Electron app formats in: `app_locale.rs` finds that locale as Chromium 156 does (the languages of `LANGUAGE`, `LC_ALL`, `LC_MESSAGES`, `LANG` in that order on Linux, read as language tags and matched to the 55 locales Electron ships through ICU4X's fallback chains; the same answer as Electron 45.8.2 for 566 settings and for every language code and every region of each shipped language, 22,562 more), `relative_time.rs` says the age with the words, plural rules, digits and grouping of that locale (`relative_time.json`, taken from Electron's own ICU by `hack/relative-time-golden.cjs`, which checks its model against the engine for every count up to 20,000 in each unit; golden ages for all 55 locales in `tests/fixtures/source-control/relative-time.json`). Deviation 6 |
| Reading both versions, the working tree and the index again when the tab comes to the front and after an action, why a side is not text | GitDiffView.tsx | done | `GitDiffTab` |
| The heading: file icon, the two versions by name, Side by side / Inline for the editor's comparisons, Open file, Close comparison | components/RemoteEditorWorkspace.tsx | done | drawn by the comparison, hosted by the editor as a foreign tab |

## What the window calls

- Once, before the first window: `source_control::init(backend, cx)` (the editors learn to show a
  `git-diff:` path as a comparison, through `editor::foreign::register_foreign_tab_kind`).
- One `SourceControlHub::new(backend)` per window. `sync(HubInput)` whenever tabs, the tab in
  front, focus or the preferences `sourceControlEnabled`, `sourceControlRemote`,
  `sourceControlRefreshSeconds`, `sourceControlOffHosts` change (`ScopeTab::of(&TerminalTab)`
  reads the terminal's folder and `sftp_place.path`, the folder the file browser shows);
  `set_catalog(ssh_hosts, saved_profiles)` when the sidebar's hosts are read (their
  `metadata.sourceControl`); `count()` is the rail's badge.
- `SourceControlEvent::OpenEditor { tab_id, path, preview }`: open the path in that session's
  editor and bring the session to the front; `Prefs(PrefsChange)`: write `sourceControlOffHosts`
  and `sourceControlRemote`; `HostsChanged`: read the sidebar's hosts again.
- `source_control_panel(hub, cx)` for the sidebar, `source_control_pane(hub, tab_id, cx)` for a
  tool pane; `set_shown(bool)` while it is on screen; `header_actions(cx)` where the shell draws
  the header itself.
- A host's own choice is written with `patch_ssh_host_metadata` / `patch_saved_host_metadata`
  and the patch field `sourceControl`.

## Deviations

1. `unquote_git_path` decodes characters outside the BMP as characters; the TypeScript leaves
   their bytes.
2. `redact_remote_url` cuts through the last `@` of the authority, so a password with an `@`
   does not leak its tail.
3. A numstat line `4\t-\tpath` gives `deletions: None`, not `NaN`.
4. The runner inside a WSL distribution and Windows paths compile only on Windows:
   `hack/cross-check.sh` compiles and lints them for `x86_64-pc-windows-gnu`, and they were not
   run. Whether a distribution runs is asked of the backend's WSL (`WslHosts::is_running`), and
   its `git` runs through the `wsl.exe` the backend was given.
5. `parse_diff_tab_path` refuses a path whose JSON is not a comparison; the TypeScript casts.
6. `commit_age` follows the system's languages as the Electron app does. On Linux this was held
   against Electron itself; on Windows and macOS the preferred languages of the system
   (`sys-locale`) go through the same matching, where Chromium asks the system's own APIs:
   that was not run. The other dates of the app are still written in English
   (`launcher/time_format.rs` and others, not part of this view).
7. A hub per window replaces the query cache: the views tell it when they show; a commit whose
   reading failed is read again when it is opened again.
8. The comparison is the kit's code editor twice, drawn to look like Monaco's diff editor, and
   computed as Monaco computes it. What the kit's editor cannot do stays different:
   - A row for folded lines is one line high (18 px, 19 px in the compare dialog), Monaco's is
     24 px: a spacer of the kit takes whole rows (`Spacer { rows: usize }`,
     `gpui-base-1.1.0/src/input/editor/spacers.rs:14-19`). Everything under such a row stands
     5 or 6 px higher than in Monaco.
   - In the compare dialog a line too long for its row goes on at the indentation of its start
     (the kit's `WrappingIndent::Same`) where Monaco indents once more
     (`wrappingIndent: 'indent'`): the kit has `None` and `Same` only
     (`gpui-base-1.1.0/src/input/base/text_wrapper.rs:52-58`, `208-216`), and it breaks where
     Unicode's line breaking allows (`unicode_linebreak`), Monaco at its own character
     classes. The lines taken out in the inline view are drawn here and break as Monaco's do.
   - The kit keeps 10 px free right of the longest line (`RIGHT_MARGIN`,
     `gpui-base-1.1.0/src/input/base/element.rs:108`), so a text scrolls sideways a few pixels
     less far than in Monaco.
   - Syntax colors come from the editor's tree-sitter grammars, not Monaco's tokenizers.
   - The edges of a folded stretch cannot be dragged to show a few lines more ("Click or drag
     to show more"): a click opens the stretch. The inner corners of a selection that gets
     narrower from one line to the next are square.
   The `↔` of the heading comes from the system's fallback font, as in the browser, so its
   width differs by machine.
9. The window draws the title row of the sidebar's view and of the Git tool (`ui/panels.rs`:
   `headed_panel`, `headed_tool`); the panel says its buttons (`header_actions`).
10. Row tooltips are the kit's card and lines tooltips.
11. Row buttons show under the pointer, not on keyboard focus; the chevron turns at once.
12. The contained buttons of the commit box are drawn here, flat, as `disableElevation` asks.
13. The rows shown while a folder is read again after a `cd` are the hub's last reading.

## Keys of the comparison

Monaco's keybinding service holds 306 entries in upstream's Git comparison. What a read-only
diff editor does with a key, and what the comparison does:

| Keys | Monaco | Here |
|---|---|---|
| The arrows, Home, End, Page Up and Down, with Ctrl and with Shift; Ctrl/Cmd+A; Ctrl/Cmd+C | the cursor and selection commands, `editor.action.selectAll`, copying (the line when nothing is selected) | done with the kit's editor keys (`tests/it/ui_compare.rs`). Where a move by words stops is the kit's rule; it was not held against Monaco's word by word |
| Ctrl/Cmd+F, Enter and F3, Shift+Enter and Shift+F3, Escape | `actions.find`, the next and the previous match, closing the find widget | done as a find bar on the kit's search (`DiffEditor::open_find`, `find_step`, `close_find`; scene `find`, test `ctrl_f_finds_a_text_in_a_comparison`): over the text with the focus, its field starting with what is selected on one line or with the word at the cursor, the case ignored as Monaco's default, the match selected as one types, "1 of 3" or "No results", the buttons to go back, on and to close; F3 goes on after it is closed. It is not Monaco's widget: the kit's own search panel cannot be put here (`pub(super) struct SearchPanel`, `gpui-component-1.1.0/src/input/search.rs:70`, drawn only by its `Input`, which sets its own line numbers, `input.rs:650-656`), so the bar is drawn here. The switches for the case and for whole words are done: Alt+C and Alt+W (Ctrl+Cmd+C and W on a Mac) and the two buttons in the field, kept with each text as Monaco keeps them with the editor, the bar open or closed (`DiffEditor::toggle_find_switch`, scene `find-case`, test `the_switches_of_the_find_narrow_what_a_comparison_finds`). Open: the switch for regular expressions and find in selection (Alt+R, Alt+L), which wait on the kit, whose search matches letters only (an Aho-Corasick matcher, `gpui-base-1.1.0/src/input/editor/search.rs`); Ctrl+F3 and Ctrl+Shift+F3, Ctrl+H (which opens the same widget in Monaco), the marks of the matches in the overview ruler; lines folded away are not looked through; the first match is the first in view, not the first after the cursor |
| F7, Shift+F7 | the Accessible Diff Viewer at the next and the previous difference | done (`compare/diff_editor/review.rs`, `DiffEditor::review_step`, scene `review`, test `f7_opens_the_accessible_diff_viewer_of_a_comparison`): the list lies over both texts and shows one group of changes at a time (changes less than six lines apart, with three lines around them): the header `1/2: @@ -3,1 +3,1 @@`, then each line with its number in the original and in the changed text, the sign of a line put in or taken out on its tint, and the line in the editor's colors. It opens at the group the cursor is in or before; F7 goes to the next group and Shift+F7 to the one before, around the ends; Up and Down walk the lines (the cursor of the changed text goes along), Enter and Space show the line walked to in its text, Escape and the cross close it. The header has the lines of the changed text after "-" and the original's after "+", as Monaco exchanges them. Open: the sounds Monaco plays on a line put in or taken out; the ring of the line walked to is one pixel of `focusBorder`, where Chromium draws its own focus ring |
| Ctrl+G | Go to Line | done (`DiffEditor::open_goto_line`, scene `goto`, test `ctrl_g_goes_to_a_line_of_a_comparison`): the remote editor's quick input over the text with the keyboard, 62 % of its width; the line typed is highlighted in the middle of the view while one types (`12`, `12:5`, `-1`, `::40`), Enter puts the cursor there, Escape and leaving the field put the view back. The numbers are those of the whole text; a line that is folded away sends the cursor to the end of the last line shown before it, where Monaco's cursor lands |
| F1 | the command palette | open |
| Ctrl+D, Ctrl+K Ctrl+D, Ctrl+Shift+L, Ctrl+Shift+Up and Down, Shift+Alt+Up and Down, Shift+Alt+I, Alt with a click, a column selection | several cursors | open: the kit's editor keeps one selection |
| Ctrl+Shift+\\ | jump to the bracket | done (`DiffEditor::jump_to_bracket`, `compare/brackets.rs`, test `ctrl_shift_backslash_jumps_to_the_bracket_in_a_comparison`): from a bracket to the one it is paired with (of two the cursor stands between, the later one), from inside a pair to the bracket that closes it, else to the next bracket. The brackets are those of the syntax tree of the whole text, so none in a string or a comment, and pairs reach over what is folded away; a text without a grammar has every bracket, as Monaco's plain text |
| The folding keys (Ctrl+Shift+[ and ], Ctrl+K Ctrl+0 to 9 and friends) | nothing: a diff editor turns folding off in both of its texts (`diffEditorEditors.js:158`, `clonedOptions.folding = false`) | equal: nothing folds here either (`.folding(false)`) |
| Shift+Alt+Left and Right, Ctrl+K Ctrl+B, Ctrl+K Ctrl+I, Ctrl+M | grow and shrink the selection, the selection anchor, the hover, Tab moves the focus | open |
| Typing, Enter, Backspace, Delete, cutting, pasting | "Cannot edit in read-only editor" beside the cursor (`ReadOnlyMessageController`) | done (`DiffEditor::say_read_only`, scene `read-only`, test `typing_in_a_comparison_says_that_the_text_is_read_only`): the message stands above the cursor's row, its left edge at the cursor and its triangle under it, over whatever lies above the text; under the row where the window has no room above. It comes in 150 ms and goes in 100 when the cursor moves, Escape is pressed, the text loses the keyboard, or the pointer leaves the lines around it (three before the cursor's, three after the one it first moved on). Its letters are the kit's UI font at the page's size, where Monaco's are the system's |

## Pictures

Scene `panel` against `source-control.png` and `source-control-dark.png` (1420×570, 1x,
threshold 24). The scene draws the panel and the comparison; the top bar, the rail and the tab
strips of the reference are the shell's and count as differences in the whole picture, as does
the line the scene draws along the window's bottom edge (0.2 % of each region).

| Region | Light | Dark |
|---|---|---|
| Whole picture | 2.61 % | 2.42 % |
| Panel (`47,58,444,512`) | 1.39 % | 1.22 % |
| Comparison (`497,133,917,437`) | 1.96 % | 1.61 % |
| The two texts alone (`498,171,915,398`) | 1.29 % | 0.90 % |

What remains in the texts is glyph edges. The reference shows one state only, so the
comparison was also held against Monaco itself: monaco-editor 0.58.0 in headless Chromium
with upstream's options, fonts and themes, driven to the same states as the scenes (the same
texts, the pointer and the scroll offset where a scene has them), 915×399 for the Git
comparison and 1150×571 for the compare dialog.

| Scene (`MUXUS_SCENE`) | State | Against Monaco |
|---|---|---|
| `panel` | side by side | 2.18 % light, 1.20 % dark |
| `inline` | one column | 1.37 % |
| `mixed`, `mixed-inline` | lines only one side has | 0.51 %, 0.33 % |
| `hunks`, `hunks-inline` | lines put in between changed lines, lines taken out, a line that differs in the white space at its end only | 2.25 % light, 1.18 % dark; 1.41 % |
| `long`, `scrolled` | long lines, scrolled sideways with a selection | 1.70 %, 1.48 % |
| `long` with the pointer over the text | the sliders | 1.04 % light, 0.56 % dark |
| `folds`, `folds-inline` | folded stretches | 6.87 % light, 6.29 % dark; 5.38 % |
| compare dialog: `side`, `inline`, `mixed`, `hunks`, `hunks-inline` | | 2.60 % light, 2.28 % dark; 1.75 %; 0.76 %; 3.02 %; 2.47 % |
| compare dialog: `long`, `long-inline` | lines that go on in the next row | 5.64 %, 4.05 % |
| compare dialog: `folds`, `tall`, `tall-scrolled` with the pointer over the text | folded stretches, the overview ruler, the sliders | 4.97 %, 12.28 %, 15.10 % light and 14.51 % dark |

Under 3 % the difference is glyph edges. The scenes with folded stretches differ by the
height of their rows (deviation 8: what stands under such a row is 5 or 6 px higher, which
counts every line of text below it), the compare dialog's long lines by the indent of the
continued rows. The scenes `states`, `clean`, `off`, `empty` and `pane` have no upstream
picture and were checked by eye, `states` in both themes.
