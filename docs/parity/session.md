# Parity: session (`muxus_session::Backend`)

The in-process replacement for the Node server: `server/src/app.ts`, `server/src/routes/*`,
`server/src/ws/{terminal-socket,terminal-inputs,paste-pacer,sftp-lease-socket}.ts`, the data
folder choice of `electron/src/{main,development-database}.ts`, and the backend-facing parts of
`client/src/connection-recovery.ts`. The transport-side modules (`logging`, `login_sequence`,
`diagnostics`, `stats`) are tracked in `transports.md`.

Run the tests with:

```bash
cargo test -p muxus-session
```

Every backend test runs against a sandbox (`BackendOptions::sandbox`): its own data folder and
home, an in-memory vault key store, no SSH agent, local shells with a scratch `HOME`. SSH tests
use the in-process server of `muxus_ssh::testing` (feature `testing`); Telnet tests a loopback
console; nothing touches the real user environment or a real host.

## Status

| Feature | TypeScript source | State | Notes |
|---|---|---|---|
| Backend, runtime, threading model | `server/src/app.ts` (`buildApp`), `server.ts` (`startServer`) | done | Own multi-thread runtime (or a caller's `Handle`); every method spawns onto it and returns an executor-agnostic future. Start-up order as `buildApp`: data folder, database, vault `initialize`, X11, connection manager (store-backed lookups), forward manager, history open, `finalize_session_history_separation`, snapshot pruning, tunnel autostart. `shutdown` = `onClose`. |
| Update check off without a feed | `routes/app.ts` (`/api/app/update-check`) | done | `BackendOptions::from_process` reads the manifest from `$MUXUS_UPDATE_FEED/latest.json` only; without the variable the check answers `not-available` with reason `disabled` (About: "No updates are published for this build."), because `UPDATE_MANIFEST_URL` lists the Electron releases. |
| Data folder (release, development, override) | `electron/src/main.ts`, `development-database.ts` | done | `data_dir::DataLocation`: release uses `AppPaths::installed` (shared with the TypeScript build); debug builds and `MUXUS_DEV=1` use `<appData>/Muxus-rs-development`, seeded with `seed_development_database` (SQLite backup API, so a running Electron Muxus's WAL is included) and `client-state.json` (read whole, renamed into place) on every start, history inside it; `MUXUS_DATA_DIR` overrides and never seeds; `MUXUS_HISTORY_PATH` still forces the history root. `tests/it/development_seed.rs`: an installed backend keeps running while a development backend seeds from it; hosts, folder passwords (vault with an automatic key copied under its `development:` id) and preferences come over. |
| Preferences and other `client-state.json` items | `electron/src/main.ts`, `store-bridge.ts` | done | The backend owns the `PrefsStore` of its data folder: `prefs`, `set_prefs`, `reload_prefs`, `client_state_item`, `set_client_state_item`, `paths`. Window placement files stay with the app (`AppPaths` tells it where). |
| App info, X11 status/settings | `routes/app.ts` | done | |
| Update check (manifest, release URL trust, caching, force) | `routes/app.ts` | done | hyper + rustls (webpki roots) GET with redirects; one check per run shared by every caller, `force` starts a fresh one with `?t=`. Tested against a loopback manifest server. |
| Log viewer (entries, debug switch, clear) | `routes/logs.ts`, `app.ts` `baseLogLevel` | done | `logging::level`: process-wide level with `LOG_LEVEL` as base; the app installs `logging::subscriber::install_app_subscriber` (`main.log` and the viewer; Muxus records at the level, other crates' errors only). SFTP failures, terminal session ends and remote desktop sessions are logged. |
| WSL distributions, serial ports | `routes/local-shells.ts`, `routes/serial.ts` | done | Delegates to `muxus-local` / `muxus-serial` (port sorting tested there). A distribution is listed, started and stopped by `Backend::{wsl_distributions, wsl_start, wsl_stop}` (`muxus_session::wsl`; “WSL distributions as hosts” in `transports.md`). |
| Connection diagnostics | `routes/diagnostics.ts` | done | Dial plan → `DiagnosticHop` (ProxyCommand expanded); 422 for a broken plan. Probes use the backend's environment and home, so a sandbox never asks the real agent. |
| Whether an address accepts a connection (0.18) | `routes/diagnostics.ts` (`/api/diagnostics/reachable`, `tcpReachable`) | done | `Backend::reachable(host, port)` → `ReachableResponse`: one TCP connect within 2.5 s, nothing sent, a bracketed IPv6 literal taken as the bare address; 400 "invalid reachability request" for an empty or over-long host or port 0. tokio tries a name's addresses one after the other where Node races the families (`autoSelectFamily`); the 2.5 s cover all of them. The caller (a web page that tries a direct connection before its gateways) is the web package's. |
| Host stats (local, SSH, shared readings) | `routes/host-stats.ts` | done | Remote reading over `ConnectionCommand` (`RemoteCommand` on a `ManagedConnection` exec channel). |
| Folder settings and folder passwords | `routes/folders.ts` | done | All six routes; vault relabel/delete follow moves and deletes. |
| Forwards, connections | `routes/forwards.ts` | done | Forward list returned as a `Vec` (the `{ forwards }` wrapper is dropped); live updates through `Backend::subscribe_forwards`. |
| Saved tunnels | `routes/tunnels.ts` | done | `tunnel_changed` after save/delete. |
| Saved hosts, host order, metadata schema | `routes/profiles.ts`, `host-order.ts`, `metadata-schema.ts` | done | Schema checks are core's `Validate` impls. |
| Terminal snapshots | `routes/terminal-snapshots.ts` | done | Body-size limit has no in-process meaning; the 512 000-character cap stays. |
| Workspaces | `routes/workspaces.ts` | done | `put_workspace` from the store; `workspace-not-found` / `workspace-locked` codes. |
| Password managers (list with states and installed kinds, connect, edit, disconnect, unlock, lock, entries with `sync`) | `routes/password-managers.ts`, `app.ts` | done | `routes::password_managers`; `ApiError` carries the route's status and `password-manager-<problem>` code. `Shared::password_managers` is one `muxus_passwords::PasswordManagers` over the database (`adapters::StorePasswordSources`), with `~` standing for the backend's home, disposed on shutdown. SSH logins read linked entries through `adapters::LinkedEntries`; RDP, VNC and gNMI logins read the saved host's entry first (`adapters::linked_host_password`), then the vault. `tests/it/password_managers.rs`: the route tests, and `password-manager-login.test.ts` end to end against the KeePassXC database and the SSH test server |
| Shared sessions links (list, follow or change, remove, read a link or file, apply a list, one whole check) | `routes/shared-sessions.ts`, `shared-sessions/fetch.ts` | done | `routes::shared_sessions` and `shared_sessions` (the reader); see `shared-sessions.md`. `tests/it/shared_sessions.rs`: every case of `shared-session-routes.test.ts`; `tests/it/shared_sessions_portal.rs` against nginx in a container |
| Password vault (status, create, repair, unlock, policy, master password, credentials, secrets, send secret, reset) | `routes/password-vault.ts` | done | `sendVaultError` mapping in `ApiError::from(VaultError)`. `send_vault_secret` types into sessions through `TerminalInputs`, never through the recorder. |
| Session history (search, storage, log files, suggest, policies, detail, raw/clean/replay exports, pin, label, delete) | `routes/session-history.ts` | done | Exports return `SessionLogExport { file_name, content_type, body }` instead of HTTP headers. |
| SSH config (list with folder defaults + metadata, upsert/rename, bulk patch, preview, delete, bulk delete, host metadata, keys) | `routes/ssh.ts` | done | `localeCompare` order via the new `muxus_core::collate`. |
| SFTP routes and the detached window lease | `routes/sftp.ts`, `ws/sftp-lease-socket.ts` | done | Thin wrappers over `muxus_ssh::sftp::SftpService` run on the backend runtime; downloads stream through `SftpDownloadStream` (chunks over a channel); `sftp_upload_drop` runs the client's drop orchestration. No backend-level SFTP test (the service is tested in `muxus-ssh`). |
| Local file editor and clipboard images | `routes/local-files.ts` | done | |
| Saved management requests | `routes/management-requests.ts` | done | `Backend::{management_requests, save_management_request, delete_management_request}` (`muxus_session::management`) over `muxus_mgmt::library` and the database (`keeps_the_request_library`). |
| Terminal sessions: connect, dial, attach | `ws/terminal-socket.ts` | done | `Backend::open_session(first message) -> SessionHandle`. Message order documented in `muxus_session::terminal`. |
| SSH sessions (prompts over the session, summary with started config forwards, health, transport loss, forwards stop with the last terminal) | `terminal-socket.ts` | done | `ConnectIo` on the session's control channel. Output only flows after `ready`. Deliberately not as TS: a `resize` is never taken as the answer to an auth or host-key prompt (TS cancelled the prompt, or rejected the key), and the newest one from before the session is attached reaches it once it is (TS dropped it, so the remote pty kept the size the window had when the connect started). `ControlChannel::push`, test `a_resize_while_connecting_waits_for_the_session_and_answers_no_prompt`. |
| Local, Telnet, serial sessions | `terminal-socket.ts` (`attachTerminalTransport`) | done | Serial session tested end to end over a pty pair. |
| Dial mode (ready after post-auth password saving, lease handed to forwards) | `terminal-socket.ts` | done | Found and fixed a race in `muxus-ssh` where `wait_for_post_auth` could return before the vault save finished. |
| Transferable sessions (prepare/cancel transfer, attach replay, held output tail, reattach grace, explicit close) | `TransferableTerminalSocket` | done | Dropping a `SessionHandle` is the unexpected renderer close (grace); `close()` ends at once. |
| Output backpressure | `terminal-socket.ts` (`BACKPRESSURE_HIGH`), `ws/local-terminal.ts` (0.16.3) | done | Unread output per handle + held tail; the transport is paused above 4 MiB until below 2 MiB (50 ms poll while paused, none otherwise, as TS). A local shell was covered from the start: its output reaches the session over a bounded channel, so a pump that waits stops the pty reader and with it the shell (node-pty needed `pause()`/`resume()` and a queue for it in 0.16.3). `sends_the_last_output_of_a_shell_that_exits_while_the_window_is_behind` (`terminal-socket-local-exit`): 6 MiB behind a window that reads nothing for 1.5 s, then the last line and the exit, in that order and complete. The node-pty cases of `terminal-socket-flood` ("keeps a shell paused after it switches to another user", "lets a paused shell drain before killing it") are about its pause handle and have no counterpart. |
| Output that is ready goes on together (0.18) | `transports/output-burst.ts`, `terminal-socket.ts` (`GATHER_BYTES`) | done | `terminal::link::TransportOutput`: what a transport has already queued is joined into one piece of at most 64 KiB before it is recorded and sent; nothing waits for more (no timer, where TS gathers a local shell's output for up to 1 ms). Numbers before and after in `terminal-perf.md` ("The session's side of a flood"). |
| A flood is recorded in full (0.16.3) | `terminal-socket.ts` (`historyBehind`), `session-recorder.ts` | done | Every pump waits for `SessionRecorder::history_caught_up()` after the window's room: while the history writer's queue is half full the transport stands still (woken by the store, polled every 50 ms), and only a writer that finished nothing for 5 s is given up on (logging suspended, as before). Without the wait a 48 MiB `yes` flood ended in "Session logging suspended: the history write queue is full."; with it the recording is complete (`a_flooding_local_shell_is_recorded_in_full_instead_of_suspending_logging`, and the recorder cases of `terminal-socket-flood` in `session_recorder.rs`). |
| Logging goes on across an automatic reconnect (0.18) | `terminal-session.ts` (`connect.logging`), `session-recorder.ts` (`carried`) | done (session) | `Connect.logging` (`CarriedLogging`: enabled, paused, captureInput, logFilePath) starts the new session's recorder in the state the dropped one had and appends to the same log file, whatever the policy says. The window has to send it on a redial (`carriedLogging` in `client/src/components/terminal/terminal-session.ts`): the app's part. |
| A terminal closed while it connects (0.18, Ctrl+C) | `terminal-session.ts` (`abandoned`), `terminal-socket-prompts`, `cancelled-dial.test.ts` | done (session) | Closing the handle drops the connect future: a host that hangs is hung up on at once, open prompts end, and the next attempt dials anew (`closing_a_connecting_terminal_hangs_up_on_a_host_that_does_not_answer`). Still open elsewhere: the key itself and the "Cancelled." line (`cancelConnecting`, the app's terminal code), and in muxus-ssh a dial that another terminal also waits for must go on for it (`DialWaiters`; today that terminal dials again itself). |
| Quiet dials (0.18) | `terminal-session.ts` (`connectMsg.quiet`) | done (session) | `Dial.quiet`: prompts and unknown host keys are declined without a frame, the session ends with `exit { code: 1, reason: failed, unanswered: true, message: "The login asks for something only you can give." }` (or the dial's own error, without `unanswered`), logged at debug only. `ConnectIo::unattended` and `ConnectOptions.unattended` (a security key that wants a touch) are muxus-ssh's. A dial is let go with its window instead of being kept for the reattach grace. |
| Session forwards stop with the last terminal (0.18) | `terminal-session.ts` (`leaseCount(conn.id, ['terminal'])`) | done | Only terminal leases count, so a background login on the same connection keeps no config forward alive. |
| Kept terminals | `ws/kept-terminal.ts`, `transports/buffered-terminal.ts` | done with those packages | They exist for Rex and tmux tabs: `terminal/run/rex.rs` ([rex.md](rex.md)) and `terminal/run/tmux.rs` ([tmux.md](tmux.md)). What they take from `attach_transport`: extra `ready` fields (`kept`, `wsl`, host, user, sftp), an ending hook (reason, message, code), `colors` forwarded to the transport, and notices turned into `kept-session`, `terminal-size`, `terminal-cwd` and `rex-open`. The facade replays `terminal-cwd` to a window that returns. |
| Backend start does not wait for the login shell (0.18) | `server/src/environment-gate.ts`, `electron/src/main.ts` | done | `BackendOptions::local_environment_source`: the environment is asked for by the first local terminal, system `ssh` or opened link, on a blocking thread; app info answers from the process environment meanwhile (`a_local_shell_waits_for_an_environment_that_is_still_being_read`). The app passes its login-shell import as the source instead of joining it before `Backend::start`. |
| Paced paste with drain | `ws/paste-pacer.ts`, `drainedWriter` | done | `TransportFeedback::until_written` replaces `drain()`. All of `paste-pacer.test.ts` ported (paused tokio clock). A paste sent in the same tick as a cancel stays queued for the next run; line breaks go out as the paste's `enterKey`. |
| Pastes that wait for the prompt and stop at a rejected line | `ws/paste-pacer.ts`, `ws/paste-prompt.ts` | done | `terminal::paste_prompt::PastePromptWatch` reads output through the login sequence's `TerminalTextStream`; a line's answer wakes the pacer at once (the TypeScript checks it one event-loop turn later, so the ported timings are 1 ms sooner). Regex runs are bounded by fancy-regex's backtrack limit and a deadline over one check; a plain pattern runs on the linear engine and never times out, so the timeout tests use a lookaround. `stopped` progress carries `message` and `stopId` and is recorded as `Paste stopped: …`. |
| Anti-idle | `ws/anti-idle.ts`, `terminal-socket.ts` (`startAntiIdle`) | done | `terminal::anti_idle::AntiIdleTimer` on tokio's monotonic clock; any input (typed, pasted, backend-typed) starts the wait over; held while a paste or login sequence types; Telnet and serial wait for the first input; the host's Enter is read at each send. |
| Host keys for backend typing and the SSH pty | `ws/terminal-inputs.ts`, `security/vault-secret-input.ts`, `login-sequence/runner.ts`, `connection-manager.ts` (`terminalPtyOptions`, `listedMetadataAliasFor`) | done | `TerminalInputs::target` carries the host's Enter key; vault secrets and login sequence send steps press it; `connect_shell_for_keys` advertises VERASE ^H for a host whose Backspace sends it. The keys come from the saved host or `listed_metadata_alias_for` (the sorted host list's first entry naming the alias). |
| BREAK with its result | `answerBreak` | done | Telnet (IAC BRK) and serial report through `TransportFeedback`. SSH answers `ok: false, "BREAK is not available over SSH."`, as 0.18 does since it moved to its own engine: the window offers BREAK on serial and Telnet lines only (`client/src/terminal/send-break.ts`, the app's). |
| Terminal inputs registry | `ws/terminal-inputs.ts` | done | |
| Session logging and login sequences per session | `terminal-socket.ts` | done | Recorder from the host's policy; `set-logging`/`set-title`; login sequences (host, then folder) start before `ready`, now reported synchronously like the TypeScript `async` call. |
| Connection recovery decisions | `client/src/connection-recovery.ts` | done | `muxus_session::recovery`; all of `connection-recovery.test.ts` ported, with 0.18's: `session_end_heading` ("could not start", "could not connect", "connection lost"), `reconnect_prompt(diagnose, kind)` ("Press any key to start it again" for a local shell), the countdown that names Ctrl+C, `ENDED_SESSION_ROOM` and `ended_session_line`, and `recovery_words` (the clickable phrases, as byte ranges of the line). The redial, the keys and the clicks are the app's terminal code; it still writes its own heading and does not handle Ctrl+C yet. |
| Paste: keys and focus reports during a bracketed paste (0.17, #484) | `ws/paste-pacer.ts` (`hold`), `terminal-socket.ts` | done | Input that arrives while a paced paste is inside its bracket is kept (64 KiB at most) and written right behind the end marker, before the next queued paste; nothing is kept for a paste without a bracket. |
| Early answers, `util/dial.ts` | `util/early-answers.ts`, `routes/app.ts` (`/api/early-answers/:id`), `util/dial.ts` | n/a | An HTTP upload's answer that Windows loses with the connection: there is no HTTP connection here, a refused upload returns its error. `dial.ts` only changed to the new engine's types. `script-runs.ts` likewise (same behaviour, same tests). |
| Store and SSH adapters | `app.ts` wiring | done | `adapters`: `StoreVault` (`muxus_ssh` `PasswordVault` + `SecretVault`), `StoreHistory` (`HistorySink`), `StoreLoginSequences` (`LoginSequenceSource`), `StoreFolderAuth` (`FolderAuthSource`), `ConnectionCommand` (`RemoteCommand`), `diagnostic_hops`. |
| WebSocket keepalive pings, 30 s connect timeout, bearer token, CSP headers, static files | `app.ts`, `terminal-socket.ts` | n/a | Only meaningful for an HTTP server. |

### Ported tests

`app-routes`, `diagnostics-routes`, `folder-settings` (route half), `host-order-routes`,
`local-files`, `logs-routes`, `password-vault-routes`, `profile-routes`, `session-history-routes`,
`ssh-routes`, `terminal-snapshot-routes`, `tunnel-routes`, `workspace-routes`, `paste-pacer`,
`paste-prompt`, `anti-idle` (timer and input), the socket cases of `terminal-socket-anti-idle`,
`terminal-socket-host-keys` and the prompt-waiting cases of `terminal-socket-paste` (over SSH and
Telnet, a representative subset),
`terminal-socket-break`, `terminal-socket-dial` (with the quiet dials, the folder replay and the
forward cleanup of 0.18), `terminal-socket-paste`, `terminal-socket-local-exit`, the history
cases of `terminal-socket-flood`, the session half of `cancelled-dial`, `login-sequence-ssh`,
`connection-recovery`, the reachability cases of `diagnostics-routes`; the backend part of `tunnel-reconnect` (a saved tunnel starts with the
backend from a vault password); end-to-end SSH, local, Telnet and serial sessions. `serial-routes`
is covered in `muxus-serial`, `sftp-lease-socket` and the SFTP routes in `muxus-ssh`, the rest of
`connection-session` in `muxus-ssh`. Bearer-token cases have no in-process equivalent.

## Follow-ups made in finished crates

- `muxus-core` (additive): `stream::TransportFeedback` on both stream ends (counted written input
  for drains, `BreakOutcome` per BREAK); `shell_integration` (the zsh/bash shims and
  `SHELL_CWD_REPORT`, byte-identical); `platform::Platform` (with Node's names);
  `collate::locale_compare` (the app's `localeCompare` approximation, shared).
- `muxus-telnet`, `muxus-serial`, `muxus-local`, `muxus-ssh` report drains and BREAK outcomes
  (serial drains with `tcdrain` after each write; `BreakObserver` still works).
- `muxus-local` and `muxus-ssh` use the core shims (the SSH install hash is unchanged);
  `muxus-local::Platform` and the diagnostics `Platform` are the core enum.
- `muxus-ssh`: `testing` feature exposes the test SSH/SFTP servers; `shell::pump` declares its
  feedback before it runs; fixed the post-auth race above.
- The vault account encoders were not moved: the session uses the store's copies, the SSH crate
  keeps its own (identical, tested in both).

## Attribution

No third-party code was adapted. `muxus_core::collate` is the app's own sorting code.
