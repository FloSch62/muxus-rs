//! The desktop shell around the windows (what `electron/src/main.ts` did besides windows and
//! tabs): one running instance per data folder and the launches later processes hand over,
//! the in-app updater, the Links settings (system handler for ssh:// and telnet://), and the
//! shell's own log file.
//!
//! # Wiring it into the app
//!
//! 1. First thing in `main`, before the backend starts:
//!    [`main_log::init_main_log`] with the data folder, [`main_log::install_crash_capture`],
//!    then [`single_instance::acquire`] with the data folder and `std::env::args()`. On
//!    [`single_instance::Acquired::Secondary`] exit at once: the launch went to the running
//!    instance. Keep the [`single_instance::PrimaryInstance`] alive for the whole run.
//! 2. The launch this process was started with: [`events::initial_launch`].
//! 3. Later launches: `primary.events()` ([`events::DesktopEvents`]) yields
//!    [`events::DesktopEvent::Launch`] (show the focused or last used window, or open one,
//!    then run [`launch::plan_launch`] and perform the [`launch::PlannedAction`]) and
//!    [`events::DesktopEvent::Focus`] (restore, show and focus the main window). On macOS,
//!    feed `open-url` through `primary.sender()` with [`events::DesktopEvent::from_open_url`].
//! 4. After `SettingsPrefs::init`: [`updates::init_desktop_updates`]. It installs the
//!    `desktop_update` settings hook (About's update row and the update notice read it),
//!    follows `notifyOnNewVersion` for background checks, quits on an accepted install and
//!    installs from its own `on_app_quit` handler.
//! 5. Windows set the Wayland app id / X11 class to [`APP_ID`], so the desktop file and its
//!    icon belong to them.
//! 6. Before the first window: [`install`] (windows that stay on top, the question about
//!    files with unsaved edits before the app quits or restarts to update). The windows'
//!    shell then calls [`always_on_top::watch`] for each app window and registers how its
//!    windows are asked with [`unsaved_files::set_window_questions`].
//! 7. On Windows and macOS ([`launch_menu_os::launch_menu_kind`]): before the first window,
//!    [`launch_menu_os::set_app_user_model_id`]; once the backend runs,
//!    [`launch_menu_os::start_launch_menu`] keeps the taskbar jump list or the Dock menu up to
//!    date, its Dock entries delivered like the launches of step 3.

pub mod always_on_top;
pub mod app_menu;
pub mod events;
pub mod launch;
pub mod launch_menu;
pub mod launch_menu_os;
pub mod links_view;
pub mod main_log;
pub mod single_instance;
pub mod unsaved_files;
pub mod updates;
pub mod version_flag;

/// The desktop file name (`muxus.desktop`) and window class every Muxus window uses.
pub const APP_ID: &str = "muxus";

/// Start what follows the windows through the whole run: which of them stay on top, which
/// hold files with unsaved edits, and what a window that closes leaves to tidy up. Once,
/// before the first window opens.
pub fn install(cx: &mut muxus_ui::gpui_kit::App) {
    always_on_top::init(cx);
    unsaved_files::init(cx);
    cx.on_window_closed(|cx, window| {
        unsaved_files::forget(window.as_u64(), cx);
        always_on_top::closed(window.as_u64(), cx);
    })
    .detach();
    // A download that did not finish leaves nothing behind under its temporary name
    // (`will-quit`).
    cx.on_app_quit(|_| {
        crate::features::sftp::download_file::Partials::shared().remove_all();
        async {}
    })
    .detach();
    always_on_top::on_menu_item_changed(app_menu::refresh, cx);
}
