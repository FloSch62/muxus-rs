//! `MUXUS_SCENE`: the windows the documentation screenshots show
//! (`hack/capture.mjs`), rebuilt on the demo catalog for side-by-side
//! comparison (`hack/app-shots.sh`), plus a few scenes for performance checks.
//!
//! The scenes of the reference pictures, each set up the way its shot is:
//!
//! - `overview`: web-01, after `status` and `ll conf/`.
//! - `sidebar`: web-01 after `status`, the sidebar 300 wide (the picture hovers db-primary).
//!   `sidebar-list`, `sidebar-names`, `sidebar-kinds`, `sidebar-scope` and `sidebar-active`
//!   are the Hosts panel's other layouts on the same window (`ui/sidebar_scenes.rs`).
//! - `hosts-tab`: the hosts tab in front: every saved host, nothing open.
//! - `grouped-panes`: web-02 and web-01 with the tab groups shown; web-01 after `status` and
//!   `ll conf/`, with its file browser in a pane on the right.
//! - `tab-views`: web-01 after `tailaccess` in a tab view of its own on the left, widened;
//!   web-02 and cache-01 (after `status`) in the one on the right. The sidebar is 240 wide.
//! - `panes`: a strip on every pane (`groupTabs` off): web-01 split right (`tailaccess`) and
//!   down (`ll`).
//! - `tab-menu`: web-01 with its tab's menu open (the picture hovers **Send special key**).
//! - `save-split`: web-01 split to the right, and the question that asks what the split is
//!   called as a workspace of its own.
//! - `host-key`: build-01 asking whether to trust its key.
//! - `auth-prompt`: the bastion asking for its one-time code.
//! - `environments`, `tunnels`, `source-control`: web-01 with Workloads, Port forwarding
//!   or Source control in the sidebar's panel (`ui/panel_scenes.rs`).
//! - `tool-workloads`, `tool-workloads-alone`: web-01's workloads as the tool of a pane,
//!   under a heading and alone under its tab (`ui/panel_scenes.rs`).
//!
//! Others:
//!
//! - `empty`: the demo sidebar, no tabs.
//! - `rail-right`: web-01 after `status`, with the sidebar on the right.
//! - `emptytab`: web-01 connected and a blank tab beside it.
//! - `new-tab`: web-01 after `status` and `ll conf/`, and a "New tab" in front: the page
//!   that asks what to open (`ui/new_tab.rs`).
//! - `new-pane`: the same web-01 with a pane added to its right that still asks what to show.
//! - `new-tab-sessions`: the page of `new-tab` once build-01 was found to keep two tmux
//!   sessions: its "Sessions" list.
//! - `rex`: build-01 connected, the sidebar 330 wide, with the sessions its Rex server keeps
//!   beneath its row (`ui::rex_scenes`).
//! - `search`: web-01 after `tailaccess`, with Find open on "healthz" (`terminal-search`).
//! - `graphics`: build-01 showing what the file `MUXUS_SCENE_FEED` names as its program's
//!   output: a picture, for comparing where it lands with `kitty-graphics`.
//! - `local`: one local shell.
//! - `localsplit`: two local shells side by side.
//! - `many`: the demo plus 800 generated hosts.
//! - `tabs:N`: N local shells in one pane.
//! - `strip-…`: the rows of tabs in other states, listed in `ui/strip_scenes.rs`.
//! - `drop-…`: a tab or a host held in the air over the window, listed at
//!   `hold_in_the_air` of `ui/canvas_drop.rs`.
//!
//! Commands are typed once the terminal shows a prompt, the way the capture
//! script waits for `$ ` before typing. A scene changes the window through the
//! model (`muxus_app::state`), as the menus and buttons the capture clicks do.
//!
//! Adding a scene: an arm in [`open_scene`] that opens what the window starts
//! with and returns the steps that follow; what it needs of the preferences
//! goes in [`scene_prefs`].

use std::time::Duration;

use muxus_app::hosts::ManagedHost;
use muxus_app::model::Catalog;
use muxus_app::state::pane_actions::{self, ToolSource};
use muxus_app::state::tab_views::TabViewPlace;
use muxus_app::state::window_prefs;
use muxus_app::state::workspace_layout::{PaneDirection, PaneTool, ViewSide, view_split_id};
use muxus_ui::gpui_kit::{App, AsyncApp, Context, WeakEntity, point, px};

use crate::ui::prefs::Prefs;
use crate::ui::shell::{AppShell, ShellMenu};

/// One step of a scene, run after the previous one.
#[derive(Clone, Debug)]
enum Step {
    /// Wait for the active terminal's prompt, type the command and Enter.
    Run(&'static str, u64),
    /// Type the command once the prompt shows, then wait for the next prompt.
    RunToPrompt(&'static str),
    /// Wait for the active terminal's prompt.
    Prompt,
    /// Open Find in the active terminal on this text.
    Find(&'static str),
    /// Show the bytes of the file `MUXUS_SCENE_FEED` names in the active terminal, as output
    /// of its program.
    Feed,
    /// The shell of the active terminal says which folder it is in, as one with shell
    /// integration does; the demo's shell says nothing.
    Folder(&'static str),
    Split(PaneDirection),
    Wait(u64),
    /// A line in the performance log.
    Mark(&'static str),
    /// The active terminal's last lines into the performance log.
    Dump(usize),
    /// Open this many more local shells.
    OpenLocal(usize),
    Quit,
    /// Connect to a demo host, as a click on its row in the sidebar does, and wait for its
    /// prompt (`connect` of capture.mjs).
    Connect(&'static str),
    /// Anything else the capture does with the window between two commands.
    Do(fn(&mut AppShell, &mut Context<AppShell>)),
}

/// What a scene needs of the preferences, on top of `BASE_PREFS` of capture.mjs.
pub fn scene_prefs(scene: &str, prefs: &mut Prefs) {
    prefs.sidebar_width = match scene {
        "hosts-tab" => 300.,
        scene if scene == "sidebar" || scene.starts_with("sidebar-") => 300.,
        "tab-views" => 240.,
        _ => 286.,
    };
    if scene == "panes" {
        window_prefs::set_group_tabs(prefs, false);
    }
    if scene == "rail-right" {
        prefs.sidebar_position = crate::ui::prefs::Side::Right;
    }
    // A scene's hosts are not there to be read again: what the scene says they run stays.
    prefs.environment_refresh_seconds = 0.;
    // Only its own scenes: `grouped-panes` has "-panes" in its name too.
    if scene.starts_with("strip-") {
        crate::ui::strip_scenes::prefs(scene, prefs);
    }
    crate::ui::panel_scenes::prefs(scene, prefs);
}

/// What every reference picture has around its tabs: the workspace's name, the one port
/// forward the demo has running, and one strip of tabs or one on every pane, as the
/// preferences say.
fn reference_window(shell: &mut AppShell) {
    shell.workspace_name = "Workspace 1".into();
    shell.forwards.total = 1;
    shell.forwards.active = 1;
    shell
        .tabs
        .set_grouped(window_prefs::group_tabs(&shell.prefs));
}

/// Set a scene up and start its steps.
pub fn open_scene(shell: &mut AppShell, scene: &str, cx: &mut Context<AppShell>) {
    let steps: Vec<Step> = match scene {
        "overview" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 900),
                Step::Run("ll conf/", 900),
                Step::Do(caret_between_blinks),
            ]
        }
        // The documentation's picture of the Hosts panel: web-01 open, the pointer on a row;
        // and the panel's other layouts on the same window (`ui::sidebar_scenes`).
        "sidebar" | "sidebar-list" | "sidebar-names" | "sidebar-kinds" | "sidebar-scope"
        | "sidebar-active" => {
            reference_window(shell);
            crate::ui::sidebar_scenes::set_up(shell, scene, cx);
            open_demo_host(shell, "web-01", cx);
            vec![Step::Run("status", 700), Step::Do(caret_between_blinks)]
        }
        // The documentation's picture of the hosts tab: every saved host, nothing open.
        "hosts-tab" => {
            reference_window(shell);
            shell.tabs.open_hosts();
            Vec::new()
        }
        // The documentation's picture of kept sessions: build-01 and what its Rex keeps.
        "rex" => {
            crate::ui::rex_scenes::set_up(shell, cx);
            open_demo_host(shell, crate::ui::rex_scenes::HOST, cx);
            shell.workspace_name = "Workspace 1".into();
            shell.forwards.total = 1;
            shell.forwards.active = 1;
            shell.prefs.sidebar_width = 330.;
            vec![Step::Prompt, Step::Folder(crate::ui::rex_scenes::FOLDER)]
        }
        // The sidebar on the other side of the window: its rail, its labels and the edge
        // of its panel mirrored.
        "rail-right" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![Step::Run("status", 900)]
        }
        "grouped-panes" => {
            reference_window(shell);
            open_demo_host(shell, "web-02", cx);
            vec![
                Step::Prompt,
                Step::Wait(700),
                Step::Connect("web-01"),
                Step::Do(show_tab_groups),
                Step::Run("status", 900),
                Step::Run("ll conf/", 900),
                // The pane that asks what to show (the tab's menu, Pane layout, Add pane to
                // the right), and its File browser card.
                Step::Do(add_pane_to_the_right),
                Step::Wait(300),
                Step::Do(pick_file_browser),
                // The host's home, which a scene cannot list.
                Step::Do(crate::ui::panel_scenes::show_host_files),
            ]
        }
        "tab-views" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("tailaccess", 900),
                Step::Connect("web-02"),
                Step::Connect("cache-01"),
                // The log gets a tab view of its own. The other two hosts stay tabs of the first.
                Step::Do(move_first_tab_to_a_view_on_the_left),
                Step::Wait(600),
                // The edge between the two tab views gives the log the room its lines need.
                Step::Do(widen_the_first_tab_view),
                Step::Wait(400),
                // The focus goes back to the tab view on the right.
                Step::Do(focus_the_last_tab),
                Step::Run("status", 900),
                Step::Do(caret_between_blinks),
            ]
        }
        // The rows of tabs in the states the reference pictures do not show
        // (`ui/strip_scenes.rs`).
        scene if scene.starts_with("strip-") => {
            reference_window(shell);
            let hosts = crate::ui::strip_scenes::hosts(scene);
            open_demo_host(shell, hosts[0], cx);
            let mut steps = vec![Step::Prompt, Step::Wait(700)];
            steps.extend(hosts[1..].iter().copied().map(Step::Connect));
            steps.push(Step::Do(crate::ui::strip_scenes::arrange));
            steps
        }
        // A tab held in the air over the window, as the same drag is held in the sandbox:
        // the tab of web-01 with web-02 in front (`ui/canvas_drop.rs`).
        scene if scene.starts_with("drop-") => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 900),
                Step::Connect("web-02"),
                Step::Wait(400),
                Step::Do(hold_in_the_air),
            ]
        }
        "tab-menu" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![Step::Prompt, Step::Wait(700), Step::Do(open_tab_menu)]
        }
        // The question before a split is saved as a workspace (`saveSplit` of
        // `TabPlacement.tsx`), over web-01 split to the right.
        "save-split" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Prompt,
                Step::Wait(500),
                Step::Split(PaneDirection::Right),
                Step::Prompt,
                Step::Wait(700),
                Step::Do(crate::ui::tab_placement::scene_save_split),
            ]
        }
        // The host asks before its shell starts (`DemoSource::for_scene`): the question comes
        // over the session and opens the dialog as a real one does.
        "host-key" => {
            reference_window(shell);
            open_demo_host(shell, "build-01", cx);
            Vec::new()
        }
        "auth-prompt" => {
            reference_window(shell);
            open_demo_host(shell, "bastion", cx);
            Vec::new()
        }
        // The sidebar's panels that other packages bring, each on a sandbox of the scene's
        // own with the readings of the capture (`ui/panel_scenes.rs`).
        "environments" => {
            reference_window(shell);
            crate::ui::panel_scenes::set_up(shell, cx);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 600),
                Step::Do(crate::ui::panel_scenes::open_workloads),
                Step::Wait(600),
                Step::Do(crate::ui::panel_scenes::show_listening_ports),
            ]
        }
        "tunnels" => {
            reference_window(shell);
            crate::ui::panel_scenes::set_up(shell, cx);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Prompt,
                Step::Wait(700),
                Step::Do(crate::ui::panel_scenes::open_forwarding),
                // The panel reads the sandbox's tunnels and hosts first.
                Step::Wait(1500),
                Step::Do(crate::ui::panel_scenes::show_forwards),
            ]
        }
        "source-control" => {
            reference_window(shell);
            crate::ui::panel_scenes::set_up(shell, cx);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Prompt,
                Step::Wait(700),
                Step::Do(crate::ui::panel_scenes::open_source_control),
                Step::Wait(300),
                // A click on the change of docker-compose.yml.
                Step::Do(crate::ui::panel_scenes::open_compose_change),
            ]
        }
        // A tool of a pane under its heading, and alone under its tab with its title row.
        "tool-workloads" | "tool-workloads-alone" => {
            reference_window(shell);
            crate::ui::panel_scenes::set_up(shell, cx);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Prompt,
                Step::Wait(700),
                Step::Do(if scene == "tool-workloads" {
                    crate::ui::panel_scenes::workloads_tool_beside
                } else {
                    crate::ui::panel_scenes::workloads_tool_alone
                }),
                // The pane's own read of the host fails in a scene before the reading is shown.
                Step::Wait(900),
                Step::Do(crate::ui::panel_scenes::show_tool_reading),
            ]
        }
        "emptytab" => {
            open_demo_host(shell, "web-01", cx);
            shell.workspace_name = "Workspace 2".into();
            shell.forwards.total = 1;
            shell.forwards.active = 1;
            shell.tabs.open_empty();
            Vec::new()
        }
        // The page of a tab that is still to be filled (`NewPane` of `EmptyPane.tsx`), as
        // "New tab" opens it beside a session.
        "new-tab" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 900),
                Step::Run("ll conf/", 900),
                Step::Do(open_new_tab),
            ]
        }
        // The page with sessions to come back to: the scene puts what a reading of build-01
        // leaves in the store the page lists from.
        "new-tab-sessions" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            if let Some(record) = demo_kept_host() {
                let window = cx.entity_id();
                crate::ui::sidebar_feed::kept_hosts(cx, window).keep(record);
            }
            vec![
                Step::Run("status", 900),
                Step::Run("ll conf/", 900),
                Step::Do(open_new_tab),
            ]
        }
        // The same page in a pane added beside the session: its host's own cards first.
        "new-pane" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 900),
                Step::Run("ll conf/", 900),
                Step::Do(add_pane_to_the_right),
            ]
        }
        "panes" => {
            reference_window(shell);
            open_demo_host(shell, "web-01", cx);
            vec![
                Step::Run("status", 600),
                Step::Split(PaneDirection::Right),
                Step::Wait(1500),
                Step::Run("tailaccess", 800),
                Step::Split(PaneDirection::Down),
                Step::Wait(1500),
                Step::Run("ll", 800),
                Step::Do(caret_between_blinks),
            ]
        }
        "search" => {
            open_demo_host(shell, "web-01", cx);
            shell.workspace_name = "Workspace 1".into();
            shell.forwards.total = 1;
            shell.forwards.active = 1;
            vec![Step::Run("tailaccess", 800), Step::Find("healthz")]
        }
        "graphics" => {
            open_demo_host(shell, "build-01", cx);
            shell.workspace_name = "Workspace 1".into();
            vec![Step::Prompt, Step::Wait(300), Step::Feed]
        }
        "local" => {
            shell.open_local(None, cx);
            Vec::new()
        }
        // hack/perf.sh: output floods in a plain bash, then memory with ten tabs.
        "perf" => {
            let profile = muxus_app::model::SessionProfile::Local(muxus_app::model::LocalProfile {
                shell: Some("/bin/bash".into()),
                args: Some(vec!["--noprofile".into(), "--norc".into(), "-i".into()]),
                ..Default::default()
            });
            shell.tabs.open(profile, "perf");
            vec![
                Step::Wait(1500),
                Step::Mark("idle-start"),
                Step::Wait(3000),
                Step::Mark("idle-end"),
                Step::Mark("seq-start"),
                Step::RunToPrompt("time seq 1 2000000"),
                Step::Mark("seq-end"),
                Step::Dump(5),
                Step::Wait(1000),
                Step::Mark("cat-start"),
                Step::RunToPrompt("time cat ~/big.txt"),
                Step::Mark("cat-end"),
                Step::Dump(5),
                Step::Mark("one-tab"),
                Step::OpenLocal(9),
                Step::Wait(6000),
                Step::Mark("ten-tabs"),
                Step::Quit,
            ]
        }
        "localsplit" => {
            shell.open_local(None, cx);
            // The split copies the shell: it waits until the first one has started.
            vec![
                Step::Prompt,
                Step::Wait(600),
                Step::Split(PaneDirection::Right),
            ]
        }
        other => {
            if let Some(count) = other
                .strip_prefix("tabs:")
                .and_then(|n| n.parse::<usize>().ok())
            {
                for _ in 0..count {
                    // Past the repeat-launch guard: every launch is its own tab.
                    shell.launch_guard = Default::default();
                    shell.open_local(None, cx);
                }
            }
            Vec::new()
        }
    };
    shell.tabs_changed(cx);
    if !steps.is_empty() {
        cx.spawn(async move |this, cx| run_steps(this, steps, cx).await)
            .detach();
    }
}

/// The pictures were taken in the half of its blink in which the caret of the terminal in
/// focus is not drawn. A scene that ends in such a terminal holds that moment: the terminal
/// is given, as output, the sequence a program hides the caret with (DECTCEM).
fn caret_between_blinks(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if let Some(view) = shell.active_terminal() {
        view.update(cx, |view, cx| view.write_output(b"\x1b[?25l", cx));
    }
}

/// What the scene `MUXUS_SCENE` names holds in the air over the window.
fn hold_in_the_air(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let scene = std::env::var("MUXUS_SCENE").unwrap_or_default();
    shell.hold_in_the_air(&scene, cx);
}

/// "Show tab groups", the switch at the end of the row of tabs.
fn show_tab_groups(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    if !shell.tabs.group_headers {
        shell.tabs.toggle_group_headers();
    }
    shell.tabs_changed(cx);
}

/// What reading build-01 leaves among the hosts that keep sessions (`RexHostRecord`): its
/// tmux, with a session of two terminals and one of one, read five minutes ago.
pub(crate) fn demo_kept_host() -> Option<muxus_app::features::tmux::records::TmuxHostRecord> {
    let pane = |id: &str| serde_json::json!({ "id": id, "label": "bash", "process": "bash" });
    let session = |id: &str, label: &str, panes: &[&str]| {
        serde_json::json!({
            "id": id,
            "label": label,
            "server": "tmux",
            "activeWindow": format!("{id}@0"),
            "windows": [{
                "id": format!("{id}@0"),
                "label": "bash",
                "terminals": panes.iter().map(|id| pane(id)).collect::<Vec<_>>(),
            }],
        })
    };
    serde_json::from_value(serde_json::json!({
        "key": "ssh:build-01",
        "label": "build-01",
        "running": false,
        "servers": ["tmux"],
        "sessions": [session("$0", "deploy", &["%0", "%1"]), session("$1", "logs", &["%5"])],
        "seenAt": crate::ui::sidebar::now_ms() - 5 * 60_000,
        "profile": { "kind": "ssh", "target": "build-01" },
    }))
    .ok()
}

/// "New tab": a tab in front that asks what to open.
fn open_new_tab(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    pane_actions::choose_pane(&mut shell.tabs, None, PaneDirection::Right);
    shell.tabs_changed(cx);
}

/// "Add pane to the right" of the tab in focus: a pane beside it that asks what to show.
fn add_pane_to_the_right(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let source = shell.tabs.active_id.clone();
    pane_actions::choose_pane(&mut shell.tabs, source.as_deref(), PaneDirection::Right);
    shell.tabs_changed(cx);
}

/// The File browser card of the pane that asks (`NewPane` of `EmptyPane.tsx`): the host's
/// files take the pane's place.
fn pick_file_browser(shell: &mut AppShell, cx: &mut Context<AppShell>) {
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
    shell.tabs_changed(cx);
    // The browser takes the keyboard from the terminal beside it, whose caret is an outline
    // from then on. Without a backend there is no browser that could take it, so the window
    // lets go of it.
    cx.defer(|cx| {
        for window in cx.windows() {
            let _ = window.update(cx, |_, window, cx| window.blur(cx));
        }
    });
}

/// "Move to a new tab view on the left" of the first tab's menu.
fn move_first_tab_to_a_view_on_the_left(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(first) = shell.tabs.tabs.first().map(|tab| tab.id.clone()) else {
        return;
    };
    shell.tabs.move_tab_to_new_view(
        &first,
        &TabViewPlace::Beside {
            side: ViewSide::Left,
            beside: None,
        },
    );
    shell.tabs_changed(cx);
}

/// The capture drags the edge after the first tab view 44 px to the right. The tab views
/// have 1128 px between them there, so the edge comes to stand at 564 + 44 of them.
fn widen_the_first_tab_view(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(first) = shell.tabs.tab_views.first().map(|view| view.id.clone()) else {
        return;
    };
    shell
        .tabs
        .resize_split(&view_split_id(&first), (564. + 44.) / 1128.);
    shell.tabs_changed(cx);
}

/// A click on the last tab, in the tab view on the right.
fn focus_the_last_tab(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(last) = shell.tabs.tabs.last().map(|tab| tab.id.clone()) else {
        return;
    };
    shell.tabs.activate(&last);
    shell.tabs_changed(cx);
}

/// A right click on the middle of the tab in focus. The menu opens at the pointer, 3px under
/// the tab (`openMenu` of `TabStrip.tsx`): at 421, 94 of the 1140 × 700 window.
fn open_tab_menu(shell: &mut AppShell, cx: &mut Context<AppShell>) {
    let Some(tab_id) = shell.tabs.active_id.clone() else {
        return;
    };
    shell.menu = Some(ShellMenu::Tab {
        tab_id,
        position: point(px(421.), px(94.)),
    });
    cx.notify();
}

fn open_demo_host(shell: &mut AppShell, alias: &str, cx: &mut Context<AppShell>) {
    let host = shell
        .catalog
        .ssh
        .hosts
        .iter()
        .find(|host| host.alias == alias)
        .cloned()
        .map(ManagedHost::ssh);
    if let Some(host) = host {
        shell.open_host(&host, true, None, cx);
    }
}

/// Whether the active terminal shows a prompt (`/[$#%] $/` on its last line).
fn prompt_ready(shell: &AppShell, cx: &App) -> bool {
    let Some(view) = shell.active_terminal() else {
        return false;
    };
    let lines = view.read(cx).emulator().recent_lines(1);
    let last = lines.last().map(|line| line.trim_end()).unwrap_or("");
    last.ends_with('$') || last.ends_with('#') || last.ends_with('%')
}

fn type_into_active(shell: &mut AppShell, command: &str, cx: &mut Context<AppShell>) {
    if let Some(view) = shell.active_terminal() {
        view.update(cx, |view, _| {
            view.send_input(format!("{command}\r").into_bytes());
        });
    }
}

async fn run_steps(this: WeakEntity<AppShell>, steps: Vec<Step>, cx: &mut AsyncApp) {
    let executor = cx.background_executor().clone();
    let pause = |ms: u64| executor.timer(Duration::from_millis(ms));
    for step in steps {
        match step {
            Step::Run(command, settle) => {
                await_prompt(&this, cx).await;
                pause(300).await;
                let _ = this.update(cx, |shell, cx| type_into_active(shell, command, cx));
                pause(settle).await;
            }
            Step::RunToPrompt(command) => {
                let ready = |this: &WeakEntity<AppShell>, cx: &mut AsyncApp| {
                    this.update(cx, |shell, cx| prompt_ready(shell, cx))
                        .unwrap_or(true)
                };
                while !ready(&this, cx) {
                    pause(20).await;
                }
                let _ = this.update(cx, |shell, cx| type_into_active(shell, command, cx));
                // The prompt line becomes the command line, then output.
                for _ in 0..100 {
                    if !ready(&this, cx) {
                        break;
                    }
                    pause(10).await;
                }
                while !ready(&this, cx) {
                    pause(20).await;
                }
            }
            Step::Mark(label) => {
                if let Some(perf) = crate::ui::perf::perf() {
                    perf.mark(label);
                }
            }
            Step::Dump(count) => {
                let _ = this.update(cx, |shell, cx| {
                    if let (Some(perf), Some(view)) =
                        (crate::ui::perf::perf(), shell.active_terminal())
                    {
                        perf.note(&view.read(cx).emulator().recent_lines(count).join("\n"));
                    }
                });
            }
            Step::OpenLocal(count) => {
                let _ = this.update(cx, |shell, cx| {
                    for _ in 0..count {
                        shell.launch_guard = Default::default();
                        shell.open_local(None, cx);
                    }
                });
            }
            Step::Quit => {
                let _ = this.update(cx, |_, cx| cx.quit());
            }
            Step::Split(direction) => {
                let _ = this.update(cx, |shell, cx| {
                    let inherit = shell.prefs.split_inherits_session;
                    shell.tabs.split_active_pane(direction, inherit);
                    shell.tabs_changed(cx);
                });
            }
            Step::Prompt => await_prompt(&this, cx).await,
            Step::Connect(alias) => {
                // A click on a second host comes after the first one's prompt, and is past
                // the guard against a double click.
                await_prompt(&this, cx).await;
                let _ = this.update(cx, |shell, cx| {
                    shell.launch_guard = Default::default();
                    open_demo_host(shell, alias, cx);
                });
                pause(100).await;
                await_prompt(&this, cx).await;
                pause(700).await;
            }
            Step::Do(change) => {
                let _ = this.update(cx, change);
            }
            Step::Find(query) => {
                let _ = this.update(cx, |shell, cx| {
                    let (Some(view), Some(window)) = (shell.active_terminal(), cx.active_window())
                    else {
                        return;
                    };
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            view.update(cx, |view, cx| {
                                view.set_search_query(query, Default::default(), window, cx)
                            });
                        });
                    });
                });
            }
            Step::Feed => {
                let bytes = std::env::var_os("MUXUS_SCENE_FEED")
                    .and_then(|path| std::fs::read(path).ok())
                    .unwrap_or_default();
                let _ = this.update(cx, |shell, cx| {
                    if let Some(view) = shell.active_terminal() {
                        view.update(cx, |view, cx| view.write_output(&bytes, cx));
                    }
                });
            }
            Step::Folder(folder) => {
                let report = format!("\x1b]7;file://{folder}\x1b\\");
                let _ = this.update(cx, |shell, cx| {
                    if let Some(view) = shell.active_terminal() {
                        view.update(cx, |view, cx| view.write_output(report.as_bytes(), cx));
                    }
                });
            }
            Step::Wait(ms) => pause(ms).await,
        }
    }
    // What discovery reads on the hosts the scene has connected to, as the capture answers it.
    let _ = this.update(cx, crate::ui::panel_scenes::show_discoveries);
}

/// Wait (up to 10 s) for the active terminal to show a prompt.
async fn await_prompt(this: &WeakEntity<AppShell>, cx: &mut AsyncApp) {
    let executor = cx.background_executor().clone();
    for _ in 0..200 {
        let ready = this
            .update(cx, |shell, cx| prompt_ready(shell, cx))
            .unwrap_or(true);
        if ready {
            break;
        }
        executor.timer(Duration::from_millis(50)).await;
    }
}

/// `MUXUS_SCENE=many`: the demo plus `count` generated hosts in 40 folders,
/// for checking that the windowed tree stays fast with a large catalog
/// (the 700-host case `hack/startup-scale.mjs` measures in the client).
pub fn add_many_hosts(catalog: &mut Catalog, count: usize) {
    let Some(template) = catalog.ssh.hosts.first().cloned() else {
        return;
    };
    for index in 0..count {
        let mut host = template.clone();
        host.alias = format!("node-{index:04}");
        host.aliases = vec![host.alias.clone()];
        host.resolved.hostname = format!("node-{index:04}.fleet.internal");
        let mut metadata = host.metadata.clone().unwrap_or_default();
        metadata.profile_id = format!("generated-{index}");
        metadata.group = Some(format!("Fleet/Rack {:02}", index % 40));
        metadata.display_name = None;
        metadata.color = None;
        host.metadata = Some(metadata);
        catalog.ssh.hosts.push(host);
    }
}
