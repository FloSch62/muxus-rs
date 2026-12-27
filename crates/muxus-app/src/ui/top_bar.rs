//! `client/src/layout/TopBar.tsx`: the 52px toolbar that doubles as the
//! window's title bar. It is a drag region; a double-click maximizes; the
//! window controls sit at its right edge, as Electron's title bar overlay
//! puts them on Linux. It is part of the window's canvas: no line parts it
//! from the sheets below.
//!
//! From the left: the sidebar's toggle, the logo and name, the workspace's
//! name with its menu (`components/WorkspaceMenu.tsx`); from the right: focus
//! mode, the terminal's actions, the saved command buttons, mirrored input
//! (`MultiExecControl.tsx`) and the quick launcher. What stood here before
//! 0.18 beyond that (files, workloads, forwarding, history, appearance,
//! shortcuts, settings) stands on the sidebar's rail (`ui/rail.rs`), which
//! calls the same actions of the window.
//!
//! `titlebar-overlay.ts` has no part here: Electron's window buttons are a
//! native overlay no backdrop of the page reaches, so the page tells it the
//! colours to take under a dialog. This window draws its buttons itself
//! (`window_frame::window_controls`), in the bar, under the same backdrops
//! as everything else; only the bar's height is told to the platform
//! (`place_traffic_lights`, the macOS buttons).

use muxus_app::features::command_buttons::{MultiExecControl, multi_exec_control};
use muxus_app::features::launcher::kit::{AskAnswer, AskDialog, AskRequest, PromptField};
use muxus_app::features::workspaces::actions::{
    LISTED_WORKSPACES, NamedWorkspace, SwitchOutcome, WorkspaceNameAction, opened_message,
    switch_workspace,
};
use muxus_app::features::workspaces::list::{WorkspaceSort, select_workspaces};
#[cfg(test)]
use muxus_app::keymap::bindings::KeybindingOverrides;
use muxus_app::keymap::hints::chord_label;
use muxus_core::api::{WorkspaceRecord, WorkspaceSummary};
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, InteractiveElement, IntoElement,
    ParentElement, Pixels, Point, Styled, Subscription, Task, Window, div, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Status, layout};
use muxus_ui::widgets::focus::KeepFocus;
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::tooltip::{AnchorBounds, bounds_probe};
use muxus_ui::widgets::{Button, ButtonColor, IconButton};

use crate::ui::shell::{AppShell, ShellMenu};
use muxus_ui::widgets::window_frame::{
    title_bar, traffic_light_inset, window_controls, window_corner_radius,
};

/// `withChord`: "New tab · Ctrl+Shift+T", with the chord the command has
/// before the user rebinds it. A hint that follows the user's keymap is
/// [`AppShell::chord_tooltip`].
#[cfg(test)]
pub fn with_chord(label: &str, command: &str) -> String {
    chord_text(label, chord_label(command, &KeybindingOverrides::default()))
}

fn chord_text(label: &str, chord: Option<String>) -> String {
    match chord {
        Some(chord) => format!("{label} · {chord}"),
        None => label.to_string(),
    }
}

/// A menu row that closes the menu and asks for the name of `action`.
fn ask_name(
    action: WorkspaceNameAction,
    cx: &mut Context<AppShell>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, _: &ClickEvent, window, cx| {
        this.menu = None;
        this.ask_workspace_name(action.clone(), window, cx);
        cx.notify();
    })
}

/// MUI's `Popover` puts its paper on whole pixels (`Math.round` of the corner of
/// what it opens from), where a button of this bar ends on a fraction of one.
fn whole_pixels(position: Point<Pixels>) -> Point<Pixels> {
    point(
        px(muxus_ui::zoom::unzoom(position.x).round()),
        px(muxus_ui::zoom::unzoom(position.y).round()),
    )
}

/// Below this width the name beside the logo gives its room to the buttons
/// (`@media (max-width: 440px)` of the `Muxus` heading).
const NAME_MIN_WINDOW_WIDTH: f32 = 440.;

/// The logo beside the name, and the room between them.
const LOGO_SIZE: f32 = 28.;
const LOGO_GAP: f32 = 8.;

/// The keys of the two questions the workspace's menu asks.
const NAME_DIALOG: &str = "workspace-name";
const OPEN_DIALOG: &str = "workspace-open";

/// What the window keeps for its bars.
#[derive(Default)]
pub struct BarsState {
    /// Where the workspace's name was painted: its menu opens below it.
    pub workspace: AnchorBounds,
    /// Whether the catalog of workspaces was read when the bar was drawn.
    workspaces_ready: bool,
    /// Redraws the name's button and its open menu with the catalog.
    workspaces_watch: Option<Subscription>,
    /// Redraws the bar with the mirrored input's button: focus mode shows
    /// that button only while it has something to say.
    multi_exec_watch: Option<Subscription>,
}

impl AppShell {
    /// `withChord(label, useChordLabel(command))`: the hint names the chord
    /// the user has bound.
    pub fn chord_tooltip(&self, label: &str, command: &str) -> String {
        chord_text(label, chord_label(command, &self.keybinding_overrides()))
    }

    pub fn render_top_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let focus_mode = self.focus_mode;
        // `setTitleBarHeight`: the bar is lower in focus mode.
        let height = if focus_mode {
            layout::FOCUS_TOP_BAR_HEIGHT
        } else {
            layout::TOP_BAR_HEIGHT
        };
        // The traffic lights stay centered in the bar, focus mode's shorter one included.
        muxus_ui::widgets::window_frame::place_traffic_lights(window, height);
        let multi_exec = self.top_bar_multi_exec(window, cx);
        self.watch_workspaces(cx);

        let bar = div()
            .id("top-bar")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(12.))
            .h(px(height))
            .pl(px(traffic_light_inset(window).unwrap_or(16.)))
            .pr(px(16.));
        // A press of the main button on the bar itself moves the window and goes no
        // further, so the keyboard stays where it is; the secondary button's is held
        // back here (`keepFocusOnPress`). The bar's buttons keep the focus away
        // themselves.
        let mut bar = title_bar(bar).keep_focus_on_secondary_press();

        if focus_mode {
            // Only what is marked `data-focus-mode-control` is left: room that pushes it to
            // the right, the sign of mirrored typing (and the button of its open list),
            // and the way out.
            bar = bar.child(div().flex_1());
            let shown = self.multi_exec.read(cx).state().active() || multi_exec.read(cx).is_open();
            if shown {
                bar = bar.child(multi_exec);
            }
        } else {
            bar = bar
                .child(self.sidebar_toggle(cx))
                .child(self.brand(window, cx))
                .child(self.workspace_button(cx))
                .child(div().flex_1())
                .child(
                    IconButton::new("quick-launcher", "SearchOutlined")
                        .tooltip(self.chord_tooltip("Quick launcher", "app.quick-launcher"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.run_command("app.quick-launcher", window, cx);
                        })),
                )
                .child(multi_exec)
                .child(
                    IconButton::new("command-buttons", "BoltOutlined")
                        .tooltip("Saved command buttons")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_command_buttons(window, cx);
                        })),
                );
            // `terminalReady`: a tab with a session, not a tool beside one.
            let terminal_ready = self
                .tabs
                .active_tab()
                .is_some_and(|tab| tab.profile.is_some() && tab.tool.is_none());
            if terminal_ready {
                bar = bar.child(
                    IconButton::new("terminal-actions", "Terminal")
                        .tooltip("Terminal actions")
                        .track_bounds(&self.anchors.terminal)
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            let position = menu::below(&this.anchors.terminal)
                                .map(whole_pixels)
                                .unwrap_or_else(|| event.mouse_position().unwrap_or_default());
                            this.menu = Some(ShellMenu::TerminalActions { position });
                            cx.notify();
                        })),
                );
            }
        }
        bar = bar.child(
            IconButton::new(
                "focus-mode",
                if focus_mode {
                    "FullscreenExitOutlined"
                } else {
                    "CenterFocusStrongOutlined"
                },
            )
            .color(if focus_mode {
                ButtonColor::Primary
            } else {
                ButtonColor::Default
            })
            .tooltip(self.chord_tooltip(
                if focus_mode {
                    "Exit focus mode"
                } else {
                    "Enter focus mode"
                },
                "app.focus-mode",
            ))
            // The command closes the bar's open menus on the way in, for the button and
            // the shortcut alike.
            .on_click(cx.listener(|this, _, window, cx| {
                this.run_command("app.focus-mode", window, cx);
                cx.notify();
            })),
        );
        if let Some(controls) = window_controls(window, cx) {
            // The toolbar keeps its 16px gutter before the controls overlay
            // (12px of flex gap plus 4).
            bar = bar
                .pr(px(0.))
                .child(div().ml(px(4.)).flex_none().child(controls));
        }

        // The bar's own fill follows the window frame's rounded top corners.
        let radius = window_corner_radius(window);
        div()
            .flex_none()
            .bg(p.sidebar)
            .rounded_t(px(radius))
            .child(bar)
            .into_any_element()
    }

    /// "Toggle sidebar": the rail and its panel, shown or put away.
    fn sidebar_toggle(&mut self, cx: &mut Context<Self>) -> Div {
        let label = if self.prefs.sidebar_collapsed {
            "Show sidebar"
        } else {
            "Hide sidebar"
        };
        div().flex_none().mr(px(4.)).child(
            IconButton::new("toggle-sidebar", "Menu")
                .tooltip(self.chord_tooltip(label, "app.sidebar"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.run_command("app.sidebar", window, cx);
                    cx.notify();
                })),
        )
    }

    /// The logo and the name beside it.
    fn brand(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let h6 = theme.typography.h6;
        let brand = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(LOGO_GAP))
            .mr(px(12.))
            .child(muxus_ui::icon::logo(LOGO_SIZE, window, cx));
        if muxus_ui::zoom::unzoom(window.viewport_size().width) <= NAME_MIN_WINDOW_WIDTH {
            return brand;
        }
        let name = label("Muxus")
            .size(h6.size)
            .weight(700.)
            .line_height(h6.line_height)
            .color(theme.palette.text.primary)
            .no_truncate();
        // As wide as the name is to the fraction of a pixel, so the workspace's name
        // beside it starts where the client has it.
        let width = LOGO_SIZE + LOGO_GAP + name.exact_width(window);
        brand.w(px(width)).child(name)
    }

    /// The workspace's name: a press opens the menu of the workspaces used last.
    fn workspace_button(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let body2 = theme.typography.body2;
        // Until the catalog is read there is nothing to choose from; a window without
        // workspaces of its own (a demo scene) only shows the name.
        let ready = self
            .workspaces
            .as_ref()
            .is_none_or(|workspaces| workspaces.read(cx).state().ready);
        div()
            .relative()
            .flex()
            // The one thing in the bar that gives way when the window is narrow, down
            // to a button's least width (`min-width: 64px`).
            .flex_shrink(1.)
            .min_w(px(64.))
            .child(
                Button::new("workspaces", self.workspace_name.clone())
                    .color(ButtonColor::Inherit)
                    .start_icon("WorkspacesOutlined")
                    .disabled(!ready)
                    // `maxWidth: 240`: a longer name ends in the dots.
                    .max_width(240.)
                    .shrink()
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        // `mt: 0.5` under the button's bottom-left corner.
                        let position = menu::below(&this.bars.workspace)
                            .map(|corner| whole_pixels(corner) + point(px(0.), px(4.)))
                            .unwrap_or_else(|| event.mouse_position().unwrap_or_default());
                        this.open_workspace_menu(position, cx);
                    }))
                    .label_element(
                        // The name is set in the body's type, on a line as high as the
                        // button's own text (1.75 of its 0.8125rem), which is what
                        // gives the button its height.
                        div()
                            .flex()
                            .items_center()
                            .min_w_0()
                            .h(px(theme.typography.px_to_rem(13.) * 1.75))
                            .child(
                                label(self.workspace_name.clone())
                                    .size(body2.size)
                                    .line_height(body2.line_height)
                                    .color(theme.palette.text.primary),
                            ),
                    ),
            )
            .child(bounds_probe(&self.bars.workspace))
    }

    /// `<MultiExecControl />`. The window's features make it for a window with a backend;
    /// a window without one (a demo scene) gets it here, on the same model.
    fn top_bar_multi_exec(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<MultiExecControl> {
        let control = match &self.features.multi_exec_control {
            Some(control) => control.clone(),
            None => {
                let control = multi_exec_control(self.multi_exec.clone(), window, cx);
                let tabs = self.tabs.clone();
                control.update(cx, |control, cx| control.set_tabs(&tabs, cx));
                self.features.multi_exec_control = Some(control.clone());
                control
            }
        };
        if self.bars.multi_exec_watch.is_none() {
            // Its list opening or closing decides whether focus mode shows the button.
            self.bars.multi_exec_watch = Some(cx.observe(&control, |this, _, cx| {
                if this.focus_mode {
                    cx.notify();
                }
            }));
        }
        // The low bar of focus mode has a smaller count (`'& .MuiBadge-badge'`).
        let compact = self.focus_mode;
        control.update(cx, |control, cx| control.set_compact(compact, cx));
        control
    }

    /// Follow the catalog of workspaces: the name's button waits for it, and its open
    /// menu lists it (the menu asks for a fresh one when it opens).
    fn watch_workspaces(&mut self, cx: &mut Context<Self>) {
        let Some(workspaces) = &self.workspaces else {
            return;
        };
        self.bars.workspaces_ready = workspaces.read(cx).state().ready;
        if self.bars.workspaces_watch.is_some() {
            return;
        }
        self.bars.workspaces_watch = Some(cx.observe(workspaces, |this, workspaces, cx| {
            let ready = workspaces.read(cx).state().ready;
            if ready != this.bars.workspaces_ready
                || matches!(this.menu, Some(ShellMenu::Workspaces { .. }))
            {
                cx.notify();
            }
        }));
    }

    /// Open the menu of the workspace's name at `position`. The windows that show a
    /// workspace are asked to say so and the catalog is read again, as the menu lists
    /// what other windows may have changed (`useEffect` of `WorkspaceMenu`).
    pub fn open_workspace_menu(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(workspaces) = self.workspaces.clone() {
            workspaces.update(cx, |workspaces, cx| {
                workspaces.request_presence();
                workspaces.refresh_catalog(cx).detach();
            });
        }
        self.menu = Some(ShellMenu::Workspaces { position });
        cx.notify();
    }

    /// `WorkspaceMenu.tsx`: switch to one of the workspaces used last, name what this
    /// window shows, or go on to the dialog.
    pub fn workspace_menu(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = *cx.theme();
        let p = theme.palette;
        let state = self
            .workspaces
            .as_ref()
            .map(|workspaces| workspaces.read(cx).state().clone())
            .unwrap_or_default();
        let busy = state.busy;
        let active = state.active().cloned();
        let mut paper = menu::paper(&theme).min_w(px(216.)).max_w(px(320.));
        let listed = select_workspaces(
            &state.workspaces,
            "",
            WorkspaceSort::Recent,
            state.active_id.as_deref(),
        );
        for workspace in listed.into_iter().take(LISTED_WORKSPACES) {
            let mut item = MenuItem::new(
                format!("workspace-{}", workspace.id),
                workspace.name.clone(),
            )
            .disabled(busy);
            // The one this window shows is checked; the others keep the column empty.
            item = if state.active_id.as_deref() == Some(workspace.id.as_str()) {
                item.icon("Check")
            } else {
                item.leading(div())
            };
            if workspace.is_locked {
                item = item.trailing(div().flex().flex_none().ml(px(12.)).child(icon(
                    "LockOutlined",
                    16.,
                    p.text.secondary,
                )));
            }
            paper = paper.child(item.on_click(cx.listener(move |this, _, window, cx| {
                this.menu = None;
                this.switch_workspace(&workspace, window, cx);
                cx.notify();
            })));
        }
        if !state.workspaces.is_empty() {
            paper = paper.child(menu_divider(&theme));
        }
        let mut rename = MenuItem::new(
            "workspace-rename",
            match &active {
                Some(active) => format!("Rename {}…", active.name),
                None => "Rename…".to_owned(),
            },
        )
        .icon("DriveFileRenameOutline")
        .disabled(active.is_none() || busy);
        if let Some(active) = active {
            rename = rename.on_click(ask_name(
                WorkspaceNameAction::Rename {
                    id: active.id,
                    previous_name: active.name,
                },
                cx,
            ));
        }
        paper
            .child(
                MenuItem::new("workspace-new", "New workspace…")
                    .icon("Add")
                    .disabled(busy)
                    .on_click(ask_name(WorkspaceNameAction::NewWindow, cx)),
            )
            .child(
                MenuItem::new("workspace-save-as", "Save a copy as…")
                    .icon("SaveAsOutlined")
                    .disabled(busy)
                    .on_click(ask_name(WorkspaceNameAction::SaveAs, cx)),
            )
            .child(rename)
            .child(menu_divider(&theme))
            .child(
                MenuItem::new("workspace-manage", "Manage workspaces…")
                    .icon("WorkspacesOutlined")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.menu = None;
                        this.open_workspaces(window, cx);
                        cx.notify();
                    })),
            )
    }

    /// `askWorkspaceName`: ask for the name in a dialog of its own, then carry the
    /// action out under it.
    pub fn ask_workspace_name(
        &mut self,
        action: WorkspaceNameAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let question = {
            let state = workspaces.read(cx).state();
            action.question(&state.active_name, &state.workspaces)
        };
        let request = AskRequest {
            title: question.title,
            description: None,
            confirm_label: question.confirm_label.to_owned(),
            destructive: false,
            prompt: Some(PromptField {
                label: question.label.to_owned(),
                initial_value: question.initial_value,
                placeholder: None,
                allow_empty: false,
                max_len: None,
            }),
        };
        let dialog = cx.new(|cx| AskDialog::new(request, window, cx));
        self.mount_overlay(
            NAME_DIALOG,
            dialog,
            window,
            cx,
            move |this, _, answer: &AskAnswer, window, cx| {
                // Closing gives the keyboard back to the tab in front (`focusActiveTabIfLost`).
                this.close_overlay(NAME_DIALOG, window, cx);
                let name = match answer {
                    AskAnswer::Value(name) => Some(name.as_str()),
                    _ => None,
                };
                if let Some(named) = action.answered(name) {
                    this.name_workspace(named, cx);
                }
            },
        );
    }

    /// `nameWorkspace`: carry the action out under a name, and say so or say what failed.
    pub fn name_workspace(&mut self, named: NamedWorkspace, cx: &mut Context<Self>) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let message = named.done_message();
        let task = match named {
            NamedWorkspace::NewWindow { name } => {
                crate::ui::open_main_window(
                    crate::ui::MainWindowLaunch::Workspace { id: None, name },
                    cx,
                );
                self.show_toast(Status::Info, message, cx);
                return;
            }
            NamedWorkspace::SaveAs { name } => {
                workspaces.update(cx, |workspaces, cx| workspaces.save_as(&name, cx))
            }
            NamedWorkspace::Rename { id, name } => {
                workspaces.update(cx, |workspaces, cx| workspaces.rename(&id, &name, cx))
            }
        };
        self.report_workspace(task, move |_| message, cx);
    }

    /// Say that a change of the catalog is done (`showToast('success', …)`), or what
    /// went wrong (`showErrorToast`).
    fn report_workspace(
        &mut self,
        task: Task<Result<WorkspaceRecord, String>>,
        message: impl FnOnce(&WorkspaceRecord) -> String + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(workspace) => this.show_toast(Status::Success, message(&workspace), cx),
                Err(error) => this.show_toast(Status::Error, error, cx),
            });
        })
        .detach();
    }

    /// `switchWorkspace`: open a workspace from outside the dialog. The one this window
    /// shows stays; one another window shows brings that window forward; and sessions
    /// that would end are asked about first.
    pub fn switch_workspace(
        &mut self,
        workspace: &WorkspaceSummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let decision = {
            let workspaces = workspaces.read(cx);
            switch_workspace(
                workspace,
                workspaces.state().active_id.as_deref(),
                &self.tabs.tabs,
                |id| workspaces.focus_open_workspace(id),
            )
        };
        match decision {
            SwitchOutcome::Stay => {}
            SwitchOutcome::Shown { message } => self.show_toast(Status::Info, message, cx),
            SwitchOutcome::Open => self.open_workspace_here(workspace.id.clone(), window, cx),
            SwitchOutcome::Ask {
                title,
                description,
                confirm_label,
            } => {
                let request = AskRequest::confirm(title, description, confirm_label);
                self.ask_then_open(request, workspace.id.clone(), window, cx);
            }
        }
    }

    /// `openWorkspaceHere`: put the workspace in the place of what this window shows,
    /// once files with unsaved changes are given up (`confirmDiscardRemoteEditors`).
    pub fn open_workspace_here(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let tabs: Vec<String> = self.tabs.tabs.iter().map(|tab| tab.id.clone()).collect();
        self.after_unsaved_files(tabs, window, cx, move |this, _, cx| {
            this.open_workspace_now(&id, cx)
        });
    }

    /// Ask `request`; a yes goes on to open workspace `id` here.
    fn ask_then_open(
        &mut self,
        request: AskRequest,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| AskDialog::new(request, window, cx));
        self.mount_overlay(
            OPEN_DIALOG,
            dialog,
            window,
            cx,
            move |this, _, answer: &AskAnswer, window, cx| {
                this.close_overlay(OPEN_DIALOG, window, cx);
                if *answer != AskAnswer::Confirmed {
                    return;
                }
                // The next question, if there is one, opens once this one has gone.
                let id = id.clone();
                cx.defer_in(window, move |this, window, cx| {
                    this.open_workspace_here(id, window, cx);
                });
            },
        );
    }

    fn open_workspace_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(workspaces) = self.workspaces.clone() else {
            return;
        };
        let task = workspaces.update(cx, |workspaces, cx| workspaces.open(id, cx));
        self.report_workspace(task, |workspace| opened_message(&workspace.name), cx);
    }

    /// What is left of the menu that has closed, for the frame about to be drawn: the menu
    /// the last frame showed and this one does not sets off on its way out where the
    /// client's does ([`nested_menu_fade_out`]), and is forgotten once nothing of it is
    /// left. However a menu closes, this sees it: most of them are closed by the row that
    /// was chosen. `now` is the frame's time (`muxus_ui::clock::now`).
    pub(crate) fn follow_menu(&mut self, now: std::time::Instant) -> Option<(ShellMenu, f32)> {
        use std::mem::discriminant;
        let closed = self.menu_shown.take().filter(|was| {
            let open = self.menu.as_ref();
            open.is_none_or(|now| discriminant(now) != discriminant(was))
        });
        if let Some(closed) = closed.filter(|menu| nested_menu_fade_out(menu).is_some()) {
            self.menu_leaving = Some((closed, now));
        }
        self.menu_shown = self.menu.clone();
        let (menu, since) = self.menu_leaving.clone()?;
        let left = nested_menu_fade_out(&menu).and_then(|ms| {
            let gone = now.saturating_duration_since(since);
            menu::fade_left(gone, std::time::Duration::from_millis(ms))
        });
        if left.is_none() {
            self.menu_leaving = None;
        }
        Some((menu, left?))
    }

    /// The menu `menu` where it opens; with `left`, the picture of it that is left while it
    /// fades out.
    pub fn render_shell_menu(
        &mut self,
        menu: ShellMenu,
        left: Option<f32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.entity().downgrade();
        let dismiss = move |_: &mut Window, cx: &mut muxus_ui::gpui_kit::App| {
            let _ = shell.update(cx, |this, cx| this.close_menu(cx));
        };
        let fade = nested_menu_fade(&menu);
        let (position, content): (_, Div) = match menu {
            ShellMenu::Workspaces { position } => (position, self.workspace_menu(cx)),
            // The rail's menu places itself beside its item.
            ShellMenu::RailAppearance => return self.render_rail_appearance_menu(window, cx),
            ShellMenu::TerminalActions { position } => (position, self.terminal_actions_menu(cx)),
            ShellMenu::Terminal {
                tab_id,
                position,
                selection,
            } => (position, self.terminal_menu(&tab_id, &selection, cx)),
            ShellMenu::Tab { tab_id, position } => (position, self.tab_menu(&tab_id, window, cx)),
            ShellMenu::Pane { pane_id, position } => (position, self.pane_menu(&pane_id, cx)),
            ShellMenu::AllTabs { pane_id, position } => {
                (position, self.all_tabs_menu(&pane_id, window, cx))
            }
            ShellMenu::Strip(menu) => (menu.position(), self.strip_menu(&menu, cx)),
            ShellMenu::HostSessions { host, position } => {
                // Toward the panes: from the row's right edge, or its left edge when the
                // sidebar docks right.
                let content = self.host_sessions_menu(&host, cx);
                let corner = if self.prefs.sidebar_position == crate::ui::prefs::Side::Right {
                    muxus_ui::gpui_kit::Anchor::TopRight
                } else {
                    muxus_ui::gpui_kit::Anchor::TopLeft
                };
                return menu::popup_at(position, corner, dismiss, content).into_any_element();
            }
            ShellMenu::StatusBar { position } => {
                // Opens upward from the bar: its bottom-left corner on the point.
                let content = self.status_bar_menu(cx);
                return menu::popup_at(
                    position,
                    muxus_ui::gpui_kit::Anchor::BottomLeft,
                    dismiss,
                    content,
                )
                .into_any_element();
            }
        };
        if let Some(left) = left {
            let content = content.debug_selector(|| "shell-menu-leaving".into());
            return menu::popup(position, dismiss, content)
                .leaving(left)
                .into_any_element();
        }
        let popup = menu::popup(position, dismiss, content);
        match fade {
            Some(ms) => popup.fade_in(ms).into_any_element(),
            None => popup.into_any_element(),
        }
    }
}

/// `NestedMenu`: a menu with lists off its rows fades in over 120 ms
/// (`slots={{ transition: Fade }}`, `transitionDuration={120}`): the menu of a tab, the menu
/// of what a terminal has selected, and the top bar's menu of the terminal in front. The
/// window's other menus are there at once.
pub(crate) fn nested_menu_fade(menu: &ShellMenu) -> Option<u64> {
    matches!(
        menu,
        ShellMenu::Tab { .. } | ShellMenu::Terminal { .. } | ShellMenu::TerminalActions { .. }
    )
    .then_some(120)
}

/// A `NestedMenu` that stays on the page when it closes fades out as it faded in (MUI's
/// `Fade` runs `transitionDuration` both ways, and the menu is kept until it is through):
/// the menu of what a terminal has selected (`open={!!ctxMenu}` in
/// `useTerminalClipboard.tsx`) and the top bar's menu of the terminal in front
/// (`open={!!terminalMenu}` in `TopBar.tsx`). The menu of a tab is taken off the page as
/// it closes (`{menu && menuTab && <TabContextMenu … />}` in `TabStrip.tsx`, the menu
/// itself always `open`): it is gone at once, like the menus that do not fade in.
pub(crate) fn nested_menu_fade_out(menu: &ShellMenu) -> Option<u64> {
    matches!(
        menu,
        ShellMenu::Terminal { .. } | ShellMenu::TerminalActions { .. }
    )
    .then_some(120)
}
