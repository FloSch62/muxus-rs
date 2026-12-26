//! What the editors of hosts saved in app data share: the name a new host is filled in from,
//! and its folder, colour and icon (`host-editor/ProfileMetadataFields.tsx`).

use std::rc::Rc;

use muxus_core::api::SavedHostKind;
use muxus_ui::gpui_kit::base::input::InputState;
use muxus_ui::gpui_kit::{AnyElement, Context, Entity, Window};
use muxus_ui::theme::ActiveTheme;

use super::HostEditor;
use super::form;
use super::icon_picker::{host_icon_picker, kind_icon};
use crate::features::host_editor::widgets::visuals::host_color_picker;

/// The draft whose folder, colour and icon are shown.
#[derive(Clone, Copy)]
pub(super) enum ProfileDraft {
    Native,
    Desktop,
    Management,
    Web,
}

impl ProfileDraft {
    /// The keys of the folder field, the colour swatches and the icon picker.
    const fn keys(self) -> [&'static str; 3] {
        match self {
            Self::Native => ["native-group", "native-color", "native-icon"],
            Self::Desktop => ["desktop-group", "desktop-color", "desktop-icon"],
            Self::Management => ["mgmt-group", "mgmt-color", "mgmt-icon"],
            Self::Web => ["web-group", "web-color", "web-icon"],
        }
    }

    fn group(self, editor: &mut HostEditor) -> &mut String {
        match self {
            Self::Native => &mut editor.native.group,
            Self::Desktop => &mut editor.desktop.group,
            Self::Management => &mut editor.management.group,
            Self::Web => &mut editor.web.group,
        }
    }

    fn color(self, editor: &mut HostEditor) -> &mut Option<String> {
        match self {
            Self::Native => &mut editor.native.color,
            Self::Desktop => &mut editor.desktop.color,
            Self::Management => &mut editor.management.color,
            Self::Web => &mut editor.web.color,
        }
    }

    fn icon(self, editor: &mut HostEditor) -> &mut Option<String> {
        match self {
            Self::Native => &mut editor.native.icon,
            Self::Desktop => &mut editor.desktop.icon,
            Self::Management => &mut editor.management.icon,
            Self::Web => &mut editor.web.icon,
        }
    }
}

impl HostEditor {
    /// A new host is filled in from the top (`autoFocus={isNew}`): its name takes the focus
    /// when the General section of its kind comes up.
    pub(super) fn focus_new_name(
        &mut self,
        name: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::mem::take(&mut self.focus_name) {
            name.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    /// `ProfileMetadataFields`: the folder, the colour and the icon, in that order.
    pub(super) fn profile_metadata_fields(
        &mut self,
        which: ProfileDraft,
        kind: SavedHostKind,
        example: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [AnyElement; 3] {
        let theme = *cx.theme();
        let [group_key, color_key, icon_key] = which.keys();
        let known = self.data.known_folders();
        let group = which.group(self).clone();
        let folder = form::folder_field(
            self,
            group_key,
            "Folder",
            &group,
            known,
            Some(format!("Optional — use / to nest, e.g. {example}.")),
            None,
            false,
            window,
            cx,
            move |this, group, cx| {
                *which.group(this) = group;
                this.changed(cx);
            },
        );
        let (color, icon) = (which.color(self).clone(), which.icon(self).clone());
        let entity = cx.entity().downgrade();
        let swatches = host_color_picker(
            &theme,
            color_key,
            "Color",
            color.as_deref(),
            false,
            30.,
            Rc::new(move |color, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    *which.color(this) = color;
                    this.changed(cx);
                });
            }),
        );
        let picker = host_icon_picker(
            self,
            icon_key,
            "Icon",
            icon.as_deref(),
            kind_icon(kind),
            color.as_deref(),
            false,
            window,
            cx,
            move |this, icon, cx| {
                *which.icon(this) = icon;
                this.changed(cx);
            },
        );
        [folder, swatches, picker]
    }
}
