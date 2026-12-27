//! How the panel is moved through (`components/environments/WorkloadNavigation.tsx`):
//! the menu that groups by host or by tool, the host picker, the tool tabs,
//! and the headings of a tool and of a host.

use muxus_store::prefs::state::WorkloadGrouping;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClickEvent, Context, ElementId, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px,
};
use muxus_ui::host_icon::host_icon_asset;
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{Theme, weight};
use muxus_ui::widgets::progress::CircularProgress;

use super::logos::environment_logo;
use super::model::{
    EnvironmentHost, EnvironmentStatus, HostEnvironmentsEntry, LOCAL_ENVIRONMENT_KEY, age,
};
use super::panel::{EnvironmentsPanel, MenuEntry, PanelAction};
use super::sections::Section;
use super::tree::{Click, LineSpec, LineStatus, PanelWidth, tree_line};
use super::workload_groups::{ToolView, WorkloadTool};
use crate::features::wsl::{picture_icon, wsl_host_picture};

/// What the search looks through in one tool's tab (`TOOL_SEARCH`).
pub(super) fn tool_search(tool: WorkloadTool) -> &'static str {
    use super::model::EnvironmentKind::*;
    match tool {
        WorkloadTool::Kind(Docker | Podman) => "Search containers and projects",
        WorkloadTool::Kind(Containerlab) => "Search labs, nodes and addresses",
        WorkloadTool::Kind(Kubernetes) => "Search contexts and loaded pods",
        WorkloadTool::Kind(Proxmox) => "Search guests by name or ID",
        WorkloadTool::Kind(Libvirt) => "Search VMs",
        WorkloadTool::Kind(Rex) => "Search sessions and terminals",
        WorkloadTool::Kind(Tmux) => "Search sessions and panes",
        WorkloadTool::Ports => "Search loaded ports",
    }
}

/// A tool's name on its heading (`toolLabel`).
pub(super) fn tool_label(tool: WorkloadTool) -> &'static str {
    match tool {
        WorkloadTool::Ports => "Listening ports",
        WorkloadTool::Kind(kind) => kind.label(),
    }
}

/// The icon of a host's kind, or the one chosen for it, by its name under `assets/icons`.
fn host_icon_name(host: Option<&EnvironmentHost>) -> &'static str {
    match host {
        Some(host) if host.key == LOCAL_ENVIRONMENT_KEY => "ComputerOutlined",
        Some(host) if host.wsl.is_some() => "TerminalOutlined",
        Some(host) => host_icon_asset(host.icon.as_deref()).unwrap_or("DnsOutlined"),
        None => "DnsOutlined",
    }
}

/// When a host was read, or why it was not (`HostStatus`).
fn host_status_text(entry: &HostEnvironmentsEntry, now: u64) -> Option<String> {
    match entry.status {
        EnvironmentStatus::Loading => None,
        EnvironmentStatus::Ready => age(entry.sampled_at, now),
        EnvironmentStatus::Offline => Some("not connected".into()),
        EnvironmentStatus::Unsupported => Some("runs no commands".into()),
        EnvironmentStatus::Error => Some("failed".into()),
    }
}

impl EnvironmentsPanel {
    /// A host's own icon in its own color (`WorkloadHostIcon`); a WSL distribution's own
    /// picture where it ships one.
    pub(super) fn host_icon(
        &self,
        host: Option<&EnvironmentHost>,
        theme: &Theme,
        cx: &App,
    ) -> AnyElement {
        if let Some(picture) = host
            .and_then(|host| host.wsl.as_deref())
            .and_then(|distribution| wsl_host_picture(distribution, cx))
        {
            return picture_icon(picture, 17.).into_any_element();
        }
        let color = host
            .and_then(|host| host.color.as_deref())
            .and_then(muxus_ui::color::try_hex)
            .unwrap_or(theme.palette.text.secondary);
        icon(host_icon_name(host), 17., color).into_any_element()
    }

    pub(super) fn host_status(&self, entry: &HostEnvironmentsEntry, theme: &Theme) -> LineStatus {
        match host_status_text(entry, self.now()) {
            Some(text) => LineStatus::Text(text.into()),
            None if entry.status == EnvironmentStatus::Loading => LineStatus::Element(
                CircularProgress::new(
                    SharedString::from(format!("env-loading-{}", entry.host.key)),
                    12.,
                    theme.palette.primary.main,
                )
                .into_any_element(),
            ),
            None => LineStatus::Text(SharedString::default()),
        }
    }

    /// A tool's icon: its logo, or the network mark of the listening ports (`ToolIcon`).
    pub(super) fn tool_icon(
        &self,
        tool: WorkloadTool,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match tool {
            WorkloadTool::Ports => {
                icon("LanOutlined", 18., theme.palette.text.secondary).into_any_element()
            }
            WorkloadTool::Kind(kind) => environment_logo(kind, 18., window, cx).into_any_element(),
        }
    }

    /// The heading of one tool's section. The selected dimension is already above the list,
    /// so the heading names the other one: the tool by host, the host by tool (`ToolHeading`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tool_heading(
        &mut self,
        section: &Section,
        tool: WorkloadTool,
        id: String,
        open: bool,
        version: Option<String>,
        status: Option<LineStatus>,
        actions: Vec<AnyElement>,
        click: Option<Click>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = &section.entry.host;
        let name = tool_label(tool);
        let mut spec = LineSpec::new(
            id,
            section.depth,
            if section.by_tool {
                host.label.clone()
            } else {
                name.to_string()
            },
        )
        .icon(if section.by_tool {
            self.host_icon(Some(host), section.theme, cx)
        } else {
            self.tool_icon(tool, section.theme, window, cx)
        })
        .open(open)
        .maybe_detail(version.clone())
        .maybe_status(status)
        .hint(name, version);
        spec.emphasis = true;
        spec.host_heading = section.by_tool;
        for action in actions {
            spec = spec.action(action);
        }
        tree_line(spec, section.width, section.theme, click)
    }

    /// One tool of the index, with the hosts that have it. Opening a tool here leaves the
    /// other groups in place (`ToolGroup`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn tool_group(
        &mut self,
        tool: WorkloadTool,
        hosts: usize,
        key: &str,
        open: bool,
        width: PanelWidth,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut spec = LineSpec::new(key.to_string(), 0, tool_label(tool))
            .icon(self.tool_icon(tool, theme, window, cx))
            .open(open)
            .status_text(format!(
                "{hosts} {}",
                if hosts == 1 { "host" } else { "hosts" }
            ));
        spec.emphasis = true;
        let click = self.line_click(Some((key.to_string(), false)), None, cx);
        tree_line(spec, width, theme, click)
    }

    /// The menu that groups the workloads by host or by tool (`GroupingMenu`).
    pub(super) fn grouping_menu(
        &self,
        by_tool: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const GROUPINGS: [(WorkloadGrouping, &str, &str); 2] = [
            (WorkloadGrouping::Host, "By host", "DnsOutlined"),
            (WorkloadGrouping::Tool, "By tool", "WidgetsOutlined"),
        ];
        let p = theme.palette;
        let current = if by_tool {
            WorkloadGrouping::Tool
        } else {
            WorkloadGrouping::Host
        };
        let (_, text, mark) = GROUPINGS[usize::from(by_tool)];
        let entries: Vec<MenuEntry> = GROUPINGS
            .iter()
            .map(|(grouping, text, mark)| {
                MenuEntry::new(*text, PanelAction::GroupBy(*grouping))
                    .icon(mark)
                    .ticked(*grouping == current)
            })
            .collect();
        let entity = cx.entity().downgrade();
        div()
            .id("environments-grouping")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .h(px(28.))
            .mr(px(4.))
            .px(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|style| style.bg(p.action.hover))
            .child(icon(mark, 15., p.text.secondary))
            .child(
                label(text)
                    .size(12.)
                    .line_height(18.)
                    .weight(weight::MEDIUM)
                    .color(p.text.secondary),
            )
            .child(icon("ExpandMore", 16., p.text.secondary))
            .on_click(move |event: &ClickEvent, window, cx| {
                let position = event
                    .mouse_position()
                    .unwrap_or_else(|| window.mouse_position());
                let entries = entries.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.open_menu_wide(position, 148., entries, cx)
                });
            })
            .into_any_element()
    }

    /// The host the list is of, and the menu that changes it (`HostPicker`).
    pub(super) fn host_picker(
        &self,
        hosts: &[HostEnvironmentsEntry],
        selected: Option<&HostEnvironmentsEntry>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let now = self.now();
        let mut entries = vec![
            MenuEntry::new("All hosts", PanelAction::PickHost(None))
                .icon(host_icon_name(None))
                .checked(selected.is_none()),
        ];
        for entry in hosts {
            entries.push(
                MenuEntry::new(
                    entry.host.label.clone(),
                    PanelAction::PickHost(Some(entry.host.key.clone())),
                )
                .icon(host_icon_name(Some(&entry.host)))
                .detail(host_status_text(entry, now))
                .checked(selected.is_some_and(|selected| selected.host.key == entry.host.key)),
            );
        }
        let entity = cx.entity().downgrade();
        let mut picker = div()
            .id("environments-host-picker")
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(8.))
            .min_h(px(34.))
            .px(px(10.))
            .rounded(px(theme.radius))
            .border_1()
            .border_color(p.sidebar_edge)
            .cursor_pointer()
            .hover(|style| style.bg(p.action.hover))
            .child(self.host_icon(selected.map(|entry| &entry.host), theme, cx))
            .child(
                div().flex_1().min_w_0().child(
                    label(
                        selected
                            .map(|entry| entry.host.label.clone())
                            .unwrap_or_else(|| "All hosts".into()),
                    )
                    .size(13.)
                    .line_height(19.5)
                    .weight(550.)
                    .color(p.text.primary),
                ),
            );
        if let Some(entry) = selected {
            picker = picker.child(
                div()
                    .flex_none()
                    .child(match self.host_status(entry, theme) {
                        LineStatus::Element(element) => element,
                        LineStatus::Text(text) | LineStatus::Mono(text) => label(text)
                            .size(11.)
                            .line_height(16.5)
                            .color(p.text.secondary)
                            .into_any_element(),
                    }),
            );
        }
        picker
            .child(icon("UnfoldMoreOutlined", 16., p.text.secondary))
            .on_click(move |event: &ClickEvent, window, cx| {
                let position = event
                    .mouse_position()
                    .unwrap_or_else(|| window.mouse_position());
                let entries = entries.clone();
                let _ = entity.update(cx, |this, cx| {
                    this.open_menu_wide(position, 220., entries, cx)
                });
            })
            .into_any_element()
    }

    /// One tab per tool found, after the index of all of them (`ToolTabs`).
    pub(super) fn tool_tabs(
        &self,
        tools: &[WorkloadTool],
        view: ToolView,
        width: PanelWidth,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        // With room, a tab is its icon beside its name and as wide as both.
        let roomy = width.roomy();
        let mut row = div()
            .id("environments-tools")
            .flex()
            .items_stretch()
            .overflow_x_scroll()
            .px(px(6.));
        // From 1050px the tabs stand beside the search, over one rule for both.
        row = if width.tabs_beside_search() {
            row.flex_1().min_w_0()
        } else {
            row.flex_none().border_b_1().border_color(p.divider)
        };
        let views =
            std::iter::once(ToolView::All).chain(tools.iter().map(|tool| ToolView::Tool(*tool)));
        for tab in views {
            let selected = tab == view;
            let ink = if selected {
                p.primary.main
            } else {
                p.text.secondary
            };
            let (id, text, mark): (&str, &str, AnyElement) = match tab {
                ToolView::All => (
                    "all",
                    "All",
                    icon("WidgetsOutlined", 18., ink).into_any_element(),
                ),
                ToolView::Tool(tool) => (
                    tool.id(),
                    if tool == WorkloadTool::Ports {
                        "Ports"
                    } else {
                        tool_label(tool)
                    },
                    self.tool_icon(tool, theme, window, cx),
                ),
            };
            let mut indicator = div().absolute().left_0().right_0().bottom_0().h(px(2.));
            if selected {
                indicator = indicator.bg(p.primary.main);
            }
            let mut item = div()
                .id(ElementId::Name(format!("environments-tool-{id}").into()))
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .min_w(px(34.))
                .rounded_t(px(6.))
                .cursor_pointer()
                .hover(|style| style.bg(p.action.hover));
            item = if roomy {
                item.gap(px(7.)).min_h(px(38.)).py(px(4.)).px(px(12.))
            } else {
                item.flex_col()
                    .flex_grow(1.)
                    .gap(px(4.))
                    .min_h(px(50.))
                    .p(px(4.))
            };
            let size = if roomy { 13. } else { 11. };
            row = row.child(
                item.child(mark)
                    .child(
                        label(text)
                            .size(size)
                            .line_height(size * 1.25)
                            .weight(if selected {
                                weight::SEMIBOLD
                            } else {
                                weight::MEDIUM
                            })
                            .color(ink),
                    )
                    .child(indicator)
                    .on_click(self.on(PanelAction::PickTool(tab), cx)),
            );
        }
        row.into_any_element()
    }
}
