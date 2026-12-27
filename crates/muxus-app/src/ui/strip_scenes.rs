//! `MUXUS_SCENE=strip-…`: the rows of tabs in the states the reference pictures do not show,
//! each set up the way the same state is reached in the demo sandbox of the original, for
//! comparing the two side by side.
//!
//! - `strip-flat`: web-01, web-02, cache-01 and build-01 in the row all panes share.
//! - `strip-numbers`: the same with the numbers of the tabs always shown.
//! - `strip-colors`: the same, flagged red, yellow, green and purple; `strip-colors-grouped`
//!   with the tab groups shown, `strip-colors-pinned` with the first tab pinned,
//!   `strip-colors-panes` in the row of a pane of its own. `strip-colors-in-<theme>` (and
//!   `strip-colors-panes-in-<theme>`) in one of the window's themes, by its id, with
//!   `MUXUS_THEME` on the theme's side.
//! - `strip-full`: more tabs than the row has room for; `strip-full-first` with the first of
//!   them in front, `strip-full-unread` with the output of the others not seen yet.
//! - `strip-split`: web-02, and web-01 with its file browser in a pane beside it, the tab
//!   groups not shown: the tabs of a split under their shared outline.
//! - `strip-narrow`: web-01 and web-02, for a window too narrow for all the buttons.
//! - `strip-panes`: web-01 and web-02 in the row of a pane; `strip-panes-wide`: web-01 above
//!   a second pane, each wide enough for the button that arranges the tabs.

use std::time::Duration;

use muxus_app::state::pane_actions::{self, ToolSource};
use muxus_app::state::tabs::TabPatch;
use muxus_app::state::window_prefs;
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool};
use muxus_ui::gpui_kit::Context;
use muxus_ui::theme::TAB_FLAG_COLORS;

use crate::ui::prefs::{Prefs, TabNumberVisibility};
use crate::ui::shell::AppShell;

/// Red, yellow, green and purple among the flags a tab can wear (`TAB_FLAG_COLORS`).
const FLAGS: [usize; 4] = [0, 2, 3, 6];

/// The demo hosts a scene connects to, in this order.
pub fn hosts(scene: &str) -> &'static [&'static str] {
    match scene {
        "strip-split" => &["web-02", "web-01"],
        "strip-narrow" | "strip-panes" => &["web-01", "web-02"],
        "strip-panes-wide" => &["web-01"],
        _ => &["web-01", "web-02", "cache-01", "build-01"],
    }
}

/// What a scene needs of the preferences.
pub fn prefs(scene: &str, prefs: &mut Prefs) {
    if scene.contains("-panes") {
        window_prefs::set_group_tabs(prefs, false);
    }
    if scene == "strip-numbers" {
        prefs.tab_number_visibility = TabNumberVisibility::Always;
    }
    // The id of a theme names one side's theme only: the other side keeps its own.
    if let Some((_, theme)) = scene.rsplit_once("-in-") {
        window_prefs::set_light_theme(prefs, theme);
        window_prefs::set_dark_theme(prefs, theme);
    }
}

/// What a scene does with its tabs once they are all connected.
pub fn arrange(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_default();
    if scene.starts_with("strip-colors") {
        let ids: Vec<String> = shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect();
        for (id, flag) in ids.iter().zip(FLAGS) {
            shell.tabs.update(
                id,
                TabPatch {
                    color: Some(Some(TAB_FLAG_COLORS[flag].to_owned())),
                    ..Default::default()
                },
            );
        }
        if scene == "strip-colors-grouped" && !shell.tabs.group_headers {
            shell.tabs.toggle_group_headers();
        }
        if let (true, Some(first)) = (scene == "strip-colors-pinned", ids.first()) {
            shell.tabs.set_pinned(first, true);
        }
    }
    if scene.starts_with("strip-full") {
        // "Duplicate tab", six times: each copy opens beside the tab in front and takes
        // its place there.
        for _ in 0..6 {
            if let Some(active) = shell.tabs.active_id.clone() {
                shell.tabs.duplicate_tab(&active);
            }
        }
        if let (true, Some(first)) = (
            scene == "strip-full-first",
            shell.tabs.tabs.first().map(|tab| tab.id.clone()),
        ) {
            shell.tabs.activate(&first);
        }
        // In the original each copy was in front while its shell greeted. Here they open at
        // once, so what they print behind the tab in front counts as seen once it is there.
        if scene != "strip-full-unread" {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(2500))
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    shell.tabs.unread_output_ids.clear();
                    shell.tabs_changed(cx);
                });
            })
            .detach();
        }
    }
    if scene == "strip-split" {
        file_browser_beside(shell);
    }
    if scene == "strip-panes-wide" {
        let inherit = shell.prefs.split_inherits_session;
        shell.tabs.split_active_pane(PaneDirection::Down, inherit);
    }
    shell.tabs_changed(cx);
}

/// "Add pane to the right" of the tab in front and the File browser card of the pane that
/// asks what to show.
fn file_browser_beside(shell: &mut AppShell) {
    let source = shell.tabs.active_id.clone();
    pane_actions::choose_pane(&mut shell.tabs, source.as_deref(), PaneDirection::Right);
    let asking = shell
        .tabs
        .tabs
        .iter()
        .find(|tab| tab.tool == Some(PaneTool::New))
        .cloned();
    let Some(asking) = asking else {
        return;
    };
    let (Some(profile), Some(place)) = (asking.profile.as_ref(), asking.new_pane.as_ref()) else {
        return;
    };
    pane_actions::open_tool(
        &mut shell.tabs,
        profile,
        PaneTool::Files,
        &asking.title,
        asking.color.clone(),
        Some(&ToolSource {
            source: place.source.clone(),
            direction: Some(place.direction),
        }),
        Some(&asking.id),
    );
}
