# Parity: host editor (`muxus-app/src/features/host_editor`)

Host editing screens: the host editor for every connection kind (SSH, Telnet,
serial, Rex / tmux, RDP, VNC, gNMI, NETCONF, web pages), bulk edit, organize,
the folder dialog and the launch-group dialog. The persistent tunnel editor
is the forwarding feature's (see [forwarding.md](forwarding.md)).
The state is the client at v0.18.0 (see [v0.18.0](#v0180)).

```bash
cargo test -p muxus-app --lib host_editor
# screens (each feature's module in examples/scenes lists its scenes at the top)
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_EDITOR_SCENE=route out.png \
  -- target/debug/examples/scenes host_editor
hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_DIALOG_SCENE=launch out.png \
  -- target/debug/examples/scenes host_dialogs
```

Both examples build the documentation's demo sandbox (`demo::DemoSandbox`: the
same `~/.ssh/config` and `config.d/lab.conf` that `hack/demo-env.mjs` writes,
in a scratch HOME) and seed it through `muxus_session::Backend`
(`demo::seed`: metadata, saved Telnet/serial/RDP/VNC hosts, logging policy,
three tunnels).

## Layout

| Path | Contents |
|---|---|
| `logic/` | Pure drafts and plans, no GPUI: `draft` (SSH, with what is typed but not added and the sign-in choices), `draft_changes` (what closing would lose), `native_draft` (Telnet/serial), `desktop_draft` (RDP/VNC), `management_draft` (gNMI/NETCONF), `web_draft` (web pages), `advanced_options`, `session_logging`, `bulk_edit`, `forwards` (the text of a rule and the rule being written), `folder` (FolderDialog plan), `help` (field help texts), `js` (JS number/trim semantics) |
| `services.rs` | Every backend write in the TypeScript mutation order (save SSH/native/desktop/management host, preview, delete, metadata, bulk apply, folder moves/settings/password) |
| `widgets/` | Feature composites only: the editor shell and dialog frames (`shell`), section headings (`section`), host colour picker (`visuals`), form state (`inputs`). Generic controls come from `muxus_ui::widgets` (see below) |
| `view/` | `HostEditor` (all kinds), sections in `ssh.rs`, `ssh_access.rs` (sign-in, keys and route, shared with the tunnel editor of `features::forwarding` through `SshForm`), `terminal.rs`, `native.rs`, `desktop.rs`, `management.rs`, `web.rs`, `rex.rs` (the Rex / tmux form and the `RexHosts` service behind it), `profile_fields.rs` (folder, colour and icon of a saved host), `icon_picker.rs`, shared editors in `shared.rs` (LoginSequenceEditor, VaultSecretField, SessionLoggingPolicyFields, colour override, paste delay, keyword rules) |
| `dialogs/` | `bulk`, `organize`, `folder`, `launch_group` |
| `palette.rs` | Content colours: colour-input choices, a new highlight rule's colours, demo data colours |
| `demo.rs` | Demo sandbox + seed used by the examples and the service tests |

### Shared widget kit

The generic controls this feature first drew itself now live in muxus-ui,
and the views use them:

| muxus-ui | What moved / was added |
|---|---|
| `widgets/form_field.rs` (new) | `FormField` + `FieldBody`: the full outlined form control (floating or shrunk label with notch, required mark, helper/error text, disabled, medium size, select arrow, adornments, custom select body), `end_adornment`, `helper_text` |
| `widgets/typography.rs` (new) | Variant accessors (`body1()`, `caption()`, …, `button(size)`, `rem`), `VariantExt` sx tweaks, `text`/`para`/`mono`/`inline_caption`, `weight::*` and `code_size::*` tokens |
| `widgets/listbox.rs` (new) | `listbox_popup` (select/autocomplete option list under a field), `list_subheader`, `filter_options` |
| `widgets/menu.rs` | `MenuItem::detail` (two-line option) and `MenuItem::highlighted` (keyboard focus) |
| `widgets/form_control.rs` | `FormControl::Switch`, `FormControlLabel::{label_element, small, indeterminate, flush, align_start, tooltip}`, `label_with_caption` |
| `widgets/controls.rs` | `Switch` disabled state as MUI draws it (track 0.12/0.2, grey 100/600 or tinted primary thumb) |
| `widgets/toggle_button.rs` | `ToggleButton::content`, `toggle_ink` |
| `widgets/display.rs` | `Alert` outlined variant (`Alert::outlined`, `AlertVariant::Outlined`); `Chip` clipped and centred so outlined chips keep their width in a wrapping row |
| `widgets/tabs.rs` | `Tab::{icon, vertical, fill, min_width, min_height, padding, indicator_offset}` |
| `theme.rs` | `components.{host_swatch_check, color_input_frame, outline_on_light, outline_on_dark}` |

Buttons, chips and dialog parts use the existing `Button`, `Chip` and
`dialog_paper`/`dialog_title`/`dialog_content`/`dialog_actions`. Spacing on
MUI's 8px scale goes through `Theme::spacing` (`stack`/`row` take spacing
units like `<Stack spacing>`), radii through `theme.radius`, weights and code
sizes through the typography tokens. What stays literal is off-scale MUI
geometry (the 14px input inset, 3px helper gap), component dimensions from the
client's `sx` (rail width, dialog sizes, named as constants); the only literal
colours left in the feature are
content (`palette.rs`) and test data.

## Status

| Feature | TypeScript source | State | Note |
|---|---|---|---|
| HostEditorDialog shell: type tabs, section rail, title/caption, Save / Save & connect / Delete with confirm, Escape/Enter, storage caption, dirty tracking, problem text | `HostEditorDialog.tsx`, `host-editor/*` | done | |
| SSH General (alias, display name, hostname, user, port, folder autocomplete, file select for new hosts, description, colour, storage OpenSSH vs Muxus) | `host-editor/GeneralSection.tsx` | done | Description is a single-line field (TS multiline grows) |
| SSH Authentication (default/key/password/agent/keyboard-interactive, key files with Browse, certificates, IdentitiesOnly, agent source + detection, forward agent) | `host-editor/AuthSection.tsx` | done | Browse uses the native file picker (`prompt_for_paths`). IdentitiesOnly is kept as the host has it unless the key mode or key files change (`auth_choice`, `key_mode_help`, `key_files_caption`). The **Add key** field is emptied by the add itself (`add_key`), typed or picked, here and in the tunnel editor's Custom SSH form: the client's field kept the added key because MUI wrote its value back (fixed there with `value={null}`), which this field never did. |
| SSH Route (direct, jump hops incl. saved-host hops, ProxyCommand) | `host-editor/RouteSection.tsx` | done | |
| Fallback jump routes ("Add fallback route", reorder/delete, captions; hops the client cannot log in to greyed) | `host-editor/RouteSection.tsx` (`FallbackRoutes`) | done | `view/route_fallbacks.rs`. The autocomplete's listed-but-disabled options are a new `Suggestion::disabled`. |
| Fallback SSH gateways for RDP/VNC/gNMI/NETCONF ("Then try", "Add fallback gateway"; system OpenSSH hosts not pickable) | `host-editor/SshGatewayRouteField.tsx`, `SshGatewayField.tsx` | done | `view/gateway_route.rs`. |
| "Use system OpenSSH" in Advanced and bulk edit; console compatibility greyed (kept) for such hosts, SFTP on Windows | `host-editor/AdvancedSection.tsx`, `HostBulkEditDialog.tsx` | done | `view/system_openssh.rs`. The environment discovery select sits beside it in Advanced (`environments.md`). |
| New gNMI/NETCONF host for an SSH host carries the jump host over as gateway | `management-draft.ts` (`managementHostPrefill`) | done | `logic/management_prefill.rs`. |
| SSH Forwards (rule list, add/edit form, ForwardDiagram) + X11 | `host-editor/ForwardsSection.tsx`, `ForwardDiagram.tsx` | done | |
| SSH Advanced (remote command, RequestTTY, host verification, keepalive, compression, legacy algorithm preset, extra options with unsupported warnings, live preview of the Host block) | `host-editor/AdvancedSection.tsx`, `advanced-options.ts` | done | |
| Appearance (scheme select with previews and custom schemes, font/background colour overrides, command button group, paste delays, SFTP / console compatibility) | `host-editor/AppearanceSection.tsx` | done | Colour override is a swatch popover, not the OS colour input |
| Login sequence editor | `LoginSequenceEditor.tsx`, `muxus_session::login_sequence::editor` | done | |
| Session logging policy fields (inherit switch, enable, capture input, retention, log to file) | `SessionLoggingPolicyFields.tsx` | done | |
| Keyword highlighting rules | `KeywordHighlightRulesEditor.tsx` | done | Rule rows and "Edit as JSON" (`shared::keyword_rules_editor`: a mono text area of 8 to 24 rows, Apply or Ctrl/Cmd+Enter, Cancel, the parse error in an outlined alert, the format note); the editor's text is kept in the form's `InputCache` |
| Telnet / serial editors (port autocomplete with refresh, baud/data/parity/stop/flow) | `NativeHostEditor.tsx`, `native-draft.ts` | done | |
| RDP / VNC editors (general, logon, gateway route, options) | `RemoteDesktopHostEditor.tsx`, `desktop-draft.ts` | done | |
| gNMI / NETCONF editors (general, login, TLS security cards, files with Browse, route, options) | `ManagementHostEditor.tsx`, `management-draft.ts` | done | |
| VaultSecretField | `VaultSecretField.tsx` | done | Field, missing-secret state and helper texts; "New secret…" opens the vault's secret dialog over the window (`secret_dialog::request_new_secret`, mounted by `ui/features.rs`) and the field takes the new secret |
| TunnelEditorDialog (saved host or custom connection, rule, diagram, auto-start/reconnect, Save / Save & start) | `TunnelEditorDialog.tsx` | moved | `features::forwarding::tunnel_editor` since v0.18.0 (see [forwarding.md](forwarding.md)); the editor of 0.15 that stood here is gone |
| HostBulkEditDialog + plan | `HostBulkEditDialog.tsx`, `host-bulk-edit.ts` | done | prompt waiting, anti-idle, Backspace/Enter, implicit CR and local echo in the appearance section (`dialogs/bulk_typing.rs`); system OpenSSH is not shown yet |
| Prompt waiting, anti-idle, keyboard and echo controls | `PastePromptFields.tsx`, `AntiIdleFields.tsx`, `TerminalAppearanceSection.tsx` | done | `view/session_input.rs`, shared by the host editor (SSH, Telnet, serial) and the bulk editor; counted in the Terminal appearance badge |
| HostOrganizationDialog | `HostOrganizationDialog.tsx`, `host-organization.ts` | done | helpers already in `hosts::organization` (shell) |
| FolderDialog (new, edit with rename/re-parent/merge note, move hosts, style, shared credentials, folder password with master password, inherited login sequence) | `sidebar/FolderDialog.tsx` | done | |
| Password-manager entry of a host or folder: the field (linked entry, Change, unlink, "no longer connected"), and the picker (manager list, unlock in place, search, suggestion, read again, connect another) | `password-managers/PasswordEntryField.tsx`, `PasswordEntryPicker.tsx` | done | `features::password_managers::{field, picker}`; in SSH Authentication (saved hosts only, with the system OpenSSH note), RDP/VNC Logon and the folder dialog's shared credentials. The picker opens over the active window through `store::request_password_entry` (`AppShell::open_password_entry_picker`). `password-entry-picker.test.ts` ported (`logic`), and `tests/it/ui_password_managers.rs` drives the picker headless against the KeePassXC database |
| LaunchGroupDialog (layout cards, live-session warning, launch toast) | `sidebar/LaunchGroupDialog.tsx` | done | |
| Saved hosts helpers | `saved-hosts.ts` | done | already in `hosts::saved` (shell) |
| v0.15 host settings in the drafts and bulk edit: prompt waiting, anti-idle, keys/echo, system OpenSSH, environment discovery, fallback jump routes and gateways | `draft.ts`, `native-draft.ts`, `desktop-draft.ts`, `management-draft.ts`, `host-bulk-edit.ts`, `SshGatewayRouteField.tsx` (`savedGatewayFallbacks`) | done | Loaded from the host, checked, saved (edit and duplicate keep them). System OpenSSH, fallback routes/gateways, prompt waiting, anti-idle and keys/echo have their controls (rows above); environment discovery has its Advanced select (see `environments.md`; the TS bulk editor has none). `name-range.ts` and `range-save.ts` are ported (next row); `web-draft.ts` is ported with the web host editor (see [web-hosts.md](web-hosts.md)) |
| Duplicate into a numbered range: `web[2-10]` in the name of a new or duplicated SSH host creates one host per number; zero padding, HostName following the name or its own range, display name ranges; the name's help shows what will be created, a tip when duplicating, then the progress; the dialog stays open while it saves | `host-editor/name-range.ts`, `range-save.ts`, HostEditorDialog.tsx (v0.15 ef94bb7, f38c0e5) | done | `logic::name_range`, `logic::range_save` (host-name-range.test.ts and host-range-save.test.ts ported), `range_services::BackendRangeSteps`, `view/range.rs`. ssh_config hosts are written in one `Backend::create_ssh_hosts` call (`POST /api/ssh/config/hosts/batch`: every block checked as a single upsert is, one write per file, so `.muxus.bak` predates the save; `muxus_ssh::config::edit::create_hosts`); Muxus profiles are created one by one and stop at the first failure; settings failures are named in the toast. |

## v0.18.0

What the client changed between v0.15 and v0.18.0 in these screens.

| Feature | TypeScript source | State | Note |
|---|---|---|---|
| Adding a host asks for its name, address, sign-in and folder first: General is alias, HostName and port, user, **Sign in with** (Agent and default keys, A key file…, Password, An entry of a password manager…) with its keys or entry, folder; then the divider and where the host is saved, display name, description, colour and icon. The name has the focus each time General comes up for a new host | `host-editor/GeneralSection.tsx`, `SignInFields.tsx`, `draft.ts` (`signInWay`, `signInChoice`, `signInHelp`) | done | `view/ssh.rs`, `view/ssh_access.rs`; `logic::draft::{sign_in_way, sign_in_choice, sign_in_help}`. The row "Key stored elsewhere? Browse files…" exists in the desktop client only, so the published pictures (taken in a browser) lack it. The client scrolls a newly shown key list into view; here it is not scrolled |
| Nothing typed gets lost: the editor asks "Discard changes?" before Cancel, Escape or the backdrop close it over a change, a jump host, fallback route, key, certificate or port forward that is typed but not added holds saving back with its own message, and a key added under **Add key** empties the field. Nothing closes the editor while it saves | `host-editor/draft-changes.ts`, `state/dialogs.ts` (`confirmDiscard`), `draft.ts` (pending text), `EditorShell.tsx` (`busy`) | done | `logic::draft_changes`, `HostDraft::{pending_key, pending_certificate, pending_entry, pending_jump, pending_fallback, pending_forward}`, `HostEditor::{unsaved, ask_discard}`. The question is the editor's own modal (`confirm_paper`), Enter discards and Escape keeps editing. The tunnel editors read the typed key and hop from `SshPending::{key, hop}` |
| Host icons: **Icon** below the colour swatches in every editor, in Organize and in bulk edit ("Mixed" when the hosts differ); the picker has a search that reads the other names of an icon too, a Default row that follows the connection type, and sections | `HostIconPicker.tsx`, `host-icon-catalog.ts`, `host-icon.tsx`, `host-editor/ProfileMetadataFields.tsx` | done | `view/icon_picker.rs` over `muxus_ui::host_icon` (catalog and search; `host-icon-catalog.test.ts` lives there), `view/profile_fields.rs`. The arrow keys walk the cells with a highlight instead of the DOM focus; Enter takes the first match of a search |
| **Advanced → Algorithms** for a host saved in app data: KexAlgorithms, HostKeyAlgorithms, Ciphers and MACs with the **Legacy device algorithms** preset | `host-editor/AdvancedSection.tsx`, `advanced-options.ts` (`algorithmOptions`), `draft.ts` | done | `logic::advanced_options`, `view/ssh.rs`. The copied ssh command passes them as `-o` (`hosts::managed::saved_ssh_copy_command`) |
| Forwarding section: heading, caption and **Add rule** of 0.18, a rule typed but not added is kept and checked on save | `host-editor/ForwardsSection.tsx` | done | |
| Forwarding section: the rule form shared with the Forwarding panel (kinds with their flags, the route with its diagram, the fields under the machine they belong to) | `ForwardRuleForm.tsx`, `ForwardDiagram.tsx` | done | `view/ssh.rs` keeps one `features::forwarding::rule_form::ForwardRuleForm` over `pending_forward`: `Changed` copies `draft()` back, **Add rule** and Enter push `rule()` and call `clear_ports`, a rule that is not one yet calls `report_errors`. A listed rule draws its arrow in the system's monospace face, as the client does |
| Rex / tmux in **Add host**: one field for the host (this computer, a host of the sidebar or a destination typed as for ssh), the note of what holds adding back, **Add**, the wait while the host answers and the problem it reports | `RexHostEditorContent.tsx` | done | `view/rex.rs`. The editor draws the form; the Rex feature registers a `RexHosts` (`set_rex_hosts`: the choices, reading typed text, adding a host, cancelling). Without one the type tab is not offered. `open_rex_host_editor` opens the editor on that tab |
| Web pages: the icon, **Open in the browser instead of a tab** with what opening starts, more SSH gateways to try ("Then try", "Add fallback gateway") and **Try a direct connection first**; the route's badge counts every gateway | `WebHostEditorContent.tsx` (`browserName`), `web-draft.ts`, `web-hosts.ts` (`webBrowserOffer`) | done | `view/web.rs`, `logic::web_draft`. The caption names the browser once `HostEditor::set_web_browsers` has been told which ones the computer has; until then it says "your browser" |
| RDP, VNC, gNMI and NETCONF: the user name in General, then folder, colour and icon | `RemoteDesktopHostEditorContent.tsx`, `ManagementHostEditorContent.tsx` (`UserNameField`) | done | `view/desktop.rs` (`desktop_user_field`, also in Logon), `view/management.rs` |
| The switches of a section are shown in full: the scroll box reaches 12px out to the left and pads it back | `host-editor/EditorShell.tsx`, `AntiIdleFields.tsx` (59cc3c35) | done | `widgets/shell.rs` |
| Source control per host (**Advanced → Source control**: like Settings, on, off) | `host-editor/AdvancedSection.tsx`, `draft.ts` (`sourceControl`) | done | `HostDraft::source_control`, saved with the host's metadata |
| ProxyJump none stays in a host's block; saved Muxus jump hosts stay out of ssh_config storage | `draft.ts` | done | `logic::draft` |
| Bulk edit: **Folder, color & icon** with the icon picker, and "Discard changes?" ("The changes are not applied to the hosts yet.") before Cancel, Escape or the backdrop close it over a change | `HostBulkEditDialog.tsx`, `host-bulk-edit.ts`, `host-editor/BulkTerminalSections.tsx` | done | `dialogs/bulk.rs` (`BulkEditDialog::unsaved`), `logic::bulk_edit` (`BulkHostField::Icon`) |
| Organize: the icon, shown in the preview row and saved with the name, folder and colour | `HostOrganizationDialog.tsx` | done | `dialogs/organize.rs` |
| Folder dialog: **Add folder** and **Add**, the name has the focus for a new folder, only the content scrolls | `sidebar/FolderDialog.tsx` | done | `dialogs/folder.rs`, `logic::folder` |
| Session logging: "a searchable text copy", "Start a new part at" | `SessionLoggingPolicyFields.tsx` | done | `view/shared.rs` |
| Entry picker: what a password manager had to leave out (one vault of several) in an outlined warning above the entries | `password-managers/PasswordEntryPicker.tsx` | done | `features::password_managers::picker` (`entry_warnings`); see [password-managers.md](password-managers.md) |
| Login sequence editor, session logging fields, vault secret dialog and field, password entry field, host colour picker, connect and unlock dialogs of a password manager | `LoginSequenceEditor.tsx`, `VaultSecretDialog.tsx`, `VaultSecretField.tsx`, … | unchanged | The client did not change them after v0.15 |

## Tests

172 tests in the feature (`cargo test -p muxus-app --lib host_editor`). The tests of the tunnel
editor's draft and of the diagram went with them to `features::forwarding` (`tunnel_draft`,
`rule`), and a tunnel is saved through the editor in `tests/it/ui_forwarding.rs`.

| TypeScript test | Cases | Rust |
|---|---|---|
| `host-editor-draft.test.ts` | 41 | `logic::draft` (39), `logic::draft_changes` (5) |
| `native-host-draft.test.ts` | 18 | `logic::native_draft` (21) |
| `host-bulk-edit.test.ts` | 22 | `logic::bulk_edit` (25) |
| `advanced-options.test.ts` | 8 | `logic::advanced_options` (8) |
| `web-host-draft.test.ts` | 7 | `logic::web_draft` (10, with what opening in the browser says) |
| `managed-hosts.test.ts` (the copied ssh command) | 2 | `hosts::managed` |
| `host-organization.test.ts` | 5 | `hosts::organization` (shell) |
| `saved-hosts.test.ts` | 2 | `hosts::saved` (shell) |

`tests/it/ui_password_managers.rs` drives the entry picker headless, with a
stand-in for the Proton Pass CLI that cannot read one of its two vaults.

Added: `session_logging` (5), `desktop_draft` (3), `management_draft` (2),
`folder` (6), `forwards` (2), `help` (2), `js` (1), `demo` (1)
and `services` (7), which drives a sandboxed `Backend` over the demo data:
new OpenSSH host with forwards and metadata, alias rename, Muxus-owned SSH
profile create + update with a logging override, Telnet save and deletes,
bulk edit over two OpenSSH hosts, folder rename with shared credentials,
`shortenSshPath`.

## Screens

Compared with `hack/compare.py` on the dialog paper (device pixels, 2x).
After the move to the shared widget kit every scene was also diffed against
its own earlier shot: all are pixel-identical except sub-pixel chip shifts
(route, advanced), field-label truncation that now matches the client
(forwards) and the connection-type tabs, whose icon gap now matches it too
(new host).
"TS" is the current TypeScript client captured on the same demo sandbox and
scene; "docs" is the published screenshot in `docs/assets/screenshots`
(older captures, so content drift adds to the number).

| Scene | vs TS light | vs TS dark | docs reference | vs docs light | vs docs dark |
|---|---|---|---|---|---|
| SSH General | 2.16% | 2.02% | host-editor | 4.10% | 4.05% |
| SSH Route | 2.38% | 2.35% | host-editor-route | 3.82% | 4.11% |
| SSH Forwards | 2.60% | 2.47% | host-editor-forwards | 2.98% | 2.89% |
| SSH Authentication | 4.15% | 4.00% | | | |
| SSH Advanced | 4.15% | 3.96% | | | |
| Appearance | 3.17% | 2.98% | | | |
| Login sequence | 1.73% | 1.58% | | | |
| Session logging | 2.87% | 2.68% | | | |
| Highlighting | 1.65% | 1.50% | | | |
| Serial | 1.09% | 0.99% | serial-editor | 2.03% | 2.00% |
| Telnet | 1.50% | 1.42% | telnet-editor | 3.56% | 3.55% |
| RDP | 1.19% | 1.13% | | | |
| VNC | 1.43% | 1.38% | | | |
| New host | 2.27% | 2.17% | | | |
| Launch group | 2.92% | 2.79% | launch-group | 3.44% | 3.38% |
| Organize | 4.16% | 3.71% | | | |
| Folder (edit) | 4.02% | 3.90% | | | |
| Bulk edit | 1.27% | 1.16% | | | |

### v0.18.0

The published pictures of v0.18.0 (`docs/assets/screenshots` of the client), each on the
same demo sandbox and scene, compared on the dialog paper (`--crop 260,115,900,650`):

| Scene (`MUXUS_EDITOR_SCENE`) | docs reference | light | dark |
|---|---|---|---|
| SSH General (`general`) | host-editor | 2.29% | 2.19% |
| SSH Connection route (`route`) | host-editor-route | 2.51% | 2.39% |
| SSH Forwarding (`forwards`) | host-editor-forwards | 3.13% | 3.02% |
| SSH Advanced (`advanced`) | host-editor-preview | 4.28% | 4.03% |
| RDP Connection route (`rdp`, `MUXUS_EDITOR_SECTION=route`) | rdp-editor | 1.51% | 1.44% |
| Serial line settings (`serial`) | serial-editor | 1.10% | 1.02% |
| Telnet (`telnet`) | telnet-editor | 1.45% | 1.38% |
| A new web page's route (`web-route`) | web-editor-route | 4.31% | 4.18% |

`web-editor-route` is a picture of the dialog alone at 1x, so ours is cut to the paper and
scaled down before the comparison, which costs sharpness on both sides of every glyph. General
differs by the row "Key stored elsewhere? Browse files…" (desktop client only), Forwarding stood
at 4.43% and 4.57% until its rule form became the shared one, the route pictures differ by `ssh -L` and `ssh -D` in the text
font and, in the web picture, by the focused "Then try" field with its clear button. Everything
else is glyph rasterization and up to 5 device pixels of drift at the bottom of the longest
sections.

The scenes without a published picture were looked at in both themes: `new`, `new-muxus`
(Advanced with Algorithms), `new-web`, `rex`, `icon`, `discard`, `picker-warnings`, and of the
dialogs `organize`, `bulk`, `bulk-discard`, `folder`, `folder-new`, `move`.

`tunnels.png` in the docs is the forwarding panel, which belongs to another
feature. The remaining difference is glyph rasterization and 1–3 device pixels
of vertical drift that accumulates down long forms; Authentication and
Advanced are higher because the TS web capture has no Browse button next to
key files (the desktop build does).

## Hook points

Every entry point returns an entity that renders as a full-window overlay
(backdrop + dialog) and emits its events through `EventEmitter`; the owner
mounts it and drops it on `Close`.

| Call | Events | Owner does |
|---|---|---|
| `view::open_host_editor(window, cx, backend, HostEditorTarget::{New(NewHost), Edit(host), Duplicate(host)})` | `HostEditorEvent::{Close, Saved { connect }, Deleted, Toast}` | refresh host lists; open `ConnectTarget::{Alias, SavedHost}` for "Save & connect" |
| `dialogs::bulk::open_bulk_edit(window, cx, backend, host_keys)` | `BulkEditEvent::{Close, Toast}` | refresh host lists |
| `dialogs::organize::open_organize(window, cx, backend, host)` | `OrganizeEvent::{Close, Saved, Toast}` | refresh |
| `dialogs::folder::open_folder_dialog(window, cx, backend, FolderDialogState, FolderPrefs)` | `FolderDialogEvent::{Close, Submitted { prefs, toast }, Toast}` | apply each `FolderPrefsChange` to the folder prefs in order (`FolderPrefsChange::apply`) |
| `dialogs::launch_group::open_launch_group(window, cx, LaunchTarget, live_sessions)` | `LaunchGroupEvent::{Close, Launch { hosts, layout, label }}` | start the hosts in the `SessionSetLayout`, then show `launch_toast` |

`HostEditor::set_section` / `set_kind` open a specific section or kind (the
examples use them); `services` can be called directly for writes without UI.
The tunnel editor opens through `features::forwarding::tunnel_editor::open_tunnel_editor`
(see [forwarding.md](forwarding.md#hook-points)).

Since v0.18.0:

| Call | Who calls it | What it does |
|---|---|---|
| `view::rex::set_rex_hosts(Rc<dyn RexHosts>, cx)` | the Rex feature, once at startup | offers **Rex / tmux** among the types of a new host; the editor asks it for the hosts to choose from, reads typed text with it, adds the host through it and cancels a wait |
| `view::open_rex_host_editor(window, cx, backend, NewHost)` | **+ → New host… → Rex / tmux** | the editor on that type; `HostEditorEvent::Close` once the host is added (the Rex feature lists it itself) |
| `HostEditor::set_web_browsers(Option<WebBrowsers>, cx)` | whoever knows the browsers of this computer | names the browser a web page opens in, or says that none can take a gateway; until it is called the caption speaks of "your browser" |
| `HostEditor::unsaved()`, `BulkEditDialog::unsaved()` | an owner that closes the dialog itself | whether closing now loses something; Cancel, Escape and the backdrop already ask |

## Known differences

- Colour override uses a swatch popover instead of the browser's colour input.
- Description is single-line.
- Autocomplete fields have no clear (×) button; select menus have no arrow-key
  navigation (autocomplete popups do).
- A route's explanation prints `ssh -L`, `ssh -D` and `ssh -J` in the text font, not as inline
  code: a paragraph has one font.
- The icon picker walks its cells with a highlight; the client moves the DOM focus.
- Choosing another way to sign in does not scroll the fields it shows into view.
- A suggestion picked for the Rex / tmux host is let go as soon as the text is edited; the
  client keeps it until another one is picked.

## Attribution

No third-party code was adapted.

## Integration pass

- Every entry point is wired (`ui/host_actions.rs`): sidebar host/folder/panel menus, the Add
  host card and button, Save & connect, deletes with the client's questions, order writes, drag
  and drop, the launch group dialog, "New secret…" (the vault's dialog; the field takes the new
  secret and the editor its vault status).
- `TextField` and `Select` now build `FormField`, so the shrunk label sits where FormField puts
  it (the 1px offset noted above is gone).
- The session logging draft is the shared `model::session_logging`; the demo colors live in
  `model::palette`.
