# Parity: core-store (`muxus-core`, `muxus-store`)

`muxus-core` ports `shared/src` (domain types, the session protocol, pure helpers).
`muxus-store` ports the persistence of the TypeScript build: the SQLite database
(`server/src/persistence`), the password vault (`server/src/security`), the
session history storage (`server/src/session-logging/history-*`), the desktop
preferences (`client-state.json`, zustand persist) and the data-folder rules.

Both follow Muxus v0.18.0: database schema 40 and preferences version 23. Their
public API is listed at the end of this file. Run their tests with:

```bash
cargo test -p muxus-core -p muxus-store
cargo test -p muxus-store --test it vault:: -- --ignored   # default-KDF vault (8 s unoptimized)
```

## Status

### muxus-core

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Domain and REST types | shared/src/api-types.ts | done | `muxus_core::api`; camelCase, absent optionals skipped, `T \| null` patches as `js::Patch` |
| Session profiles (9 kinds) + defaults | shared/src/session-profiles.ts | done | `protocol::{SessionProfile, TerminalProfile, DesktopProfile, ManagementProfile, SavedHostSessionProfile}` |
| Web page hosts | shared/src/session-profiles.ts (`webProfileSchema`) | done | `protocol::WebProfile` with `direct_first`, `open_in_browser` and fallback gateways; `SessionProfile::Web`, `SavedHostSessionProfile::Web`, `ProfileKind::Web`. `SavedHostSessionProfile::{to_session_profile, from_session_profile}` convert both ways; `TryFrom<SavedHostSessionProfile> for SessionProfile` still returns the web profile as the error, for callers that start a backend session, which a web page has none of |
| Fallback jump routes and gateways | shared/src/session-profiles.ts, routes/metadata-schema.ts | done | `SshProfile::proxy_jump_fallbacks`, `ssh_gateway_fallbacks` on RDP/VNC/gNMI/NETCONF/web, `MAX_JUMP_FALLBACKS`/`MAX_JUMP_HOPS` |
| Algorithm lists of an SSH host | shared/src/hosts.ts (`ALGORITHM_LIST_PATTERN`, `SAVED_HOST_ALGORITHMS`, `savedHostAlgorithmOptions`), session-profiles.ts | done | `SshProfile::{kex_algorithms, host_key_algorithms, ciphers, macs}`; `api::{ALGORITHM_LIST_PATTERN, is_algorithm_list, SAVED_HOST_ALGORITHMS, saved_host_algorithm_options}` |
| Environment targets on local/SSH sessions | shared/src/session-profiles.ts | done | `LocalProfile::environment`, `SshProfile::environment` |
| Rex and tmux terminals as targets | shared/src/environments.ts (`REX_ID_PATTERN`, `REX_LABEL_PATTERN`, `TMUX_ID_PATTERN`), session-profiles.ts | done | `EnvironmentTarget::{Rex, Tmux}(KeptTerminal)`: a terminal is named together with its session. The lists a Rex or tmux server answers with belong to those features |
| Listening ports | shared/src/environments.ts | done | `environments::{ListeningPort, ListeningPortsTool, ListeningPortsResponse, is_loopback_only_port, listening_port_target}` |
| WSL launches and share paths | shared/src/wsl.ts | done | `wsl::{wsl_launch, wsl_distribution_of, wsl_share_parts, wsl_windows_path, WSL_SHARE}`; wsl.test.ts ported |
| Paths of the local file browser | shared/src/local-files.ts | done | `local_files::{local_browser_path, local_native_path, LOCAL_FILES_CONNECTION, WSL_BROWSER_ROOT}`; local-files.test.ts ported |
| Environments (containers, pods, labs, VMs) | shared/src/environments.ts, routes/environments.ts (`actionSchema`, `portSchema`) | done | `environments`: name checks, argv, quoting, titles, discovery/response types, `EnvironmentAction`, `EnvironmentPortRequest`; tests `tests/it/environments.rs` |
| Script library and runs | shared/src/api-types.ts, routes/scripts.ts | done | `api::{SavedScript, SavedScriptInput, ScriptRunRequest, ScriptRunStatus, ScriptRunState}` with the route limits |
| External password managers: kinds, how each is reached, states, picker entries, the entry reference on hosts and folders | shared/src/api-types.ts (`PasswordManager*`, `ExternalPasswordRef`), routes/metadata-schema.ts (`passwordRefSchema`) | done | `api::passwords`; `password_ref` on `OpenSshProfileMetadata`, `OpenSshMetadataPatch` (absent keeps, `null` unlinks) and `FolderAuthSettings`, with the route's limits. `collate::base_numeric_compare` orders picker entries as `Intl.Collator(undefined, { sensitivity: 'base', numeric: true })` does |
| Anti-idle, terminal keys and echo, system OpenSSH, environment discovery override | shared/src/hosts.ts, routes/metadata-schema.ts | done | `OpenSshProfileMetadata`/`OpenSshMetadataPatch` fields with the route's validation; `TERMINAL_BACKSPACE_KEYS`/`TERMINAL_ENTER_KEYS` |
| Host icon and source control per host | shared/src/hosts.ts, routes/metadata-schema.ts | done | `icon` (64 characters at most) and `source_control` on `OpenSshProfileMetadata`; in a patch `null` clears the icon and makes the host follow the global setting again |
| Anti-idle drafts | client/src/anti-idle.ts | done | `anti_idle` (shared by the host editors, bulk edit and backups) |
| Prompt waiting drafts | client/src/terminal/paste-prompt.ts | done | `paste_prompt` |
| Terminal input modes | client/src/terminal/input-modes.ts | done | `input_modes` |
| AppImage environment cleanup | shared/src/appimage-env.ts | done | `appimage_env` |
| Host batch create, `listedHostFor`, `new-window` launch, independent forwards, paste stop progress, `systemOpenSsh` ready flag | shared/src/api-types.ts, ws-protocol.ts | done | types only |
| Disk I/O and GPU samples, copies between SFTP connections, the target of a listed link, a WSL distribution request | shared/src/api-types.ts | done | types only: `api::{DiskIoStats, HostGpuSample, SftpCopySource, SftpCopyRequest, WslDistributionRequest}` |
| Terminal / desktop / management messages | shared/src/ws-protocol.ts | done | client and server enums tagged by `op`; desktop certificate challenge flattened |
| Messages of 0.16 to 0.18 | shared/src/ws-protocol.ts | done | client: `colors` (`TerminalColors`), `rex-open-result`, `unattended` and `logging` (`CarriedLogging`) on `connect`, `quiet` on `dial`; server: `kept-session`, `terminal-size`, `terminal-cwd`, `rex-open`, `kept` and `wsl` on `ready`, `unanswered` on `exit`, `destination` on prompts and host keys |
| `cancelled` on a terminal's `auth-response` | shared/src/ws-protocol.ts | n/a | it tells the backend over the socket that a prompt was dismissed, because a closed socket looks like a dropped window; the Rust window closes the link instead |
| Workspace layouts of v0.18.0 | shared/src/workspaces.ts, routes/workspaces.ts | done | `api::workspace`: `PaneTool` on terminal tabs, `auto_title`, monitor and hosts tabs (`WorkspaceViewTab`), `WorkspaceGroupFocus`, `WorkspaceTiling`, `WorkspaceTabView` (`WORKSPACE_MAX_TAB_VIEWS`); written in the key order zod writes |
| Stored shapes of command buttons and local shell profiles | client/src/command-buttons.ts, state/prefs.ts | done | `preferences::{CommandButton, CommandButtonGroup, CommandButtonColor, LocalShellProfileConfig, command_button_group_of, …}` with the limits; here so the importers, which sit below the store, can build them. `muxus_store::prefs` names them as its own |
| Key chords, web page helpers, host monitor rows | shared/src/key-chords.ts, web-pages.ts, host-monitor.ts | not here | the chord parser is the keymap's in `muxus-app`; the other two belong to the web page and monitor features |
| zod validation and limits | shared/src/ws-protocol.ts | done | `validate::Validate` + `parse_value`; zod 4 messages; UTF-16 lengths, JS `trim` |
| Route schemas (metadata patch, login sequence, keyword rules, tunnel, saved host, workspace save) | server/src/routes/{metadata-schema,tunnels,profiles,workspaces}.ts | done | `Validate` impls in `api`; JS regex validity uses an Annex B checker, not V8 |
| Golden JSON vs zod output | ws-protocol.ts, session-profiles.ts + route schemas | done | 193 cases written by the TypeScript of v0.18.0, byte-identical (`tests/it/golden.rs`); two inputs are left out, see "Known differences" |
| ssh:// and telnet:// links | shared/src/connection-links.ts | done | identical error messages |
| gNMI path strings | shared/src/gnmi-path.ts | done | key order kept, UTF-16 error positions |
| Management types | shared/src/management.ts | done | |
| Paste pacing | shared/src/paste-pacing.ts | done | prompt waiting (`PastePromptWait`, `PastePromptWaitSetting`, `paste_pattern_problem`) and the host's Enter key included; the client-only helpers in client/src/terminal/paste-pacing.ts are not ported (terminal view) |
| Session transcript | shared/src/session-transcript.ts | done | UTF-16 offsets |
| Update version precedence | shared/src/update-version.ts | done | |
| Session log file names | shared/src/api-types.ts | done | `session_log_file` |
| Folder paths | server/src/util/folder-paths.ts | done | |
| JavaScript semantics | (implicit) | done | `js`: UTF-16 length/prefix, `trim`, `JSON.stringify` numbers, ISO timestamps |

### muxus-store

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Data folder rules | electron/src/main.ts, server/src/config.ts, session-logging/history-store.ts | done | `paths`: Electron `userData` (`$XDG_CONFIG_HOME/Muxus`, macOS/Windows equivalents), `-development`, server default `$XDG_DATA_HOME/muxus`, `MUXUS_HISTORY_PATH`, history root precedence; macOS/Windows rules unit-tested, not run there |
| Schema + migrations 1–40 | server/src/persistence/database.ts, migrations.ts | done | SQL copied verbatim; a fresh file has the TypeScript schema byte for byte (`tests/it/db_schema.rs`); table rebuilds of v22/v29/v36 (`addWebHosts`, skipped when the table already admits `web`) ported. Migration 40 (`host-source-control`) adds `source_control` to `connection_profiles` |
| Newer database refused | database.ts `migrate()` | done | same error text, file untouched |
| Connected password managers and linked entries (migration 38) | server/src/persistence/database.ts (`password_manager_sources`, `password_ref_json`) | done | `db::passwords` (list by name, create, also under the ID a backup names, update, delete; only how a manager is reached is stored) and `password_ref_for_alias`/`password_ref_for_saved_host`; a stored reference is read as far as it is one (`passwordRefFromJson`). A kind this build does not know is kept as stored |
| Shared host lists and the hosts they keep (migration 39, in Muxus since 0.16.0) | server/src/persistence/database.ts (`shared_session_sources`, `shared_source_id`, `shared_entry_json`) | done | `db::shared_sessions`; see `shared-sessions.md`. `shared_source_for_saved_host` says which list keeps a host, for the rules of 0.16.4 |
| Current TypeScript database opens unchanged | — | done | populated fixture written by the TypeScript of v0.18.0 (schema 40): schema unchanged, all 60 recorded reads equal the TypeScript return values, and the list the TypeScript applied reads as unchanged (`tests/it/db_ts_fixture.rs`) |
| OpenSSH metadata, groups, host order, alias rename | database.ts | done | includes prompt waiting, anti-idle, keys/echo, system OpenSSH, discovery override, icon, source control and (aliases only) fallback jump routes; `system_open_ssh_for_alias`/`_for_saved_host`, `jump_fallbacks_for_alias`, `host_anti_idle`, `host_input_keys`, `open_ssh_host_name`, `saved_host_name` |
| The host list in one read | database.ts (`getOpenSshMetadata` without aliases, the chunked read of a long list) | done | `all_open_ssh_metadata`; `open_ssh_metadata(aliases)` reads the table once for a long list instead of once per alias, in the order asked, skipping absent and repeated aliases |
| Times in UTC | server/src/persistence/sql.ts | done | a time SQLite stored without a zone leaves the store as an ISO string ending in `Z` (workspaces, tunnels, scripts, folders, credentials, password managers, shared lists) |
| Saved hosts (all 8 kinds, web included), native connections | database.ts | done | stored config and metadata JSON round-trip byte for byte |
| Scripts | database.ts (`listScripts`, `saveScript`, `deleteScript`) | done | `list_scripts`, `save_script` (under the ID given, which a restore uses), `delete_script` |
| Workspaces, startup/lock, default names, snapshot pruning | database.ts, routes/workspaces.ts | done | `put_workspace` is the storage side of `PUT /api/workspaces` |
| Terminal snapshots | database.ts, routes/terminal-snapshots.ts | done | |
| Tunnels | database.ts, routes/tunnels.ts | done | |
| Logging policies, history limits, log file settings | database.ts, routes/session-history.ts | done | |
| Folder settings, moves/merges/deletes | database.ts, routes/folders.ts | done | `merge_folder_auth`, `folder_settings_chain`; `folderAuthOptionLines` belongs to muxus-ssh |
| Login sequences + inheritance | database.ts, login-sequence/resolve.ts | done | `resolve_login_sequence` |
| Management requests, desktop identity pins | database.ts | done | `list_all_management_requests` reads the requests of every host at once, for a backup |
| Credential refs, vault header, sealed values | database.ts | done | WAL checkpoint / VACUUM after deletes, as in TypeScript |
| `assertSecretFree` | database.ts | done | |
| Password vault (crypto, policies, secrets) | server/src/security/password-vault.ts | done | scrypt + AES-256-GCM + HMAC key check; TypeScript vaults open in Rust and Rust vaults open in TypeScript (fixtures + `verify.mts`) |
| OS credential store | server/src/security/vault-key-store.ts | partial | same service/account and the same store crates as `@napi-rs/keyring` (Secret Service, then keyutils; Keychain on macOS, Credential Manager on Windows); the real-keyring smoke test is opt-in (`MUXUS_OS_KEYRING_SMOKE=1`); with `zbus-secret-service-keyring-store` 2.0.0 it passed on a GNOME Keyring in a container (2026-12-26), where `@napi-rs/keyring` 2.1.3 and `key_store.rs` also read, overwrote and deleted each other's entries (items with the attributes `service` and `username`); the macOS and Windows backends (`key_store.rs` with `apple-native-keyring-store` 1.0.3 / `windows-native-keyring-store` 1.1.0) are clippy-clean for `x86_64-apple-darwin` and `x86_64-pc-windows-gnu` through `hack/cross-check.sh`, never run there |
| Typing vault secrets | server/src/security/vault-secret-input.ts | done | writers are closures; `TerminalInputs` lives in muxus-session |
| Development database seeding | electron/src/development-database.ts | done | backup API, vault id namespacing, key copy |
| Session history store (async facade, worker thread) | session-logging/history-store.ts | done | async-channel facade, failure listeners, 8 MiB backpressure |
| History root storage (schema, .muxlog segments, zstd, trash) | session-logging/history-worker.js | done | byte-compatible both ways, checked against the TypeScript build |
| History search, preview window, cursors, raw export | history-worker.js | done | FTS prefix, snippet markers, match counts, context anchoring |
| History retention, quota and maintenance | history-worker.js | done | same thresholds and warning text; the Windows disk space (`GetDiskFreeSpaceExW`, `disk.rs`) is clippy-clean for `x86_64-pc-windows-gnu` through `hack/cross-check.sh`, never run there |
| Crash recovery and v6 legacy import | history-worker.js | done | then `Database::finalize_session_history_separation` |
| `client-state.json` store | electron/src/main.ts | done | key order, 0600, tmp + rename |
| Prefs envelope + rehydrate | client/src/state/prefs.ts, zustand persist | done | 13 byte-equal golden cases recorded from the store of v0.18.0 (v0, v8, v15, v17, v19, v20, v22 with chosen and with malformed values, v23, a newer version, none, bad JSON, empty) |
| Prefs migration v0–23 + merge | client/src/state/prefs.ts | done | `PREFS_VERSION` 23. Keys of 0.16 to 0.18: `lightTheme`, `darkTheme` (`prefs::appearance`), `wslHostPlacement`, `middleClickAction`, `confirmDisconnectOnClose`, `sourceControlEnabled`, `sourceControlRemote`, `sourceControlRefreshSeconds`, `sourceControlOffHosts`, `rexStayConnected`, `confirmRexEnd`, `keptTabCloseAction`, `newTerminals`, `rexOpenLinks`, `groupTabs`, `macOptionAsMeta`, `monitorColumns`, `monitorSort`, `monitorIntervalMs`, `monitorKeptHosts` (`prefs::monitor`), `sidebarRailPinned`, `sidebarHostView`, `sidebarHostGrouping`, `hostsTabView`, `hostsTabSort` (`prefs::hosts_table_sort`), `fileBrowserView`, `fileBrowserOpenGesture`, `fileBrowserLocalSide`, `workloadGrouping`, `srLanguageServer`. `fileBrowserPosition` and `sftpPanelWidth` are no longer stored |
| Window themes and the terminal colors that follow them | client/src/appearance.ts, state/prefs.ts | done | `LightTheme`, `DarkTheme` with the terminal scheme each brings; an empty `lightTerminalScheme`/`darkTerminalScheme` follows the window theme (`PrefsState::{theme_id_for_mode, terminal_scheme_id_for_mode}`); Classic and Graphite of older files become Dark |
| Command buttons | client/src/command-buttons.ts | done | `shortcut` kept and de-duplicated here; dropping a shortcut that is not a bindable chord or that the shell owns needs the chord parser and happens in muxus-app (`keymap::command_buttons::keep_bindable_shortcuts`, on load and import) |
| Highlight profiles + built-ins | client/src/highlight-profiles.ts, builtin-highlight-profiles.ts | done | the Nokia SR OS rules of 0.16.1 included; stored shape, file format and validation here with the regex check injected by the caller; the checks, the JSON rule editor's parsing and the matching are `muxus_term::highlight_profiles` and `muxus_term::keywords` (`terminal.md`) |
| Custom terminal schemes | client/src/terminal/custom-schemes.ts | done | stored shape, files and color arithmetic here; the conversion to a terminal theme is `muxus_term::custom_schemes` (`terminal.md`) |
| Layout helpers | host-stats.ts, sidebar-width.ts, sftp-panel-width.ts, interface-zoom.ts | done | |
| Window placement files | electron/src/main.ts, window-placement.ts | done | |
| HTTP routes | server/src/routes/* | n/a | by design: there is no HTTP server; each route's logic is a `muxus_session::Backend` method over this store (`crates/muxus-session/src/routes/`, see `session.md`) |
| Plain-text session log files, recorder, normalizer | session-logging/{session-log-file,session-recorder,terminal-text-normalizer}.ts | done | in muxus-session, not the store: `muxus_session::logging::{log_file, recorder, normalizer}` (`session.md`) |

## Data compatibility evidence

- **Schema:** `tests/fixtures/db/ts-fresh-schema.json` and `ts-finalized-schema.json` were written by the
  TypeScript `MuxusDatabase`; a Rust-created file matches them object for object, SQL text included.
- **Reads:** `ts-populated.sqlite3.zst` was populated through the TypeScript API; every read method returns
  the JSON the TypeScript returned (`ts-populated.expected.json`), and re-saving every JSON column writes
  identical text.
- **Vault:** `tests/fixtures/vault/` holds a startup-policy vault and a default-KDF never-policy vault
  created by the TypeScript `PasswordVault`; Rust unlocks both and reads every value. A vault exported by
  this build (`exports_a_vault_for_the_typescript_build`) was opened by the TypeScript build with
  `verify.mts`: every value matched.
- **History:** `tests/fixtures/history/ts-root/` is a TypeScript-written history root; a Rust-written root
  was read by the TypeScript store (see `check-rust-root.mts`).
- **Prefs:** `tests/fixtures/prefs/rehydrate-cases.json` was recorded from the real zustand store.
- **Messages and route bodies:** `crates/muxus-core/tests/fixtures/zod-golden.json` holds what the zod
  schemas of v0.18.0 return for 193 inputs.
- The generators are kept beside the fixtures (`generate.mts`, `generate/`); they expect the TypeScript
  checkout at `../muxus` (or `MUXUS_TS_ROOT`) and a scratch `HOME`, and run with the checkout's own
  loader (`node --import tsx`, from its `server` directory). The generator of `zod-golden.json` imports
  by relative path only: from a worktree, run a copy as its header says.

## Backups

A backup is written and restored by `muxus-app` (`features/settings/data_transfer`, the port of
`client/src/data-transfer.ts`, `transfer-format.ts`, `transfer-preferences.ts` and `transfer-restore.ts`)
over the routes of `muxus-session`. A file of either build is read by the other.

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| File format `muxus-backup` version 2: hosts of both stores, host order, tunnels, logging, history and log file settings, folder settings, shared host lists | transfer-format.ts | done | |
| Password managers, and the entry each host logs in with | transfer-format.ts, transfer-restore.ts | done | `passwordManagers` (how a manager is reached, never a password) and `passwordRef` in a host's metadata: `null` in the file takes the link away, a file without the key or with a malformed one leaves it. A manager is connected under its ID before the hosts that point at it; a kind this build does not know is counted as skipped |
| Workspaces | transfer-restore.ts | done | layout, groups, lock and the startup choice. A workspace open in a window is left as it is, whatever was chosen; the startup workspace follows the file when replacing or when this computer has none |
| Scripts and saved NETCONF and gNMI requests | transfer-restore.ts | done | restore category "Scripts and saved requests"; `Backend::all_management_requests` |
| Source control per host, host icons, algorithm lists | data-transfer.ts | done | the algorithm lists also become option lines in the OpenSSH export |
| Settings: 95 keys, each with its check | transfer-preferences.ts (`PREFERENCE_RULES`) | done | `sanitize`: a value that fails its check is dropped and the rest restored. `interfaceZoom` and `debugMode` stay on the computer. `fileBrowserPosition` and `sftpPanelWidth` of older backups are left out |
| Restore review: six parts, keep or replace | DataTransferSection.tsx | done | "App settings", "Connections", "Tunnels", "Logging settings", "Workspaces", "Scripts and saved requests" |

Tests: 119 in `features/settings/data_transfer` (the cases of data-transfer.test.ts, transfer-hosts.test.ts,
transfer-layout.test.ts, transfer-library.test.ts and transfer-preferences.test.ts, against a sandboxed
backend) and the three bus cases of workspace-sync.test.ts in `features/workspaces/sync.rs`.

Differences from the Electron build:

- After a restore that included workspaces, every window reads the workspace list again; the Electron
  build announces a change only when a workspace was written.
- Password managers, scripts and saved requests that a restore wrote are shown the next time their
  view reads them; the Electron build drops its cached lists at once.

## Known differences and decisions

- serde writes an internally tagged enum's tag first. Stored JSON whose TypeScript key order differs
  (login sequence steps, workspace tabs and nodes) has hand-written serializers, so stored bytes match;
  in-process message types keep serde's order, which no file depends on.
- `serde_json` is built with `preserve_order` (feature unification applies to the whole workspace) so
  arbitrary stored JSON keeps the key order the TypeScript wrote.
- Saved-host rows whose stored profile this build cannot parse are left out of `list_saved_host_profiles`
  instead of failing the whole list.
- A stored prompt-wait timeout or anti-idle interval that is not a whole number is read as unset; the
  TypeScript keeps any number, but only ever writes whole ones.
- The store is synchronous (`Database` is `Send + Sync`, one connection behind a mutex); the vault blocks
  on scrypt and the keyring. Async callers use `spawn_blocking`. The history store is async.
- Two inputs are left out of the zod golden cases. A password-manager entry without a `title` is refused
  by zod and read here with an empty one, as a stored row is. A terminal's `auth-response` has no
  `cancelled` (see the table).
- A saved host's profile is every session profile but a local shell, as in the TypeScript, but the two
  are separate enums here; `SavedHostSessionProfile::{to_session_profile, from_session_profile}` convert.
- The OS keyring is chosen like `@napi-rs/keyring` 2.1: Secret Service through the same keyring-rs store
  family (zbus flavour, no libdbus), else kernel keyutils. A key is stored as bytes, so the store files
  it as `application/octet-stream` (the binding files `text/plain`); neither reads the content type.

## Public API (for other crates)

- `muxus_core::api` — every domain/REST type (hosts, saved hosts, metadata patches, folders, login
  sequences, keyword highlighting, workspaces + `WorkspaceSaveRequest`, tunnels/forwards, vault status,
  session history, diagnostics, SFTP/editor, app/window/update types). New with v0.18.0:
  `is_algorithm_list`, `SAVED_HOST_ALGORITHMS`, `saved_host_algorithm_options`; `PaneTool`,
  `WorkspaceViewTab`, `WorkspaceGroupFocus`, `WorkspaceTiling`, `WorkspaceTabView`; `DiskIoStats`,
  `HostGpuSample`, `SftpCopySource`, `SftpCopyRequest`, `WslDistributionRequest`.
- `muxus_core::protocol` — profiles, `TerminalClientMessage`/`TerminalServerMessage`,
  `DesktopClientMessage`/`DesktopServerMessage`, `ManagementClientMessage`/`ManagementServerMessage`,
  `AuthPromptInfo`, `HostKeyChallenge`, constants, `parse_session_profile`, `parse_terminal_client_message`.
- `muxus_core::validate` — `Validate`, `parse`, `parse_value`, `ValidationError`.
- `muxus_core::{js, stream, management, connection_links, gnmi_path, paste_pacing, paste_prompt,
  anti_idle, input_modes, environments, wsl, local_files, preferences, appimage_env,
  session_transcript, session_log_file, update_version, folder_paths}`.
- `muxus_store::Database` (`open`, `open_in_memory`, every repository method), `muxus_store::db::*` row and
  input types, `DbError`. New with v0.18.0: `all_open_ssh_metadata`, `open_ssh_host_name`,
  `saved_host_name`, `shared_source_for_saved_host`, `list_all_management_requests`,
  `create_password_manager_source` with an optional ID.
- `muxus_store::vault::{PasswordVault, VaultOptions, VaultError, SecretInput, VaultKeyStore,
  SystemVaultKeyStore, MemoryVaultKeyStore, ssh_password_account, folder_password_account,
  desktop_password_account, …}`, `vault::secret_input`.
- `muxus_store::history::{SessionHistoryStore, HistoryOpenOptions, HistoryEvent, PartPolicy,
  SessionHistoryQuery, SessionStatePatch, HistoryError}`.
- `muxus_store::prefs::{PrefsStore, PrefsState, ClientStateFile, PrefsDocument, migrate_prefs_state, …}`;
  `prefs::appearance::{LightTheme, DarkTheme, saved_light_theme, saved_dark_theme}`,
  `prefs::monitor::{MonitorColumn, MonitorSort, MonitorSortKey, HOST_MONITOR_INTERVALS_MS, with_monitor_column,
  next_monitor_sort, …}`, `prefs::hosts_table_sort::{HostsTableColumn, HostsTableSort, next_hosts_table_sort}`,
  and in `prefs::state` the choices `MiddleClickAction`, `MacOptionAsMeta`, `SidebarHostView`, `SidebarHostGrouping`,
  `HostsTabView`, `NewTerminalKind`, `KeptTabCloseAction`, `RexOpenLinks`, `FileBrowserView`,
  `FileOpenGesture`, `WorkloadGrouping`, `SourceControlHostChoice`, `WslHostPlacement`.
- `muxus_store::paths::{Environment, AppPaths, server_default_database_path, history_root, …}`,
  `muxus_store::development::seed_development_database`, `muxus_store::ids`.

## Attribution

No third-party code was adapted. Everything here is ported from Muxus itself (MIT); the built-in
highlight profiles and scheme metadata are data from the TypeScript client.
