//! Web page sections (`WebHostEditorContent.tsx`): the address, folder, color and icon,
//! whether the page opens in a browser, and the SSH gateways whose SOCKS5 proxy carries it.

use muxus_core::api::SavedHostKind;
use muxus_ui::gpui_kit::{
    AnyElement, Context, Focusable, IntoElement, ParentElement, Styled, Window, div,
};
use muxus_ui::theme::ActiveTheme;
use muxus_ui::widgets::form_control::{FormControl, FormControlLabel};
use muxus_ui::widgets::form_field::FormField;
use muxus_ui::widgets::typography::{body2, caption, para};

use super::HostEditor;
use super::form;
use super::profile_fields::ProfileDraft;
use super::ssh::stack;
use crate::features::host_editor::logic::web_draft::{normalize_web_url, open_in_browser_help};
use crate::features::host_editor::widgets::section::intro;

const ADDRESS: &str = "web-url";

impl HostEditor {
    /// A switch with its name and a caption below it.
    fn web_switch(
        &self,
        id: &'static str,
        checked: bool,
        title: &'static str,
        help: String,
        flip: fn(&mut HostEditor),
        cx: &mut Context<Self>,
    ) -> FormControlLabel {
        let p = cx.theme().palette;
        let entity = cx.entity().downgrade();
        FormControlLabel::new(id, FormControl::Switch(checked), "")
            .label_element(
                div()
                    .flex()
                    .flex_col()
                    // A stack lays the caption out as a block: its lines keep the
                    // caption's own height.
                    .child(para(title, body2(), p.text.primary))
                    .child(para(help, caption(), p.text.secondary)),
            )
            .flush()
            .on_click(move |_, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    flip(this);
                    this.changed(cx);
                });
            })
    }

    pub(super) fn web_general(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = form::text_input(
            self,
            "web-name",
            window,
            cx,
            self.web.name.clone(),
            |this, v, cx| {
                this.web.name = v;
                this.changed(cx);
                None
            },
        );
        self.focus_new_name(&name, window, cx);
        let address = form::text_input(
            self,
            ADDRESS,
            window,
            cx,
            self.web.url.clone(),
            |this, v, cx| {
                this.web.url = v;
                this.changed(cx);
                None
            },
        );
        // `onBlur`: an address without a scheme gets http:// once the field is left.
        let normalized = normalize_web_url(&self.web.url);
        if normalized != self.web.url && !address.focus_handle(cx).is_focused(window) {
            self.web.url = normalized.clone();
            self.inputs.set(ADDRESS, &normalized, window, cx);
        }
        let helper = match &self.web.ssh_gateway {
            Some(gateway) => format!(
                "Opened through {}: names and addresses resolve on its side.",
                gateway.target
            ),
            None => "http:// is added when no scheme is given.".to_owned(),
        };
        let mut col = stack(2.)
            .child(
                FormField::input("web-name-field", &name)
                    .label("Name")
                    .required(true)
                    .placeholder("Grafana")
                    .helper("How this page appears in the host list"),
            )
            .child(
                FormField::input("web-url-field", &address)
                    .label("Address")
                    .required(true)
                    .placeholder("https://grafana.internal:3000")
                    .helper(helper),
            );
        col = col.children(self.profile_metadata_fields(
            ProfileDraft::Web,
            SavedHostKind::Web,
            "Monitoring/EU",
            window,
            cx,
        ));
        let caption = open_in_browser_help(&self.web, self.web_browsers.as_ref());
        col.child(self.web_switch(
            "web-open-in-browser",
            self.web.open_in_browser,
            "Open in the browser instead of a tab",
            caption,
            |this| this.web.open_in_browser = !this.web.open_in_browser,
            cx,
        ))
        .into_any_element()
    }

    pub(super) fn web_route(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = *cx.theme();
        let mut col = stack(2.)
            .child(intro(
                &theme,
                "SSH gateway (SOCKS5)",
                "Open the page through an SSH host, like ssh -D: Muxus starts a SOCKS5 proxy on the gateway and the page uses it for every request, name lookups included. Internal names, HTTPS and links to other internal hosts work as they would on the gateway.",
            ))
            .child(self.gateway_route_field(
                "web-gateway",
                "SSH gateway",
                super::gateway_route::GatewayRoute {
                    get: |this| {
                        (
                            this.web.ssh_gateway.clone(),
                            this.web.ssh_gateway_fallbacks.clone(),
                        )
                    },
                    set: |this, gateway, fallbacks| {
                        this.web.ssh_gateway = gateway;
                        this.web.ssh_gateway_fallbacks = fallbacks;
                    },
                },
                window,
                cx,
            ));
        if self.web.ssh_gateway.is_some() {
            col = col.child(self.web_switch(
                "web-direct-first",
                self.web.direct_first,
                "Try a direct connection first",
                "Use the gateways only when the address does not answer from this computer. Leave this off when the same address could be another device on the network you are on.".to_owned(),
                |this| this.web.direct_first = !this.web.direct_first,
                cx,
            ));
        }
        col.into_any_element()
    }
}
