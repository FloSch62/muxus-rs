//! Every shared widget, for screenshot review, in the window theme `MUXUS_THEME` names
//! (`light`, `dark`, `cloud`, `linen`, `latte`, `fjord`, `dracula`, `nord`):
//! `hack/shot.sh --env MUXUS_THEME=fjord out.png -- target/debug/examples/ui_scenes gallery`.

use gpui_kit::base::input::InputState;
use gpui_kit::*;
use muxus_ui::host_icon::{HOST_ICONS, host_icon};
use muxus_ui::host_name::host_name;
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::tab_style::{TabStripMode, tab_surface};
use muxus_ui::theme::{ActiveTheme, Status, TAB_FLAGS, sheet};
use muxus_ui::widgets::autocomplete::{Autocomplete, AutocompleteOption};
use muxus_ui::widgets::display::{badge, divider, linear_progress};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::menu::{self, MenuItem, chord_hint, menu_divider};
use muxus_ui::widgets::tabs::tabs_row;
use muxus_ui::widgets::{
    Alert, Button, ButtonColor, Checkbox, Chip, IconButton, Select, Submenu, Switch, Tab,
    TextField, UsageLevel, WorkingRing, pane_notice, usage_meter,
};

struct Gallery {
    search: Entity<InputState>,
    name: Entity<InputState>,
    hosts: Entity<InputState>,
    picked: Vec<SharedString>,
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let section = |title: &'static str| {
            div().mt(px(16.)).mb(px(8.)).child(
                label(title)
                    .size(theme.typography.overline.size)
                    .weight(600.)
                    .line_height(20.)
                    .color(p.text.secondary),
            )
        };
        let row = || div().flex().items_center().gap(px(12.));
        div()
            .size_full()
            .flex()
            .gap(px(32.))
            .p(px(24.))
            .bg(p.background_default)
            .text_color(p.text.primary)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(520.))
                    .child(section("BUTTONS"))
                    .child(
                        row()
                            .child(Button::new("text", "Text"))
                            .child(Button::new("outlined", "Outlined").outlined())
                            .child(Button::new("contained", "Contained").contained())
                            .child(Button::new("icon", "Add host").outlined().start_icon("Add"))
                            .child(Button::new("disabled", "Disabled").contained().disabled(true)),
                    )
                    .child(
                        row()
                            .mt(px(8.))
                            .child(Button::new("medium", "Medium").contained().medium())
                            .child(Button::new("error", "Delete").color(ButtonColor::Error))
                            .child(Button::new("inherit", "Workspace 1").color(ButtonColor::Inherit).start_icon("WorkspacesOutlined")),
                    )
                    .child(section("ICON BUTTONS"))
                    .child(
                        row()
                            .child(IconButton::new("i1", "Menu"))
                            .child(IconButton::new("i2", "SettingsOutlined").tooltip("Settings"))
                            .child(IconButton::new("i3", "SwapHorizOutlined").badge(badge(3, p.success.main, p.success.contrast_text, 5., muxus_ui::icon::SMALL)))
                            .child(IconButton::new("i4", "CenterFocusStrongOutlined").color(ButtonColor::Primary))
                            .child(IconButton::new("i5", "Add").medium())
                            .child(IconButton::new("i6", "Close").disabled(true)),
                    )
                    .child(section("TEXT FIELDS"))
                    .child(TextField::new("search", &self.search).start_icon("Search").full_width())
                    .child(div().mt(px(12.)).child(TextField::new("name", &self.name).full_width()))
                    .child(div().mt(px(12.)).child(Select::new("scale", "100% (default)").full_width()))
                    .child(div().mt(px(12.)).child({
                        // `Autocomplete multiple`: picked hosts as chips in the field.
                        let options = ["web-01", "web-02", "db-01", "edge-router", "lab-host"]
                            .into_iter()
                            .filter(|name| !self.picked.iter().any(|picked| picked == name))
                            .map(AutocompleteOption::new)
                            .collect();
                        let remove = cx.entity().downgrade();
                        let pick = cx.entity().downgrade();
                        let clear = cx.entity().downgrade();
                        Autocomplete::new(
                            "hosts",
                            &self.hosts,
                            FormField::input("hosts-field", &self.hosts)
                                .label(format!("Run on ({} of 5 SSH hosts)", self.picked.len()))
                                .placeholder("Pick hosts"),
                            options,
                        )
                        .multiple(self.picked.clone(), move |index, _, cx| {
                            let _ = remove.update(cx, |this, cx| {
                                this.picked.remove(index);
                                cx.notify();
                            });
                        })
                        .on_pick(move |option, _, cx| {
                            let label = option.label.clone();
                            let _ = pick.update(cx, |this, cx| {
                                this.picked.push(label);
                                cx.notify();
                            });
                        })
                        .on_clear(move |_, cx| {
                            let _ = clear.update(cx, |this, cx| {
                                this.picked.clear();
                                cx.notify();
                            });
                        })
                    }))
                    .child(section("SELECTION"))
                    .child(
                        row()
                            .child(Checkbox::new("c1", true))
                            .child(Checkbox::new("c2", false))
                            .child(Checkbox::new("c3", false).indeterminate(true))
                            .child(Checkbox::new("c4", true).small())
                            .child(Checkbox::radio("r1", true))
                            .child(Checkbox::radio("r2", false))
                            .child(Switch::new("s1", true))
                            .child(Switch::new("s2", false))
                            .child(Switch::new("s3", true).small())
                            .child(Switch::new("s4", false).small()),
                    )
                    .child(section("CHIPS AND PROGRESS"))
                    .child(
                        row()
                            .child(Chip::new("Connected"))
                            .child(Chip::new("Outlined").outlined())
                            .child(Chip::new("Primary").color(p.primary.main))
                            .child(Chip::new("Error").outlined().color(p.error.main)),
                    )
                    .child(div().mt(px(12.)).w(px(300.)).child(linear_progress(&theme, 0.62))),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(520.))
                    .child(section("TABS"))
                    .child(
                        tabs_row(&theme)
                            .child(Tab::new("t1", "General", true))
                            .child(Tab::new("t2", "Connection route", false))
                            .child(Tab::new("t3", "Forwarding", false)),
                    )
                    .child(divider(&theme))
                    .child(section("MENU"))
                    .child(
                        menu::paper(&theme)
                            .w(px(280.))
                            .child(MenuItem::new("m1", "Light").icon("LightModeOutlined").selected(true))
                            .child(MenuItem::new("m2", "Find").icon("SearchOutlined").trailing(chord_hint("Ctrl+Shift+F", &theme)))
                            .child(MenuItem::new("m3", "Zoom pane").icon("OpenInFullOutlined").disabled(true))
                            .child(
                                Submenu::new("m5", "Move to workspace")
                                    .icon("WorkspacesOutlined")
                                    .child(MenuItem::new("m5a", "Workspace 1"))
                                    .child(MenuItem::new("m5b", "Workspace 2")),
                            )
                            .child(menu_divider(&theme))
                            .child(MenuItem::new("m4", "Delete host").icon("DeleteOutlined").destructive()),
                    )
                    .child(section("ALERTS"))
                    .child(Alert::new(Status::Info, "The host editor is not available yet."))
                    .child(div().mt(px(8.)).child(Alert::new(Status::Success, "Copied \"ssh web-01\"").filled()))
                    .child(div().mt(px(8.)).child(Alert::new(Status::Error, "Connection refused").filled()))
                    .child(section("TYPE"))
                    .child(
                        paragraph("Open a shell, connect over SSH, Telnet or serial, open a remote desktop, or manage a device over gNMI or NETCONF.")
                            .size(theme.typography.body2.size)
                            .line_height(theme.typography.body2.line_height)
                            .color(p.text.secondary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(section("HOST NAMES"))
                    .children([230., 170., 100.].map(|width| {
                        div().w(px(width)).mb(px(4.)).child(
                            host_name("customer-east-prod-web-01")
                                .variant(theme.typography.body2)
                                .color(p.text.primary),
                        )
                    }))
                    .child(section("AT WORK AND IN USE"))
                    .child(
                        row()
                            .child(WorkingRing::new(16., p.primary.main))
                            .child(WorkingRing::new(16., p.primary.main).progress(Some(62.)))
                            .child(usage_meter(&theme, 0.35, UsageLevel::Normal))
                            .child(usage_meter(&theme, 0.85, UsageLevel::Warning))
                            .child(usage_meter(&theme, 0.97, UsageLevel::Critical)),
                    )
                    .child(section("HOST ICONS"))
                    .child(
                        div().flex().flex_wrap().gap(px(10.)).children(
                            HOST_ICONS
                                .iter()
                                .step_by(4)
                                .map(|entry| host_icon(Some(entry.id), "DnsOutlined", 20., p.text.secondary)),
                        ),
                    )
                    .child(section("TAB TINTS"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .p(px(4.))
                            .bg(p.sidebar)
                            .children(TAB_FLAGS.iter().take(6).enumerate().map(|(index, (name, color))| {
                                let active = index == 1;
                                let tab = tab_surface(
                                    &theme,
                                    active,
                                    Some(muxus_ui::color::hex(color)),
                                    TabStripMode::Flat,
                                    None,
                                );
                                div()
                                    .px(px(10.))
                                    .h(px(28.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(tab.radius.unwrap_or(0.)))
                                    .bg(tab.bg)
                                    .child(
                                        label(*name)
                                            .size(12.5)
                                            .weight(if active { 600. } else { 500. })
                                            .color(tab.ink.unwrap_or(p.text.primary)),
                                    )
                            })),
                    )
                    .child(section("A SHEET ON THE CANVAS"))
                    .child(
                        div().p(px(sheet::GAP)).bg(p.sidebar).child(
                            div()
                                .h(px(150.))
                                .bg(p.sidebar_sheet)
                                .border_1()
                                .border_color(p.sidebar_edge)
                                .rounded(px(sheet::RADIUS))
                                .child(pane_notice(
                                    &theme,
                                    "Nothing is open here.",
                                    Some(
                                        Button::new("notice-action", "Open a terminal")
                                            .outlined()
                                            .into_any_element(),
                                    ),
                                )),
                        ),
                    ),
            )
    }
}

pub fn main() {
    gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init_with_theme(muxus_ui::theme_from_env(), cx);
            let opening = gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                window.toggle_fullscreen();
                let search =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Search or user@host ⏎"));
                let name =
                    cx.new(|cx| InputState::new(window, cx).default_value("web-01.prod.internal"));
                let hosts = cx.new(|cx| InputState::new(window, cx));
                let picked = ["web-01", "db-01", "edge-router", "lab-host"]
                    .into_iter()
                    .map(SharedString::from)
                    .collect();
                cx.new(|_| Gallery {
                    search,
                    name,
                    hosts,
                    picked,
                })
            });
            muxus_ui::widgets::window_frame::open_or_quit(opening, cx);
        });
}
