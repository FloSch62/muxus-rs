//! The settings window on a sandboxed backend, seeded like the documentation
//! screenshots (`hack/capture.mjs` BASE_PREFS plus the keyword rules of its
//! highlighting shot, session logging switched on as `hack/demo-env.mjs`
//! does). Nothing touches the real home directory or data folder.
//!
//! ```bash
//! hack/shot.sh --size 1000x720 --env MUXUS_WINDOW=fullscreen \
//!   --env MUXUS_THEME=dark --env MUXUS_SETTINGS_SECTION=terminal out.png \
//!   -- target/debug/examples/scenes settings
//! ```
//!
//! - `MUXUS_THEME=light|dark|os` (default light)
//! - `MUXUS_SETTINGS_THEMES=<light>,<dark>` picks the window themes (`linen,nord`)
//! - `MUXUS_SETTINGS_SCHEMES=theme` lets the terminal colors follow the window themes, as
//!   the capture script does for its Appearance and Display pictures
//! - `MUXUS_SETTINGS_SECTION=<id>` (`appearance`, `tabs`, `sidebar`, `keyboard`, `terminal`,
//!   `input`, `highlighting`, `local-shells`, `ssh`, `rex`, `passwords`, `logging`, `data`,
//!   `about`)
//! - `MUXUS_SETTINGS_SCROLL=<px>` scrolls the section down that far (X11 forwarding is a
//!   group of the SSH section)
//! - `MUXUS_SETTINGS_SHORTCUTS=1` opens the shortcut sheet over the window
//! - `MUXUS_SETTINGS_PASSWORD_MANAGERS=1` connects a few password managers (a KeePass
//!   database among them); `=connect` also opens the connect dialog, `=edit` the edit
//!   dialog of the database and `=unlock` its unlock dialog
//! - `MUXUS_SETTINGS_SHARED_SESSIONS=1` follows a few shared sessions links: one read from
//!   a file, one whose address answers nothing, one never read
//! - `MUXUS_SETTINGS_WSL=1` makes the computer one with WSL (`support::wsl`), which Local
//!   shells then lists; `=starting` shows Debian being started
//! - `MUXUS_WINDOW=fullscreen` fills the monitor (as the capture viewport does)
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use std::path::PathBuf;
use std::time::Duration;

use muxus_app::features::settings::view::SettingsWindow;
use muxus_app::features::settings::{
    SettingsPrefs, SettingsSection, SettingsTarget, open_settings_window,
};
use muxus_core::api::{
    KeywordHighlightRule, SessionLoggingPolicyInput, X11Defaults, X11Source, X11Status,
};
use muxus_session::{Backend, BackendOptions};
use muxus_store::prefs::PrefsState;
use muxus_store::prefs::appearance::{DarkTheme, LightTheme};
use muxus_store::prefs::state::{FolderStyle, ThemeMode};
use muxus_ui::gpui_kit::{point, px};
use muxus_ui::theme::Mode;

fn scratch_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MUXUS_DATA_DIR") {
        return PathBuf::from(dir);
    }
    let dir = std::env::temp_dir().join(format!("muxus-settings-example-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn rule(
    id: &str,
    keyword: &str,
    fg: &str,
    bg: &str,
    case: bool,
    whole: bool,
) -> KeywordHighlightRule {
    serde_json::from_value(serde_json::json!({
        "id": id, "keyword": keyword, "foreground": fg, "background": bg,
        "caseSensitive": case, "wholeWord": whole,
    }))
    .expect("a valid rule")
}

/// `BASE_PREFS` of the capture script.
fn screenshot_prefs(prefs: &mut PrefsState, mode: ThemeMode) {
    prefs.theme_mode = mode;
    prefs.mono_font_size = 14.;
    prefs.font_family = "JetBrains Mono".into();
    prefs.line_height = 1.1;
    prefs.light_terminal_scheme = "github-light".into();
    prefs.dark_terminal_scheme = "vscode-dark".into();
    if std::env::var("MUXUS_SETTINGS_SCHEMES").is_ok_and(|value| value == "theme") {
        prefs.light_terminal_scheme.clear();
        prefs.dark_terminal_scheme.clear();
    }
    if let Ok(themes) = std::env::var("MUXUS_SETTINGS_THEMES")
        && let Some((light, dark)) = themes.split_once(',')
    {
        prefs.light_theme = LightTheme::parse(light).unwrap_or_default();
        prefs.dark_theme = DarkTheme::parse(dark).unwrap_or_default();
    }
    prefs.sidebar_width = 286.;
    prefs.command_buttons = Vec::new();
    prefs.keyword_highlights = vec![
        rule("r1", "ERROR", "#ffffff", "#dc2626", true, true),
        rule("r2", "WARN", "#1c1c21", "#f6c344", true, true),
        rule("r3", "timeout", "#ffffff", "#2563eb", false, false),
    ];
    for (key, color, icon) in [
        ("folder:production", "#ef4444", "cloud"),
        ("folder:production/web", "#3b82f6", "server"),
        ("folder:production/data", "#f97316", "storage"),
        ("folder:lab", "#22c55e", "lab"),
        ("folder:lab/fabric", "#a855f7", "lan"),
    ] {
        prefs.sidebar_folder_styles.insert(
            key.into(),
            FolderStyle {
                color: Some(color.into()),
                icon: Some(icon.into()),
            },
        );
    }
}

/// The demo hosts of `hack/demo-env.mjs`: seven OpenSSH hosts, four saved
/// hosts and three tunnels (the Backup & import summary counts them).
const DEMO_SSH_CONFIG: &str = "\
Host bastion
  HostName bastion.example.net
  User jump

Host build-01
  HostName build-01.lab.internal
  User ci
  IdentityFile ~/.ssh/id_ed25519

Host cache-01
  HostName cache-01.prod.internal
  User deploy
  IdentityFile ~/.ssh/id_ed25519

Host db-01
  HostName db-01.prod.internal
  User postgres
  ProxyJump bastion
  IdentityFile ~/.ssh/id_ed25519

Host db-primary
  HostName db-primary.prod.internal
  User postgres
  Port 22
  IdentityFile ~/.ssh/id_prod_ed25519
  ProxyJump bastion
  LocalForward 15432 127.0.0.1:5432
  ForwardAgent yes
  ServerAliveInterval 30

Host web-01
  HostName web-01.prod.internal
  User deploy
  IdentityFile ~/.ssh/id_ed25519
  LocalForward 8080 127.0.0.1:8080

Host web-02
  HostName web-02.prod.internal
  User deploy
  IdentityFile ~/.ssh/id_ed25519
";

fn demo_saved_hosts() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"name": "core-switch (console)", "profile": {"kind": "telnet", "host": "192.0.2.20", "port": 23}}),
        serde_json::json!({"name": "design-vm", "profile": {"kind": "vnc", "host": "design-vm.lab.internal", "port": 5900}}),
        serde_json::json!({"name": "lab-console", "profile": {"kind": "serial", "path": "/dev/ttyUSB0", "baudRate": 115200, "dataBits": 8, "stopBits": 1, "parity": "none", "flowControl": "none"}}),
        serde_json::json!({"name": "win-build", "profile": {"kind": "rdp", "host": "win-build.corp.internal", "port": 3389, "username": "CORP\\ci", "sshGateway": {"target": "bastion"}}}),
    ]
}

fn demo_tunnels() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"name": "Grafana", "target": "web-01", "type": "local", "bindPort": 3000, "targetHost": "127.0.0.1", "targetPort": 3000}),
        serde_json::json!({"name": "Lab SOCKS proxy", "target": "bastion", "type": "dynamic", "bindPort": 1080}),
        serde_json::json!({"name": "Postgres (via bastion)", "target": "bastion", "type": "local", "bindPort": 15432, "targetHost": "db-01.prod.internal", "targetPort": 5432}),
    ]
}

async fn seed_demo(backend: &Backend) {
    for host in demo_saved_hosts() {
        match serde_json::from_value(host) {
            Ok(input) => {
                if let Err(error) = backend.save_saved_host(input).await {
                    eprintln!("could not seed a saved host: {error}");
                }
            }
            Err(error) => eprintln!("bad demo host: {error}"),
        }
    }
    for tunnel in demo_tunnels() {
        match serde_json::from_value(tunnel) {
            Ok(input) => {
                if let Err(error) = backend.save_tunnel(input).await {
                    eprintln!("could not seed a tunnel: {error}");
                }
            }
            Err(error) => eprintln!("bad demo tunnel: {error}"),
        }
    }
}

/// A KeePass database (locked), a pass store and a Bitwarden CLI as this computer has them.
async fn seed_password_managers(backend: &Backend) {
    let database = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../muxus-passwords/tests/fixtures/keepassxc-kdbx3.kdbx");
    for manager in [
        serde_json::json!({"kind": "keepass", "name": "Work", "config": {"path": database.to_string_lossy()}}),
        serde_json::json!({"kind": "bitwarden", "config": {}}),
        serde_json::json!({"kind": "pass", "config": {}}),
    ] {
        match serde_json::from_value(manager) {
            Ok(input) => {
                if let Err(error) = backend.create_password_manager(input).await {
                    eprintln!("could not connect a password manager: {error}");
                }
            }
            Err(error) => eprintln!("bad demo password manager: {error}"),
        }
    }
}

/// Follow a few lists: one from a file with three hosts, one that cannot be reached, and
/// one restored from a backup that was never read.
async fn seed_shared_sessions(backend: &Backend, scratch: &std::path::Path) {
    let file = scratch.join("team.muxus-sessions.json");
    let list = serde_json::json!({
        "format": "muxus-shared-sessions",
        "version": 1,
        "hosts": [
            { "id": "leaf-01", "name": "leaf-01", "folder": "Fabric",
              "profile": { "kind": "ssh", "target": "leaf-01.lab.example.net" } },
            { "id": "leaf-02", "name": "leaf-02", "folder": "Fabric",
              "profile": { "kind": "ssh", "target": "leaf-02.lab.example.net" } },
            { "id": "console", "name": "console",
              "profile": { "kind": "telnet", "host": "console.lab.example.net", "port": 2001 } },
        ],
    });
    let _ = std::fs::write(&file, list.to_string());
    for (link, read) in [
        (
            serde_json::json!({
                "name": "Team lab", "url": file.to_string_lossy(),
                "folder": "Teams/Lab", "refreshMinutes": 60,
            }),
            true,
        ),
        (
            serde_json::json!({
                "name": "Portal sessions", "url": "http://127.0.0.1:9/sessions/you.mxtsessions",
                "folder": "Portal", "refreshMinutes": 15,
            }),
            true,
        ),
        (
            serde_json::json!({
                "id": "restored", "name": "Field sites",
                "url": "https://git.example.com/ops/hosts/raw/main/sites.json",
                "folder": "Sites", "refreshMinutes": 0,
            }),
            false,
        ),
    ] {
        let Ok(input) = serde_json::from_value(link) else {
            continue;
        };
        match backend.save_shared_session_source(input).await {
            Ok(source) if read => {
                let _ = backend.sync_shared_sessions(&source.id, true).await;
            }
            Ok(_) => {}
            Err(error) => eprintln!("could not follow a shared hosts link: {error}"),
        }
    }
}

pub fn main() {
    let mode = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => ThemeMode::Dark,
        Ok("os") => ThemeMode::Os,
        _ => ThemeMode::Light,
    };
    let section = std::env::var("MUXUS_SETTINGS_SECTION")
        .ok()
        .and_then(|id| SettingsSection::parse(&id))
        .unwrap_or_default();
    let scroll: f32 = std::env::var("MUXUS_SETTINGS_SCROLL")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.);
    let shortcuts = std::env::var("MUXUS_SETTINGS_SHORTCUTS").is_ok_and(|value| value == "1");
    let fullscreen = std::env::var("MUXUS_WINDOW").is_ok_and(|value| value == "fullscreen");
    let password_managers = std::env::var("MUXUS_SETTINGS_PASSWORD_MANAGERS").ok();
    let seed_managers = password_managers.is_some();
    let shared_sessions =
        std::env::var("MUXUS_SETTINGS_SHARED_SESSIONS").is_ok_and(|value| value == "1");

    let scratch = scratch_dir();
    let home = scratch.join("home");
    let _ = std::fs::create_dir_all(home.join(".ssh"));
    let _ = std::fs::write(home.join(".ssh").join("config"), DEMO_SSH_CONFIG);
    let wsl = std::env::var("MUXUS_SETTINGS_WSL").ok();
    let starting = wsl.as_deref() == Some("starting");
    let mut options = BackendOptions::sandbox(scratch.join("data"), &home);
    if wsl.is_some() {
        crate::support::wsl::with_wsl(&mut options, starting);
    }
    let backend = Backend::start_blocking(options).expect("start the sandboxed backend");
    let prefs = futures_lite::future::block_on(async {
        let mut prefs = backend.prefs().await.expect("read prefs");
        screenshot_prefs(&mut prefs, mode);
        backend.set_prefs(prefs.clone()).await.expect("seed prefs");
        seed_demo(&backend).await;
        if seed_managers {
            seed_password_managers(&backend).await;
        }
        if shared_sessions {
            seed_shared_sessions(&backend, &scratch).await;
        }
        // Logging is off on a fresh install; the demo turns it on.
        let _ = backend
            .put_session_logging_policy(
                "*",
                SessionLoggingPolicyInput {
                    enabled: true,
                    capture_input: false,
                    max_part_bytes: 5 * 1024 * 1024,
                    max_parts: 10,
                    log_to_file: Some(false),
                },
            )
            .await;
        prefs
    });

    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(
                if mode == ThemeMode::Dark {
                    Mode::Dark
                } else {
                    Mode::Light
                },
                cx,
            );
            SettingsPrefs::init(backend.clone(), prefs.clone(), cx);
            let Some(opening) = open_settings_window(Some(SettingsTarget::section(section)), cx)
            else {
                eprintln!("the settings window did not open");
                cx.quit();
                return;
            };
            let backend = backend.clone();
            let password_managers = password_managers.clone();
            cx.spawn(async move |cx| {
                let Some((handle, view)) = opening.await else {
                    eprintln!("the settings window did not open");
                    cx.update(|cx| cx.quit());
                    return;
                };
                cx.update(|cx| {
                    // The demo sandbox shows the Windows app's built-in X server.
                    view.update(cx, |view: &mut SettingsWindow, cx| {
                        view.pin_x11_status(X11Status {
                            enabled: true,
                            forward_by_default: true,
                            clipboard: false,
                            source: X11Source::Bundled,
                            display: None,
                            defaults: X11Defaults {
                                enabled: true,
                                forward_by_default: true,
                            },
                        });
                        cx.notify();
                    });
                    let _ = handle.update(cx, |_, window, cx| {
                        if fullscreen {
                            window.toggle_fullscreen();
                        }
                        if shortcuts {
                            view.update(cx, |view, cx| view.open_shortcuts(window, cx));
                        }
                    });
                    if let Some(dialog) = password_managers.clone().filter(|dialog| dialog != "1") {
                        // Once the list of managers is in: the dialogs start from it.
                        let view = view.downgrade();
                        let backend = backend.clone();
                        cx.spawn(async move |cx| {
                            let Ok(listed) = backend.password_managers_list().await else {
                                return;
                            };
                            cx.background_executor()
                                .timer(Duration::from_millis(800))
                                .await;
                            let database = listed.sources.into_iter().find(|source| {
                                source.kind == muxus_core::api::PasswordManagerKind::Keepass
                            });
                            let _ = handle.update(cx, |_, window, cx| {
                                let _ =
                                    view.update(cx, |view, cx| match (dialog.as_str(), database) {
                                        ("edit", Some(database)) => {
                                            view.open_password_manager(Some(database), window, cx)
                                        }
                                        ("unlock", Some(database)) => {
                                            view.open_password_manager_unlock(database, window, cx)
                                        }
                                        _ => view.open_password_manager(None, window, cx),
                                    });
                            });
                        })
                        .detach();
                    }
                    if starting {
                        let feed = muxus_app::features::wsl::WslFeed::of(&backend, cx);
                        feed.update(cx, |feed, cx| feed.run("Debian", true, cx))
                            .detach();
                    }
                    if scroll > 0. {
                        let view = view.downgrade();
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(1500))
                                .await;
                            let _ = view.update(cx, |view, cx| {
                                view.scroll.set_offset(point(px(0.), px(-scroll)));
                                cx.notify();
                            });
                        })
                        .detach();
                    }
                });
            })
            .detach();
        });
}
