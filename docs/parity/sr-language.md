# Parity: Nokia SR config language (srpls)

Upstream: 781eba6f (check Nokia SR OS and SR Linux configs with srpls), as at v0.18.0.
Guide: `../muxus/docs/guide/editor.md`.

The backend half lives in `crates/muxus-session/src/sr_language/` (one module per file of
`server/src/sr-language/`), its messages in `crates/muxus-core/src/sr_language.rs`, and the
route and socket as methods on `Backend` in `crates/muxus-session/src/routes/sr_language.rs`.

```bash
cargo test -p muxus-core --lib sr_language                  # messages, socket limits
cargo test -p muxus-session --lib sr_language               # tar reader, frames, versions, pin
cargo test -p muxus-session --test it sr_language           # service, downloads, Backend methods
MUXUS_SRPLS_SMOKE=1 cargo test -p muxus-session --test it sr_language_os -- --ignored
```

The service tests run a stand-in srpls as a real process: the test binary starts itself again
as `sr_language_support::fake_srpls_process` (the way `muxus-ssh` starts its stand-in
ssh-agent), so no extra binary is built. The last command is the networked test: it downloads
the pinned srpls and Nokia's models for one SR OS and one SR Linux file from GitHub into a
scratch home and checks them for real. `MUXUS_SRPLS_SMOKE_DIR` names a folder to use instead
of a temporary one, `MUXUS_SRPLS_SMOKE_OUT` a folder that receives what srpls answered, one
JSON file per question.

Another srpls release is pinned with `python3 hack/srpls-pin.py <version>`: it reads the
release's checksum file, checks it against the digests GitHub keeps, and rewrites the version
and the digest table in `sr_language/release.rs`.

## Backend

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Messages of the socket, document and server state, status of the settings | shared/src/sr-language.ts | done | `muxus_core::sr_language`; answers of calls stay `serde_json::Value`, as srpls writes them. Beyond the TypeScript's names: `SrDownloadWhat`, `SrInventoryState`, `SrPerLanguage<T>`, `SrInstalledModels`, `SrRunningServer` for its inline types |
| Limits of the socket's schema (doc 1..4096, text 15 MiB, line, character, tab size, cursor line, version, platform, path) | server/src/ws/sr-language-socket.ts | done | `Validate` on `SrLanguageClientMessage`, lengths in UTF-16 units; a message past them is dropped by `SrLanguageSessionHandle::send`, as the socket dropped the frame |
| One socket per window (`/ws/sr-language`) | ws/sr-language-socket.ts | done | `Backend::open_sr_language_session() -> SrLanguageSessionHandle`: `send` never blocks, `events` is an `async_channel`; dropping the handle or `close()` closes the window's files |
| Origin and token check of the socket; 401 of the route without a token | ws/sr-language-socket.ts, app.ts | n/a | the native app calls the backend in its own process, no HTTP in between |
| Status for the settings (`GET /api/sr-language`) | routes/sr-language.ts | done | `Backend::sr_language_status` |
| Remove the models of a release (`DELETE /api/sr-language/models/:language/:version`), 400 `invalid release`, 404 `no such models` | routes/sr-language.ts | done | `Backend::sr_language_remove_models(language, version)` takes both as text, as the route took its path |
| Service built with the app, data in `srpls` beside the database, closed at shutdown | app.ts | done | models under the backend's home (`~/.srpls`); a sandbox backend keeps both in its scratch folders. `BackendOptions::sr_language` adjusts the service's options (tests) |
| Pinned srpls release and the SHA-256 of each build | sr-language/release.ts, hack/srpls-pin.mjs | done | `release.rs`, 0.1.8 with the six digests of v0.18.0; `hack/srpls-pin.py` |
| srpls download: digest checked before the file gets its name, 0755, staging file removed, ten minutes at most | sr-language/install.ts | done | `install.rs` |
| Releases on disk newest first, releases other than the pinned one removed | install.ts | done | |
| `MUXUS_SRPLS_PATH` runs a srpls of one's own | sr-language/service.ts | done | read through the backend's environment lookup, so a sandbox backend ignores it |
| tar.gz unpacking: pax and GNU long names, ustar prefix, nothing outside the destination, size limit | sr-language/tar.ts | done | `tar.rs`, an own reader as in the TypeScript; gzip by `flate2` |
| Releases of Nokia's model repositories: tags read page by page, kept 12 h in `model-tags-<language>.json`, old list kept offline | sr-language/models.ts | done | the cache file has the TypeScript's shape, so both apps read each other's |
| Nearest published release of the same major.minor; models unpacked beside their place and renamed into it; one download for callers asking at once | models.ts | done | |
| Models on disk with sizes; removing a release | models.ts | done | |
| JSON-RPC over stdio with `Content-Length` frames, request timeouts, last 16 KiB of stderr | sr-language/lsp-process.ts | done | `lsp_process.rs`; text before a frame is skipped, as the TypeScript does |
| A request of srpls (`workspace/semanticTokens/refresh`) answered with null and passed on | lsp-process.ts | done | |
| Stop: `shutdown`, `exit`, kill after the grace time | lsp-process.ts | done | the child is also killed when the service or the runtime is dropped |
| Memory of a running srpls: `/proc` on Linux, `ps` on macOS, `tasklist` on Windows | sr-language/process-memory.ts | done | the Windows branch is compiled but not run here |
| One srpls per language, started with the first open file, stopped after the idle time (3 min) | sr-language/service.ts | done | |
| Server state to every window: stopped, missing, unsupported, installing (with progress), starting, running (token types), failed (reason from stderr) | service.ts | done | |
| Nothing downloaded before a window sends `setup` | service.ts | done | |
| `setup`: program for both languages at once, then the models of a release; waiting files checked again (`srpls.reloadVersion`) | service.ts | done | |
| Update from an older srpls set up before: pinned one downloaded without asking, old one keeps checking while that fails (retry after 15 min or on Restart), old releases removed once unused | service.ts | done | |
| Crash: reason from a Go panic, restart after 1 s, at most 3 in a minute, files shown as loading until models are read again | service.ts | done | |
| Document state from `srpls/formatDetected`, `srpls/versionDetected`, `srpls/modelsNotFound`; same state sent once | service.ts | done | |
| Default release for files without one: newest on disk, else newest published | service.ts | done | |
| Calls: completion, hover, symbols, folding, format, semanticTokens, convert, setVersion, setPlatform, gotoPath, documentPaths, inventory, platforms, versions | service.ts | done | answered as srpls answers; see below for what 0.1.8 writes |
| Log lines of the service (`app.log`) | service.ts | done | `tracing` |

Differences from the TypeScript, all on the side of not losing a file:

- A start that ends after a newer one began no longer clears the newer one's promise.
- A file is only marked as sent to srpls when srpls is alive, so a file opened while srpls
  crashed during its start is sent to the one started next.
- A call whose file closed while srpls was starting answers "That file is not open." instead
  of reading a document that is gone.
- Network errors carry the text of the HTTP client instead of Node's "fetch failed"; a timeout
  says "The operation was aborted due to timeout", as Node does.

Not ported: the networked test's `GITHUB_TOKEN` for `api.github.com` (CI runners sharing an
address). The injectable network of the service takes a URL and an `Accept` header only, and
the updater's client it wraps sends no other headers.

### What srpls 0.1.8 answers

Seen with the networked test (SR OS 25.10.R1, SR Linux 26.3.1):

- Announces `textDocumentSync: 1` (whole text), completion, hover, document symbols,
  formatting, folding ranges, semantic tokens (`full`) with the token types
  `keyword, type, property, string, number, string, comment` and no modifiers.
- Columns (`character`) count UTF-8 bytes of the line, not UTF-16 units: a value
  `"ü😀" enable` is a token of length 15 and its diagnostic ends 15 after its start.
- Completion is a bare array of items with `label`, `kind` (7, 9, 10), `detail` (the YANG
  description, plain text) and a `textEdit`; containers have `insertTextFormat: 2` and a
  snippet such as `access {\n        \t$0\n        }` (one tab stop, `$0`).
- Hover is `{ contents: { kind: "markdown", value }, range }`, the value like
  `**admin-state** — *leaf (admin-state)*`, a blank line, and the description.
- Symbols are hierarchical `DocumentSymbol`s (kind 23 for containers and lists, 7 for
  leaves, the value in `detail`); their columns start at 0 whatever the indentation.
- `format` answers one `TextEdit` for the whole file; `folding` `[{ startLine, endLine }]`;
  `semanticTokens` `{ data }` in the relative encoding; `convert` `{ content, cursorLine }`;
  `gotoPath` `{ exact, line }`; `documentPaths` `[{ line, path }]`; `setVersion` and
  `setPlatform` the new text of the file; `platforms` a list of names for SR Linux and an
  empty one for SR OS; `inventory` a tree for SR OS and null for SR Linux.
- A file with Windows line endings is checked like any other, but `convert`, `setVersion`
  and `setPlatform` answer text whose new lines end in `\n` only.

## Client

The editor's half lives in `crates/muxus-app/src/features/sr_language/` (the logic, one module
per TypeScript file) and `features/sftp/editor/workspace/sr.rs` (what the editor workspace
draws and wires).

```bash
cargo test -p muxus-app --lib sr_language::          # grammar, line, providers, status, tree, paths, downloads
cargo test -p muxus-app --test it ui_editor::an_sr   # a config in the editor, against a stand-in line
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=sr out.png -- target/debug/examples/scenes editor
```

The scenes `sr` (the SR Tree beside the text), `sr-menu` (the status bar item's menu) and
`sr-goto` (Go to path) of the `editor` scene module show an SR OS config checked by a stand-in
for srpls (`connection::testing::FakeLine` with canned answers): nothing is downloaded or run.
The 0.18 documentation has no picture of these; they were checked by eye in both themes.

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| SR OS and SR Linux told by name or content | client/src/editor/language-detection.ts | done | `sftp/editor/language.rs`; the test file's cases ported |
| Highlighting without a server (`sros`, `srlinux` Monarch grammars) | editor/sr-language/grammar.ts | done | `grammar.rs`: the rules matched as Monarch does, a string and a quiet `persistent-indices` block carried from line to line; Monaco's token colors, bracket colors for braces and square brackets |
| One line to the language servers, files mirrored 120 ms after typing stops and before each question, answers within 30 s, the texts of a line that is closed or silent | editor/sr-language/connection.ts | done | `connection.rs` (`SrLanguageStore`, one per app): the session of the backend in the same process, so there is no socket to reconnect. Files are named `<tab id>:<path>` |
| Models follow by themselves after "Set up checking" | connection.ts | done | |
| Completions after a space, `/`, `"` and on a new line in a block; a block in braces for a container | editor/sr-language/providers.ts | partial | `providers.rs`. srpls counts columns in UTF-8 bytes; the list is narrowed by the word typed (its letters in order). The code editor has no snippets: the block is inserted as srpls writes it (which carries the line's indentation; Monaco adds it a second time) and the cursor is put at its `$0`. An item's description (`detail`) is handed to the list as srpls gives it |
| Descriptions on hover; the SR Linux front panel | providers.ts | done | srpls's markdown as it is, in the editor's hover |
| Problems (owner `srpls`) | providers.ts | partial | squiggles, hover, overview ruler, minimap, the status bar's count and F8. Severity 1 is an error, 2 and 3 a warning (the editor has two kinds; srpls 0.1.8 sends 1 only), 4 is not shown |
| Semantic highlighting | providers.ts | done | laid over the grammar as decorations: asked for when a file opens, 300 ms after a change and when srpls says its models changed; the token types of the running server, else those of 0.1.8 |
| Format Document | providers.ts | done | Shift+Alt+F and `{ }`: srpls's edits as one undo step, with the file's tab size and line ending |
| Folding | providers.ts | partial | folds follow the indentation (the General Text folds), which are the blocks of a saved config; srpls's own ranges are not asked for |
| Outline and sticky scroll | providers.ts | not done | the code editor has neither, for any language |
| Status bar item: what the file is checked against, ✓ or ⚠, the reason on hover | components/sr-language/SrLanguageStatus.tsx | done | `status.rs` (`summarize`, every text of the TypeScript), drawn by `workspace/sr.rs` |
| Its menu: Set up checking, Download the … YANG models, Check against release…, Platform…, Convert to flat paths / braces, Go to path…, Show / Hide SR Tree, Restart srpls, Settings… | SrLanguageStatus.tsx | done | opens upward from the item's corner. "Settings…" opens the settings at `sidebar` / `sr-language` once the settings have that section; until then at their first page |
| Releases newest first with "on this computer"; picking one writes it into the first line and downloads its models | SrLanguageStatus.tsx | done | `status::release_choices` |
| Rewrites as one edit that Ctrl+Z takes back; the line shown in the middle with the cursor at its text | components/sr-language/sr-edits.ts | done | Windows line endings are kept (srpls answers `\n`) |
| Go to path | components/sr-language/SrGoToPathDialog.tsx | partial | `goto_path.rs`; the first 200 matching paths are a list in the dialog (MUI's `Autocomplete` opens them as a popup), Enter takes the first, a path that is not listed goes to srpls |
| SR Tree | components/sr-language/SrTreePanel.tsx | done | `tree.rs`; 280px beside the text, read again 400 ms after typing stops; at most 2,000 rows are drawn |
| Downloaded for checking (the settings) | components/sr-language/SrLanguageDownloads.tsx, api/sr-language.ts | partial | `downloads.rs`: the view (`SrLanguageDownloads::new(backend, cx)`, read every 5 s, a chip per release with its remover). The settings page that mounts it under "Nokia SR configs" belongs to the settings |
| `srLanguageServer` preference (on unless turned off) | state/prefs.ts, components/SidebarSection.tsx | partial | read by `connection::enabled` from the preferences as they are stored, and applied at once to open files; its switch belongs to the settings |
