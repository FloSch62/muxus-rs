# Parity: dialogs B (import, forwarding, logs, vault, notices)

Feature folders under `crates/muxus-app/src/features/`: `import`, `forwarding`,
`logs`, `vault`, `notices` (one `pub mod` line each in `features/mod.rs`).
Every read and write goes through `muxus_session::Backend`; the views use the
`muxus-ui` widget kit and theme tokens only.

```bash
cargo test -p muxus-app --lib -- \
  features::import features::forwarding features::logs features::vault features::notices   # 73 tests
cargo build -p muxus-app --example scenes
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=review out.png -- target/debug/examples/scenes import
```

Examples (`MUXUS_THEME=dark` for the dark variants): `import` (`mobaxterm`,
`securecrt`, `review`), `forwarding` (its scenes are listed in
[forwarding.md](forwarding.md); web-01 is an in-process SSH server reached
through a `ProxyCommand`, so its ssh_config `LocalForward` really runs and the
panel shows the demo host name), `logs`,
`vault` (`secret`, `send` with `MUXUS_AT=x,y`, `unlock`), `notices`
(`update`, `rename`). All start a sandboxed backend on the demo data of
`hack/demo-env.mjs` (`host_editor::demo`); nothing touches the real home.

## Logic (UI-free, tested)

| Feature | TypeScript source | Status | Note |
|---|---|---|---|
| Applying an import (fresh existing hosts, keep/replace, ssh_config upsert + metadata patch, saved host put + metadata patch, host order) | data-transfer.ts `restoreImportedConnections` | done | `import::apply`; uses existing Backend methods (no `import_apply.rs` needed); the local shell profiles and button bars of a SecureCRT file go into the preferences (the review lists the bars with their notes, each with its checkbox, and the chosen ones are imported; see `import.md`); tests import a MobaXterm file into Muxus storage and into ssh_config, then keep and replace on a second run |
| Import dialog model (vendor copy, size check, selection, search, conflicts, skipped paging, toasts) | SessionImportDialog.tsx | done (elsewhere) | `muxus_import::review` (import crate) |
| Forwarding: the rules of the panel, of a forward rule and of the tunnel editor's draft, when the lists are read again, tunnel start | ForwardingPanel.tsx, forward-rule.ts, forwarding-refresh.ts, TunnelEditorDialog.tsx, api/tunnels.ts, api/dial.ts | done | at v0.18.0 in [forwarding.md](forwarding.md): `forwarding::{model, rule, refresh, tunnel_draft, start}`, 43 tests |
| Log viewer (level filter ranks, text filter, `formatLogEntry`, export document, debug notice, follow-to-end rule) | LogViewerDialog.tsx, api/logs.ts | done | `logs::model`, 4 tests |
| Sending a vault secret (unlock retry loop, error codes, toasts, vault refresh) | vault-secret-send.ts, vault-secrets.test.ts "sending a secret" | done | loop is `command_buttons::run::send_secret_to_terminals`; `vault::send` adds the unlock prompt, toasts and `SecretSender`; 4 tests against a sandbox backend with a real vault (Credential policy), a real secret and a live local shell |
| Secret dialog rules (description, submit label, value sent only when changed, maxLength) | VaultSecretDialog.tsx | done | `vault::secret_dialog`; checks shared with `settings::view::passwords::secret_problem` |
| Send-secret menu rules (empty lines, keyboard focus moves) | SendSecretMenu.tsx | done | `vault::send_menu`, 2 tests |
| Startup unlock | PasswordVaultStartupUnlock.tsx, password-vault-startup.ts | done | rule is `settings::vault_startup` (tested there) |
| Update notices (in-app updater decisions, keys, persistence, Store, actions) | update-notice.ts, UpdateNotification.tsx | done | `notices::update_notice`; update-notice.test.ts ported + action table |
| Connection diagnostics text (marks, grouped labels, padding, sanitising, progress, settle line) | terminal/connection-diagnostics.ts, TerminalViewImpl.tsx `diagnoseFromTerminalInput` | done | `notices::diagnostics`; connection-diagnostics-format.test.ts ported + an end-to-end Telnet diagnosis against a closed loopback port |
| Tab strip overflow (tolerance, arrows, scroll step, wheel, reveal) and rename rule | TabStrip.tsx | done | `notices::tab_strip`, 4 tests |
| Session logging policy UI bits | session-logging-policy.ts | n/a | drafts ported by the settings (`settings::draft`) and host editor (`logic::session_logging`) features, which draw the fields |
| Tab transfer UI parts | tab-transfer.test.ts | n/a | drag payload and drop handling belong to the window's tab strip (app core) |
| Vault auth prompts (`vault-unlock`, `vault-create`, `vault-repair`) | AuthPromptDialog.tsx | done (elsewhere) | `ui/prompts.rs` already handles all three (create checks, "Create vault") |

## Views

| Screen | TypeScript source | Status | Note |
|---|---|---|---|
| Session import dialog (source cards, local MobaXterm card on Windows, file picker, review with skipped list + pager, storage and conflict radios, filter, select all, rows with kind/folder chips and "Already exists", busy spinners, error alert, success/error toasts) | SessionImportDialog.tsx + vendor dialogs | done | `import::dialog::SessionImportDialog`; reading and parsing run on the backend runtime |
| Button bars of a SecureCRT file in the review (v0.18.0): the section "Button bars → command button groups", a row per bar with its checkbox, its details, what was left out of it and "Already exists" for a group of that name; the finished message counts the bars | SessionImportDialog.tsx | done | `import::dialog` over `ImportReview::{command_bars, toggle_bar, is_bar_selected, included_bars, is_bar_conflict}` and `review::{command_bar_details, command_bar_notes}`; scene `MUXUS_SCENE=bars` of the `import` scene. No picture of it exists upstream, so it is compared by eye with the review's host rows. |
| Forwarding panel (sidebar and tool of a tab), the rule form with its diagram, "Forward on …", the tunnel editor | ForwardingPanel.tsx, ForwardRuleForm.tsx, ForwardDiagram.tsx, ForwardDialog.tsx, TunnelEditorDialog.tsx | done | at v0.18.0 in [forwarding.md](forwarding.md): `forwarding::{panel, rule_form, diagram, dialog, tunnel_editor}`. The tunnel editor is the feature's own; the host editor's of 0.15 is gone |
| Log viewer | LogViewerDialog.tsx | done | `logs::view::LogViewerDialog` |
| Secret dialog (stand-alone) | VaultSecretDialog.tsx | done | `vault::secret_dialog::VaultSecretDialog` |
| Send-secret menu | SendSecretMenu.tsx | done | `vault::send_menu::SendSecretMenu` |
| Startup unlock dialog | PasswordVaultStartupUnlock.tsx | done | `vault::startup_unlock::VaultStartupUnlock` |
| Update snackbar (release and in-app updater variants, mute link) | UpdateNotification.tsx | done | `notices::update_view::UpdateNotification`; desktop actions through `SettingsHooks::desktop_update` (Store install uses its `download` hook) |
| Rename tab dialog, overflow arrows | TabStrip.tsx | done | `notices::tab_strip` |
| Connection diagnosis in the terminal | TerminalViewImpl.tsx | done (text) | `notices::diagnostics::diagnose_connection`; writing it into the terminal is the window's |
| Empty pane variants | EmptyPane.tsx | n/a | the window draws the new tab page of 0.18 (`ui/new_tab.rs`, see `ui-shell.md`), which lists the hosts itself and opens no host picker |

## Screenshots

Device pixels differing by more than 24/255, cropped to the element the
reference measured (dialog paper, menu, snackbar). References: fresh
captures of the current client (headless Chrome 1420×880 at 2×, the
`hack/demo-env.mjs` sandbox on private ports, fixed API answers for logs,
vault and update check) for everything else.

| Screen | Reference | Light | Dark |
|---|---|---|---|
| Import, MobaXterm source (`mobaxterm`) | fresh capture | 2.08% | 1.96% |
| Import, SecureCRT source (`securecrt`) | fresh capture | 2.64% | 2.56% |
| Import review (`review`) | fresh capture | 3.96% | 3.84% |
| Log viewer | fresh capture | 2.30% | 1.66% |
| Add secret (`secret`) | fresh capture (settings → Passwords → Add secret) | 2.85% | 2.69% |
| Send secret menu (`send`) | fresh capture (Ctrl+Shift+P in a local tab) | 3.25% | 3.57% |
| Startup unlock (`unlock`) | fresh capture | 3.58% | 3.30% |
| Update snackbar (`update`) | fresh capture | 9.41% | 3.48% |
| Rename tab (`rename`) | fresh capture | 1.57% | 1.51% |

The light snackbar's share is high because white text antialiased on the
saturated blue fill differs on almost every edge pixel; its geometry matches
to the pixel. The references came from a variant of `../muxus/hack/capture.mjs` that
answers `/api/logs`, `/api/password-vault` and `/api/app/update-check` with
fixed data (the same data the examples use); it is not checked in. Shots were
taken with `--step key:42` so the window is active, as the browser's is.

The pictures of the forwarding panel, its menus and its dialogs are in
[forwarding.md](forwarding.md#pictures).

Main differences: glyph rasterization (swash vs FreeType, ±1 device px);
MUI's skipped-session
grid is approximated by measuring the widest reason; the dialogs sit on a
plain background instead of the dimmed app (crops exclude it).

## Hook points for the window

- `import::dialog::open_session_import(backend, vendor, window, cx)` →
  `Entity<SessionImportDialog>`; events `Close`, `Imported(RestoreResult)`
  (refresh the host catalog). Register as `SettingsHooks::import_sessions`.
- `forwarding::panel::forwarding_panel(backend, conn_id, cx)` →
  `Entity<ForwardingPanel>`: `None` for the sidebar's panel, `Some(conn_id)` for
  the tool of a tab; its one event is `Prompt { prompt: DialPrompt, reply }`
  (show the auth / host-key dialog of `ui/prompts.rs`, send `DialAnswer`;
  dropping `reply` cancels). The rest is in
  [forwarding.md](forwarding.md#hook-points).
- `logs::view::open_log_viewer(backend, window, cx)`; event `Close`. Register
  as `SettingsHooks::open_log_viewer`.
- `vault::send::secret_sender(backend, terminal_ids_of, cx)` +
  `install_secret_sender(sender, cx)` makes it `CommandHooks::send_secret`;
  render the sender entity in the window (it draws the unlock prompt); event
  `VaultChanged`.
- `vault::send_menu::open_send_secret_menu(backend, tab, connected, position,
  window, cx)` on `terminal.send-secret` (position from
  `CommandHooks::cursor_anchor` or `menu_center`); events `Close`,
  `ManageSecrets` (open settings at Passwords).
- `vault::secret_dialog::open_vault_secret_dialog(backend, secret, name,
  window, cx)` for `VaultSecretField`; events `Close`, `Saved`.
- `vault::startup_unlock::vault_startup_unlock(backend, window, cx)` at window
  start; hold the workspace restore until `Ready`.
- `notices::update_view::update_notification(backend, notify_pref, cx)`,
  mounted in a full-window relative layer; `set_notify_on_new_version` on prefs
  changes; event `Muted`.
- `notices::diagnostics::{diagnosis_started, diagnose_connection}` for the D key
  of an ended SSH/Telnet tab (replace `ui/terminal.rs`'s "backend not connected"
  placeholder).
- `notices::tab_strip::{TabScrollState::of, earlier_tabs_button,
  later_tabs_button, reveal_offset, scroll_row_by, scroll_step, wheel_delta,
  open_rename_tab_dialog}` for the tab strip (events `Rename { tab_id, title }`,
  `Close`).

## Added to muxus-ui

New widgets: `progress::CircularProgress`, `layer::{window_layer,
modal_layer}`, `form_control::{FormControlLabel, form_label}`,
`toggle_button::{ToggleButton, ToggleButtonGroup}`, `link::Link`,
`text::measure_text`. Options on existing ones: `Alert::{content, compact}` +
`display::alert_ink`; `Chip::{palette, mono, width, height, font_size}` and
MUI's small-icon geometry; `TextField::{floating_label, placeholder, start,
end, width}`; `Select::{label, width, track_bounds}`; `Label::{variant,
strut}`, `Paragraph::variant`; `dialog::dialog_content`,
`DialogWidth::px` public; dense `MenuItem` 32px minimum; theme tokens
`theme::weight::*`, `theme::sizes::*`. Others extended several of these
since (`FormControlLabel` switch/caption, `ToggleButton::content`,
`progress::linear_progress_indeterminate`).

## Attribution

No third-party code was adapted. `CircularProgress` moved the file
browser's spinner (Muxus's own code) into the kit.

## Integration pass

All of these are wired into the window (`app.md`). `notices/diagnostics.rs` was merged into
`session/diagnostics.rs` (one implementation, both test sets). The rename dialog, tab overflow
arrows and wheel scrolling are in the tab strip.
