//! The menu of a tab (`components/TabContextMenu.tsx`): the rows the library names
//! ([`muxus_app::state::tab_menu`]) drawn as a menu, and what choosing one does.

use std::f32::consts::FRAC_PI_4;

use muxus_app::features::host_editor::view::HostEditorTarget;
use muxus_app::hosts::managed::editable_managed_host_for_profile;
use muxus_app::keymap::bindings::KeybindingOverrides;
use muxus_app::keymap::hints::chord_label;
use muxus_app::session::LinkInput;
use muxus_app::state::kept_tabs::kept_session_tabs;
use muxus_app::state::pane_actions::choose_pane;
use muxus_app::state::tab_menu::{
    FLAGS, REMOVE_FLAG, TabMenuAction, TabMenuFacts, TabMenuItem, TabMenuRow, flag_choice,
    flag_hint, split_menu_items, tab_menu,
};
use muxus_app::state::tab_views::TabViewPlace;
use muxus_app::state::tabs::TabPatch;
use muxus_core::protocol::TerminalClientMessage;
use muxus_ui::color::{contrast_ratio, try_hex};
use muxus_ui::gpui_kit::{
    AnyElement, App, Context, Div, ElementId, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Transformation, Window, div, px, radians,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Theme};
use muxus_ui::widgets::menu::{self, MenuChoice, MenuItem, menu_divider};
use muxus_ui::widgets::{AnchorBounds, Placement, Submenu, Tooltip, bounds_probe};

use crate::ui::session_views::SessionView;
use crate::ui::shell::AppShell;
use crate::ui::tab_actions::LoggingChange;

/// How far the menu stays from the top and the bottom of its window
/// (`maxHeight: calc(100vh - 16px)`).
const WINDOW_MARGIN: f32 = 16.;
/// The mark of a color flag, the icons of the row, and the least width of one choice
/// (`TabFlags`).
const FLAG_DOT: f32 = 16.;
const FLAG_CHECK: f32 = 13.;
const FLAG_ICON: f32 = 17.;
const FLAG_CELL: f32 = 24.;
/// The name the flags share as the choices of one row.
const FLAG_ROW: &str = "tab-flags";
/// The text on a flag is black where black reads on it (`getContrastRatio(color, '#000') >= 4.5`).
const FLAG_CONTRAST: f32 = 4.5;

/// What every row of one menu is drawn with.
struct MenuLook {
    theme: Theme,
    overrides: KeybindingOverrides,
    /// A window too low for rows of full height (`@media (max-height: 640px)`).
    short: bool,
}

/// About how tall the rows come to, to tell a menu that does not fit its window.
fn rows_height(rows: &[TabMenuRow], look: &MenuLook) -> f32 {
    let (row, margin) = if look.short {
        (menu::ITEM_MIN_HEIGHT_SHORT, menu::DIVIDER_MARGIN_Y_SHORT)
    } else {
        (menu::ITEM_MIN_HEIGHT, menu::DIVIDER_MARGIN_Y)
    };
    let second_line = look.theme.typography.body2.line_height;
    let rows: f32 = rows
        .iter()
        .map(|entry| match entry {
            TabMenuRow::Divider => 2. * margin + 1.,
            TabMenuRow::Item(item) if item.detail.is_some() => row + second_line,
            _ => row,
        })
        .sum();
    rows + 2. * menu::LIST_PADDING + 2.
}

impl AppShell {
    /// What the window knows about a tab that the model of the tabs does not hold.
    pub(crate) fn tab_menu_facts(&self, tab_id: &str, cx: &App) -> TabMenuFacts {
        let editable_host = self
            .tabs
            .tab(tab_id)
            .and_then(|tab| tab.profile.as_ref())
            .and_then(|profile| {
                editable_managed_host_for_profile(
                    profile,
                    &self.catalog.ssh.hosts,
                    &self.catalog.profiles,
                )
            })
            .is_some();
        // `desktopHandle(id)`: a desktop is registered while it takes input.
        let desktop = match self.session_views.get(tab_id).map(|held| &held.view) {
            Some(SessionView::Desktop(view)) => view.read(cx).takes_input(),
            _ => false,
        };
        let multi_exec = self
            .multi_exec
            .read(cx)
            .state()
            .selected_ids
            .iter()
            .any(|selected| selected == tab_id);
        TabMenuFacts {
            split_inherits_session: self.prefs.split_inherits_session,
            editable_host,
            desktop,
            multi_exec,
            can_send_text_file: self.can_send_text_file(tab_id),
            can_send_special_key: self.can_send_special_key(tab_id),
            can_save_workspace: self.can_save_split(cx),
            // The model draws the row only for a tab whose terminal can be ended
            // (`canEndTabTerminal`).
            can_end_terminal: true,
        }
    }

    /// `TabContextMenu`: the menu of a tab.
    pub fn tab_menu(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let look = MenuLook {
            theme: *cx.theme(),
            overrides: self.keybinding_overrides(),
            short: menu::short_window(window),
        };
        let facts = self.tab_menu_facts(tab_id, cx);
        let rows = tab_menu(&self.tabs, tab_id, &facts);
        let room = muxus_ui::zoom::unzoom(window.viewport_size().height) - WINDOW_MARGIN;
        let fits = rows_height(&rows, &look) <= room;
        let rows = self.tab_menu_rows(tab_id, "tab-menu", rows, &look, cx);
        let paper = menu::paper(&look.theme);
        if fits {
            return paper.children(rows);
        }
        // A menu taller than its window scrolls in it.
        paper.max_h(px(room)).child(
            div()
                .id("tab-menu-rows")
                .flex()
                .flex_col()
                .min_h_0()
                .overflow_y_scroll()
                .children(rows),
        )
    }

    /// The rows of the menu, or of one of its submenus. `path` tells the rows of one list
    /// from those of another.
    fn tab_menu_rows(
        &mut self,
        tab_id: &str,
        path: &str,
        rows: Vec<TabMenuRow>,
        look: &MenuLook,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut drawn = Vec::with_capacity(rows.len());
        for (index, row) in rows.into_iter().enumerate() {
            let key = format!("{path}-{index}");
            match row {
                TabMenuRow::Item(item) => {
                    drawn.push(
                        self.tab_menu_item(tab_id, key, item, look, cx)
                            .into_any_element(),
                    );
                }
                TabMenuRow::Divider => drawn.push(menu_divider(&look.theme).into_any_element()),
                TabMenuRow::Flags { color } => {
                    drawn.push(
                        self.tab_flags(tab_id, color.as_deref(), look, cx)
                            .into_any_element(),
                    );
                }
                TabMenuRow::Submenu { menu, label, rows } => {
                    let rows = self.tab_menu_rows(tab_id, &key, rows, look, cx);
                    drawn.push(
                        Submenu::new(ElementId::Name(key.into()), label)
                            .icon(menu.icon())
                            .children(rows)
                            .into_any_element(),
                    );
                }
                // The list of keys is the terminal's own, the same in its own menu.
                TabMenuRow::SpecialKeys => {
                    if let Some(keys) = self.special_key_menu(tab_id, cx) {
                        drawn.push(keys.into_any_element());
                    }
                }
            }
        }
        drawn
    }

    /// `SplitMenuItems`: the rows that split a terminal from its own menu, and the line
    /// that ends them.
    pub(crate) fn split_menu_items(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(tab) = self.tabs.tab(tab_id) else {
            return Vec::new();
        };
        let items = split_menu_items(&self.tabs, tab, self.prefs.split_inherits_session);
        let look = MenuLook {
            theme: *cx.theme(),
            overrides: self.keybinding_overrides(),
            // These rows take their height from the menu they are in.
            short: false,
        };
        let mut rows: Vec<AnyElement> = items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                self.tab_menu_item(tab_id, format!("split-pane-{index}"), item, &look, cx)
                    .into_any_element()
            })
            .collect();
        rows.push(menu_divider(&look.theme).into_any_element());
        rows
    }

    /// One row that can be chosen.
    fn tab_menu_item(
        &mut self,
        tab_id: &str,
        key: String,
        item: TabMenuItem,
        look: &MenuLook,
        cx: &mut Context<Self>,
    ) -> MenuItem {
        let p = look.theme.palette;
        let mut row = MenuItem::new(ElementId::Name(key.into()), item.label);
        row = if item.tilted_icon {
            // `transform: rotate(45deg)`: the pin of a pinned tab.
            row.leading(
                icon(item.icon, menu::ICON_SIZE, p.action.active)
                    .with_transformation(Transformation::rotate(radians(FRAC_PI_4))),
            )
        } else if item.warning_icon {
            row.icon(item.icon).icon_color(p.warning.main)
        } else {
            row.icon(item.icon)
        };
        if let Some(detail) = item.detail {
            row = row.secondary(detail);
        }
        if let Some(count) = item.count {
            row = row.trailing(
                label(count.to_string())
                    .variant(look.theme.typography.caption)
                    .color(p.text.secondary)
                    .no_truncate(),
            );
        }
        if item.destructive {
            row = row.destructive();
        }
        let (id, action) = (tab_id.to_owned(), item.action);
        row.chord(
            item.chord
                .and_then(|command| chord_label(command, &look.overrides)),
        )
        .disabled(item.disabled)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.run_tab_menu_action(&id, action.clone(), window, cx);
        }))
    }

    /// `TabFlags`: the color flags of a tab in one row, and the choice that takes the flag off.
    fn tab_flags(
        &mut self,
        tab_id: &str,
        current: Option<&str>,
        look: &MenuLook,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = look.theme.palette;
        let height = if look.short {
            menu::ITEM_MIN_HEIGHT_SHORT
        } else {
            menu::ITEM_MIN_HEIGHT
        };
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .pl(px(10.))
            .pr(px(6.))
            .child(div().flex().flex_none().mr(px(6.)).child(icon(
                "FlagOutlined",
                FLAG_ICON,
                p.text.secondary,
            )));
        let choices = FLAGS
            .iter()
            .map(|(name, color)| (flag_hint(name), Some(*color)))
            .chain([(REMOVE_FLAG.to_owned(), None)]);
        for (index, (hint, color)) in choices.enumerate() {
            let mark = match color.and_then(|color| Some((color, try_hex(color)?))) {
                Some((color, fill)) => {
                    let mut dot = div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(FLAG_DOT))
                        .rounded_full()
                        .bg(fill)
                        .border_1()
                        .border_color(p.divider);
                    if current == Some(color) {
                        let ink = if contrast_ratio(fill, p.common_black) >= FLAG_CONTRAST {
                            p.common_black
                        } else {
                            p.common_white
                        };
                        dot = dot.child(icon("Check", FLAG_CHECK, ink));
                    }
                    dot.into_any_element()
                }
                None => icon("BlockOutlined", FLAG_ICON, p.text.secondary).into_any_element(),
            };
            let anchor = AnchorBounds::default();
            let (id, next) = (tab_id.to_owned(), flag_choice(current, color));
            let (hover, under_keys, ring) = (p.action.hover, p.action.selected, p.primary.main);
            // Each flag is an item of the menu (`MenuItem`, `role="menuitemradio"`): Up and
            // Down take the row as one stop, Left and Right go round it, Enter and Space
            // choose, and the flag under the keyboard wears a ring inside its box
            // (`outline: 2px solid`, `outlineOffset: -2px`).
            row = row.child(
                MenuChoice::new(("tab-flag", index))
                    .in_row(FLAG_ROW)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let action = TabMenuAction::SetColor(next.clone());
                        this.run_tab_menu_action(&id, action, window, cx);
                    }))
                    .content(move |cell, focused| {
                        let cell = cell
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w(px(FLAG_CELL))
                            .h(px(height))
                            .items_center()
                            .justify_center()
                            .rounded(px(menu::ITEM_RADIUS))
                            .hover(move |cell| cell.bg(hover))
                            .child(bounds_probe(&anchor))
                            .child(mark)
                            .tooltip(Tooltip::anchored(hint, anchor, Placement::Bottom));
                        if !focused {
                            return cell;
                        }
                        cell.bg(under_keys).child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(menu::ITEM_RADIUS))
                                .border_2()
                                .border_color(ring),
                        )
                    }),
            );
        }
        row
    }

    /// What choosing a row of a tab's menu does (`run` of `TabContextMenu`): the menu closes,
    /// then the action is carried out for the tab the menu was opened on.
    pub(crate) fn run_tab_menu_action(
        &mut self,
        tab_id: &str,
        action: TabMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use TabMenuAction as Do;
        self.menu = None;
        cx.notify();
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        match action {
            Do::Reconnect(mode) => self.tabs.reconnect(&[tab_id], mode),
            Do::Rename => return self.open_rename_tab(tab_id, window, cx),
            Do::Duplicate => {
                // A terminal a server keeps is duplicated by that server: a new terminal in
                // its session (`rexSiblingProfile`).
                self.duplicate_tab_here(tab_id, cx);
            }
            Do::SetPinned(pinned) => {
                self.tabs.set_pinned(tab_id, pinned);
            }
            Do::SetColor(color) => {
                self.tabs.update(
                    tab_id,
                    TabPatch {
                        color: Some(color),
                        ..TabPatch::default()
                    },
                );
            }
            Do::PlaceBeside(direction) => self.place_beside_focus(tab_id, direction),
            Do::Split(direction) => self.split_beside_here(Some(tab_id), direction, cx),
            Do::AddPane(direction) => choose_pane(&mut self.tabs, Some(tab_id), direction),
            // The new pane takes the keyboard, so nothing hands it back to the terminal.
            Do::SplitPane(direction) => {
                self.split_tab_pane_here(tab_id, direction, cx);
            }
            Do::ShowAlone => self.tabs.show_alone(&[tab_id]),
            Do::HidePane => {
                self.tabs.hide_panes(&[tab_id]);
            }
            Do::SaveSplit => return self.ask_save_split(tab_id, window, cx),
            Do::MoveToNewPane(direction) => {
                self.tabs.move_tab_to_new_pane(tab_id, direction);
            }
            Do::MoveToView(view) => {
                self.tabs.move_tab_to_view(tab_id, &view, None);
            }
            Do::MoveToNewView(side) => {
                let place = TabViewPlace::Beside { side, beside: None };
                self.tabs.move_tab_to_new_view(tab_id, &place);
            }
            Do::MoveToNewWindow => return self.open_tab_in_new_window(&tab, true, cx),
            Do::OpenInNewWindow => return self.open_tab_in_new_window(&tab, false, cx),
            // The browser follows the tab in focus, so its tab comes to the front first.
            Do::OpenFileBrowser => self.show_file_browser(tab_id, cx),
            Do::CancelLoginSequence => {
                self.send_to_session(
                    tab_id,
                    LinkInput::message(TerminalClientMessage::CancelLoginSequence),
                    cx,
                );
                return;
            }
            Do::SendCtrlAltDel => {
                let desktop = match self.session_views.get(tab_id).map(|held| &held.view) {
                    Some(SessionView::Desktop(view)) => Some(view.clone()),
                    _ => None,
                };
                if let Some(view) = desktop {
                    view.update(cx, |view, cx| view.send_ctrl_alt_del(window, cx));
                }
                return;
            }
            Do::EditHost => {
                let host = tab.profile.as_ref().and_then(|profile| {
                    editable_managed_host_for_profile(
                        profile,
                        &self.catalog.ssh.hosts,
                        &self.catalog.profiles,
                    )
                });
                if let Some(host) = host {
                    self.open_host_editor(HostEditorTarget::Edit(host), window, cx);
                }
                return;
            }
            Do::ForceReconnect => return self.request_force_reconnect(tab_id, window, cx),
            Do::ToggleMultiExec => {
                self.multi_exec.update(cx, |multi, cx| {
                    multi.update(cx, |state| state.toggle_target(tab_id))
                });
                return;
            }
            Do::SendTextFile => {
                self.request_send_text_file(tab_id, window, cx);
                return;
            }
            Do::SetLogging(on) => {
                self.set_logging(tab_id, LoggingChange::Enabled(on), cx);
                return;
            }
            Do::LogToFile => return self.request_log_session_to_file(tab_id, cx),
            Do::StopLoggingToFile => {
                self.set_logging(tab_id, LoggingChange::StopFile, cx);
                return;
            }
            Do::SaveOutputAsText => {
                self.save_terminal_output(tab_id, false, cx);
                return;
            }
            // `closeRexSessionTabs`: the session keeps running on its server, so nothing is asked
            // but what becomes of files that are not saved.
            Do::DetachSessionTabs => {
                let ids: Vec<String> = kept_session_tabs(&self.tabs.tabs, &tab)
                    .into_iter()
                    .map(|member| member.id.clone())
                    .collect();
                return self.after_unsaved_files(ids.clone(), window, cx, move |this, _, cx| {
                    this.close_tabs_now(&ids, cx)
                });
            }
            Do::CloseTabs(ids) => return self.request_close_tabs(ids, window, cx),
            // `closeKeptTab(tab, memberName(tab, allTabs), 'end')`.
            Do::EndTerminal => return self.end_tab_terminal(tab_id, window, cx),
        }
        self.tabs_changed(cx);
    }
}
