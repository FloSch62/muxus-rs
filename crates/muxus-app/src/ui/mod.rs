//! The GPUI views of the main window.
//!
//! Development aids (read once at startup):
//! - `MUXUS_THEME=light|dark|os` overrides the appearance preference.
//! - `MUXUS_WINDOW=fullscreen|maximized|<w>x<h>[@<display>]` sets the initial window state;
//!   `hack/shot.sh` uses `fullscreen` so a capture is exactly the viewport. `@<display>`
//!   centers it on that display (0 is the first), where no other window hides it: macOS
//!   draws no frames for a covered window.
//! - `MUXUS_FORCE_FRAMES=1` keeps such a window drawing (see [`force_frames`]).
//! - `MUXUS_SCENE=…` opens the tabs a docs screenshot shows (see
//!   `hack/capture.mjs` and [`scenes`]), on the demo catalog with the demo
//!   hosts' shells run locally.

mod closing;
mod compare;
mod confirm;
mod desktop;
mod environments;
mod features;
mod host_actions;
mod host_monitor;
mod host_view_bar;
mod hosts_view;
mod hosts_view_items;
mod launcher;
mod overlays;
mod panes;
mod paste_dialog;
mod paste_progress;
mod perf;
mod prefs;
mod program_status;
mod prompts;
mod scenes;
mod scripts;
mod session_views;
mod sftp;
mod shared_sessions;
mod shell;
#[cfg(test)]
mod shell_tests;
mod shortcuts;
mod sidebar;
mod sidebar_dnd;
mod sidebar_keys;
mod sidebar_menus;
mod sidebar_panel;
mod sidebar_selection;
mod sidebar_shells;
#[cfg(test)]
mod sidebar_tests;
mod status_bar;
mod tab_actions;
mod tab_drag;
mod terminal;
mod terminal_actions;
mod toast;
mod top_bar;
mod web_hosts;
mod window_features;

use std::sync::Arc;

use muxus_app::data_source::{BackendSource, DataSource, LocalSource, LoginEnvironment};
use muxus_app::features::desktop::console::console_line;
use muxus_app::features::desktop::events::{self as desktop_events, DesktopEvent};
use muxus_app::features::desktop::launch_menu_os;
use muxus_app::features::desktop::main_log::{
    MainLogLevel, init_main_log, install_crash_capture, main_log,
};
use muxus_app::features::desktop::single_instance::{self, Acquired, PrimaryInstance};
use muxus_app::features::desktop::updates::{DesktopUpdateInit, init_desktop_updates};
use muxus_app::features::settings::SettingsPrefs;
use muxus_app::model::demo::{demo_catalog, demo_folder_styles};
use muxus_app::model::demo_shell::DemoSource;
use muxus_app::sidebar::folder_prefs::FolderPrefs;
use muxus_session::data_dir::DataLocation;
use muxus_session::updater::store::{
    DistributionMetadata, is_store_distribution, running_from_windows_store,
};
use muxus_session::{Backend, BackendOptions, UPDATE_FEED_VAR};
use muxus_ui::gpui_kit::{AppContext, Bounds, WindowBounds, WindowOptions, size};
use muxus_ui::theme::Mode;

use prefs::{Prefs, ThemeMode};
use shell::AppShell;

/// Initial window state requested through `MUXUS_WINDOW`.
enum InitialWindow {
    /// Width, height and the display to center on.
    Normal(f32, f32, Option<usize>),
    Maximized,
    Fullscreen,
}

fn initial_window() -> InitialWindow {
    match std::env::var("MUXUS_WINDOW").as_deref() {
        Ok("fullscreen") => InitialWindow::Fullscreen,
        Ok("maximized") => InitialWindow::Maximized,
        Ok(value) => {
            let (size, display) = match value.split_once('@') {
                Some((size, display)) => (size, display.parse().ok()),
                None => (value, None),
            };
            size.split_once('x')
                .and_then(|(w, h)| {
                    Some(InitialWindow::Normal(
                        w.parse().ok()?,
                        h.parse().ok()?,
                        display,
                    ))
                })
                // The Electron app's first-run size.
                .unwrap_or(InitialWindow::Normal(1440., 900., None))
        }
        Err(_) => InitialWindow::Normal(1440., 900., None),
    }
}

/// `BASE_PREFS` of `hack/capture.mjs`: what every documentation shot runs with.
fn screenshot_prefs(prefs: &mut Prefs) {
    prefs.mono_font_size = 14.;
    prefs.font_family = "JetBrains Mono".into();
    prefs.line_height = 1.1;
    prefs.light_terminal_scheme = "github-light".into();
    prefs.dark_terminal_scheme = "vscode-dark".into();
    prefs.sidebar_width = 250.;
    prefs.sidebar_folder_styles = demo_folder_styles();
}

/// Start the backend on this process's data folder and home, with the
/// login shell's environment for local terminals. `None` (and the reason)
/// when it cannot start; the window then offers local shells only.
fn start_backend(login: &LoginEnvironment) -> Result<Backend, String> {
    let mut options = BackendOptions::from_process();
    options.local_environment = Some(muxus_local::LocalEnvironment {
        vars: login.vars(),
        ..muxus_local::LocalEnvironment::current()
    });
    if options.x11_server_directory.is_none() {
        options.x11_server_directory = bundled_x11_server_directory();
    }
    options.x11_server_shell = hidden_cmd();
    Backend::start_blocking(options).map_err(|err| err.to_string())
}

/// `muxus-hidden-cmd.exe`, which cargo builds and the package ships next to this executable.
fn hidden_cmd() -> Option<std::path::PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let helper = std::env::current_exe()
        .ok()?
        .with_file_name("muxus-hidden-cmd.exe");
    helper.exists().then_some(helper)
}

/// Windows builds ship VcXsrv for X11 forwarding (`cargo xtask vcxsrv`): next to the
/// executable in a package, in the workspace's `vendor/vcxsrv` for a development build
/// (`main.ts`).
fn bundled_x11_server_directory() -> Option<std::path::PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    if cfg!(debug_assertions) {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()?
            .parent()?;
        return Some(workspace.join("vendor").join("vcxsrv"));
    }
    Some(std::env::current_exe().ok()?.parent()?.join("vcxsrv"))
}

/// Keeps the single-instance lock (and its socket) for the whole run.
struct InstanceGuard(#[allow(dead_code)] PrimaryInstance);

impl muxus_ui::gpui_kit::Global for InstanceGuard {}

pub fn run() {
    let argv: Vec<String> = std::env::args().collect();
    let theme_override = match std::env::var("MUXUS_THEME").as_deref() {
        Ok("dark") => Some(ThemeMode::Dark),
        Ok("light") => Some(ThemeMode::Light),
        Ok("os") => Some(ThemeMode::Os),
        _ => None,
    };
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_default();
    let initial = initial_window();
    let use_backend = scene.is_empty() && std::env::var("MUXUS_BACKEND").as_deref() != Ok("0");

    // The shell's log, crash capture and the one running instance per data folder come
    // first (`main.ts`): a second launch hands its command line over and exits before it
    // could seed or open the database the first one is using.
    let mut primary = None;
    let location = DataLocation::from_process();
    // A development build has a taskbar identity of its own (`main.ts`).
    let development = location.paths.development;
    if use_backend {
        if let Err(error) = location.create_folder() {
            console_line(&format!(
                "could not create {}: {error}",
                location.paths.user_data.display()
            ));
        }
        let log_file = init_main_log(&location.paths.user_data);
        // The backend's records (connections, sessions, file browser and tunnel errors)
        // go to the log viewer and to the same file.
        muxus_session::logging::subscriber::install_app_subscriber(log_file);
        install_crash_capture();
        main_log(
            MainLogLevel::Info,
            &format!(
                "Muxus {} starting on {}/{}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
            None,
        );
        if let Some(pid) = single_instance::electron_instance(&location.paths.user_data) {
            let message = format!(
                "Muxus (Electron, process {pid}) is already running on {}; quit it first",
                location.paths.user_data.display()
            );
            main_log(MainLogLevel::Error, &message, None);
            console_line(&message);
            return;
        }
        match single_instance::acquire(&location.paths.user_data, &argv) {
            Ok(Acquired::Secondary { delivered }) => {
                if !delivered {
                    main_log(
                        MainLogLevel::Warn,
                        "another instance is running but did not take the launch",
                        None,
                    );
                }
                return;
            }
            Ok(Acquired::Primary(instance)) => primary = Some(instance),
            Err(error) => main_log(
                MainLogLevel::Warn,
                "could not take the single-instance lock",
                Some(&error),
            ),
        }
    }
    let initial_launch = use_backend
        .then(|| desktop_events::initial_launch(&argv))
        .flatten();

    // GUI launches do not inherit shell startup files: ask the login shell for
    // PATH (as Electron does at startup). Scenes keep the environment they
    // were started with, so screenshots are reproducible.
    let login = if scene.is_empty() {
        LoginEnvironment::import_in_background()
    } else {
        LoginEnvironment::current()
    };
    // The backend owns the data folder: hosts, sessions, preferences.
    // `MUXUS_BACKEND=0` opens a window with local shells only.
    let started = std::time::Instant::now();
    let backend = use_backend.then(|| start_backend(&login));
    let stored_prefs = match &backend {
        Some(Ok(backend)) => futures_lite::future::block_on(backend.prefs()).ok(),
        _ => None,
    };
    if let Some(perf) = perf::perf() {
        perf.note(&format!(
            "startup backend_and_prefs_ms={}",
            started.elapsed().as_millis()
        ));
    }
    let backend_error = match &backend {
        Some(Err(message)) => {
            main_log(
                MainLogLevel::Error,
                "the backend failed to start",
                Some(message),
            );
            Some(message.clone())
        }
        _ => None,
    };
    let backend = backend.and_then(Result::ok);
    let mut base_prefs = stored_prefs.unwrap_or_default();
    if let Some(mode) = theme_override {
        base_prefs.theme_mode = mode;
    }
    let theme_mode = base_prefs.theme_mode;

    let application = muxus_ui::gpui_kit::application().with_assets(muxus_ui::assets::Assets);
    // macOS hands ssh:// and telnet:// links to the running app, including the link that
    // started it, which may come before the first window. They wait in the instance's queue
    // until the window is open and the queue is read.
    if let Some(sender) = primary.as_ref().map(PrimaryInstance::sender) {
        application.on_open_urls(move |urls| {
            for url in urls {
                sender.send(DesktopEvent::from_open_url(&url));
            }
        });
    }
    application.run(move |cx| {
        let mode = if theme_mode == ThemeMode::Dark {
            Mode::Dark
        } else {
            Mode::Light
        };
        muxus_ui::init(mode, cx);
        muxus_app::features::desktop::app_menu::install(cx);
        // The taskbar jump list (Windows) or Dock menu (macOS). Windows need the jump
        // list's AppUserModelID before the first of them opens; the menu itself follows
        // once the backend runs.
        let launch_menu = launch_menu_os::launch_menu_kind(is_store_distribution(
            &DistributionMetadata::built_in(),
            running_from_windows_store(),
        ));
        let app_user_model_id = launch_menu_os::app_user_model_id(development);
        if launch_menu == Some(launch_menu_os::LaunchMenuKind::JumpList) {
            launch_menu_os::set_app_user_model_id(&app_user_model_id, cx);
        }
        let desktop_events = primary.map(|instance| {
            let events = instance.events();
            cx.set_global(InstanceGuard(instance));
            events
        });
        if let Some(backend) = backend.clone() {
            // Every window reads the one preferences entity and applies its changes live.
            SettingsPrefs::init(backend.clone(), base_prefs.clone(), cx);
            cx.set_global(MainWindowEnv {
                backend: backend.clone(),
            });
            features::install(&backend, cx);
            if let Some(kind) = launch_menu {
                launch_menu_os::start_launch_menu(
                    backend.clone(),
                    kind,
                    app_user_model_id.clone(),
                    |launch, cx| desktop::deliver(DesktopEvent::Launch(launch), cx),
                    cx,
                );
            }
            // The release feed still names the Electron builds; a Rust build offers
            // updates only from a feed it is pointed at.
            if std::env::var(UPDATE_FEED_VAR).is_ok_and(|feed| !feed.trim().is_empty()) {
                init_desktop_updates(&backend, DesktopUpdateInit::default(), cx);
            }
        }
        // Closing the last window quits, and the backend shuts down first
        // (`onClose`: tunnels, sessions, the history writer).
        if let Some(backend) = backend.clone() {
            cx.on_app_quit(move |_| {
                let backend = backend.clone();
                async move { backend.shutdown().await }
            })
            .detach();
        }
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = main_window_options(&initial, cx);
        let fullscreen = matches!(initial, InitialWindow::Fullscreen);
        let scene = scene.clone();
        let login = login.clone();
        let backend = backend.clone();
        let base_prefs = base_prefs.clone();
        let backend_error = backend_error.clone();
        let initial_launch = initial_launch.clone();
        // The window's root is the app shell itself, without the component
        // library's window wrapper, which would draw its own border around
        // a floating window (the frame is `muxus_ui::widgets::window_frame`).
        let handle = cx
            .open_window(options, move |window, cx| {
                if fullscreen {
                    window.toggle_fullscreen();
                }
                cx.new(|cx| {
                    let mut prefs = base_prefs.clone();
                    let (data, catalog): (Arc<dyn DataSource>, _) = if let Some(backend) =
                        backend.clone()
                    {
                        (
                            Arc::new(BackendSource::new(backend)),
                            muxus_app::model::Catalog::default(),
                        )
                    } else if scene.is_empty() {
                        (
                            Arc::new(LocalSource::new(login.clone())),
                            muxus_app::model::Catalog::default(),
                        )
                    } else {
                        screenshot_prefs(&mut prefs);
                        let mut catalog = demo_catalog();
                        if scene == "many" {
                            scenes::add_many_hosts(&mut catalog, 800);
                        }
                        let base =
                            std::env::temp_dir().join(format!("muxus-demo-{}", std::process::id()));
                        (
                            Arc::new(
                                DemoSource::new(base, login.clone()).with_catalog(catalog.clone()),
                            ),
                            catalog,
                        )
                    };
                    let folders = FolderPrefs {
                        collapsed: prefs.sidebar_collapsed_folders.clone(),
                        styles: prefs.sidebar_folder_styles.clone(),
                        order: prefs.sidebar_folder_order.clone(),
                        empty_folders: prefs.sidebar_empty_folders.clone(),
                    };
                    let mut shell = AppShell::new(data, catalog, folders, prefs, window, cx);
                    let initial_workspace = match &initial_launch {
                        Some(muxus_core::api::CommandLineLaunch::Workspace { name }) => Some(
                            muxus_app::features::workspaces::WorkspaceInitialSelection::OpenName {
                                name: name.clone(),
                            },
                        ),
                        Some(_) => {
                            Some(muxus_app::features::workspaces::WorkspaceInitialSelection::Blank)
                        }
                        None => None,
                    };
                    shell.install_window_features(initial_workspace, window, cx);
                    if let Some(message) = &backend_error {
                        shell.show_toast(
                            muxus_ui::theme::Status::Error,
                            format!("The Muxus backend could not start: {message}"),
                            cx,
                        );
                    }
                    scenes::open_scene(&mut shell, &scene, cx);
                    // A workspace launch is the window's initial workspace; the rest run now.
                    if let Some(launch) = initial_launch.clone().filter(|launch| {
                        !matches!(launch, muxus_core::api::CommandLineLaunch::Workspace { .. })
                    }) {
                        shell.run_launch(launch, cx);
                    }
                    shell
                })
            })
            .expect("open the main window");
        if std::env::var_os("MUXUS_FORCE_FRAMES").is_some() {
            force_frames(handle.into(), cx);
        }
        if let Some(events) = desktop_events {
            desktop::listen(events, cx);
        }
        // Started from a terminal (`cargo run`, a script) rather than from the app bundle,
        // macOS leaves the app in the background: its window opens behind the terminal
        // without focus, and a background app's timers and frames are held back.
        if cfg!(target_os = "macos") {
            cx.activate(true);
        }
    });
}

/// `MUXUS_FORCE_FRAMES`: macOS draws no frames for a window it does not show (a locked
/// screen, a window behind others), so a capture of it would show its first frame. A window
/// whose size changes draws one at once: nudge it a point wider and back every second.
fn force_frames(window: muxus_ui::gpui_kit::AnyWindowHandle, cx: &mut muxus_ui::gpui_kit::App) {
    cx.spawn(async move |cx| {
        let nudge = |cx: &mut muxus_ui::gpui_kit::AsyncApp, by: f32| {
            window.update(cx, |_, window, _| {
                let size = window.viewport_size();
                window.resize(muxus_ui::gpui_kit::size(
                    size.width + muxus_ui::gpui_kit::px(by),
                    size.height,
                ));
            })
        };
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1000))
                .await;
            if nudge(cx, 1.).is_err() {
                return;
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(150))
                .await;
            if nudge(cx, -1.).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// What a further main window opens with (`openHostInNewWindow`, a workspace in a new
/// window).
pub enum MainWindowLaunch {
    /// A new session of a tab's profile in a window of its own (`openTabInNewWindow`).
    Session {
        profile: Box<muxus_app::model::SessionProfile>,
        title: String,
        color: Option<String>,
    },
    /// A tab moved into a window of its own (`tab-transfer`), with its live session if it
    /// has one (`transfer`: its terminal id and buffer).
    Transfer {
        tab: Box<muxus_app::state::tabs::TerminalTab>,
        transfer: Option<(String, String)>,
    },
    Host(Box<muxus_app::hosts::ManagedHost>),
    /// A saved workspace (`id`), or a new empty one named `name`.
    Workspace {
        id: Option<String>,
        name: String,
    },
    /// Another, empty window (`--new-window`, the launcher's New Window action).
    Blank,
}

/// What every main window is built from.
#[derive(Clone)]
struct MainWindowEnv {
    backend: Backend,
}

impl muxus_ui::gpui_kit::Global for MainWindowEnv {}

/// Open another main window on the running backend.
pub fn open_main_window(launch: MainWindowLaunch, cx: &mut muxus_ui::gpui_kit::App) {
    open_main_window_shell(launch, cx);
}

/// Open another main window on the running backend; its shell, once it is open.
pub fn open_main_window_shell(
    launch: MainWindowLaunch,
    cx: &mut muxus_ui::gpui_kit::App,
) -> Option<muxus_ui::gpui_kit::Entity<AppShell>> {
    let env = cx.try_global::<MainWindowEnv>().cloned()?;
    let prefs = SettingsPrefs::global(cx)
        .map(|shared| shared.read(cx).prefs().clone())
        .unwrap_or_default();
    let options = main_window_options(&InitialWindow::Normal(1440., 900., None), cx);
    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let folders = FolderPrefs {
                collapsed: prefs.sidebar_collapsed_folders.clone(),
                styles: prefs.sidebar_folder_styles.clone(),
                order: prefs.sidebar_folder_order.clone(),
                empty_folders: prefs.sidebar_empty_folders.clone(),
            };
            let mut shell = AppShell::new(
                Arc::new(BackendSource::new(env.backend.clone())),
                muxus_app::model::Catalog::default(),
                folders,
                prefs,
                window,
                cx,
            );
            let initial = match &launch {
                MainWindowLaunch::Workspace { id: Some(id), .. } => {
                    muxus_app::features::workspaces::WorkspaceInitialSelection::Open {
                        id: id.clone(),
                    }
                }
                MainWindowLaunch::Workspace { id: None, name } => {
                    muxus_app::features::workspaces::WorkspaceInitialSelection::New {
                        id: muxus_store::prefs::command_buttons::new_preference_id("workspace"),
                        name: name.clone(),
                    }
                }
                MainWindowLaunch::Host(_)
                | MainWindowLaunch::Session { .. }
                | MainWindowLaunch::Transfer { .. }
                | MainWindowLaunch::Blank => {
                    muxus_app::features::workspaces::WorkspaceInitialSelection::Blank
                }
            };
            shell.install_window_features(Some(initial), window, cx);
            shell.start_window_launch(launch, cx);
            shell
        })
    });
    match opened {
        Ok(handle) => handle.entity(cx).ok(),
        Err(error) => {
            main_log(MainLogLevel::Error, "could not open a window", Some(&error));
            None
        }
    }
}

/// The main window's options: the Electron app's first-run size, its own frame, the app id
/// the desktop file names.
fn main_window_options(initial: &InitialWindow, cx: &mut muxus_ui::gpui_kit::App) -> WindowOptions {
    let (width, height, display) = match initial {
        InitialWindow::Normal(w, h, display) => (*w, *h, *display),
        _ => (1440., 900., None),
    };
    let display = display.and_then(|index| cx.displays().get(index).map(|display| display.id()));
    let bounds = Bounds::centered(
        display,
        size(
            muxus_ui::zoom::window_px(width),
            muxus_ui::zoom::window_px(height),
        ),
        cx,
    );
    muxus_ui::widgets::window_frame::app_window_options(
        "Muxus",
        match initial {
            InitialWindow::Maximized => WindowBounds::Maximized(bounds),
            _ => WindowBounds::Windowed(bounds),
        },
        size(
            muxus_ui::zoom::window_px(800.),
            muxus_ui::zoom::window_px(500.),
        ),
        muxus_app::features::desktop::APP_ID,
    )
}
