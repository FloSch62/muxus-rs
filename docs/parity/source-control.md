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
  `diff_view.rs`, `palette.rs`).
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
| Two texts side by side or inline, read-only, inline below 700 px, unchanged stretches folded | components/GitDiffView.tsx (Monaco's diff editor) | done | `DiffView::new(original, modified, mode, cx)` on the rows of `features::compare` |
| Colors of the language, the tints of changed lines and characters, the stripes of the missing side, the shadow of the changed side, indent guides, underlined web addresses (Ctrl or Cmd with a click opens one) | Monaco | done | measured on the reference pictures; deviation 8 |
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
6. `commit_age` writes English only (the TypeScript uses the browser's locale).
7. A hub per window replaces the query cache: the views tell it when they show; a commit whose
   reading failed is read again when it is opened again.
8. The comparison is not Monaco: syntax colors come from the editor's tree-sitter grammars; how
   far a change reaches in a line follows a rule measured on Monaco, not its algorithm; there is
   no cursor, so no selection or copying, no current-line box and no word highlight; no
   overview ruler; long lines are cut, not scrolled sideways. The `↔` of the heading comes
   from the system's fallback font, as in the browser, so its width differs by machine.
9. The window draws the title row of the sidebar's view and of the Git tool (`ui/panels.rs`:
   `headed_panel`, `headed_tool`); the panel says its buttons (`header_actions`).
10. Row tooltips are the kit's card and lines tooltips.
11. Row buttons show under the pointer, not on keyboard focus; the chevron turns at once.
12. The contained buttons of the commit box are drawn here, flat, as `disableElevation` asks.
13. The rows shown while a folder is read again after a `cd` are the hub's last reading.

## Pictures

Scene `panel` against `source-control.png` and `source-control-dark.png` (1420×570, 1x,
threshold 24). The scene draws the panel and the comparison; the top bar, the rail and the tab
strips of the reference are the shell's and count as differences in the whole picture.

| Region | Light | Dark |
|---|---|---|
| Whole picture | 2.90 % | 2.68 % |
| Panel (`47,58,444,512`) | 1.39 % | 1.22 % |
| Comparison (`497,133,917,437`) | 2.55 % | 2.13 % |

What remains in the two regions is glyph edges, Monaco's cursor line and overview ruler, and
the heading's `↔`. The scenes `inline`, `states`, `clean`, `off`, `empty` and `pane` have no
upstream picture and were checked by eye, `states` in both themes.
