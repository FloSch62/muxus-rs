# Muxus (Rust)

A native Rust rebuild of [Muxus](https://github.com/FloSch62/muxus) 0.18.0, the free SSH client
for Windows, macOS and Linux: the same features, the same look and the same data, drawn by
GPUI instead of a browser.

Hosts from `~/.ssh/config`, saved, shared or imported, in the sidebar and in a hosts tab; SSH,
Telnet, serial, local shells and WSL distributions in tabs, tab views and split panes; Rex and
tmux sessions that go on running on the host; a file browser over SFTP with two sides, a remote
file editor and source control; tunnels, Workloads and a host monitor; RDP, VNC, NETCONF, gNMI
and saved web pages; workspaces, a quick launcher, command buttons and scripts on many hosts.
It runs on the database, preferences and keyring entries of the Electron app.

Not in the native build:

- A release. Nothing is published: no installer, install command, WinGet, Store or Nix
  package, and in-app updates stay off. `packaging/` and the Packages workflow build a
  `.deb`, an `.rpm`, an AppImage, a macOS disk image and a Windows zip.
- A run on Windows or macOS: their code is compiled and linted only.
- Web pages in tabs without the `webview` build feature (WebKitGTK 4.1 on Linux; the packages
  have it). A page sits inside its tab on X11 and is a window that follows the tab elsewhere.
- A sound or video player and a PDF reader; the preview of pictures and fonts is not shown yet.
- Format Document and problem markers for every language of the editor, and its outline.
- Remote desktop: keys beyond a US layout, the remote cursor's shape, H.264 over VNC.
- Screen readers: GPUI windows expose no accessibility tree.

[docs/parity](docs/parity/README.md) has a row for every feature and what is missing in it;
[docs/architecture.md](docs/architecture.md) describes the layout.

```bash
cargo run                                   # needs a C and a C++ compiler
cargo run -p muxus-app --features webview   # web pages in tabs (libwebkit2gtk-4.1-dev)
```

## License

Apache License 2.0, see [LICENSE](LICENSE). Copies and derived works keep the [NOTICE](NOTICE)
file, which names this project. Bundled third-party work is listed in
[ATTRIBUTION.md](ATTRIBUTION.md).
