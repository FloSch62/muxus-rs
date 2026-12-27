//! `MUXUS_SCENE=rex`: the documentation's picture of kept sessions (`rex.png`, the `rex`
//! shot of `hack/capture.mjs`): build-01 is connected and its Rex server keeps four
//! sessions, which its row lists with what their programs report.
//!
//! The sessions are the ones the capture answers for the build host (`REX_SESSIONS` in
//! `hack/capture-fakes.mjs`); nothing is read from a server.

use std::collections::HashMap;

use muxus_app::features::environments::model::{environment_badges, environment_host_for_managed};
use muxus_app::features::rex::demo::{DEMO_REX_FOLDER, DEMO_REX_HOST, demo_rex_environment};
use muxus_app::features::rex::hosts::{Found, KeptFound, RexHosts};
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::sidebar_sessions::{KeptLink, KeptLinkState};
use muxus_core::environments::HostEnvironment;
use muxus_ui::gpui_kit::Context;

use crate::ui::environments::SidebarMarks;
use crate::ui::shell::AppShell;
use crate::ui::sidebar::now_ms;

/// The host whose Rex server the picture shows.
pub(crate) const HOST: &str = DEMO_REX_HOST;

/// The folder the build host's shell says it is in, which the row of its tab shows.
pub(crate) const FOLDER: &str = DEMO_REX_FOLDER;

/// Hand the window what a reading of the build host would have found: its record among the
/// hosts that keep sessions, read just now over a live connection, and the mark at the end
/// of its row.
pub(crate) fn set_up(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let rex = demo_rex_environment();
    let host = shell
        .catalog
        .ssh
        .hosts
        .iter()
        .find(|host| host.alias == HOST)
        .cloned()
        .map(ManagedHost::ssh);
    let Some(host) = host.as_ref().and_then(environment_host_for_managed) else {
        return;
    };
    let mut hosts = RexHosts::default();
    let found = KeptFound {
        rex: Found::Read(rex.clone()),
        tmux: Found::Absent,
    };
    hosts.remember(&host, &found, now_ms());
    let links = HashMap::from([(host.key.clone(), KeptLink::of(KeptLinkState::Live))]);
    shell.set_kept_hosts(&hosts.stored(), links, cx);
    let marks = SidebarMarks {
        marks: HashMap::from([(
            host.key.clone(),
            environment_badges(&[HostEnvironment::Rex(rex)]),
        )]),
        ..SidebarMarks::default()
    };
    shell
        .sidebar
        .update(cx, |sidebar, cx| sidebar.set_environment_marks(marks, cx));
}
