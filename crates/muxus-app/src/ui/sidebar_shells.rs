//! The local shells listed under "Local terminal" (`SessionSidebar.tsx`): the
//! saved local shell profiles and, on Windows, the installed WSL distributions
//! no profile covers yet (`useWslShellProfiles`), each drawn with its
//! distribution's own icon when it ships one (`LocalShellIcon`).

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use indexmap::IndexMap;
use muxus_app::features::wsl::{
    WslChanged, WslFeed, distribution_pictures, refresh_wsl_distributions,
};
use muxus_app::hosts::wsl::{
    WslHostPlacementChange, WslListing, is_wsl_host_key, launcher_tooltip, place_wsl_hosts,
    wsl_folder_changes, wsl_order_changes, wsl_run_label, wsl_session_ready, wsl_shell_launchers,
    wsl_stop_question,
};
use muxus_app::hosts::{ManagedHost, managed::managed_host_ref};
use muxus_app::sidebar::folder_mutations::FolderMove;
use muxus_core::api::WslDistribution;
use muxus_core::protocol::TerminalServerMessage;
use muxus_local::profile::{opens_wsl_distribution, saved_wsl_shell_profile};
use muxus_store::prefs::state::{LocalShellProfileConfig, WslHostPlacement};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, ElementId, Image, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled,
    Window, div, img, px,
};
use muxus_ui::icon::icon;
use muxus_ui::theme::{Status, Theme};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::{AnchorBounds, Placement, Tooltip, bounds_probe};

use muxus_app::sidebar::row_clicks::click_opens_row;

use crate::ui::confirm::{ConfirmAction, ConfirmDialog, ConfirmEvent, ConfirmRequest};
use crate::ui::shell::AppShell;
use crate::ui::sidebar::{SessionSidebar, SidebarAction, SidebarEvent, label_text, row_shell};
use crate::ui::sidebar_menus::SidebarMenu;
use crate::ui::sidebar_rows::row_action;
use crate::ui::sidebar_stops::{clicks_of, row_stop};

/// A row under "Local terminal": a saved profile, or a distribution listed automatically.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalShellEntry {
    pub profile: LocalShellProfileConfig,
    /// An installed WSL distribution listed automatically, not a saved profile.
    pub wsl: bool,
}

/// What the sidebar knows of the local shells.
#[derive(Clone, Default)]
pub struct LocalShells {
    saved: Vec<LocalShellProfileConfig>,
    show_wsl: bool,
    distributions: Vec<WslDistribution>,
    /// Each distribution's icon, decoded once.
    icons: HashMap<String, Arc<Image>>,
    /// Where each distribution is filed among the hosts (`wslHostPlacement` of the
    /// preferences), by its host key.
    placement: IndexMap<String, WslHostPlacement>,
    /// The distributions being started or stopped, by their name in lower case.
    pending: BTreeSet<String>,
    /// The distributions were listed at least once: before, nothing is known of any.
    read: bool,
    /// What the lists of hosts know of the distributions, kept in step with the above.
    pub(crate) listing: WslListing,
}

impl LocalShells {
    /// Installed distributions no saved profile covers yet, when they are listed at all.
    pub fn wsl_profiles(&self) -> Vec<LocalShellProfileConfig> {
        wsl_shell_launchers(&self.saved, self.show_wsl, &self.distributions)
    }

    /// Work out the hosts the distributions are from what is known of them.
    fn relist(&mut self) {
        self.listing = WslListing::new(
            &self.saved,
            self.show_wsl,
            &self.distributions,
            &self.placement,
            &self.pending,
        );
    }

    /// The rows beneath "Local terminal": the launchers a search leaves, without those
    /// that stand for a distribution, which is a host and listed with the hosts
    /// (`visibleLocalShellProfiles`).
    pub fn beneath_local(&self, needle: &str) -> Vec<LocalShellEntry> {
        self.visible(needle)
            .into_iter()
            .filter(|entry| !self.listing.launcher_hosts.contains_key(&entry.profile.id))
            .collect()
    }

    /// The picture a distribution ships, by its name in any case (`wslHostIcon`).
    pub(crate) fn icon_of(&self, name: &str) -> Option<Arc<Image>> {
        let wanted = name.to_lowercase();
        self.icons
            .iter()
            .find(|(name, _)| name.to_lowercase() == wanted)
            .map(|(_, image)| image.clone())
    }

    /// Every distribution's picture, by its name.
    pub(crate) fn icons(&self) -> &HashMap<String, Arc<Image>> {
        &self.icons
    }

    /// The rows a search shows: saved profiles first, then the distributions, matched
    /// on name, shell, arguments and folder.
    pub fn visible(&self, needle: &str) -> Vec<LocalShellEntry> {
        let saved = self.saved.iter().cloned().map(|profile| LocalShellEntry {
            profile,
            wsl: false,
        });
        let wsl = self
            .wsl_profiles()
            .into_iter()
            .map(|profile| LocalShellEntry { profile, wsl: true });
        saved
            .chain(wsl)
            .filter(|entry| {
                if needle.is_empty() {
                    return true;
                }
                let profile = &entry.profile;
                std::iter::once(profile.name.as_str())
                    .chain(std::iter::once(profile.shell.as_str()))
                    .chain(profile.args.iter().map(String::as_str))
                    .chain(std::iter::once(profile.cwd.as_str()))
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
                    .contains(needle)
            })
            .collect()
    }

    /// The installed WSL distribution a launch starts; saved profiles match by name
    /// (`useWslDistribution`). The row's menu offers to keep it running, or to stop it.
    pub(crate) fn distribution_of(
        &self,
        profile: &LocalShellProfileConfig,
    ) -> Option<&WslDistribution> {
        self.distributions.iter().find(|distribution| {
            opens_wsl_distribution(
                Some(&profile.shell),
                Some(&profile.args),
                &distribution.name,
            )
        })
    }

    /// The icon of the distribution a launch starts, when it ships one; saved
    /// profiles match by name (`useWslDistributionIcon`).
    fn icon_for(&self, profile: &LocalShellProfileConfig) -> Option<Arc<Image>> {
        self.distributions
            .iter()
            .filter(|distribution| self.icons.contains_key(&distribution.name))
            .find(|distribution| {
                opens_wsl_distribution(
                    Some(&profile.shell),
                    Some(&profile.args),
                    &distribution.name,
                )
            })
            .and_then(|distribution| self.icons.get(&distribution.name).cloned())
    }
}

/// A profile as the prefs store it, from the local crate's shape.
fn to_store(profile: muxus_local::profile::LocalShellProfileConfig) -> LocalShellProfileConfig {
    LocalShellProfileConfig {
        id: profile.id,
        name: profile.name,
        shell: profile.shell,
        args: profile.args,
        cwd: profile.cwd,
        startup_command: profile.startup_command,
    }
}

fn to_local(profile: &LocalShellProfileConfig) -> muxus_local::profile::LocalShellProfileConfig {
    muxus_local::profile::LocalShellProfileConfig {
        id: profile.id.clone(),
        name: profile.name.clone(),
        shell: profile.shell.clone(),
        args: profile.args.clone(),
        cwd: profile.cwd.clone(),
        startup_command: profile.startup_command.clone(),
    }
}

/// `LiveDot`: the mark on the icon of something that runs. A 7px dot at right -3 / bottom
/// -2 of a 15px icon, inside a 2px ring in the sidebar's colour (the `box-shadow` ring).
/// The distributions that run (`wslRunning`), by name: an installed one runs unless WSL said
/// that it does not.
pub(crate) fn running_distributions(listing: &WslListing) -> Vec<String> {
    let distributions = listing.distributions.iter();
    distributions
        .filter(|distribution| distribution.running != Some(false))
        .map(|distribution| distribution.name.clone())
        .collect()
}

pub(crate) fn live_dot(theme: &Theme) -> impl IntoElement {
    let p = theme.palette;
    div()
        .absolute()
        .left(px(9.))
        .top(px(8.))
        .size(px(11.))
        .rounded(px(5.5))
        .bg(p.sidebar)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(7.)).rounded(px(3.5)).bg(p.success.main))
}

impl SessionSidebar {
    /// The saved profiles, whether installed distributions are listed and where each is
    /// filed among the hosts (the preferences).
    pub fn set_local_shell_prefs(
        &mut self,
        saved: Vec<LocalShellProfileConfig>,
        show_wsl: bool,
        placement: IndexMap<String, WslHostPlacement>,
        cx: &mut Context<Self>,
    ) {
        let shells = &mut self.local_shells;
        if shells.saved != saved || shells.show_wsl != show_wsl || shells.placement != placement {
            shells.saved = saved;
            shells.show_wsl = show_wsl;
            shells.placement = placement;
            self.wsl_hosts_changed(cx);
        }
    }

    /// The installed WSL distributions (Windows only), as they were just read.
    pub fn set_wsl_distributions(
        &mut self,
        distributions: Vec<WslDistribution>,
        cx: &mut Context<Self>,
    ) {
        let shells = &mut self.local_shells;
        let read_before = std::mem::replace(&mut shells.read, true);
        if read_before && shells.distributions == distributions {
            return;
        }
        // A picture is decoded again only when it changed.
        let pictures = |list: &[WslDistribution]| -> Vec<(String, Option<String>)> {
            list.iter()
                .map(|distribution| (distribution.name.clone(), distribution.icon.clone()))
                .collect()
        };
        if pictures(&shells.distributions) != pictures(&distributions) {
            shells.icons = distribution_pictures(&distributions);
        }
        shells.distributions = distributions;
        self.wsl_hosts_changed(cx);
    }

    /// The distributions being started or stopped right now, by their names in lower case.
    pub fn set_wsl_pending(&mut self, pending: BTreeSet<String>, cx: &mut Context<Self>) {
        if self.local_shells.pending != pending {
            self.local_shells.pending = pending;
            self.wsl_hosts_changed(cx);
        }
    }

    /// The distributions are hosts of the list: what is known of them changed.
    fn wsl_hosts_changed(&mut self, cx: &mut Context<Self>) {
        self.local_shells.relist();
        self.rebuild();
        cx.notify();
    }

    /// What the lists of hosts know of the distributions.
    pub fn wsl_listing(&self) -> &WslListing {
        &self.local_shells.listing
    }

    /// Every distribution's picture, by its name.
    pub fn wsl_icons(&self) -> &HashMap<String, Arc<Image>> {
        self.local_shells.icons()
    }

    /// The distributions were read at least once.
    pub fn wsl_read(&self) -> bool {
        self.local_shells.read
    }

    /// The window came to the front: the distributions are read again unless they were
    /// read a moment ago (`refetchOnWindowFocus`). Only Windows has any.
    pub(crate) fn window_activated(&mut self, window: &Window, cx: &mut Context<Self>) {
        if window.is_window_active()
            && muxus_core::platform::Platform::current() == muxus_core::platform::Platform::Windows
        {
            cx.emit(SidebarEvent::Action(SidebarAction::ReadWsl));
        }
    }

    /// `WslRunAction`: start or stop a distribution from its row. A stopped one is started
    /// and kept running, a running one is stopped after asking, and while either is under
    /// way the row says so. Nothing while WSL has not said whether it runs.
    pub(crate) fn wsl_run_action(
        &self,
        group: &SharedString,
        row: &str,
        distribution: &WslDistribution,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let name = distribution.name.clone();
        if self.local_shells.listing.is_pending(&name) {
            return Some(
                div()
                    .flex_none()
                    .mr(px(4.))
                    .child(
                        CircularProgress::new(
                            ElementId::Name(format!("wsl-pending-{row}").into()),
                            12.,
                            theme.palette.primary.main,
                        )
                        .thickness(5.),
                    )
                    .into_any_element(),
            );
        }
        let label = wsl_run_label(distribution, false)?;
        let start = distribution.running != Some(true);
        let entity = cx.entity().downgrade();
        Some(
            row_action(
                group,
                ElementId::Name(format!("wsl-run-{row}").into()),
                if start { "PlayArrow" } else { "Stop" },
                label,
                move |_, _, cx| {
                    let name = name.clone();
                    let _ = entity.update(cx, |_, cx| {
                        cx.emit(SidebarEvent::Action(SidebarAction::Wsl { name, start }));
                    });
                },
            )
            .into_any_element(),
        )
    }

    /// The distributions the quick launcher offers too.
    pub fn wsl_shell_profiles(&self) -> Vec<LocalShellProfileConfig> {
        self.local_shells.wsl_profiles()
    }

    /// The local shell rows under "Local terminal" that the search leaves. A launcher
    /// that stands for a distribution is not among them: it is listed with the hosts.
    pub(crate) fn visible_local_shells(&self) -> Vec<LocalShellEntry> {
        self.local_shells.beneath_local(&self.normalized_filter())
    }

    /// One local shell row: indented under "Local terminal", its command line on hover.
    pub(crate) fn local_shell_row(
        &self,
        entry: LocalShellEntry,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let profile = entry.profile.clone();
        let name = muxus_core::js::js_trim(&profile.name);
        let title = if name.is_empty() {
            "Unnamed shell".to_string()
        } else {
            name.to_string()
        };
        let leading = match self.local_shells.icon_for(&profile) {
            Some(image) => img(image).size(px(15.)).flex_none().into_any_element(),
            None => icon("Terminal", 15., p.text.secondary).into_any_element(),
        };
        // The distribution the launcher starts: its row says whether it runs, and starts or
        // stops it (`LauncherRow`).
        let distribution = self.local_shells.distribution_of(&profile);
        let running = distribution.is_some_and(|distribution| distribution.running == Some(true));
        let group: SharedString = format!("local-shell-row-{}", profile.id).into();
        let run = distribution.and_then(|distribution| {
            self.wsl_run_action(&group, &profile.id, distribution, theme, cx)
        });
        let hover = launcher_tooltip(&profile, distribution);
        let anchor = AnchorBounds::default();
        // Tooltips open toward the panes, wherever the sidebar docks.
        let placement = if self.on_right {
            Placement::Left
        } else {
            Placement::Right
        };
        let open = profile.clone();
        let menu = entry.clone();
        // Beneath this computer's row, one step in, where a host's icon would be.
        let stop = self.stop(&format!("local-shell-{}", profile.id), cx);
        row_stop(
            row_shell(
                ElementId::Name(format!("local-shell-{}", profile.id).into()),
                1,
                None,
                theme,
            ),
            &stop,
            theme,
        )
        .group(group.clone())
        .gap(px(6.))
        .cursor_pointer()
        .child(
            div()
                .relative()
                .flex()
                .flex_none()
                .ml(px(muxus_app::sidebar::row_style::TREE_CHEVRON_SLOT))
                .child(leading)
                .when(running, |el| el.child(live_dot(theme))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(label_text(title.into(), p.sidebar_ink, 450.)),
        )
        .children(run)
        .child(bounds_probe(&anchor))
        .tooltip(Tooltip::anchored(hover, anchor, placement))
        .on_click(
            cx.listener(move |this, event: &muxus_ui::gpui_kit::ClickEvent, _, cx| {
                cx.stop_propagation();
                if click_opens_row(clicks_of(event), this.open_gesture) {
                    cx.emit(SidebarEvent::OpenLocalShell(open.clone()));
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.menu = Some(SidebarMenu::LocalShell {
                    position: event.position,
                    profile: Some(menu.profile.clone()),
                    wsl: menu.wsl,
                });
                cx.notify();
            }),
        )
        .into_any_element()
    }
}

impl AppShell {
    /// Hand the sidebar the local shell preferences: the saved profiles, whether the
    /// distributions are listed, and where each is filed among the hosts.
    pub fn sync_sidebar_shells(&mut self, cx: &mut Context<Self>) {
        let saved = self.prefs.local_shell_profiles.clone();
        let show_wsl = self.prefs.show_wsl_distributions;
        let placement = self.prefs.wsl_host_placement.clone();
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_local_shell_prefs(saved, show_wsl, placement, cx)
        });
        // The rows the distributions have, and whether workloads are looked for, are of
        // the preferences too.
        self.follow_wsl(cx);
    }

    /// The installed WSL distributions reach this window from the list every window
    /// shares, which is read at once and again every while (only Windows has any).
    pub fn load_wsl_distributions(&mut self, cx: &mut Context<Self>) {
        // A scene shows a computer with WSL wherever it runs (`ui::sidebar_scenes`).
        let scene = std::env::var("MUXUS_SCENE_WSL").ok();
        if let Some(backend) = self.data.backend() {
            let feed = WslFeed::of(&backend, cx);
            cx.subscribe(&feed, |this, _, _: &WslChanged, cx| this.wsl_changed(cx))
                .detach();
            let windows = muxus_core::platform::Platform::current()
                == muxus_core::platform::Platform::Windows;
            if windows && scene.is_none() {
                feed.update(cx, |feed, cx| feed.watch(cx));
            }
        }
        if let Some(how) = scene {
            crate::ui::sidebar_scenes::seed_wsl(self, &how, cx);
        }
    }

    /// What a terminal's session says that concerns WSL (`terminal-session.ts`): a shell
    /// that is ready in a distribution tells which one and where it starts, and since a
    /// terminal that opens starts its distribution and one that ends may let it stop, the
    /// list is read again on both.
    pub(crate) fn wsl_session_news(
        &mut self,
        tab_id: &str,
        message: &TerminalServerMessage,
        cx: &mut Context<Self>,
    ) {
        match message {
            TerminalServerMessage::Ready { wsl: Some(wsl), .. } => {
                wsl_session_ready(&mut self.tabs, tab_id, wsl);
            }
            TerminalServerMessage::Exit { .. }
                if self.tabs.tab(tab_id).is_some_and(|tab| tab.wsl.is_some()) => {}
            _ => return,
        }
        refresh_wsl_distributions(cx);
    }

    /// Read the installed WSL distributions, unless they were read a moment ago.
    pub(crate) fn read_wsl_distributions(&mut self, cx: &mut Context<Self>) {
        if let Some(feed) = WslFeed::global(cx) {
            feed.update(cx, |feed, cx| feed.read_if_stale(cx));
        }
    }

    /// What is known of the distributions changed: it reaches every view of them in this
    /// window, the panel and the hosts tabs, and what is read of the hosts.
    fn wsl_changed(&mut self, cx: &mut Context<Self>) {
        let Some(feed) = WslFeed::global(cx) else {
            return;
        };
        let (read, distributions, pending) = {
            let feed = feed.read(cx);
            (
                feed.is_read(),
                feed.distributions().to_vec(),
                feed.pending(),
            )
        };
        self.sidebar.update(cx, |sidebar, cx| {
            sidebar.set_wsl_pending(pending, cx);
            if read {
                sidebar.set_wsl_distributions(distributions, cx);
            }
        });
        self.follow_wsl(cx);
        cx.notify();
    }

    /// WSL distributions, as they start and stop (the WSL effect of
    /// `useEnvironmentDiscovery`): what one runs is read when it is first seen to run, and
    /// what was known of one that stopped, was removed or lost its row is dropped.
    pub(crate) fn follow_wsl(&mut self, cx: &mut Context<Self>) {
        let sidebar = self.sidebar.read(cx);
        // Nothing is known before the first answer.
        if !sidebar.wsl_read() {
            return;
        }
        let listing = sidebar.wsl_listing();
        let distributions = listing.distributions.clone();
        let listed: Vec<_> = listing.launcher_hosts.values().cloned().collect();
        let running = running_distributions(listing);
        let discover = self.prefs.discover_environments;
        let Some(hub) = self.environments_hub(cx) else {
            return;
        };
        let followed = hub.update(cx, |hub, cx| {
            hub.follow_wsl(&distributions, &listed, discover, cx)
        });
        let Some(rex) = self.rex_hub(cx) else {
            return;
        };
        rex.update(cx, |rex, cx| {
            // The hub reads a distribution only while it knows it to run, and hears of the
            // window on the window's next frame: it is told of the distributions first, or
            // one first seen to run would be taken for stopped.
            rex.set_wsl_running(running, cx);
            for key in &followed.stopped {
                // Nothing it kept running is left, and nothing of it can be read.
                rex.wsl_stopped(key, cx);
            }
            // A distribution that was removed or has no row any more takes what was known
            // of it along.
            let gone: Vec<String> = rex
                .hosts()
                .order
                .iter()
                .filter(|key| is_wsl_host_key(key) && !followed.installed.contains(*key))
                .cloned()
                .collect();
            for key in gone {
                rex.forget_host(&key, cx);
            }
            // First seen to run while workloads are not looked for: only its sessions are
            // read (`refreshRex`).
            for host in &followed.read {
                let _ = rex.refresh_rex(host, false, cx);
            }
        });
    }

    /// Every host the lists show: the saved ones, and the WSL distributions
    /// (`useListedHosts`).
    pub(crate) fn listed_hosts(&self, cx: &App) -> Vec<ManagedHost> {
        let mut hosts = self.all_managed_hosts();
        hosts.extend(self.sidebar.read(cx).wsl_listing().hosts.iter().cloned());
        hosts
    }

    /// File WSL distributions among the hosts (`placeWslHosts`): where each is, is kept
    /// with the preferences of this computer.
    pub(crate) fn place_wsl_hosts(
        &mut self,
        changes: &[(String, WslHostPlacementChange)],
        cx: &mut Context<Self>,
    ) {
        if !place_wsl_hosts(&mut self.prefs.wsl_host_placement, changes) {
            return;
        }
        self.sync_sidebar_shells(cx);
        self.prefs_changed(cx);
    }

    /// The distributions among the hosts a folder operation moves are filed with the
    /// preferences; what is left is written to the records of the saved hosts
    /// (`useApplyFolderMoves`).
    pub(crate) fn file_wsl_hosts(
        &mut self,
        moves: Vec<FolderMove>,
        cx: &mut Context<Self>,
    ) -> Vec<FolderMove> {
        self.place_wsl_hosts(&wsl_folder_changes(&moves), cx);
        moves
            .into_iter()
            .filter(|item| item.host.is_saved())
            .collect()
    }

    /// The distributions in an order of sibling hosts take their places among the saved
    /// ones (`commitOrder`); what is returned are the saved hosts, whose order the server
    /// writes.
    pub(crate) fn order_wsl_hosts(
        &mut self,
        hosts: &[ManagedHost],
        cx: &mut Context<Self>,
    ) -> Vec<muxus_core::api::ManagedHostRef> {
        self.place_wsl_hosts(&wsl_order_changes(hosts), cx);
        hosts
            .iter()
            .filter_map(managed_host_ref)
            .map(|host| match host {
                muxus_app::hosts::managed::ManagedHostRef::Ssh { alias } => {
                    muxus_core::api::ManagedHostRef::Ssh { alias }
                }
                muxus_app::hosts::managed::ManagedHostRef::Profile { id } => {
                    muxus_core::api::ManagedHostRef::Profile { id }
                }
            })
            .collect()
    }

    /// Start a distribution and keep it running, or stop it with everything in it, from
    /// wherever one is listed (`useWslActions`). Stopping asks first.
    pub(crate) fn wsl_action(
        &mut self,
        name: &str,
        start: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if start {
            self.run_wsl_action(name, true, cx);
            return;
        }
        let (title, description, confirm_label) = wsl_stop_question(name);
        // The window's own confirmations (`ConfirmAction`) have no answer for this question,
        // so its dialog is mounted like a feature's and answers here; nothing reads the
        // `action` it is given.
        let dialog = cx.new(|cx| {
            ConfirmDialog::new(
                ConfirmRequest {
                    title,
                    description: Some(description.to_string()),
                    confirm_label: confirm_label.to_string(),
                    destructive: true,
                    checkbox: None,
                    action: ConfirmAction::CloseTabs(Vec::new()),
                },
                window,
                cx,
            )
        });
        let name = name.to_string();
        self.mount_overlay(
            "wsl-stop",
            dialog,
            window,
            cx,
            move |this, _, event: &ConfirmEvent, window, cx| {
                this.close_overlay("wsl-stop", window, cx);
                if matches!(event, ConfirmEvent::Confirmed { .. }) {
                    this.run_wsl_action(&name, false, cx);
                }
            },
        );
    }

    /// The request itself: while it is under way the rows of the distribution say so, its
    /// answer is the new list, and a failure is said.
    fn run_wsl_action(&mut self, name: &str, start: bool, cx: &mut Context<Self>) {
        let Some(feed) = WslFeed::global(cx) else {
            return;
        };
        let request = feed.update(cx, |feed, cx| feed.run(name, start, cx));
        cx.spawn(async move |this, cx| {
            if let Err(message) = request.await {
                let _ = this.update(cx, |this, cx| this.show_toast(Status::Error, message, cx));
            }
        })
        .detach();
    }

    /// "Save as profile": copy a listed distribution into the saved profiles, where
    /// it can be customized; the automatic entry then stops being listed.
    pub fn save_wsl_shell_profile(
        &mut self,
        profile: &LocalShellProfileConfig,
        cx: &mut Context<Self>,
    ) {
        let saved = to_store(saved_wsl_shell_profile(&to_local(profile)));
        self.prefs.local_shell_profiles.push(saved);
        self.sync_sidebar_shells(cx);
        self.prefs_changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, name: &str, shell: &str, args: &[&str]) -> LocalShellProfileConfig {
        LocalShellProfileConfig {
            id: id.into(),
            name: name.into(),
            shell: shell.into(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            cwd: String::new(),
            startup_command: String::new(),
        }
    }

    fn distribution(name: &str) -> WslDistribution {
        WslDistribution {
            name: name.into(),
            is_default: false,
            icon: None,
            kept: None,
            running: None,
            sessions: None,
        }
    }

    #[test]
    fn distributions_follow_the_saved_profiles_unless_one_covers_them() {
        let shells = LocalShells {
            saved: vec![profile(
                "ubuntu",
                "Ubuntu dev",
                "wsl.exe",
                &["-d", "Ubuntu"],
            )],
            show_wsl: true,
            distributions: vec![distribution("Ubuntu"), distribution("Debian")],
            ..Default::default()
        };
        let rows: Vec<(String, bool)> = shells
            .visible("")
            .into_iter()
            .map(|entry| (entry.profile.name, entry.wsl))
            .collect();
        assert_eq!(
            rows,
            [
                ("Ubuntu dev".to_string(), false),
                ("Debian".to_string(), true)
            ]
        );
        // The search reads the name, the shell, the arguments and the folder.
        assert_eq!(shells.visible("debian").len(), 1);
        assert_eq!(shells.visible("wsl.exe").len(), 2);
        assert_eq!(shells.visible("pwsh").len(), 0);
        // Turned off, only the saved profiles stay.
        let hidden = LocalShells {
            show_wsl: false,
            ..shells
        };
        assert_eq!(hidden.visible("").len(), 1);
    }

    #[test]
    fn a_launcher_that_stands_for_a_distribution_is_listed_with_the_hosts() {
        let mut shells = LocalShells {
            saved: vec![
                profile("ubuntu", "Ubuntu dev", "wsl.exe", &["-d", "Ubuntu"]),
                profile(
                    "root",
                    "Ubuntu as root",
                    "wsl.exe",
                    &["-d", "Ubuntu", "-u", "root"],
                ),
                profile("pwsh", "PowerShell", "pwsh.exe", &[]),
            ],
            show_wsl: true,
            distributions: vec![distribution("Ubuntu"), distribution("Debian")],
            ..Default::default()
        };
        shells.relist();
        // Beneath "Local terminal" are the shells that are no distribution's row.
        let beneath: Vec<String> = shells
            .beneath_local("")
            .into_iter()
            .map(|entry| entry.profile.name)
            .collect();
        assert_eq!(beneath, ["Ubuntu as root", "PowerShell"]);
        assert_eq!(shells.beneath_local("ubuntu").len(), 1);
        let hosts: Vec<String> = shells
            .listing
            .hosts
            .iter()
            .map(|host| host.display_name().to_string())
            .collect();
        assert_eq!(hosts, ["Ubuntu dev", "Debian"]);
        // Every launcher is still one the quick launcher offers.
        assert_eq!(shells.visible("").len(), 4);
    }
}
