# Parity: sftp (file browser, SFTP window, remote editor)

Feature folder: `crates/muxus-app/src/features/sftp/` (`pub mod sftp` in
`features/mod.rs`). Every file operation goes through `muxus_session::Backend`
(`sftp_list`, `sftp_download`, `sftp_drag_download`, `sftp_read_file`,
`sftp_save_file`, `sftp_upload`, `sftp_upload_drop`, `sftp_mkdir`,
`sftp_rename`, `sftp_delete`, `sftp_home`, `hold_sftp_window`,
`read_local_file`, `save_local_file`).

```bash
hack/cargo-gate.sh test -p muxus-app --lib --tests -- sftp::    # 395 tests
hack/cargo-gate.sh test -p muxus-app --lib --tests -- ui_sftp   # the panel on a live SFTP server
hack/cargo-gate.sh test -p muxus-ssh -p muxus-session --lib --tests
hack/cargo-gate.sh build -p muxus-app --example scenes
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=sidebar out.png -- target/debug/examples/scenes sftp
```

The example starts the in-process SSH/SFTP server of `muxus_ssh::testing`
with web-01's `/home/deploy` from `hack/demo-env.mjs` (entries dated
2026-07-25 20:17), a sandboxed `Backend`, signs in and shows a scene:
`MUXUS_SCENE=sidebar` (the sidebar's panel, `sftp.png`), `sides` (two servers
side by side filling the window, `sftp-sides.png`), `local` (this computer's
files, a scratch home), `preview` (a file shown as itself or the page that
stands in for it: `MUXUS_PREVIEW=picture|font|pdf|binary`), `window`,
`remote-editor`, `sftp` (0.15's panel beside a terminal, kept for the SFTP
window's layout). `MUXUS_SFTP_VIEW=details|tree|icons|large-icons`,
`MUXUS_SFTP_SELECT=a,b`, `MUXUS_SFTP_SECOND=1`, `MUXUS_THEME=dark`.

The state after the port of 0.18 is in [0.18](#018) below; the tables before
it are 0.15's, with the rows 0.18 changed brought up to date.


## Logic (UI-free, tested)

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| File and folder icon resolver | client/src/file-icon-resolver.ts | done | `icons.rs`; test file ported plus pattern edge cases |
| Size, speed, mtime formatting, parent path | components/TransferProgress.tsx, SftpPanel.tsx | done | `format.rs`; JS `toFixed` rounding |
| Column sort (name, size, modified; folders first, ties by name; a click reverses, another column starts A to Z or largest and newest) | client/src/sftp-sort.ts | done | `sort.rs`; sftp-sort.test.ts ported; names in `localeCompare` order |
| Rows on show (hidden files, name filter) and the empty-listing label | client/src/sftp-panel-state.ts | done | `placement.rs` (`visible_sftp_entries`, `empty_sftp_listing_label`); test file ported |
| Browser placement (a panel of the sidebar: shown, show, toggle; whose files a tab shows; why there are none) | client/src/file-browser.ts | done | `placement.rs` on a `FileBrowserPlacement` the window reads and writes back; file-browser.test.ts ported. 0.15's pane beside the terminal and *Move* are gone |
| Panel width, initial path | sftp-panel-width.ts, sftp-panel-state.ts | done | both test files ported |
| Transfer progress state and labels | transfer-progress.ts, TransferProgress.tsx | done | `transfer.rs` |
| Why a transfer stopped (Cancel, a lost connection, the closing browser, a failure) | transfer-progress.ts (`TRANSFER_CANCELLED`, `CONNECTION_LOST`, `reportStoppedTransfer`), state/tabs.ts (`tabLostConnection`) | done | `transfer.rs`: `TransferStop` carries the reason an `AbortSignal` does, `stopped_transfer` says what to show; transfer-progress.test.ts ported. `state::tabs::tab_lost_connection` with its test |
| Continuing interrupted downloads (what a download received, by remote path, 256 MiB in all, newest kept; dropped by Cancel) | sftp-download.ts (`downloadResume`), api/transfers.ts (`downloadBlobWithProgress`) | done | `download.rs`: `InterruptedDownloads` in `SftpServices` (the window's memory, as in the client), `DownloadResume`, `download_with_progress`; the cases of sftp-download.test.ts and transfers.test.ts ported. The bytes are kept when the download's task is dropped too, as when its browser closes |
| Folder downloads (the walk, 10,000 entries and 10 GiB limits, the question with totals, skipped links, special files and names, numbered folders, one progress for the job, Cancel keeping what was saved, summaries) | sftp-download.ts (`downloadFromRemote`, `downloadSummary`) | done | `download.rs` over a `DownloadDeps` trait; sftp-download.test.ts ported against real folders. See "Known differences" for refused names and browsers without a folder picker |
| Terminal uploads (one per connection, phases, cancel, settle, browser count) | terminal-upload.ts, state/sftp-uploads.ts | done | `terminal_upload.rs` + `services::SftpUploads`; the "uploads started from a terminal" cases of sftp-upload.test.ts ported (the upload itself is muxus-ssh's, tested there) |
| Local copy sync (ask, auto-upload box, conflict, connection gone, cancel, fold saves) | local-copy-sync.ts, state/local-copies.ts | done | `local_copies.rs`; all of local-copy-sync.test.ts ported |
| Local open: chooser per platform | client/src/local-open.ts, electron/src/main.ts (`choose-program`) | done | Windows system chooser, the Linux program list, the macOS program picker (`chooseLocalProgram`: the native file picker, then `open -a <app> <file>`). On Linux, Browse… takes a `.desktop` file as well as an executable, with the Electron messages for one that cannot be read or describes no program (`check_picked_program`, tested); picked executables start in the home folder with the launch environment. The macOS branch is runtime `cfg!` code that builds and is type-checked on Linux but has not run on a Mac; GPUI's picker cannot start in `/Applications` or filter to `.app` bundles as Electron's dialog does |
| Local copies on disk (safe names, private folders, purge, launch env, opener, change detection) | electron/src/local-open.ts | done | `local_open.rs`; electron local-open.test.ts ported (names, copies, private root, purge, env, opener, signature, save detection). Saves are found by polling size/mtime every 700 ms, then hashing |
| Linux "Open with" catalog (desktop entries, Exec field codes, globs2, subclasses/aliases, mimeapps.list ranking, program icons) | electron/src/linux-applications.ts | done | `linux_apps.rs`; tests for entries, Exec, file types, ranking, the catalog and icon themes ported. Icons: `index.theme` program folders closest to 48px (`parse_icon_theme_index`), the desktop's theme (kdeglobals, `gsettings`, GTK 3 `settings.ini`), what it inherits, then hicolor/Adwaita/breeze, user icons first, pixmaps last; PNG or SVG drawn at 24px in the dialog (SVGs past 256 KiB left out, as `programIconDataUrl` does) |
| Language detection, Monaco labels | editor/language-detection.ts | done | `editor/language.rs`; test file ported. Tree-sitter grammar per Monaco id |
| Remote editor registry | editor/remote-editor-registry.ts | done | `editor/registry.rs`; test file ported, with the 0.18 additions: the unsaved files of a window or of every window (`unsaved_files`, `has_unsaved_files`, `on_unsaved_files_changed`), `save_all_unsaved_files`, and the questions before tabs, a window or the app close (`confirm_discard_remote_editors`, `confirm_discard_all_remote_editors`) |
| Editor tabs of a session: the temporary tab, keeping it, a line and column to open at | client/src/state/editor-tabs.ts | done | `editor/tabs.rs` (`EditorTabs`, `EditorPosition`); editor-tabs.test.ts ported |
| Reading a file ahead of its tab (started when the mouse button goes down, used once, 5 MiB at most) | client/src/editor/editor-files.ts | done | `editor/files.rs` (`read_editor_file_ahead`, `read_editor_file`); editor-files.test.ts ported |
| Indentation guessed from the text | Monaco `detectIndentation` (`indentationGuesser.ts`) | done | `editor/indentation.rs` (tested), once when a file is first read: the status bar names it, Tab writes it, formatting keeps it |
| Terminal drop intent and path quoting | terminal/file-drop.ts, terminal/drop-paths.ts | done | rules are `muxus-term`'s (tested there); `terminal_drop.rs` adds the native intent (Shift from the window's modifiers) |
| Confirm and prompt dialogs | components/DialogHost.tsx, state/dialogs.ts | done | `dialogs.rs`: per-view `DialogQueue` and a window `DialogHost`; prompt rules tested |

## Views

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| File browser panel (header, toolbar, path field, actions, table, empty state, error, spinner, follow box, context menu with Compare with… (v0.15), rename/new folder/delete, upload picker, drop-in upload with overlay, download with progress and cancel, resize grip) | components/SftpPanel.tsx | done | `panel.rs`. Download asks where to save after the transfer (Electron's download dialog). Following the terminal's folder is idempotent: the shell syncs it on every render, which used to cancel the listing in flight and leave the old rows (`tests/it/ui_sftp.rs`). Without a file chooser portal, saves fall back to a free path in Downloads and pickers say so (`util/file_dialog.rs`) |
| Sortable column headers (arrow on the sorted column, a faint one on hover showing where a click starts) | SftpPanel.tsx (`TableSortLabel`) | done | `muxus_ui::widgets::table::TableSortLabel` with the panel's 14px arrow, before the label in the right-aligned Size column; the sort is the panel's state, kept across refreshes and folders |
| Name filter and the hidden-files button (Esc and a folder change clear the filter; hidden rows leave the selection and close their menu; the filter gets a row of its own in a narrow panel; the drag hint needs 480px) | SftpPanel.tsx, state/prefs.ts (`showHiddenFiles`) | done | `showHiddenFiles` is in `muxus-store` (default on, migration and backup with their tests) and shared by every file browser through `SettingsPrefs`. Actions in the client's order: New folder, Upload, Download, Open in editor |
| Downloading folders from the toolbar, the row menu and a selection ("Download 3 selected items") | SftpPanel.tsx (`downloadFiles`) | done | one file still asks where to save it; anything else asks for a folder once |
| Stopped transfers: Cancel says cancelled, a lost connection says so (*Upload stopped: connection lost*), a closing browser says nothing | SftpPanel.tsx, layout/AppShell.tsx, layout/Sidebar.tsx (`tabId`) | done | the shell and the docked browser tell the panel of the lost connection before it goes with its session (`SftpPanel::connection_lost`) |
| Drag out to download | SftpPanel.tsx (`DownloadURL`) | done | the file is fetched by its drag ticket when the drag starts and offered to the desktop as a file when the pointer leaves the window, finished or not: the download goes to a hidden `.<name>.part` beside the copy and takes the copy's name once complete (`create_pending_local_copy`, tested), so a drop made before then finds no file instead of half of one (Chromium's `DownloadURL` let the target wait for the download; GPUI hands the desktop a path). A ticket lasts as long as its connection, one per remote file across listings, all dropped when the connection closes, a system OpenSSH login as well as a built-in connection (6f67638; `muxus-ssh` `SftpService`, the sftp-upload tests ported) |
| Selecting several files (click, Ctrl/Cmd-click, Shift-click run from the anchor, Ctrl/Cmd+A, Esc, click below the rows, Delete / Cmd+Backspace), "N selected" caption, row menu acting on the selection (Compare with… only for a single file), bulk download into one folder with numbered names, one confirmation for a bulk delete | sftp-selection.ts, sftp-download.ts, SftpPanel.tsx (98411a3) | done | `selection.rs`, `download.rs` (both test files ported), `panel.rs`; the folder is picked with the desktop's folder chooser, files are written with `create_new` so nothing is replaced. `tests/it/ui_sftp.rs` drives the selection, the sort, the filter, a folder download and a download that continues on the next connection |
| Listing cache and refresh | api/queries.ts `useSftpList` | done | `services::SftpListings`: 15 s stale time, one retry, refresh per connection |
| File type icons | components/FileTypeIcon.tsx | done | Inter 800 stands in for the folder labels' 850 |
| Transfer progress bar | components/TransferProgress.tsx | done | indeterminate bar animated |
| The sidebar's file browser | layout/Sidebar.tsx (`SidebarFileBrowser`) | done | `docked.rs`: `DockedFileBrowser` (held session, one pane per connection, each tab's folder and tree kept, this computer's files for a local session, the page that says why there are none) |
| SFTP window | layout/SftpWindow.tsx | done | `window.rs`: lease held while open, files open beside the browser, Ctrl/Cmd+W closes the file in front, then the window. Client decorations with the window controls (`app_window_options`, as every window); without them GNOME on Wayland drew no frame and the window could not be closed |
| Open with dialog | components/OpenWithDialog.tsx | done | `open_with.rs`: search, Recommended/Other subheaders, arrows, Enter, double-click, Browse… |
| Remote editor workspace (strip with terminal entry, dirty dot, middle-click close, header, reload/download/save/save all, conflict alert, error and retry, loading) | components/RemoteEditorWorkspace.tsx | done | `editor/workspace.rs` |
| Temporary tab (0.18): a file that is only looked at has a slanted name and gives its tab to the next one; typing, a double click or saving keeps it | RemoteEditorWorkspace.tsx, state/editor-tabs.ts | done | `RemoteEditorOptions::preview_path`, `RemoteEditorEvent::Keep` (`tests/it/ui_editor.rs`). The client ships Inter without an italic face and Chromium slants the upright one; here a slanted face of every Inter weight is bundled (`assets/fonts/Inter-*-Italic.ttf`, made from the upright faces by `hack/build_fonts.py` with Chromium's slant, under Inter's own licence) and `Label::italic` draws it (`crates/muxus-ui/tests/it/fonts.rs`) |
| A file opens at a line and column (terminal file links) | RemoteEditorWorkspace.tsx (`revealPosition`) | done | `RemoteEditorOptions::position`, `RemoteEditorWorkspace::reveal`: once per link, after the file is read, the line in the middle; a line past the end is the last one |
| Closing an edited file asks Save / Don't Save / Cancel; a file stays open when saving fails or more was typed while it was written | RemoteEditorWorkspace.tsx (`saveBeforeClosing`) | done | `request_close`, the question of `sftp/dialogs.rs` (`choose_unsaved_file`), `tests/it/ui_editor.rs` |
| Closing or reloading a window, quitting and Restart to update ask about unsaved files | editor/remote-editor-registry.ts, electron main | partial | the query and the save-all / discard actions are `editor/registry.rs`; tabs and panes ask through `AppShell::closing_context`. The window-close and quit hooks are the shell's and the desktop's |
| The editor of a local session edits local files | RemoteEditorWorkspace.tsx | done | `EditorSource::Local` |
| Tabs that host a view of another feature (source control diffs, previews) | RemoteEditorWorkspace.tsx (`scm-diff:` paths) | done | `editor/foreign.rs`: `register_foreign_tab_kind`, `ForeignTabHost` (close, open a file, show as text, reload); such a tab is never read as a file and never unsaved |
| Editor and status bar in the window theme's colors | client/src/editor/monaco-setup.ts (`defineTheme`), `--monaco-status-*` | done | `MonacoColors::for_theme`, `code_editor_style_for`; the status bar in sidebar / secondary text / divider, its selects as wide as Chromium's native ones |
| Nokia SR OS and SR Linux configs | client/src/editor/sr-language/, components/sr-language/ | partial | see [sr-language.md](sr-language.md): suggestions, snippets, problems, folds, hover, Go to Symbol and Go to path are done there; what is left is the settings' side and two things of Monaco's suggestions |
| Editor (Monaco) | components/MonacoTextEditor.tsx | done | gpui-component code editor with tree-sitter and Monaco's `vs`/`vs-dark` token and editor colors; Ctrl/Cmd+S, Ctrl/Cmd+K S, Ctrl/Cmd+W, Ctrl/Cmd+PageDown/PageUp, Alt+Z, Ctrl/Cmd+G, Ctrl/Cmd+Shift+O, Ctrl+Space, Shift+Alt+F, F8/Shift+F8 (and with Alt), Escape for the problem widget; status bar (position opening Go to Line, selection, problem count, Wrap, `{ }`, indentation, EOL, UTF-8, language pickers). Bracket pair colors per kind (Monaco's three) and fold chevrons on hover. The open file takes the keyboard when it comes to the front, not on every sync (`tests/it/ui_editor.rs`). The language features below are `editor/features.rs`. The caret is the kit's: 1px wide since gpui-kit 0.9 (Monaco's `line` cursor is 2px) and blinking on and off (Monaco's `cursorBlinking: 'smooth'` fades); the kit offers neither a caret width nor a fade. The indent guide of the block that holds the cursor is drawn stronger (Monaco's `highlightActiveIndentation`) since gpui-kit 1.1, in the kit's color for it, the line number color at 60% (Monaco's `vs` has `#939393`, `vs-dark` `#707070`); the kit takes no color for it |
| Current-line box and overview ruler | Monaco `renderLineHighlight: 'all'`, `currentLineHighlight.ts`, `decorationsOverviewRuler.ts` | done | `editor/overlays.rs`: the 2px `editor.lineHighlightBorder` box around gutter and text (the text part only without a selection), ending where Monaco keeps the minimap's room (its `fit` width formula, tested against the reference's 86px); the ruler's half-pixel border, two lanes (occurrences left, problems right), six-pixel minimum marks merged per color, the cursor at 70%; lines mapped by the scroll height as Monaco maps them. Drawn from the caret of the same frame, under the text (the gutter part over the opaque gutter). With soft wrap the ruler maps model lines, not wrapped rows |
| Minimap | Monaco `minimap: { autohide: 'mouseover', renderCharacters: false, showSlider: 'mouseover', size: 'fit', maxColumn: 90 }` (right, scale 1), `minimap.ts` | done | `editor/minimap.rs` (tested): `_computeMinimapLayout` (`fit`, turning `fill` when the lines do not fit, sampling one line per device row past that), the lines as blocks in their tokens' colors (the highlighter's own runs, read through `HighlighterProbe`) drawn into an image once per change, the problem, occurrence and selection decorations, the slider (`minimapSlider.*` colors) where `MinimapLayout.create` puts it. Hidden until the pointer is over it, then faded in over 0.5s with the slider; a press anywhere moves the slider's middle there and drags it, as Monaco does for `fit`. The text area ends where it starts (the editor's right padding). With word wrap on, it maps model lines, not wrapped rows; the horizontal-scroll shadow on its left edge is not drawn |
| Occurrence and selection highlights | Monaco `occurrencesHighlight: 'singleFile'`, `selectionHighlight` | done | `editor/occurrences.rs` (tested): the word at the cursor under Monaco's default word definition, every whole-word case-sensitive occurrence (`editor.wordHighlightTextBackground`), and other occurrences of a one-line selection ignoring case (`editor.selectionHighlightBackground`); both marked in the ruler. Languages with a symbol highlighter in Monaco (TypeScript, CSS, HTML) get the textual one here. Documents past 4 MiB are not searched |
| Link detection | Monaco `links: true`, `linkComputer.ts` | done | `editor/links.rs` (Monaco's state machine ported with its tests' cases): `http(s)://` and `file://` links underlined in the text's color; Ctrl/Cmd+hover shows `editorLink.activeForeground` and a click opens the link with the desktop (the editor's go-to-definition gesture). Monaco's "Follow link (ctrl + click)" hover is not shown |
| Go to Line | Monaco `gotoLineQuickAccess.ts` | done | `editor/goto_line.rs` (tested): `line`, `line:col` / `,` / `#`, negative numbers from the end, `::offset`; Monaco's messages; the line previewed in the middle of the view with `editor.rangeHighlightBackground`; Enter goes there, Escape or leaving the field puts the view back. Drawn as Monaco's quick input (0.62 of the editor, at most 600px), which turns into Go to Symbol when its text starts with `@` and back with `:`; the previewed line is marked in the overview ruler too |
| Format Document | Monaco `editor.action.formatDocument` | partial | `editor/formatting.rs`, with the file's tab size, spaces or tabs and line ending, as one undo step. JSON: `jsonc-parser`'s formatter (`editor/json.rs`). CSS, SCSS and Less: js-beautify's CSS beautifier as `vscode-css-languageservice` runs it, with its Monaco options (`editor/css_format.rs`, `editor/beautify.rs`; 36 cases checked against the bundled js-beautify under Node). Not ported: HTML (js-beautify's HTML beautifier with 120-column wrapping, `<style>` through the CSS beautifier and `<script>` left alone; about 1,700 lines of tokenizer and beautifier; `markup_fmt` formats Prettier-style, so it would not give Monaco's result) and JavaScript/TypeScript (TypeScript's own formatter, which only re-indents and re-spaces, needs TypeScript's parser; the one pure-Rust candidate, `dprint-plugin-typescript`, adds about 110 crates with swc, 5.4 MB to a release binary and 48 s to a clean debug build, and reflows code Prettier-style, changing quotes and semicolons). Those files are left as they are, as every other language is in Monaco |
| Problem markers | Monaco markers from its language workers | partial | Squiggles in `editorError`/`editorWarning`/`editorInfo` colors and a hint's three dots (`editorHint.foreground`; no mark, no count, no stop for F8), the hover as Monaco draws it (`editor/hover.rs`: each problem with its `source(code)`, then what a language server says), overview ruler and minimap marks, the status bar's ⓧ/△ count. JSON: `vscode-json-languageservice`'s syntax errors with Monaco's settings (trailing commas and comments are errors, duplicate keys warnings) and its codes (`editor/json.rs`, `editor/markers.rs`, tested). Other languages: the syntax errors of the tree-sitter parse the editor highlights with (`editor/syntax_problems.rs`, tested): a token the parser inserted is "expected", tokens it skipped are unexpected, an unclosed string is unterminated, worded as TypeScript's diagnostics (JavaScript, TypeScript and the other checked grammars) or the CSS service's (CSS). Not checked: SCSS and Less (shown with the CSS grammar), HTML (browsers accept what does not parse, and Monaco reports nothing), the SQL dialects, C and C++ (macros), Markdown. Not ported: TypeScript's semantic diagnostics and the CSS lint warnings (they need the TypeScript checker and the CSS property data) |
| Marker navigation widget | Monaco `editor.action.marker.next`/`prev`, `nextInFiles`/`prevInFiles` (F8, Shift+F8, Alt+F8, Shift+Alt+F8), `gotoErrorWidget.ts` | done | `editor/markers.rs` (`MarkerList`'s order and steps, tested), `editor/problem_widget.rs`: the peek view under the problem's line with its arrow, the frame and header in the severity's color, the file name and `N of M problems`, next/previous/close buttons, the message with its faded `source(code)`, stale (italic) when the text changed under it; the cursor goes to the problem and the view centers it when it was out of sight; Escape closes it (`tests/it/ui_editor.rs`). The editor has no view zones, so the widget lies over the lines below the problem instead of pushing them down; F8 walks the file in front only (the standalone editor cannot open another file either) |
| General Text tokenizer | client/src/editor/monaco-setup.ts | done | `editor/general_text.rs` (tested): the Monarch rules matched as Monarch does (against the rest of the line, `^` rules at its start), Monaco's token colors (`muxus_ui::syntax::monarch_color`), bracket colors in every token that is not a string, comment or regular expression, indentation folds as Monaco computes them (`indentation_folds`: `computeRanges` of `indentRangeProvider.ts`, the blank lines before the next block included); lines retokenized where an edit touched them |
| Folded lines | Monaco `folding.ts`, `foldingDecorations.ts` | done | a folded line has `editor.foldBackground` and ends in `⋯`; the folds of a language server (an SR config) are kept in place through edits until it answers anew (`HighlighterProbe::set_folds`) |
| Sticky scroll | Monaco `stickyScroll` (on by default, 5 lines) | done | `editor/sticky.rs` (tested against vectors from Monaco's code), `workspace/structure.rs`: the lines that open the blocks around the top of the view stay there, from a language server's outline where there is one (SR configs), else from what folds. A click goes to the line. Not ported: its context menu, Ctrl+click and the commands that move the keyboard into it (no key is bound to them) |
| Go to Symbol in Editor (Ctrl/Cmd+Shift+O) | Monaco `gotoSymbolQuickAccess.ts` | done | `editor/outline.rs`, `symbol_picks.rs`, `fuzzy.rs`, `workspace/symbols.rs`; for files with an outline, which are the SR configs (Monaco's own outlines of JSON, CSS, HTML and TypeScript come from its language workers, which are not ported); elsewhere the keys do nothing |
| Suggestions and snippets | Monaco `contrib/suggest`, `contrib/snippet`; MonacoTextEditor.tsx (`quickSuggestions`, `suggest`, `tabCompletion: 'on'`, `acceptSuggestionOnEnter: 'smart'`) | partial | `editor/suggest.rs`, `editor/snippet.rs` (Monaco's completion model and snippets, tested against vectors from its code), `workspace/suggesting.rs` (its suggest model, controller, widget and snippet controller), fed by a language server: the SR configs, see [sr-language.md](sr-language.md). The code editor's own completion menu is not used: the base editor holds its state and draws no list. Not done: Monaco's word-based suggestions (`wordBasedSuggestions: 'matchingDocuments'`), which are all that a file without a language server gets upstream, and the suggestions of its JSON, CSS, HTML and TypeScript workers. Not possible: the preview of the suggestion in the text (`suggest.preview`), see sr-language.md for the lines of the code editor |
| Terminal file drop overlay and handler | components/TerminalFileDrop.tsx | done | `terminal_drop.rs`; needs hooking into the terminal view |
| Transfers whose browser is not on screen | components/BackgroundTransferProgress.tsx | done | `background_transfers.rs` (0.15's corner bar for terminal uploads is gone: they are transfers like the others) |

## 0.18

Upstream v0.18.0. `partial` rows say what is missing; `window` in a note means the
piece is built and tested here and still has to be mounted by the window (see
[What the window still has to do](#what-the-window-still-has-to-do)).

### Backend and transfers

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| This computer's files as a connection (`local`): list, read, write, rename, delete, home | shared/src/local-files.ts, server routes | done | `muxus-ssh/src/sftp/local.rs`, `muxus-session/src/routes/local_files.rs`; shared local-files.test.ts and the routes of local-file-browser.test.ts ported |
| A listed link says what it leads to | shared `SftpEntry.target` | done | `muxus-core` |
| Large downloads go to disk as they arrive; where to save is asked before the first byte | api/transfers.ts (`downloadToStreamWithProgress`, `downloadSingleFile`), electron/src/download-file.ts | done | `download.rs` (`DownloadSink`), `download_file.rs` (`PickedDownload`, `PickedSink`); download-file.test.ts ported |
| A replaced file stays until the new one is complete | electron/src/download-file.ts | done | a `.part` beside the target takes its name at the end; what a stopped download left is swept by `Partials::shared().remove_all()` (window: at quit) |
| Small files three at a time, folders listed ahead, deleting a few at a time | server/src/sftp (upload, delete, list) | done | `muxus-ssh/src/sftp/transfer_queue.rs`, `upload.rs`, `delete.rs`; measured below |
| Uploading a file that exists asks whether to replace it (and for every file) | sftp-upload.ts | done | *Replace the existing file?* |
| Copies between two connections pass through this computer | sftp-copy.ts, the copy route | done | `copy.rs`, `Backend::sftp_copy` with progress and Cancel; sftp-copy.test.ts ported |
| Transfers belong to the window: they go on when their tab or browser is gone, with progress and Cancel at the bottom left | state/file-transfers.ts, components/BackgroundTransferProgress.tsx | done | `file_transfers.rs`, `background_transfers.rs`; file-transfers.test.ts ported. window: mounted for now inside the terminal box by `ui/sftp.rs` |
| Copy path | components/files (`copyPaths`) | done | `file_targets.rs`; file-targets.test.ts ported |
| A remote file opened with a program goes into its copy as it arrives | client/src/local-open.ts (`openDownloadedFile`) | done | `local_open::LocalCopySink`; a preview on screen opens from the bytes that are here |
| Open with, the fixes of 0.16.4 (copies marked as downloaded, a name a shell acts on stays one argument) | electron/src/local-open.ts | done | `local_open.rs` |

### The file pane

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Local sessions: the browser of a local terminal shows this computer's files and follows the shell's folder | file-browser.ts (`fileBrowserConnection`), layout/Sidebar.tsx | done | the folder of PowerShell, tmux and WSL shells is what the terminal packages report as the tab's `terminal_cwd`; that of a shell in a WSL distribution is kept as its Windows path (`\\wsl.localhost\<name>\…`, `hosts::wsl::followed_cwd`), which cannot be run here |
| Two sides: *Show other files beside*, the picker, pane titles, the status page, the copy arrows, dragging from one side to the other, stacking under 640px | SftpPanel.tsx, components/files/FilePaneTitle.tsx, FileSideStatus.tsx, FileSidePicker.tsx, state/file-side.ts, file-side-sources.ts, files-drag.ts | done | `panel/sides.rs`, `file_side.rs` (file-side.test.ts ported): this computer, the same server in another folder, the open sessions and the saved hosts. A saved host picked under *Show beside* is connected for the side alone, its sign-in questions (password, passphrase, host key, one-time code) are asked in the window the side is in, and *Reconnect* on the status page tries again. The second side belongs to its window (`SftpServices` no longer carries one for all windows) |
| Views: Details, Tree, Icons, Large icons with thumbnails of pictures; the view and sort menu | sftp-view.ts, components/files/FileListing.tsx, FileViewMenu.tsx, sftp-thumbnails.ts | done | `view.rs`, `panel/listing.rs`, `thumbnails.rs`; the three test files ported. The thumbnail of an AVIF picture comes from `avif.rs` (the one that stands still, of a file whose pictures follow one another) |
| One click opens, or a double click by a setting | sftp-view.ts (`fileOpenGesture`) | done | the setting is read through `browser_prefs.rs` (keys `fileBrowserView`, `fileBrowserOpenGesture`, `fileBrowserLocalSide` of `prefs.extra` until the store has typed fields); its row in the settings is the settings package's |
| Keyboard: arrows (Left and Right open and close a folder of the tree), Home/End, Page Up/Down, Enter, Backspace for the folder above, F2, typing a name's start, Ctrl/Cmd+A, Esc, Delete | components/files/FileListing.tsx | done | `view.rs` (`moved_cursor`, `type_ahead_index`), `panel/listing.rs`, `selection.rs`; sftp-selection.test.ts ported |
| The row menu of 0.18 | components/files/FilePane.tsx | done | |
| Each tab remembers its folder and its tree | state/tabs.ts (`sftpPlace`) | done | kept by `DockedFileBrowser` per tab (tabs have no `sftp_place` field yet) |
| Typing a folder over the old one (a click selects it all, Esc puts it back) | components/files/FilePane.tsx (`useSelectOnFocus`) | done | |
| A panel of the sidebar only, with the 0.18 header | file-browser.ts, layout/Sidebar.tsx, SftpPanel.tsx (`PanelHeader`) | done | the sheet theme and 30px fields in the sidebar |
| *Fill the window* and Esc | layout/Sidebar.tsx (`fullView`) | partial | the browser's part is done (`SftpPanelEvent::FullChanged`, `DockedFileBrowser::set_full`). window: drawn for now as a sheet over the window from `ui/sftp.rs`; the 0.18 sidebar's `fullView` replaces it |
| The file browser as a tool pane in a tab | components/ToolPane.tsx | partial | `tool_pane.rs`: `files_tool_pane` builds the browser (no title row of its own, `SftpPanel::header_actions` for the pane's heading). window: the tool tab, its notices (*Connecting…*, *This host offers no SFTP*) and keeping `place_now()` are not there |
| Rename selects the name without its extension | components/files/file-targets.ts (`renamedPart`) | done | the prompt opens with `file_targets::renamed_part` selected (`PromptOptions::initial_selection`): a folder's whole name, a file's name up to its last dot, a dot file whole (`panel/tests.rs`) |
| Files dropped from the desktop onto a folder row go into that folder | files-drag.ts | done | the row under the pointer is marked and named in the hint while the files are over it, and takes them; anywhere else they go into the folder on show (`panel/listing.rs`, `panel/tests.rs`) |

### Previews and opening

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Which files are shown as themselves, what is said of one that is not | client/src/file-preview.ts | done | `file_preview.rs`; file-preview.test.ts ported |
| Pictures: fitted, enlarged or filling by a click, squares behind what is transparent, size in the header | components/FilePreview.tsx (`ImageViewer`) | done | `preview_page.rs`, `picture.rs`. A GIF, APNG or WebP that moves moves (a time below 11 ms between two pictures is a tenth of a second, as in the engine); a picture that fills the room shows its pixels as blocks (`imageRendering: pixelated`, made on the processor since the renderer only smooths); an SVG has the size it says it has, squares behind it, and is drawn anew at every size; a `.cur` file is read as the icon file it is; the picture's `title` (*Click to enlarge*, *Click to fit*) is a tooltip. Compared with the client (a PNG with a hole and an SVG, fitted and filling): 0.00% fitted, 0.4% filling (the tooltip). **The pointer is a hand, not the zoom-in and zoom-out cursors**: GPUI's `CursorStyle` (gpui 0.3.0 `platform.rs`) has no such members and no way to set a cursor of one's own. A picture that moves and holds more than 256 MiB of pixels stops where they are reached; a picture that moves plays on without end where its file asks for a number of rounds. An AVIF picture (`avif.rs`) is read as the engine reads it, see *Pictures* below |
| Fonts: the letters and the line at five sizes | components/FilePreview.tsx (`FontViewer`) | done | TTF and OTF in the file's own family, weight and slant. A WOFF or WOFF2 file is unpacked into the font it wraps (`wuff` 0.2.10, pure Rust) and shown the same way; one that does not unpack gets the page below, as a font Chromium cannot load does upstream. A line too long for the page goes on below, broken where the engine breaks it (between words, inside one only where it is too long alone), the size beside it on the baseline of its first line; a sign the file has none for is written in Chromium's standard font (Times New Roman, or what the system has in its place: Liberation Serif, Tinos, Nimbus Roman, DejaVu Serif), since GPUI asks no fallback of the caller's for a sign below 128 (`gpui_renderer_wgpu` 0.3.0 `cosmic_text_system.rs`, `pick_covering_slot`) |
| PDF | components/FilePreview.tsx (`PdfViewer`: a frame with Chromium's own reader) | done | The reader is rebuilt as Electron 45.8.2 shows it. `pdf.rs`: the document through `hayro` 0.10.0 (pure Rust), Chromium's page layout (single and two-up, insets, the 4px between pages), fitting, the zoom steps, the device pixels a page and its shadow land on, the words of *Document properties*; tested. `pdf_view/`: the toolbar (sidebar, title, page number, zoom, fit, rotate, download, the menu), the thumbnails, the pages in a room that scrolls, the keys and Ctrl+wheel, *Two page view*, *Show annotations*, *Document properties*, the password dialog and the dialog for a file that is no PDF (`tests/it/ui_pdf_reader.rs`, `ui_previews.rs`). Sizes, colors, the icons and the Roboto font are the reader's own. What differs is under [The PDF reader](#the-pdf-reader) |
| Sound | components/FilePreview.tsx (`AudioViewer`) | done | The file's icon, its name and Chromium's media controls as Electron 45.8.2 draws them, light and dark: play and pause, the time, the timeline, mute with the volume that opens beside it, the menu with *Download* and *Playback speed* and its list, the keys and the focus rings (`sound/controls.rs`, `sound_view/`; `tests/it/ui_audio_player.rs`). It plays: `symphonia` 0.6.1 reads MP3, WAV, FLAC, Ogg Vorbis, AAC-LC in M4A and ADTS, and WebM, `symphonia-opus` 0.1.3 Opus (`sound/decode.rs`); the speed keeps the pitch (`sound/stretch.rs`); the sound goes to the PulseAudio or PipeWire server on Linux (`pulseaudio` 0.3.2, `sound/pulse.rs`) and to the system's device on Windows and macOS (`cpal` 0.18.2, `sound/device.rs`); with no server or device it plays silently against a clock, as Chromium does. What differs is under [The sound player](#the-sound-player) |
| Video | components/FilePreview.tsx (`VideoViewer`) | done | The picture at its own size, or as large as fits, in the middle of a black room under Chromium's video controls as Electron 45.8.2 draws them (`video.rs`, `video_view.rs`, the film's look of `sound_view`): the row of buttons over the timeline on the shade at the picture's foot, in the engine's two sizes (the large one from a width of 1441), gone two and a half seconds after the pointer last moved while the film plays and back with it; the menu with *Download*, *Playback speed* and *Picture in picture*; the whole screen by its button, a double click and Esc; a small window of the film's own (`video_pip.rs`). MP4, M4V and MOV with H.264 or AV1 and WebM with VP8, VP9 or AV1 are decoded in Rust; a film in HEVC plays its sound alone, as it does in the client. The header says the size of the pictures. See "The video player" |
| The page for a binary, non-UTF-8 or too large file: *Open with default program*, *Open with…*, *Show in file manager*, *Download*, *Open as text* | components/FilePreview.tsx (`FileFallback`), RemoteEditorWorkspace.tsx | done | `preview_page.rs` with the header of 0.18 (reload, open, download, save, close) and the bar while a file loads. window: a view for the editor's tab strip, not registered there yet |
| This computer's files open in your programs where they are | client/src/local-open.ts (`openLocalFile`) | done | no copy is made |
| The temporary editor tab of a single click | state/tabs.ts (`previewPath`) | other package | the browser sends `SftpPanelEvent::PreviewFile`; the tab is the editor package's |

### Measurements

Against the test server with 50 ms added to every round trip
(`hack/cargo-gate.sh test -p muxus-ssh -p muxus-session --lib --tests -- --ignored --nocapture latency::`),
before and after the port, and the client's own figures for the same change:

| Operation | Before | After | Upstream before → after |
|---|---|---|---|
| Uploading 40 small files | 14.86 s | 4.03 s | 15.9 s → 4.3 s |
| Deleting a folder of 120 files | 6.73 s | 0.52 s | 7.0 s → 0.6 s |
| Opening a folder of 5,000 files | 3.01 s | 0.55 s | 2.91 s → 0.51 s |

### Screenshots of 0.18

`sides` against `sftp-sides.png` and `sidebar` against `sftp.png` were compared as crops side
by side: layout, labels, arrows, the hint, the selection and the columns are within 1 to 3
px. What differs is the window's: the sidebar card's rounded corner, its 1px border and 6px
inset (the scene draws a plain panel), and the dates of the seeded files. The numbers of both, light and dark,
are in the table of screenshots below. Tree, Icons, Large icons and this computer's files
were checked by eye; they have no reference picture. The preview pages were compared with
the running 0.18 client (the same table, and the sections on the PDF reader and the players).

### In the window, and what it still has to do

Done: `background_transfers::background_transfer_progress(cx)` is one of the window's layers
(`ui/window_features.rs::feature_layers`); *Fill the window* is the sidebar's full view
(`ui/sftp.rs::file_browser_full`, `AppShell::set_sidebar_full`) and the panel follows the
sidebar's own state; a tool tab for files is made with `tool_pane::files_tool_pane` and keeps
its `place_now()` (`ui/tool_pane.rs::sync_file_panes`); `SftpPanelEvent::PreviewFile` opens the
temporary tab; `download_file::Partials::shared().remove_all()` runs at quit (`ui/mod.rs`).

Done since: `preview_page::FilePreviewPage` is a tab kind of the editor's strip
(`preview_tab::register_preview_tabs`, called from `ui/features.rs`), opened as the temporary
tab on `SftpPanelEvent::PreviewFile`, in the main window and in the file browser window.
- Settings: the row for the opening click; remove 0.15's *file browser position* row. When the
  store has typed fields for the three keys above, `browser_prefs.rs` switches to them (its
  test says when).


## Screenshots (device pixels differing by more than 24/255)

Crops of the reference: the panel is `1040,93,380,787`, the editor
`251,93,789,787` (CSS px of the 1420×880 shots). The 0.18 pictures show the editor alone at
`334,97,1079,750`; the `editor` scene module puts it there
(`MUXUS_SCENE=remote-editor|preview|position|sr|sr-menu|sr-goto|sr-suggest|sr-snippet`).

| Screen | Light | Dark | Main differences |
|---|---|---|---|
| sftp.png, panel | 1.66% | 2.44% | the drag hint is `textDisabled` as the current client draws it (the reference predates that); text ±1 device px; the dark reference has other timestamps |
| remote-editor.png, editor | 1.81% | 1.60% | the cursor (not drawn in the capture), text ±1 device px; the `yaml` label is `textDisabled`. Measured under Xvfb with lavapipe (`GPUI_X11_SCALE_FACTOR=2`), as this machine has no GNOME Shell; the minimap stays hidden as in the reference (no pointer over it); the earlier 2.09% (GNOME Shell) still lacked the current-line box, occurrence highlight, link underlines and overview ruler |
| remote-editor.png, panel | 1.67% | — | as sftp.png |
| remote-editor.png of 0.18, the editor (`scenes editor`, crop `334,97,1079,750`) | 1.60% | 1.53% | the text and its indent guides start 1.5 CSS px further left than Monaco's (line numbers within 1 device px; the gutter is the kit's), the number of the last, empty line is not dimmed, the cursor is drawn; status bar within 1 to 2 device px |
| a picture (PNG with a hole, SVG), fitted / filling, against the 0.18 client at 1365×714 (`scenes sftp`, `MUXUS_SCENE=preview MUXUS_PREVIEW_FILE=…`) | 0.00% / 0.41% | — | filling: the tooltip, which a capture of the client does not show |
| AVIF: with a hole, turned, turned and mirrored, a grid, cut at the corner, cut in the middle; fitted / filling | 0.00–0.01% / 0.01–0.40% | — | as above |
| a font (JetBrains Mono bold italic as TTF; a WOFF2 of box-drawing signs only, so every letter is the standard font's), against the 0.18 client's editor at 1079 wide | 1.69%, 1.51% | 1.56%, 1.41% | the edges of the letters; every line and label within 1 device px |
| a film (640×360, H.264) and a sound file (MP3) at rest, against the 0.18 client's editor at 1079 wide | 0.88%, 0.26% | 0.88%, 0.25% | the edges of the signs and the time; the states of the players are in their sections below |
| sftp-sides.png, the left side (`48,59,690,420` of the reference, `scenes sftp` with `MUXUS_SCENE=sides`) | 2.68% | 2.71% | the panel is 6 px wider (the window's card inset, see below), so the filter and the reload sign sit 2–3 px further right; the dates of the seeded files |
| sftp-sides.png, the right side | 5.92% | 4.17% | as the left side; the reference has the pointer on *Copy 2 selected items to web-02* and its tooltip |

The sidebar and window scenes have no reference shots; they were checked by eye.

## Known differences

- **Names the local folder refuses.** Chromium's File System Access API turns down `aux.c`,
  `con.txt`, `desktop.ini` and `x.lnk` in a picked folder on every system, and the client skips
  them. A native folder takes these names except where Windows keeps them for devices
  (`con`, `prn`, `aux`, `nul`, `com1`–`com9`, `lpt1`–`lpt9`, whatever follows the first dot).
  Those are refused before anything is opened (`reserved_on_windows`), and a name the system
  itself turns down (too long, for one) is skipped the same way, listed as *name not allowed
  locally*.
- **Browsers without a folder picker.** Firefox and Safari cannot write into a folder, so the
  client sends files to the browser's downloads there and leaves folders out. The desktop
  always has a folder chooser; without a portal it says so and nothing is downloaded.
- **The download's cache headers** (`Cache-Control: no-store`) and Electron's answer to
  `file-system-access-restricted` have nothing to port: downloads are read straight from the
  SFTP session, and folders are picked with the desktop's chooser.
- **An upload's error is shown at once** without the `Connection: close` the HTTP route needed.

### The PDF reader

Compared with captures of the client at device scale 2 in fourteen states (one and two pages
a row, turned, 95% to 300%, the sidebar open and shut, the menu, the properties, the password
and the error dialog, light and dark): 0.2% to 0.5% of the pixels differ by more than 24/255,
3.4% on a page full of text. What differs:

- **The pages are drawn by hayro, not PDFium.** Positions and sizes coincide to the pixel;
  the edges of letters are smoothed differently, and a font the file does not embed is
  replaced by another face (a Helvetica-Bold heading is about 1.5% narrower at 300%).
- **Draw, Undo, Redo and Print are drawn disabled.** The client's reader draws ink onto the
  pages and saves it into the file, and prints through the system's print dialog. Nothing
  here writes annotations into a PDF, and GPUI 0.3.0 has no way to the print dialogs
  (`gpui::Platform` has no printing). *Present* is disabled in the client too.
- **No text selection, search, links, form fields or outline.** hayro draws pages; it gives
  no positions of the text or of the links on them.
- **The reader speaks English.** Chromium words its reader in the system's language.
- **The sidebar's state** is kept while the app runs, as the client keeps it for the
  session; it slides in and out in the client and changes at once here.
- **The title of a document without one** is the generated name of the blob, as in the
  client (a new one each time the file is loaded).
- The rounded lower corners in the client's captures are the window's panel, not the reader.

### The sound player

Compared with captures of the client at device scale 2 (idle, playing, seeked, muted, ended,
the pointer over a button, the volume open, the menu, the list of speeds, light and dark):
0.4% to 1.0% of the pixels differ by more than 24/255, which is the smoothing of the text
(GPUI subpixel, Chromium grayscale) and a few edge pixels of the speaker. What differs:

- **AAC Main, HE-AAC and AAC with more than two channels do not play**: `symphonia-codec-aac`
  0.6.1 turns them down (`src/aac/mod.rs`, "aac too complex") and no other maintained decoder
  in Rust reads them. Such a file gets the page for a file that could not be shown, as a file
  Chromium cannot decode does in the client.
- **Some cut-off files do not open** where Chromium plays their start: a WebM or a
  fast-start MP4 cut short, a short damaged Ogg or FLAC.
- **The menu appears at once**; in the client it grows out of its corner (GPUI elements have
  no transform).
- **A machine with ALSA alone stays silent.** `cpal` on Linux, `rodio`, `kira`, `alsa` and
  `tinyaudio` need the system's ALSA development files to build (`alsa-sys` asks pkg-config
  for `alsa.pc`), `cubeb` needs cmake, `pipewire` and `libpulse-binding` bind C libraries;
  `pulseaudio` speaks the server's protocol in Rust, which PipeWire answers too.
- Opus decoders ruled out: `opus-decoder` 0.1.1 (no licence text in the crate), `ropus`
  (a C build step that looks outside its own folder), `opus-rs`, `rusty-opus`, `opus1`,
  `unsafe-libopus` (hundreds of unsafe lines or a mechanical translation of the C library),
  `opus`, `audiopus`, `symphonia-adapter-libopus` (the C library).

### The video player

Compared with captures of the client at device scale 2 (a film of 640 by 360: at rest, the
pointer over play, over the volume, over the timeline, the menu, the list of speeds, the
picture after a jump, a film in HEVC): 0.03% to 0.24% of the pixels differ by more than
24/255. The measures were read from the running client over the DevTools protocol (the boxes
and computed styles of the engine's shadow tree), the times by watching the panel's opacity,
the small window from captures of the screen.

- **Decoders**: `re_mp4` 0.6.0 and `matroska-demuxer` 0.8.3 read the containers,
  `rust_h264` 0.6.1, `vp8-decoder` 0.1.3, `rusty_vp9` 0.4.0 and `rusty_av1d` 1.3.0 (without
  its assembly) decode, `yuv` 0.8.23 turns the planes into pixels; all of them Rust with no
  build step. Pictures of standard definition are shown in the colours the engine gives
  them (the BT.601 matrix, SMPTE 170M primaries brought to sRGB), those from 720 lines in
  BT.709. Ruled out: `openh264` (C++), `rusty_h264-decoder` (no licence text for its own
  code), `kodecs-h264`, `h264r-decoder`, `z264` (no interlaced pictures), `rav1d` (assembly
  by default, a C interface only), `rav1d-safe` and `zenav1-aom-decode` (AGPL), `av1oxide`
  (needs a newer compiler), `vp9dec` (few users, much unsafe code), `sk-vpx-sys` and
  `vp9-sys` (libvpx in C), and the `oxideav`, `filmcraft`, `nanocodec`, `fabric` and
  `zvidlib` families (scaffolds, no licence text, or a build script).
- **The pictures of a film in HEVC are not shown, as in the client**: Electron 45.8.2 plays
  the sound of such a film in a player of 300 by 150 with the controls of a sound, and so
  does this app. Symphonia turns an MP4 down whose picture setup is longer than a kilobyte
  (as x265 writes it); the sound is read from a copy without that setup.
- **A film the decoder turns down plays its sound alone** where Chromium shows its pictures:
  H.264 in 4:4:4, lossless or with flexible macroblock order.
- **Everything is decoded on the processor**, the pictures a few ahead of the sound's clock;
  a film too large for the machine drops pictures and keeps its time. How fast each decoder
  is on large films was not measured.
- **The whole screen is the window's**: the window takes the screen and the film fills the
  window, since GPUI has no element that does; the engine's "Press Esc to exit full screen"
  is not shown.
- **The small window** ("Picture in picture") has the engine's size and place (a fifth of
  the screen, brought to the film's shape, 2% from the corner), its shade and its controls
  as measured. It names the app where Chromium names the page's address beside its icon;
  the sign for "back" is Material's picture-in-picture sign and the text is in the system's
  sans, where Chromium draws its own sign and the desktop's font. On X11 it lies above every
  window and the window manager neither moves nor resizes it (GPUI's `WindowKind::PopUp` is
  the only kind that stays on top); on Wayland the compositor places it and nothing keeps
  it on top, as no protocol lets an app ask for that.
- **The menu appears at once**, as the sound player's does.

### Pictures

- **AVIF.** The `image` crate reads AVIF only through the C library dav1d (`avif-native`:
  `dav1d-sys`, which links a library of the system), so the file is read in `avif.rs` and its
  AV1 pictures are decoded by `rusty_av1d`, the decoder of the video player.
  `avif-parse` 2.1.0, the maintained reader of the container, was ruled out: it refuses a
  picture laid as a grid (`src/lib.rs:930`) and reads neither a turn, a mirroring, a cut nor
  pictures that follow one another. Read here, each compared with the client on a file of its
  own (0.00–0.01% apart, fitted and filling): the picture and the item that lets it through
  (also where the colors are kept multiplied by it); the tiles of a grid, cut to its size; a
  quarter turn (`irot`) and a mirroring (`imir`), turned first whatever the order they are
  said in; a cut (`clap`) only where it begins at the picture's corner, the whole picture
  otherwise, which is Chromium's rule; the matrix and range the file says (`colr` of the
  kind `nclx`) before those of the AV1 picture, BT.601 where neither says one; samples of
  10 and 12 bits as 8; a file that is pictures following one another before all else
  (`avis`) moves, with the track that lets them through, and falls back on its picture
  that stands still. Sizes up to the 16384 × 16384 pixels and 32768 a side that the engine's
  reader takes.
- **What an AVIF picture does not get**: the matrices YCgCo-Re and YCgCo-Ro (16, 17), which
  `yuv` 0.8.23 does not convert — such a file shows the cannot-preview page; a grid of
  grids, and bytes kept in another item or another file (`iloc` construction 2 and data
  references), which no encoder in use writes.
- **Colors of a profile.** A picture's embedded color profile, primaries other than the
  screen's and the curves of HDR are not converted (Chromium manages colors): `image`
  0.25 hands out the samples as they are, for PNG, JPEG, WebP and AVIF alike, and GPUI
  draws them as sRGB.
- **The zoom cursors** (see the row above): a hand, since GPUI has none.

## Needs from other crates

- `muxus-session`: `Backend::sftp_upload` cannot be cancelled (it spawns the
  work and dropping the future leaves it running). The local-copy upload's
  Cancel therefore only stops waiting. It needs a `CancelSignal` argument (as
  `sftp_upload_drop` has) or abort-on-drop.
- `muxus-ui`: `CircularProgress`, an indeterminate `LinearProgress`, a
  `TextField` with a floating label, helper text and a font override, and a
  table; local versions live in `widgets.rs`, `dialogs.rs` and `panel.rs`.

## Attribution

`editor/highlight.rs` adapts the tree-sitter highlighter adapter and fold
range extraction of gpui-component 0.7.3
(`src/highlighter/input_adapter.rs`, Apache-2.0). Monaco's language aliases
and theme colors (MIT) were used as data.

The PDF reader's icons are Chromium's (`assets/icons/PdfReader*.svg`, BSD-3-Clause,
`assets/icons/LICENSE-chromium.txt`; `hack/extract_pdf_reader_assets.mjs` reads them from the
client's Electron), its font is Roboto (`assets/fonts/Roboto-400.woff2`, `Roboto-500.woff2`,
Apache-2.0, `assets/fonts/Roboto-LICENSE.txt`). `hayro` and `wuff` are MIT OR Apache-2.0; their
texts are in `packaging/licenses`.

The sound and video players draw Material's icons where Chromium has the same signs;
`assets/icons/PictureInPictureExit.svg` is drawn for this app after the sign of the engine's
menu. The decoders' licence texts are in `packaging/licenses` (`third_party_licenses.py`).

## Integration pass

- Wired into the window (`app.md`): the browser docked in the
  sidebar with its rail, the SFTP window, the remote editor above its terminal, file links
  from terminals, drop to upload or type paths, unsaved-file questions before tabs close.
- `widgets.rs` is gone: the spinner is `muxus_ui::widgets::progress::CircularProgress`, text
  widths `muxus_ui::text::measure_text`, the path field and the prompt field are `FormField`.
- The editor's Monaco colors are `muxus_ui::syntax` (shared with the management workbench);
  the tree-sitter highlighter is `util::code_editor`. File-type badge colors are in
  `sftp/palette.rs`; `placement::FileBrowserPosition` is the store's.

The remote editor's language features port Monaco Editor 0.57's link
computer, word definition, go-to-line parsing, current-line and overview
ruler drawing, minimap, marker navigation and problem widget, and Monaco Editor 0.58's
indentation folding, sticky scroll, fuzzy scorer, Go to Symbol picker, hover, completion
model, suggest controller and widget, and snippet parser, session and controller, the
`jsonc-parser` scanner and formatter and `vscode-json-languageservice` syntax
checks it bundles (all MIT, Microsoft), and js-beautify's CSS beautifier (MIT)
as `vscode-css-languageservice` bundles it; see `ATTRIBUTION.md`. The General Text rules are Muxus's
own (`client/src/editor/monaco-setup.ts`).
