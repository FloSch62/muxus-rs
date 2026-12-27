//! The Muxus desktop application.

// A release build opens no console window next to its own on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

fn main() {
    // `muxus --version`: answered before anything opens a display or a data folder.
    if let Some(line) =
        muxus_app::features::desktop::version_flag::version_line(std::env::args().skip(1))
    {
        println!("{line}");
        return;
    }
    // `muxus --web-window`: a saved web page's window, which the app starts as a process of
    // its own (see muxus_webview).
    if let Some(code) = muxus_webview::run_if_requested() {
        std::process::exit(code);
    }
    ui::run();
}
