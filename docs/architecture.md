# Muxus in Rust: architecture

This workspace rebuilds Muxus (`../muxus`, TypeScript: React client, Node server, Electron shell) as a
single native Rust application. The goal is a 1:1 recreation: the same features, the same behaviour
and the same look. The TypeScript sources are the specification. When this document and the
TypeScript disagree, the TypeScript wins.

## Stack

- **UI:** [GPUI](https://www.gpui.rs) through `gpui-component` (pinned: `gpui-kit = "=1.1.0"`,
  the facade over `gpui-component` and `gpui-base` 1.1.0, which pin the standalone GPUI
  release, `gpui = "=0.3.0"`, and take its derive macros from `gpui-pre-macros` 0.3.16; the
  code editors' `tree-sitter` follows gpui-component's, 0.27). GPUI opens a window on a later
  turn of the event loop: `open_window` hands back a task, and dropping the task cancels the
  window, so a caller awaits it or detaches it
  (`muxus_ui::widgets::window_frame::open_or_quit`). GPUI has no webview of its own. Saved web
  pages, and lab topologies in the containerlab viewer, are drawn by `muxus --web-window`
  processes running wry (WebKitGTK 4.1 on Linux) behind the `webview` feature
  (`muxus-webview`): a topology in a window of its own, and a page inside its tab on X11 (a
  child window of the app's window, placed after every frame) or in a window of its own that
  follows the tab elsewhere (see `docs/parity/web-hosts.md`).
- **Async backend:** tokio, owned by `muxus-session`. The UI never blocks on I/O. It talks to the
  backend through executor-agnostic channels (`async-channel`), so GPUI's executor and tokio never need
  to share a runtime.
- **SSH:** `russh` (with its `key-dsa` and `cipher-3des` features for legacy network gear).
- **Terminal emulation:** `rio-vt`, the terminal core of the Rio terminal (kitty graphics, Sixel,
  iTerm2 images, kitty keyboard), pinned to one release and used as published. Only `muxus-term`'s
  `engine` module names its types; what xterm.js does differently is built on top there and in the
  stream filter (`docs/parity/terminal.md`). It builds one C++ library (simdutf) in a build script,
  so a build needs a C++ compiler and the Linux binary links `libstdc++`. Rendering is ours, in
  `muxus-term-view`.
- **Storage:** SQLite through `rusqlite` with the `bundled` feature.
- **TLS:** rustls everywhere. Never depend on `openssl-sys`.

## Crate layers

A crate may depend only on crates in lower layers. `cargo xtask layering` enforces this.

| Layer | Crates | Ported from |
|---|---|---|
| L0 | `muxus-core` | `shared/src` |
| L1 | `muxus-store` | `server/src/persistence`, `server/src/security` (secret storage), settings/prefs |
| L2 | `muxus-ssh`, `muxus-local`, `muxus-telnet`, `muxus-serial`, `muxus-rex`, `muxus-tmux`, `muxus-rdp`, `muxus-vnc`, `muxus-mgmt`, `muxus-import`, `muxus-passwords`, `muxus-term`, `muxus-os` | `server/src/{ssh,forwards,x11,local,telnet,serial,rex,tmux,remote-desktop,management,password-managers}`, client import modules, `client/src/terminal`; `muxus-os`: the Windows/macOS calls Node and Electron made (`os.cpus()`, `app.setJumpList`) |
| L3 | `muxus-session` | `server/src/{ws,routes,session-logging,login-sequence,diagnostics,stats}` |
| L4 | `muxus-ui` | `client/src/theme.ts`, the shared MUI look |
| L5 | `muxus-term-view`, `muxus-webview` | `client/src/components/TerminalViewImpl.tsx` and its addons; `electron/src/web-pages.ts`, `electron/src/web-browser.ts` |
| L6 | `muxus-app` | `client/src` components and state, `electron/src` |

L2 crates depend on `muxus-core` only. Terminal transports speak the byte-stream contract in
`muxus_core::stream` (`TransportChannels`: input of bytes, resize, break and close; events of bytes,
exit and error). They take their settings as arguments; they never read the
store themselves. `muxus-session` wires the store and the transports together.

## The UI ↔ backend contract

In TypeScript the client talks to the server over HTTP routes (`server/src/routes`) and the
`/ws/terminal` socket (`shared/src/ws-protocol.ts`). In Rust both become in-process calls:

- Route handlers become async methods on `muxus_session::Backend`.
- The terminal socket becomes a `SessionHandle`: an input channel (bytes, resize, prompt answers,
  close) and an event channel (bytes, status, host-key and auth prompts, exit). The message set is the
  one in `ws-protocol.ts`, ported to Rust enums in `muxus-core`.

## Data compatibility

Muxus-rs reads and writes the same on-disk data as Muxus: the SQLite database, its schema, the
`~/.ssh/config` edits, `known_hosts` and keyring entries. Both apps must be able to run on the same
data. Muxus-rs never runs a schema migration that Muxus does not know.

Tests and manual runs never touch the real home directory. Point `HOME` (and the `XDG_*` variables)
at a scratch directory, the way `../muxus/hack/demo-env.mjs` does.

## One widget kit, one theme

Generic controls (buttons, fields, selects, switches, progress, menus, dialogs, tooltips) live
in `muxus-ui` only; `TextField` and `Select` are shorthands for its one outlined field,
`FormField`. Colors come from the theme's tokens (`muxus_ui::theme`, including MUI's grey scale
and the code editors' Monaco theme in `muxus_ui::syntax`); content colors (host color choices,
file-type badges, demo data) live in a `palette.rs`. `cargo xtask style` fails on color
literals outside those files and on generic widget types defined outside `muxus-ui`.

## Look

The reference is the Electron app. `../muxus/docs/assets/screenshots/*.png` holds 66 screenshots
(1420×880 at 2×, light and `-dark` variants), produced by `../muxus/hack/capture.mjs` from the demo
sandbox in `../muxus/hack/demo-env.mjs`. Tokens come from `client/src/theme.ts` and the MUI defaults
it builds on. Fonts: Inter (variable), JetBrains Mono and the Nerd Font symbols the client bundles.

Chrome type is dense: weight 450, -0.1 tracking, 26 px sidebar rows with 13 px labels (folders 550),
softer light-mode ink (`#3f3f49`). No colored row stripes; a host color only tints its icon. The
active tab is not bolded.

## Conventions

- Port behaviour, not just shapes: carry the TypeScript tests over as Rust tests (`../muxus/tests/unit`).
- Each area tracks its status in `docs/parity/<area>.md`: one row per feature, with the TypeScript
  source it comes from and its state (`done`, `partial`, `missing`).
- Comments explain why, as in the TypeScript code. Keep the TypeScript comments that still apply.
- Do not copy code from GPL-licensed sources (the Zed application crates other than `gpui` are GPL)
  or from repositories without a license. MIT and Apache-2.0 code may be adapted with attribution in
  `ATTRIBUTION.md`.

## Building on Linux

```bash
cargo run                       # the app (default member: muxus-app)
cargo run -p muxus-app --features webview  # with web pages in tabs (needs libwebkit2gtk-4.1-dev)
cargo test -p muxus-ssh --lib --tests          # one crate: its unit tests and tests/it
cargo test -p muxus-store --test it vault::    # one module of a crate's integration tests
cargo run -p muxus-app --example scenes -- settings   # a feature on demo data (screenshots)
cargo xtask ci                  # fmt, clippy, tests, layering, style, targets
```

The Linux packages build with `--features webview`, and Windows builds always have it (WebView2 comes
with Windows); without it saved web pages open in the system
browser, lab topologies are drawn natively, and nothing needs WebKitGTK.

Besides a C compiler (SQLite, zstd, aws-lc and others build C), a build needs a C++ compiler
(`g++` or `clang++`): the terminal engine builds simdutf.

### Keeping builds small

An unoptimized `muxus` is about 410 MB, and so is every other binary that links the app; the
dependencies take 5 GB of a target directory before anything of ours is built. So:

- A crate has one integration test binary, `tests/it/main.rs`, with the test files as its
  modules, and one example binary with the features as its modules (`scenes` in `muxus-app`,
  `ui_scenes` in `muxus-ui`; the first argument picks the feature). `cargo xtask targets`
  fails when a crate grows a second one.
- Ask for tests by kind, `--lib --tests`. A plain `cargo test` also links the examples.
- Builds that run side by side go through `hack/cargo-gate.sh <cargo arguments>`: three at
  once on the machine, each with a third of the cores. Every checkout keeps its one `target`
  directory; do not give builds their own with `CARGO_TARGET_DIR`.
- Cargo never removes what it built before, so the directory grows with every renamed target
  and every dependency or toolchain update. `cargo clean --workspace` removes what was built
  from this workspace's crates (their binaries and incremental data, the bulk of it) and
  keeps the dependencies: the next build takes about a minute. The dependencies' own builds
  lie under `target/debug/build/<package>/<hash>`, one folder per version, feature set and
  profile, with nothing that says which are still in use: after a round of dependency
  updates, `cargo clean` and one full build is the way to drop the old ones.
- Dev builds carry no debug info (`[profile.dev]` in `Cargo.toml` says why and what was
  measured). For a debugger: `CARGO_PROFILE_DEV_DEBUG=full cargo build`.

## Checking Windows and macOS code from Linux

`hack/cross-check.sh` runs clippy for `x86_64-pc-windows-gnu` and `x86_64-apple-darwin` (rustup
targets, no C toolchain of their own) on the crates named in the script, which are all but the
three that draw: `muxus-ui`, `muxus-term-view` and `muxus-app` build GPUI's shaders (Windows) and
tree-sitter (macOS). It also runs it on `hack/cross-check`, which compiles platform modules on
their own, those of `muxus-app` among them. So new Windows or macOS code goes into a crate of
the list (`muxus-os` holds what has no better home) or into a module the harness includes. It
proves the code compiles, not that it works: none of it runs here.

The C and C++ those crates build is compiled for both targets with zig, which brings the headers
of both along (install it from ziglang.org or name the program in `ZIG`; the script stops with
that advice when zig is missing): simdutf (C++, `zig c++`), which the terminal engine of
`muxus-term` builds, and with `zig cc` the bundled SQLite and zstd of `muxus-store`, the aws-lc
that `muxus-ssh`, `muxus-rdp` and `muxus-mgmt` encrypt with, and `muxus-rdp`'s libz. An older zig
(0.15.2) cannot compile simdutf's AVX-512 code; the script tries, leaves that part of the library
out there and says so (0.17.1 compiles all of it). The Rust code it checks is the same.
