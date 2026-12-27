//! The app's demo and screenshot scenes, as one example binary: each feature's harness is a
//! module here, and the first argument picks it. One binary links the app once (about
//! 350 MB unoptimized) instead of once per feature.
//!
//! ```bash
//! cargo run -p muxus-app --example scenes -- settings
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=sftp out.png \
//!   -- target/debug/examples/scenes sftp
//! ```
//!
//! The scenes of a feature and the environment variables that choose among them are
//! described at the top of its module (`settings.rs`, `sftp.rs`, ...). Run without a
//! feature, the binary lists them.

mod command_buttons;
mod compare;
mod editor;
mod forwarding;
mod history;
mod host_dialogs;
mod host_editor;
mod host_monitor;
mod hosts_tab;
mod import;
mod installed_fixture;
mod launcher;
mod logs;
mod management;
mod management_device;
mod notices;
mod remote_desktop;
mod rex;
mod settings;
mod sftp;
mod source_control;
mod support;
mod tmux;
mod vault;
mod web_page;
mod workloads;
mod workspaces;

/// The features, by the name the first argument gives.
const FEATURES: &[(&str, fn())] = &[
    ("command_buttons", command_buttons::main),
    ("compare", compare::main),
    ("editor", editor::main),
    ("forwarding", forwarding::main),
    ("history", history::main),
    ("host_dialogs", host_dialogs::main),
    ("host_editor", host_editor::main),
    ("host_monitor", host_monitor::main),
    ("hosts_tab", hosts_tab::main),
    ("import", import::main),
    ("installed_fixture", installed_fixture::main),
    ("launcher", launcher::main),
    ("logs", logs::main),
    ("management", management::main),
    ("management_device", management_device::main),
    ("notices", notices::main),
    ("remote_desktop", remote_desktop::main),
    ("rex", rex::main),
    ("settings", settings::main),
    ("sftp", sftp::main),
    ("source_control", source_control::main),
    ("tmux", tmux::main),
    ("vault", vault::main),
    ("web_page", web_page::main),
    ("workloads", workloads::main),
    ("workspaces", workspaces::main),
];

/// What follows the feature's name on the command line.
pub fn args() -> impl Iterator<Item = String> {
    std::env::args().skip(2)
}

fn main() {
    let asked = std::env::args().nth(1).map(|name| name.replace('-', "_"));
    let feature = asked
        .as_deref()
        .and_then(|name| FEATURES.iter().find(|(feature, _)| *feature == name));
    match feature {
        Some((_, run)) => run(),
        None => {
            let names: Vec<&str> = FEATURES.iter().map(|(name, _)| *name).collect();
            eprintln!(
                "usage: scenes <feature> [arguments]\n\nfeatures: {}",
                names.join(", ")
            );
            std::process::exit(2);
        }
    }
}
