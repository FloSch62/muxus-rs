# Parity: import (`muxus-import`)

`muxus-import` ports Muxus's session imports and command-line launches without
any UI: the MobaXterm and SecureCRT importers, the reviewed-session model and its
conversion into portable connections, the non-drawing half of the import dialog,
the conflict-safe restore (as a plan of store writes), local MobaXterm discovery,
and the desktop executable's argument parsing and target resolution.

```bash
cargo test -p muxus-import
cargo clippy -p muxus-import --all-targets -- -D warnings
```

The golden fixture `crates/muxus-import/tests/fixtures/golden.json` is written by
the TypeScript itself (v0.18.0). To regenerate it, run the generator with the
checkout's own loader from its `server` directory, with a scratch `HOME` and
`TMPDIR` (`$SCRATCH` is any empty directory of yours):

```bash
G=$PWD/crates/muxus-import/tests/fixtures/generate
cd ../muxus/server && HOME=$SCRATCH TMPDIR=$SCRATCH MUXUS_TS_ROOT=$PWD/.. \
  TSX_TSCONFIG_PATH=$G/tsconfig.json node --import tsx $G/gen.mts
```

`tsconfig.json` maps `@muxus/shared` for a checkout beside this repository; from
a worktree, point `TSX_TSCONFIG_PATH` at a copy that names the checkout's
`shared/src`.

## Status

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| MobaXterm bookmarks: SSH (0), RDP (4), VNC (5); `[Bookmarks]`/`[Bookmarks_N]` sections, `SubRep` folders, ports, users, key-auth flag | client/src/mobaxterm-import.ts | done | golden: 11 files, parse result and both conversions JSON-equal to the TypeScript |
| MobaXterm private keys with `_ProfileDir_` / `_MyDocuments_` / `_CurrentDrive_` placeholders | mobaxterm-import.ts `mobaXtermPath` | done | |
| MobaXterm SSH gateways, multi-hop (`__PIPE__`), shared hops, readable names, collision-free aliases | mobaxterm-import.ts `parseGateway`, `jumpHostRegistry` | done | hops are `Arc`-shared like the TypeScript's shared objects |
| MobaXterm "Execute command" with `__PTVIRG__`/`__PIPE__`/`__EQUAL__`/`__DIEZE__` and "do not exit" | mobaxterm-import.ts `startupCommand` | done | |
| MobaXterm skipped-session report and size limit (10 MB) | mobaxterm-import.ts | done | |
| Shared sessions: the list behind a link (MobaXterm file, Muxus session list, Muxus backup) and a folder written as a list | client/src/shared-sessions.ts, shared-sessions-export.ts | done | `shared_sessions`, `shared_sessions_export`; see `shared-sessions.md` |
| SecureCRT XML export: nested folders, SSH2 (host, user, port, auth intent), serial (port, baud, data/stop bits, parity, flow control) | client/src/securecrt-import.ts | done | golden: 17 documents; `roxmltree` instead of `DOMParser` |
| SecureCRT Telnet sessions | securecrt-import.ts | done | `ImportedSession::Telnet`; a session without a hostname is skipped with its reason |
| SecureCRT Local Shell sessions (0.16) | securecrt-import.ts, session-import.ts | done | `ImportedSession::Local` with the initial folder; they become local shell profiles in the preferences (`merge_imported_local_shell_profiles`), not hosts |
| SecureCRT session templates (`Default`, `Default_<protocol>`) left out | securecrt-import.ts `isSessionTemplate` | done | only at the top level, as in the TypeScript |
| SecureCRT button bars (`ButtonBarV<n>`): bars, buttons, send strings with their escapes, the bar a session names | securecrt-import.ts `parseSecureCrtButtonBars`, `parseSecureCrtButton`, `secureCrtSendString` | done | `ImportedCommandBar`, `ImportedCommandButton`, `SkippedImportedCommand`; golden: 11 button lines and 15 send strings |
| Button bars as command button groups: IDs, keep or replace, the limits on groups and buttons, what was dropped | client/src/command-button-import.ts | done | `command_bars::{merge_imported_command_bars, imported_command_bar_group, imported_command_button_id, CommandBarMerge}`; command-button-import.test.ts ported (`tests/it/command_bars.rs`) |
| SecureCRT DTD/entity refusal, size limit (20 MB), root/Sessions checks | securecrt-import.ts | done | see "Known differences" for the malformed-XML message |
| Reviewed-session model, stable IDs (FNV-1a per code point, base 36), alias/name/folder cleaning | client/src/session-import.ts | done | golden helper cases, non-BMP included |
| Conversion to portable connections: ssh_config Host blocks or saved Muxus hosts, "<source> jump hosts" folder, `muxus-host:` hops, desktop SSH gateways | session-import.ts `importedConnections` | done | |
| Portable connection types | client/src/data-transfer.ts (`PortableConnections`, `PortableSshHost`, `PortableSavedHost`, `PortableHostMetadata`) | done | types and `metadataPatch` only; backup documents are not part of this crate |
| Conflict-safe restore: keep/replace, added/replaced/kept counts, metadata patch, host order | data-transfer.ts `restoreImportedConnections` / `restoreConnections` | done | returned as a `RestorePlan`; applying it is `muxus-session` work. `ExistingHosts::with_prefs` adds the local shell profiles and button groups the preferences hold, so their conflicts are counted too |
| Import dialog model: vendor copy, size check, file decoding, selection, search, storage choice, conflicts, row details, skipped-list paging, toasts | client/src/components/SessionImportDialog.tsx, MobaXtermImportDialog.tsx, SecureCrtImportDialog.tsx | done | drawing belongs to `muxus-app` |
| Import dialog model for button bars: selection, conflicts with existing groups, details and notes of a bar, the finished message | SessionImportDialog.tsx | done | the model is here (`ImportReview::{command_bars, toggle_bar, is_bar_selected, selected_bar_count, included_bars, is_bar_conflict, conflicting_bar_count}`, `review::{command_bar_details, command_bar_notes}`); the dialog of `muxus-app` lists the bars in its review and imports the chosen ones (`dialogs-b.md`) |
| Reading a chosen file (size first, BOM-stripping decode, parse off the async threads) | SessionImportDialog.tsx `readFile` | done | `ImportReview::read_file` |
| Files in the Windows ANSI code page: strict UTF-8 first, Windows-1252 when the bytes are not UTF-8 | shared/src/text-decoding.ts `decodeImportedText` | done | `muxus_core::text_decoding` (the WHATWG windows-1252 table); used for chosen files and the portable `MobaXterm.ini`. text-decoding.test.ts ported |
| Local MobaXterm discovery: registry through the same PowerShell script, then `%APPDATA%\MobaXterm\MobaXterm.ini` | electron/src/mobaxterm.ts | partial | INI path and the non-Windows refusal are tested; the registry path (PowerShell, 15 s timeout, hidden window) is Windows-only: clippy-clean for `x86_64-pc-windows-gnu` (`hack/cross-check.sh`), never run on Windows |
| Command-line arguments: `--host/--folder/--workspace/--connect`, `--user/--port`, link arguments, second-instance payloads, window routing | electron/src/command-line.ts | done | golden: 42 argv, 17 payloads, 30 connect targets |
| `--host`, `--folder`, `--workspace` resolution | client/src/command-line-launch.ts | done | folders use an internal port of the sidebar grouping (`groupHosts`, `groupManagedHosts`, `buildHostTree`) without filters, remembered empty folders or manual folder order, which resolution never uses |
| ssh:// and telnet:// link resolution against saved hosts | command-line-launch.ts `resolveConnectionLink` | done | the link grammar itself is `muxus_core::connection_links` |
| Launch handler decisions and messages | client/src/components/CommandLineLaunchHandler.tsx | done | `plan_command_line_launch`; the request queue, catalog loading and performing the action belong to `muxus-app` |
| `String.prototype.localeCompare` | (implicit, ICU root collation) | done | `muxus_core::collate::locale_compare` (ICU4X root collation, re-exported here); golden test of 67 strings sorted by the renderer |
| ssh_config import | — | n/a | Muxus has no ssh_config importer: ssh_config is itself a host store. The OpenSSH *export* lives in data-transfer.ts with backups |
| Vendor colors | — | n/a | the TypeScript maps no colors from MobaXterm or SecureCRT |

## Tests

137 tests, all passing:

- `tests/it/golden.rs` (6): every importer, conversion, helper, the SecureCRT buttons
  and send strings, the collation and the command-line parser against the
  TypeScript-recorded fixture.
- `tests/it/mobaxterm_import.rs` (14): `mobaxterm-import.test.ts`, plus the 10 MB limit.
- `tests/it/securecrt_import.rs` (18): `securecrt-import.test.ts` at v0.18.0.
- `tests/it/command_bars.rs` (13): `command-button-import.test.ts`.
- `tests/it/command_line.rs` (22): `tests/unit/electron/command-line.test.ts`.
- `tests/it/command_line_launch.rs` (10): `command-line-launch.test.ts`, plus the
  launch handler's decisions and messages.
- `tests/it/connection_link_launch.rs` (11): `connection-link-launch.test.ts`.
- `tests/it/review.rs` (11): the dialog model, restore plans, file reading.
- `tests/it/shared_sessions.rs` (18): see `shared-sessions.md`.
- Unit tests in `src/` (14): header/section/path parsing, declarations, JS
  `parseInt`, IDs, discovery against a scratch `%APPDATA%`.

## Known differences

- **Malformed SecureCRT XML.** The TypeScript unit test (xmldom with a strict
  error handler) expects "That SecureCRT XML file is malformed."; Chromium's
  `DOMParser` instead returns a document with a `parsererror` element, which the
  running app reports as "That is not a valid SecureCRT XML export.". This port
  follows the unit test.
- **XML parser.** `roxmltree` and `DOMParser` agree on well-formed documents.
  Element names are compared as written (`Element.tagName`), so a prefixed
  `x:VanDyke` is rejected as in the TypeScript.
- **Argument lookup.** The TypeScript looks flags up in plain objects, so an
  argument spelled like an `Object.prototype` member (`constructor`, `toString`)
  is mistaken for a flag. That accident is not reproduced.
- **Collation.** See `localeCompare` above; it only affects the order of hosts a
  `--folder` launch opens and which casing wins between folders that differ only
  in case.

## Public API (for other crates)

- `muxus_import::{parse_mobaxterm_sessions, parse_securecrt_sessions}` →
  `Result<ImportedSessionParseResult, ImportError>`; `ImportedSession`
  (`Ssh` / `Rdp` / `Vnc` / `Serial` / `Telnet` / `Local`), `ImportedJumpHost`,
  `SkippedImportedSession`; the result also carries the button bars
  (`ImportedCommandBar`, `ImportedCommandButton`, `SkippedImportedCommand`).
- `muxus_import::{merge_imported_command_bars, imported_command_bar_group,
  imported_command_button_id, CommandBarMerge}` and
  `muxus_import::{merge_imported_local_shell_profiles, LocalShellProfileMerge}`: what an
  import adds to the preferences. `muxus-app` writes the result
  (`features/import/apply.rs`).
- `muxus_import::{parse_securecrt_button, securecrt_send_string, SecureCrtSendString}`.
- `muxus_import::{imported_connections, mobaxterm_connections, securecrt_connections}`
  with `ImportedSshStorage::{Openssh, Muxus}` → `PortableConnections`
  (`PortableSshHost` carries a `HostBlockOptions`, `PortableSavedHost` a
  `SavedHostSessionProfile`; `PortableHostMetadata::to_patch` gives the
  `OpenSshMetadataPatch`).
- `muxus_import::review::{ImportVendor, ImportReview, SkippedPage, session_details,
  session_kind_label, skipped_session_name, searchable_session_values,
  decode_import_file}`; `ImportReview::read_file(vendor, path).await`,
  `ImportReview::detect_local_mobaxterm().await`, `ImportReview::plan(&ExistingHosts)`.
- `muxus_import::restore::{plan_restore, ExistingHosts, ConflictStrategy,
  RestorePlan, RestoreStep, RestoreResult}`: steps are `UpsertSshHost`
  (`HostUpsertRequest` + optional metadata patch), `PutSavedHost`
  (`SavedHostProfileInput` + metadata patch) and `SetHostOrder`, in the order the
  TypeScript sends them.
- `muxus_import::mobaxterm_local::{read_local_mobaxterm_sessions,
  read_local_mobaxterm_sessions_with, LocalDiscovery}` → `MobaXtermSessionSource`.
- `muxus_import::launch::{parse_command_line_launch, parse_command_line_launch_data,
  parse_connect_target, link_launch, can_handle_command_line_launch,
  resolve_command_line_host, resolve_command_line_folder,
  resolve_command_line_workspace, resolve_connection_link, plan_command_line_launch,
  ManagedHost, TargetResolution, ConnectionLinkLaunch, LaunchAction, …}`.
- `muxus_import::locale_compare`.

## Attribution

No third-party code was adapted. Everything here is ported from Muxus itself
(MIT). The command buttons and local shell profiles an import builds are the
stored shapes of `muxus_core::preferences`, so the crate depends on `muxus-core`
alone. Dependencies used as libraries: `roxmltree`, `base64`,
`unicode-normalization`, `regex` (all MIT/Apache-2.0).
