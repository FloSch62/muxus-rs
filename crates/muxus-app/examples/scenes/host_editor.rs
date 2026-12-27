//! The host editor on the documentation's demo sandbox (`hack/demo-env.mjs`
//! hosts, folders, saved hosts and tunnels in a scratch home), opened the way
//! the docs screenshots open it. Nothing touches the real home directory.
//!
//! ```bash
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_EDITOR_SCENE=route out.png \
//!   -- target/debug/examples/scenes host_editor
//! ```
//!
//! - `MUXUS_THEME=light|dark` (default light)
//! - `MUXUS_EDITOR_SCENE`: `general` (db-primary, the default), `route`,
//!   `forwards`, `advanced`, `auth`, `appearance`, `login`, `logging`,
//!   `highlighting`, `serial` (lab-console, line settings), `telnet`
//!   (core-switch), `rdp` (win-build), `vnc`, `new` (Add host), `new-gnmi`,
//!   `auth-linked` (db-primary logging in with a KeePass entry), `rdp-logon` (win-build
//!   with one), and the entry picker over the editor: `picker` (an unlocked database),
//!   `picker-locked`, `picker-empty` (no password manager connected); the kinds of a new
//!   host: `new-telnet`, `new-serial`, `new-rdp`, `new-vnc`, `new-netconf`, `new-web`,
//!   `new-muxus` (an SSH host saved in app data), `rex` (Rex / tmux, on a stand-in for the
//!   Rex feature); `icon` (the icon picker open) and `discard` (the question Cancel asks);
//!   `web-route` (a new web page through bastion, then web-02) and `picker-warnings` (a
//!   password manager that could not read one of its vaults)
//! - `MUXUS_EDITOR_SECTION=<id>` opens that section instead of the scene's own
//! - `MUXUS_EDITOR_MENU=<key>` opens the list of that field
//! - `MUXUS_EDITOR_SCROLL=<px>` scrolls the section down that far
//! - `MUXUS_WINDOW=fullscreen` fills the monitor
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use std::path::PathBuf;

use muxus_app::features::host_editor::demo::{DemoSandbox, seed};
use muxus_app::features::host_editor::view::rex::{
    RexAdded, RexHostChoice, RexHosts, set_rex_hosts,
};
use muxus_app::features::host_editor::view::{
    HostEditor, HostEditorTarget, NewHost, Section, open_host_editor, open_rex_host_editor,
};
use muxus_app::features::password_managers::picker::{
    PasswordEntryPicker, open_password_entry_picker,
};
use muxus_app::hosts::managed::ManagedHost;
use muxus_core::api::{SavedHostKind, X11Defaults, X11Source, X11Status};
use muxus_store::prefs::state::ThemeMode;
use muxus_ui::gpui_kit::{
    AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, WindowOptions,
    div,
};
use muxus_ui::theme::{ActiveTheme, Mode};

fn scratch_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("MUXUS_DATA_DIR") {
        return PathBuf::from(dir);
    }
    std::env::temp_dir().join(format!("muxus-host-editor-example-{}", std::process::id()))
}

struct Scene {
    editor: Entity<HostEditor>,
    picker: Option<Entity<PasswordEntryPicker>>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        div()
            .size_full()
            .bg(theme.palette.background_default)
            .child(self.editor.clone())
            .children(self.picker.clone())
    }
}

/// A stand-in for the Rex feature: this computer and two hosts, none of which connects.
struct DemoRexHosts;

impl RexHosts for DemoRexHosts {
    fn choices(&self, _: &muxus_ui::gpui_kit::App) -> Vec<RexHostChoice> {
        vec![
            RexHostChoice {
                key: "local".into(),
                label: "This computer".into(),
                detail: Some("What Rex or tmux keeps running on this machine".into()),
            },
            RexHostChoice {
                key: "ssh:build-01".into(),
                label: "build-01".into(),
                detail: None,
            },
            RexHostChoice {
                key: "ssh:db-primary".into(),
                label: "db-primary (eu-central)".into(),
                detail: Some("db-primary".into()),
            },
        ]
    }

    fn typed(&self, text: &str, _: &muxus_ui::gpui_kit::App) -> Option<RexHostChoice> {
        let text = text.trim();
        (!text.is_empty() && !text.contains(' ')).then(|| RexHostChoice {
            key: format!("ssh:{text}"),
            label: text.to_owned(),
            detail: None,
        })
    }

    fn add(
        &self,
        host: &RexHostChoice,
        _: &mut muxus_ui::gpui_kit::App,
    ) -> muxus_ui::gpui_kit::Task<RexAdded> {
        let problem = format!("{} has neither Rex nor tmux.", host.label);
        muxus_ui::gpui_kit::Task::ready(RexAdded {
            added: false,
            problem: Some(problem),
        })
    }

    fn cancel(&self, _: &str, _: &mut muxus_ui::gpui_kit::App) {}
}

/// Connect the KeePass database KeePassXC wrote and link its "web1" entry to db-primary
/// and to win-build; `unlocked` leaves the database open.
async fn seed_password_manager(backend: &muxus_session::Backend, unlocked: bool) {
    let database = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../muxus-passwords/tests/fixtures/keepassxc-kdbx3.kdbx");
    let source = backend
        .create_password_manager(
            serde_json::from_value(serde_json::json!({
                "kind": "keepass", "name": "Work", "config": {"path": database.to_string_lossy()},
            }))
            .expect("a password manager"),
        )
        .await
        .expect("connect the database");
    backend
        .unlock_password_manager(&source.id, "master-pw-1")
        .await
        .expect("unlock the database");
    let entries = backend
        .password_manager_entries(&source.id, false)
        .await
        .expect("list the entries");
    let entry = entries
        .entries
        .iter()
        .find(|entry| entry.title == "web1")
        .expect("web1");
    let linked = serde_json::json!({
        "passwordRef": {
            "sourceId": source.id, "entryId": entry.id, "title": entry.title,
            "username": entry.username,
        },
    });
    backend
        .patch_ssh_host_metadata(
            "db-primary",
            serde_json::from_value(linked.clone()).expect("a patch"),
        )
        .await
        .expect("link db-primary");
    let saved = backend.saved_hosts().await.expect("saved hosts").profiles;
    if let Some(rdp) = saved.iter().find(|host| host.name == "win-build") {
        backend
            .patch_saved_host_metadata(&rdp.id, serde_json::from_value(linked).expect("a patch"))
            .await
            .expect("link win-build");
    }
    if !unlocked {
        backend
            .lock_password_manager(&source.id)
            .await
            .expect("lock the database");
    }
}

/// An SSH host of the demo's ssh_config as a gateway.
fn gateway(alias: &str) -> muxus_core::protocol::SshGateway {
    muxus_core::protocol::SshGateway {
        target: alias.into(),
        profile_id: None,
    }
}

/// Only a Unix shell runs the stand-in.
#[cfg(not(unix))]
async fn seed_half_read_manager(_: &muxus_session::Backend, _: &std::path::Path) {}

/// Connect a stand-in for the Proton Pass CLI with two vaults, one of which it cannot list.
#[cfg(unix)]
async fn seed_half_read_manager(backend: &muxus_session::Backend, scratch: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let program = scratch.join("pass-cli");
    std::fs::write(
        &program,
        r#"#!/bin/sh
case "$1" in
  info) printf '{}'; exit 0 ;;
  vault) printf '%s' '{"vaults":[{"name":"Personal","share_id":"ok"},{"name":"Shared","share_id":"broken"}]}'; exit 0 ;;
esac
for arg in "$@"; do
  if [ "$arg" = "--share-id=ok" ]; then
    printf '%s' '{"items":[{"id":"item1","content":{"title":"web1","content":{"Login":{"username":"deploy"}}}},{"id":"item2","content":{"title":"jump host","content":{"Login":{"username":"ops"}}}}]}'
    exit 0
  fi
done
printf 'error: the vault key could not be opened\n' >&2
exit 1
"#,
    )
    .expect("write the stand-in");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))
        .expect("make the stand-in runnable");
    backend
        .create_password_manager(
            serde_json::from_value(serde_json::json!({
                "kind": "protonpass", "config": {"program": program.to_string_lossy()},
            }))
            .expect("a password manager"),
        )
        .await
        .expect("connect the stand-in");
}

pub fn main() {
    let dark = std::env::var("MUXUS_THEME").as_deref() == Ok("dark");
    let scene = std::env::var("MUXUS_EDITOR_SCENE").unwrap_or_else(|_| "general".into());
    let fullscreen = std::env::var("MUXUS_WINDOW").is_ok_and(|value| value == "fullscreen");
    let scroll: f32 = std::env::var("MUXUS_EDITOR_SCROLL")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.);

    let scratch = scratch_dir();
    let _ = std::fs::remove_dir_all(&scratch);
    let sandbox = DemoSandbox::create(&scratch).expect("create the demo sandbox");
    let backend = sandbox.backend().expect("start the sandboxed backend");
    let (config, saved) = futures_lite::future::block_on(async {
        seed(&backend).await.expect("seed the demo data");
        let mut prefs = backend.prefs().await.expect("read prefs");
        prefs.theme_mode = if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        prefs.light_terminal_scheme = "github-light".into();
        prefs.dark_terminal_scheme = "vscode-dark".into();
        prefs.command_buttons = Vec::new();
        prefs.keyword_highlights = Vec::new();
        backend.set_prefs(prefs).await.expect("seed prefs");
        match scene.as_str() {
            "auth-linked" | "rdp-logon" | "picker-locked" => {
                seed_password_manager(&backend, false).await
            }
            "picker" => seed_password_manager(&backend, true).await,
            "picker-warnings" => seed_half_read_manager(&backend, &scratch).await,
            _ => {}
        }
        (
            backend.ssh_config().await.expect("read the ssh config"),
            backend
                .saved_hosts()
                .await
                .expect("read the saved hosts")
                .profiles,
        )
    });
    let ssh = |alias: &str| {
        ManagedHost::ssh(
            config
                .hosts
                .iter()
                .find(|h| h.alias == alias)
                .cloned()
                .expect("a demo host"),
        )
    };
    let profile = |name: &str| {
        ManagedHost::profile(
            saved
                .iter()
                .find(|p| p.name == name)
                .cloned()
                .expect("a demo saved host"),
        )
    };
    let (target, mut section) = match scene.as_str() {
        "route" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Route),
        "forwards" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Forwards),
        "advanced" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Advanced),
        "auth" | "auth-linked" | "picker" | "picker-locked" | "picker-empty"
        | "picker-warnings" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Auth),
        "rdp-logon" => (HostEditorTarget::Edit(profile("win-build")), Section::Logon),
        "appearance" => (
            HostEditorTarget::Edit(ssh("db-primary")),
            Section::Appearance,
        ),
        "login" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Login),
        "logging" => (HostEditorTarget::Edit(ssh("db-primary")), Section::Logging),
        "highlighting" => (
            HostEditorTarget::Edit(ssh("db-primary")),
            Section::Highlighting,
        ),
        "serial" => (
            HostEditorTarget::Edit(profile("lab-console")),
            Section::Line,
        ),
        "telnet" => (
            HostEditorTarget::Edit(profile("core-switch (console)")),
            Section::General,
        ),
        "rdp" => (
            HostEditorTarget::Edit(profile("win-build")),
            Section::General,
        ),
        "vnc" => (
            HostEditorTarget::Edit(profile("design-vm")),
            Section::General,
        ),
        "new" | "rex" | "discard" => (HostEditorTarget::New(NewHost::default()), Section::General),
        "new-muxus" => (
            HostEditorTarget::New(NewHost {
                draft: Some(Box::new(
                    muxus_app::features::host_editor::logic::draft::HostDraft {
                        alias_text: "edge-router".into(),
                        hostname: "198.51.100.7".into(),
                        ..muxus_app::features::host_editor::logic::draft::blank_draft(
                            "",
                            "Lab/Fabric",
                            muxus_app::features::host_editor::logic::draft::Storage::Muxus,
                        )
                    },
                )),
                ..NewHost::default()
            }),
            Section::Advanced,
        ),
        "new-telnet" | "new-serial" | "new-rdp" | "new-vnc" | "new-netconf" | "new-web" => (
            HostEditorTarget::New(NewHost {
                kind: Some(match scene.as_str() {
                    "new-telnet" => SavedHostKind::Telnet,
                    "new-serial" => SavedHostKind::Serial,
                    "new-rdp" => SavedHostKind::Rdp,
                    "new-vnc" => SavedHostKind::Vnc,
                    "new-netconf" => SavedHostKind::Netconf,
                    _ => SavedHostKind::Web,
                }),
                ..NewHost::default()
            }),
            Section::General,
        ),
        "icon" => (HostEditorTarget::Edit(ssh("db-primary")), Section::General),
        "web-route" => (
            HostEditorTarget::New(NewHost {
                kind: Some(SavedHostKind::Web),
                prefill_gateway: Some(gateway("bastion")),
                ..NewHost::default()
            }),
            Section::Route,
        ),
        "new-gnmi" => (
            HostEditorTarget::New(NewHost {
                kind: Some(SavedHostKind::Gnmi),
                ..NewHost::default()
            }),
            Section::Security,
        ),
        _ => (HostEditorTarget::Edit(ssh("db-primary")), Section::General),
    };

    if let Some(wanted) = std::env::var("MUXUS_EDITOR_SECTION")
        .ok()
        .and_then(|id| Section::parse(&id))
    {
        section = wanted;
    }
    let menu = std::env::var("MUXUS_EDITOR_MENU")
        .ok()
        .or_else(|| (scene == "icon").then(|| "host-icon".to_owned()));

    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(if dark { Mode::Dark } else { Mode::Light }, cx);
            let backend = backend.clone();
            let target = target.clone();
            let handle =
                muxus_ui::gpui_kit::open_window(WindowOptions::default(), cx, move |window, cx| {
                    if fullscreen {
                        window.toggle_fullscreen();
                    }
                    // A stand-in for the Rex feature, so a new host offers Rex / tmux.
                    set_rex_hosts(std::rc::Rc::new(DemoRexHosts), cx);
                    let editor = if scene == "rex" {
                        let HostEditorTarget::New(new) = target.clone() else {
                            unreachable!("the Rex scene adds a host");
                        };
                        open_rex_host_editor(window, cx, backend.clone(), new)
                    } else {
                        open_host_editor(window, cx, backend.clone(), target.clone())
                    };
                    editor.update(cx, |editor, cx| {
                        editor.set_section(section, cx);
                        if let Some(menu) = &menu {
                            editor.open_menu(menu, cx);
                        }
                        if scene == "discard" {
                            editor.ask_discard(cx);
                        }
                        if scene == "web-route" {
                            editor.edit_web_draft(
                                |page| {
                                    page.name = "Grafana".into();
                                    page.url = "https://grafana.internal:3000".into();
                                    page.ssh_gateway_fallbacks.push(gateway("web-02"));
                                },
                                cx,
                            );
                        }
                        // The demo sandbox shows the Windows app's built-in X server, as the docs do.
                        editor.pin_x11_status(X11Status {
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
                    });
                    let picker = scene.starts_with("picker").then(|| {
                        open_password_entry_picker(
                            backend.clone(),
                            None,
                            Some("web1".into()),
                            window,
                            cx,
                        )
                    });
                    if scroll > 0. {
                        let editor = editor.downgrade();
                        cx.spawn(async move |cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_millis(1500))
                                .await;
                            let _ = editor.update(cx, |editor, cx| {
                                editor.scroll_section(scroll, cx);
                            });
                        })
                        .detach();
                    }
                    cx.new(|_| Scene { editor, picker })
                });
            muxus_ui::widgets::window_frame::open_or_quit(handle, cx);
        });
}
