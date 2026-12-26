//! `components/ShortcutEditor.tsx` and `components/ShortcutsDialog.tsx`: every
//! keyboard command with its chords, searchable, rebindable by recording a new chord,
//! plus the mouse gestures and file editor keys no keymap entry can express.
//!
//! The editor shows in two places. Any window can mount the sheet: create it with
//! [`ShortcutsDialog::new`], render the entity as an overlay, and drop it on
//! [`ShortcutsEvent::Close`]. Settings → Keyboard holds the same editor in place
//! ([`ShortcutsDialog::inline`], drawn by [`ShortcutsDialog::settings_parts`]).
//! While it records a chord, [`chord_capture_active`] is true, and the window's own
//! shortcut dispatcher must stand down (`setChordCaptureActive`) so the chord being
//! captured cannot fire the command it replaces.

use std::collections::HashMap;

use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::base::input::{InputEvent, InputState};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, Global,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, ScrollHandle,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px, relative,
};
use muxus_ui::icon::icon;
use muxus_ui::label::label;
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::{Alert, Button, ButtonColor, IconButton, Tooltip};

use muxus_store::prefs::state::TerminalFileLinkActivation;

use super::super::prefs_model::SettingsPrefs;
use super::super::search::{SHORTCUT_EDITOR_TITLE, SHORTCUT_GESTURES_TITLE};
use super::appearance::keybinding_overrides;
use super::fields::field;
use super::input::link_activation_for_platform;
use super::kit::{BODY2, CAPTION, group, row, secondary_text, snap};
use crate::keymap::bindings::{
    chords_are_default, command_chords, commands_sharing_chords, is_command_customized,
};
use crate::keymap::chords::{
    IS_MAC, chord_from_event, chord_signature, chord_to_string, format_chord_string,
    is_bindable_chord, is_modifier_code, parse_chord,
};
use crate::keymap::command_buttons::{
    command_button_commands, command_button_id, command_button_shortcut_conflict,
    conflicting_ids_with_buttons,
};
use crate::keymap::commands::{COMMAND_CATEGORIES, KeyCommand, key_commands};
use crate::keymap::keystroke::chord_event;

pub enum ShortcutsEvent {
    Close,
}

/// A chord being recorded for a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    pub command_id: String,
    /// Replaces this chord when set, otherwise the chord is added.
    pub index: Option<usize>,
}

#[derive(Default)]
struct ChordCapture(bool);

impl Global for ChordCapture {}

/// True while a shortcuts editor records a chord (`setChordCaptureActive`).
pub fn chord_capture_active(cx: &App) -> bool {
    cx.try_global::<ChordCapture>()
        .is_some_and(|capture| capture.0)
}

/// Make the window's dispatcher stand down while a chord is recorded (`setChordCaptureActive`).
pub fn set_chord_capture(active: bool, cx: &mut App) {
    cx.set_global(ChordCapture(active));
}

/// How to change a shortcut, told above the list in the sheet and in Settings.
pub const SHORTCUTS_DESCRIPTION: &str = "Every shortcut, by what it acts on. Click a shortcut to record another, + adds a second one, and the arrow restores the default.";

/// The click that opens a terminal path (`PATH_CLICK`).
fn path_click(activation: TerminalFileLinkActivation, is_mac: bool) -> &'static str {
    match activation {
        TerminalFileLinkActivation::Alt if is_mac => "\u{2325} Click",
        TerminalFileLinkActivation::Alt => "Alt+Click",
        TerminalFileLinkActivation::Ctrl => "Ctrl+Click",
        TerminalFileLinkActivation::Meta => "\u{2318} Click",
        TerminalFileLinkActivation::Direct => "Click",
    }
}

/// Interactions worth documenting that no keymap entry can express, as the present
/// settings make them work (`shortcutGestures`).
pub fn shortcut_gestures(
    terminal_file_link_activation: TerminalFileLinkActivation,
    group_tabs: bool,
) -> Vec<(&'static str, String)> {
    shortcut_gestures_on(terminal_file_link_activation, group_tabs, IS_MAC)
}

fn shortcut_gestures_on(
    terminal_file_link_activation: TerminalFileLinkActivation,
    group_tabs: bool,
    is_mac: bool,
) -> Vec<(&'static str, String)> {
    let path_click = path_click(
        link_activation_for_platform(terminal_file_link_activation, is_mac),
        is_mac,
    );
    vec![
        (
            "Zoom the terminal with the mouse",
            format!("{}Scroll wheel", if is_mac { "\u{2303} " } else { "Ctrl+" }),
        ),
        (
            "Open a terminal path in the editor",
            format!("{path_click} the underlined path"),
        ),
        (
            "Resize a split / reset it to half",
            "Drag the divider \u{b7} double-click".into(),
        ),
        if group_tabs {
            (
                "Pane actions (split, show alone, hide)",
                "Right-click a tab".into(),
            )
        } else {
            (
                "Pane actions (split, maximize, close)",
                "Right-click the tab strip".into(),
            )
        },
        (
            "Rename a tab / close a tab",
            "Double-click it \u{b7} middle-click it".into(),
        ),
        (
            "New session to a host with one open",
            "Middle-click it".into(),
        ),
        (
            "Find the older / newer match",
            format!("Enter / {}", format_chord_string("Shift+Enter")),
        ),
    ]
}

/// The rows of a list that cannot be changed which a search finds, by the same words as
/// the commands: the list's title, a row's label and its keys.
pub fn matching_static(
    title: &str,
    rows: Vec<(&'static str, String)>,
    query: &str,
) -> Vec<(&'static str, String)> {
    let needle = muxus_core::js::js_trim(query).to_lowercase();
    rows.into_iter()
        .filter(|(label, keys)| {
            format!("{title} {label} {keys}")
                .to_lowercase()
                .contains(&needle)
        })
        .collect()
}

/// Monaco's own bindings, in the platform's notation.
pub fn editor_shortcuts() -> Vec<(&'static str, String)> {
    vec![
        (
            "Save file / all files",
            format!(
                "{} \u{b7} {}, S",
                format_chord_string("Mod+S"),
                format_chord_string("Mod+K")
            ),
        ),
        (
            "Find / replace",
            format!(
                "{} \u{b7} {}",
                format_chord_string("Mod+F"),
                format_chord_string(if IS_MAC { "Alt+Mod+F" } else { "Mod+H" })
            ),
        ),
        (
            "Command palette",
            format!("F1 \u{b7} {}", format_chord_string("Mod+Shift+P")),
        ),
        (
            "Go to line",
            format_chord_string(if IS_MAC { "Ctrl+G" } else { "Mod+G" }),
        ),
        ("Format document", format_chord_string("Shift+Alt+F")),
    ]
}

/// The commands a search matches, by category in catalog order; `buttons` (command buttons with
/// a shortcut) follow the app's commands in a section of their own.
pub fn matching_commands(
    query: &str,
    overrides: &crate::keymap::bindings::KeybindingOverrides,
    buttons: &[KeyCommand],
) -> Vec<(crate::keymap::commands::CommandCategory, Vec<KeyCommand>)> {
    let needle = muxus_core::js::js_trim(query).to_lowercase();
    let mut buckets: HashMap<crate::keymap::commands::CommandCategory, Vec<KeyCommand>> =
        HashMap::new();
    for command in key_commands().iter().chain(buttons) {
        if !needle.is_empty() {
            let mut haystack = vec![command.title.clone(), command.category.label().to_string()];
            haystack.extend(command.keywords.iter().cloned());
            haystack.extend(
                command_chords(command, overrides)
                    .iter()
                    .map(|chord| format_chord_string(chord)),
            );
            if !haystack.join(" ").to_lowercase().contains(&needle) {
                continue;
            }
        }
        buckets
            .entry(command.category)
            .or_default()
            .push(command.clone());
    }
    COMMAND_CATEGORIES
        .iter()
        .filter_map(|category| {
            buckets
                .remove(category)
                .map(|commands| (*category, commands))
        })
        .collect()
}

/// The chord list once `text` is recorded (`onKeyDown` of the recorder):
/// an existing equal chord is dropped, a replaced one is swapped in place.
pub fn chords_after_recording(current: &[String], text: &str, index: Option<usize>) -> Vec<String> {
    let signature = parse_chord(text).map(|chord| chord_signature(&chord));
    let kept: Vec<String> = current
        .iter()
        .enumerate()
        .filter(|(position, existing)| {
            if index == Some(*position) {
                return false;
            }
            parse_chord(existing).map(|chord| chord_signature(&chord)) != signature
        })
        .map(|(_, chord)| chord.clone())
        .collect();
    match index {
        None => {
            let mut chords = kept;
            chords.push(text.to_string());
            chords
        }
        Some(index) => {
            let at = index.min(kept.len());
            let mut chords = kept[..at].to_vec();
            chords.push(text.to_string());
            chords.extend_from_slice(&kept[at..]);
            chords
        }
    }
}

/// The keyboard shortcuts editor.
pub struct ShortcutsDialog {
    prefs: Entity<SettingsPrefs>,
    search: Entity<InputState>,
    query: String,
    recording: Option<Recording>,
    capture_error: Option<String>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    /// Shown in place in Settings → Keyboard: Esc cancels a recording and nothing else.
    inline: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ShortcutsEvent> for ShortcutsDialog {}

impl Focusable for ShortcutsDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ShortcutsDialog {
    /// The sheet over a window, its search field focused.
    pub fn new(prefs: Entity<SettingsPrefs>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self::create(prefs, "Search commands", false, window, cx);
        this.search.update(cx, |state, cx| state.focus(window, cx));
        this
    }

    /// The editor of Settings → Keyboard, drawn by [`Self::settings_parts`].
    pub fn inline(
        prefs: Entity<SettingsPrefs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(prefs, "Filter shortcuts", true, window, cx)
    }

    fn create(
        prefs: Entity<SettingsPrefs>,
        placeholder: &'static str,
        inline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, state, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query = state.read(cx).value().to_string();
                    cx.notify();
                }
            }),
            cx.observe(&prefs, |_, _, cx| cx.notify()),
        ];
        Self {
            prefs,
            search,
            query: String::new(),
            recording: None,
            capture_error: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            inline,
            _subscriptions: subscriptions,
        }
    }

    /// Whether a chord is being recorded right now.
    pub fn recording(&self) -> bool {
        self.recording.is_some()
    }

    fn overrides(&self, cx: &App) -> crate::keymap::bindings::KeybindingOverrides {
        keybinding_overrides(self.prefs.read(cx).prefs())
    }

    /// A button row edits the button's own shortcut; unbound is its default.
    fn set_button_shortcut(&self, command_id: &str, shortcut: Option<String>, cx: &mut App) {
        let Some(button_id) = command_button_id(command_id).map(str::to_owned) else {
            return;
        };
        self.prefs.update(cx, |model, cx| {
            model.update(cx, |prefs| {
                if let Some(button) = prefs
                    .command_buttons
                    .iter_mut()
                    .find(|button| button.id == button_id)
                {
                    button.shortcut = shortcut;
                }
            })
        });
    }

    fn apply_chords(&self, command: &KeyCommand, chords: Vec<String>, cx: &mut App) {
        let id = command.id.clone();
        let default = chords_are_default(command, &chords);
        self.prefs.update(cx, |model, cx| {
            model.update(cx, |prefs| {
                if default {
                    prefs.keybindings.shift_remove(&id);
                } else {
                    prefs.keybindings.insert(id, chords);
                }
            })
        });
    }

    fn start_recording(
        &mut self,
        command_id: &str,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.capture_error = None;
        self.recording = Some(Recording {
            command_id: command_id.to_string(),
            index,
        });
        set_chord_capture(true, cx);
        // Keys go to the dialog itself while it records, not to the search field.
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        set_chord_capture(false, cx);
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.capture_error = None;
        set_chord_capture(false, cx);
        cx.emit(ShortcutsEvent::Close);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(recording) = self.recording.clone() else {
            // The sheet closes on Esc; in Settings the key is the window's.
            if event.keystroke.key == "escape" && !self.inline {
                cx.stop_propagation();
                self.close(cx);
            }
            return;
        };
        cx.stop_propagation();
        let Some(chord_event) = chord_event(&event.keystroke) else {
            return;
        };
        if is_modifier_code(&chord_event.code) {
            return;
        }
        if chord_event.code == "Escape" {
            self.stop_recording(cx);
            return;
        }
        let chord = chord_from_event(&chord_event);
        if !is_bindable_chord(&chord) {
            self.capture_error = Some(
                "Add Ctrl, Alt, or Cmd \u{2014} Shift alone would swallow ordinary typing.".into(),
            );
            cx.notify();
            return;
        }
        if let Some(button_id) = command_button_id(&recording.command_id) {
            // A chord the shell owns, or one already in use, is refused.
            let text = chord_to_string(&chord);
            let prefs = self.prefs.read(cx).prefs();
            if let Some(conflict) = command_button_shortcut_conflict(
                &text,
                button_id,
                &keybinding_overrides(prefs),
                &prefs.command_buttons,
            ) {
                self.capture_error = Some(conflict);
                cx.notify();
                return;
            }
            self.set_button_shortcut(&recording.command_id, Some(text), cx);
            self.capture_error = None;
            self.stop_recording(cx);
            return;
        }
        let Some(command) = key_commands()
            .iter()
            .find(|command| command.id == recording.command_id)
        else {
            self.stop_recording(cx);
            return;
        };
        let overrides = self.overrides(cx);
        let current = command_chords(command, &overrides).to_vec();
        let chords = chords_after_recording(&current, &chord_to_string(&chord), recording.index);
        self.apply_chords(command, chords, cx);
        self.capture_error = None;
        self.stop_recording(cx);
    }

    /// What one render of the editor shows: the commands the query finds, grouped, and
    /// which of them share a chord.
    fn model(&self, cx: &App) -> EditorModel {
        let prefs = self.prefs.read(cx).prefs();
        let overrides = keybinding_overrides(prefs);
        let button_commands = command_button_commands(&prefs.command_buttons);
        let conflicts = conflicting_ids_with_buttons(&overrides, &prefs.command_buttons);
        let customized = key_commands()
            .iter()
            .any(|command| is_command_customized(command, &overrides));
        let sections = matching_commands(&self.query, &overrides, &button_commands);
        let gestures = matching_static(
            SHORTCUT_GESTURES_TITLE,
            shortcut_gestures(prefs.terminal_file_link_activation, prefs.group_tabs),
            &self.query,
        );
        let editor_shortcuts =
            matching_static(SHORTCUT_EDITOR_TITLE, editor_shortcuts(), &self.query);
        EditorModel {
            overrides,
            button_commands,
            conflicts,
            customized,
            sections,
            gestures,
            editor_shortcuts,
        }
    }

    /// What the editor says above the list: how to record while it records, or that
    /// commands share a shortcut.
    fn notice(&self, model: &EditorModel) -> Option<Alert> {
        if self.recording.is_some() {
            return Some(
                Alert::new(
                    Status::Info,
                    self.capture_error.clone().unwrap_or_else(|| {
                        "Press the key combination you want. Esc cancels.".into()
                    }),
                )
                .icon("KeyboardOutlined"),
            );
        }
        (!model.conflicts.is_empty()).then(|| {
            Alert::new(
                Status::Warning,
                "Some commands share a shortcut. Your own choice goes before a default.",
            )
        })
    }

    fn restore_defaults(&self, cx: &mut Context<Self>) -> Button {
        Button::new("shortcuts-restore", "Restore defaults")
            .color(ButtonColor::Inherit)
            .start_icon("ReplayOutlined")
            .on_click(cx.listener(|this, _, _, cx| {
                this.prefs.update(cx, |model, cx| {
                    model.update(cx, |prefs| prefs.keybindings.clear())
                });
            }))
    }

    /// `ChordControls`: the warning of a shared chord, the chords of one command, then
    /// add and reset, which show while the row (`row_group`) is hovered.
    fn chord_controls(
        &self,
        theme: &Theme,
        command: &KeyCommand,
        model: &EditorModel,
        row_group: SharedString,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = theme.palette;
        let overrides = &model.overrides;
        let chords = command_chords(command, overrides).to_vec();
        // A command button takes one chord, changed by clicking it; unbound is its default.
        let single = command_button_id(&command.id).is_some();
        let customized = single || is_command_customized(command, overrides);
        let recording = self
            .recording
            .as_ref()
            .filter(|recording| recording.command_id == command.id)
            .cloned();
        let mut parts = Vec::new();
        if model.conflicts.contains(&command.id) {
            let shared: Vec<String> =
                commands_sharing_chords(command, overrides, &model.button_commands)
                    .iter()
                    .map(|other| other.title.clone())
                    .collect();
            if !shared.is_empty() {
                parts.push(
                    div()
                        .id(SharedString::from(format!("conflict-{}", command.id)))
                        .tooltip(Tooltip::text(format!("Also used by {}", shared.join(", "))))
                        .child(icon("WarningAmberOutlined", 16., p.warning.main))
                        .into_any_element(),
                );
            }
        }
        let mut chips = div().flex().flex_wrap().items_center().gap(px(4.));
        for (index, chord) in chords.iter().enumerate() {
            let pressing = recording.as_ref().is_some_and(|r| r.index == Some(index));
            let text = if pressing {
                "Press keys\u{2026}".to_string()
            } else {
                format_chord_string(chord)
            };
            let id = command.id.clone();
            let remove_id = command.id.clone();
            chips = chips.child(chord_chip(
                theme,
                SharedString::from(format!("chip-{}-{index}", command.id)),
                text,
                pressing,
                row_group.clone(),
                cx.listener(move |this, _, window, cx| {
                    this.start_recording(&id, Some(index), window, cx)
                }),
                cx.listener(move |this, _, _, cx| {
                    if command_button_id(&remove_id).is_some() {
                        this.set_button_shortcut(&remove_id, None, cx);
                        return;
                    }
                    if let Some(command) = key_commands().iter().find(|c| c.id == remove_id) {
                        let overrides = this.overrides(cx);
                        let chords: Vec<String> = command_chords(command, &overrides)
                            .iter()
                            .enumerate()
                            .filter(|(position, _)| *position != index)
                            .map(|(_, chord)| chord.clone())
                            .collect();
                        this.apply_chords(command, chords, cx);
                    }
                }),
            ));
        }
        if chords.is_empty() && recording.is_none() {
            chips = chips.child(
                label("None")
                    .size(CAPTION)
                    .line_height(snap(CAPTION * 1.66))
                    .color(p.text.disabled),
            );
        }
        if recording.as_ref().is_some_and(|r| r.index.is_none()) {
            chips = chips.child(
                div()
                    .flex()
                    .items_center()
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(16.))
                    .border_1()
                    .border_color(p.primary.main)
                    .child(
                        label("Press keys\u{2026}")
                            .family(fonts::MONO)
                            .size(11.)
                            .weight(500.)
                            .line_height(16.5)
                            .color(p.primary.main),
                    ),
            );
        }
        parts.push(chips.into_any_element());
        let add_id = command.id.clone();
        let reset_id = command.id.clone();
        let actions_visible = recording.is_some();
        parts.push(
            div()
                .flex()
                .when(!actions_visible, |actions| {
                    actions.invisible().group_hover(row_group, |s| s.visible())
                })
                .child(
                    IconButton::new(
                        SharedString::from(format!("add-chord-{}", command.id)),
                        "Add",
                    )
                    .icon_size(16.)
                    .disabled(single)
                    .tooltip(if single {
                        "A command button takes one shortcut"
                    } else {
                        "Add a shortcut"
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_recording(&add_id, None, window, cx)
                    })),
                )
                .child(
                    IconButton::new(
                        SharedString::from(format!("reset-chord-{}", command.id)),
                        "ReplayOutlined",
                    )
                    .icon_size(15.)
                    .disabled(!customized)
                    .tooltip(if customized {
                        "Restore the default"
                    } else {
                        "Default shortcut"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = reset_id.clone();
                        if command_button_id(&id).is_some() {
                            this.set_button_shortcut(&id, None, cx);
                            return;
                        }
                        this.prefs.update(cx, |model, cx| {
                            model.update(cx, |prefs| {
                                prefs.keybindings.shift_remove(&id);
                            })
                        });
                    })),
                )
                .into_any_element(),
        );
        parts
    }

    /// A command's line in the sheet: compact, under the small label of its category.
    fn command_row(
        &self,
        theme: &Theme,
        command: &KeyCommand,
        model: &EditorModel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let row_group: SharedString = format!("shortcut-row-{}", command.id).into();
        let hover = alpha(p.text.primary, 0.04);
        div()
            .id(SharedString::from(format!("shortcut-{}", command.id)))
            .group(row_group.clone())
            .flex()
            .items_center()
            .gap(px(12.))
            // 26px of controls between 4.8px paddings, held to the device grid.
            .h(px(35.5))
            .px(px(8.))
            .mx(px(-8.))
            .rounded(px(8.))
            .hover(move |s| s.bg(hover))
            .child(
                label(command.title.clone())
                    .size(BODY2)
                    .line_height(snap(BODY2 * 1.43))
                    .color(p.text.primary)
                    .grow(),
            )
            .children(self.chord_controls(theme, command, model, row_group, cx))
            .into_any_element()
    }

    /// `ShortcutSettings`, the editor of Settings → Keyboard: the filter and Restore
    /// defaults, the notice, then every command as a setting row in groups by category.
    /// The parts go into the page one under the other.
    pub fn settings_parts(
        &mut self,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = theme.palette;
        let model = self.model(cx);
        let mut parts = Vec::new();
        parts.push(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_grow(1.)
                        .flex_shrink(1.)
                        .flex_basis(px(240.))
                        .max_w(px(320.))
                        .child(
                            field("shortcut-filter", &self.search)
                                .start_icon("Search", 17.)
                                .render(theme, window, cx),
                        ),
                )
                .child(div().flex_1())
                .child(self.restore_defaults(cx).disabled(!model.customized))
                .into_any_element(),
        );
        if let Some(notice) = self.notice(&model) {
            // While recording, the groups move up to the notice.
            let recording = self.recording.is_some();
            parts.push(
                div()
                    .when(recording, |notice| notice.mb(px(-8.)))
                    .child(notice)
                    .into_any_element(),
            );
        }
        let mut groups = div().flex().flex_col().gap(px(24.));
        for (category, commands) in &model.sections {
            let mut section = group(category.label());
            for command in commands {
                let row_group: SharedString = format!("shortcut-row-{}", command.id).into();
                let mut setting = row(theme, command.title.clone())
                    .dense()
                    .hover_group(row_group.clone());
                for part in self.chord_controls(theme, command, &model, row_group, cx) {
                    setting = setting.control(part);
                }
                section = section.row(setting.render());
            }
            groups = groups.child(section.render(theme));
        }
        if model.match_count() == 0 {
            groups = groups.child(no_match(theme, &self.query, 16.));
        }
        for (title, rows) in [
            (SHORTCUT_GESTURES_TITLE, &model.gestures),
            (SHORTCUT_EDITOR_TITLE, &model.editor_shortcuts),
        ] {
            if rows.is_empty() {
                continue;
            }
            let mut section = group(title);
            for (text, keys) in rows {
                section = section.row(
                    row(theme, *text)
                        .dense()
                        .control(super::kit::chord_text(keys.clone(), p.text.secondary))
                        .render(),
                );
            }
            groups = groups.child(section.render(theme));
        }
        // Keys go to the list while a chord is recorded.
        parts.push(
            div()
                .id("shortcut-settings")
                .track_focus(&self.focus)
                .on_key_down(cx.listener(Self::on_key_down))
                .child(groups)
                .into_any_element(),
        );
        parts
    }
}

/// What one render of the editor shows.
struct EditorModel {
    overrides: crate::keymap::bindings::KeybindingOverrides,
    /// Command buttons with a shortcut, as commands.
    button_commands: Vec<KeyCommand>,
    /// The commands that share a chord with another.
    conflicts: std::collections::HashSet<String>,
    /// Some command has chords of the user's own.
    customized: bool,
    sections: Vec<(crate::keymap::commands::CommandCategory, Vec<KeyCommand>)>,
    gestures: Vec<(&'static str, String)>,
    editor_shortcuts: Vec<(&'static str, String)>,
}

impl EditorModel {
    /// Everything the query finds: commands and the rows that cannot be changed.
    fn match_count(&self) -> usize {
        self.sections
            .iter()
            .map(|(_, commands)| commands.len())
            .sum::<usize>()
            + self.gestures.len()
            + self.editor_shortcuts.len()
    }
}

/// The line that says a search found nothing, `padding` above and below it.
fn no_match(theme: &Theme, query: &str, padding: f32) -> AnyElement {
    div()
        .py(px(padding))
        .flex()
        .justify_center()
        .child(
            label(format!(
                "No shortcut matches \u{201c}{}\u{201d}.",
                muxus_core::js::js_trim(query)
            ))
            .size(BODY2)
            .line_height(snap(BODY2 * 1.43))
            .color(theme.palette.text.secondary),
        )
        .into_any_element()
}

/// An outlined small `Chip` in the chord tier, with a delete icon that shows
/// while the row is hovered.
#[allow(clippy::too_many_arguments)]
fn chord_chip(
    theme: &Theme,
    id: SharedString,
    text: String,
    recording: bool,
    row_group: SharedString,
    on_click: impl Fn(&muxus_ui::gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    on_delete: impl Fn(&muxus_ui::gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let border = if recording {
        p.primary.main
    } else if theme.mode.is_dark() {
        p.grey.g700
    } else {
        p.grey.g400
    };
    let ink = if recording {
        p.primary.main
    } else {
        p.text.primary
    };
    let delete_ink = alpha(p.text.primary, 0.26);
    let paper = p.background_paper;
    div()
        .id(id.clone())
        .flex()
        .items_center()
        .h(px(24.))
        .rounded(px(16.))
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .on_click(on_click)
        .child(
            div().px(px(7.)).child(
                label(text)
                    .family(fonts::MONO)
                    .size(11.)
                    .weight(500.)
                    .line_height(16.5)
                    .color(ink)
                    .no_truncate(),
            ),
        )
        .child(
            div()
                .id(SharedString::from(format!("{id}-delete")))
                .ml(px(-6.))
                .mr(px(5.))
                .size(px(16.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .bg(delete_ink)
                .invisible()
                .group_hover(row_group, |s| s.visible())
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_delete(event, window, cx);
                })
                .child(icon("Close", 10., paper)),
        )
        .into_any_element()
}

impl Render for ShortcutsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let model = self.model(cx);
        let mut content = div().flex().flex_col().child(
            div()
                .mb(px(16.))
                .child(secondary_text(&theme, SHORTCUTS_DESCRIPTION)),
        );
        if let Some(notice) = self.notice(&model) {
            content = content.child(div().mb(px(12.)).child(notice));
        }
        let overline = |text: &str| {
            label(text.to_uppercase())
                .size(CAPTION)
                .line_height(snap(CAPTION * 2.66))
                .tracking(0.8)
                .color(p.text.secondary)
        };
        for (category, commands) in &model.sections {
            let mut section = div()
                .flex()
                .flex_col()
                .mb(px(20.))
                .child(overline(category.label()));
            for command in commands {
                section = section.child(self.command_row(&theme, command, &model, cx));
            }
            content = content.child(section);
        }
        if model.match_count() == 0 {
            content = content.child(no_match(&theme, &self.query, 24.));
        }
        for (title, rows) in [
            (SHORTCUT_GESTURES_TITLE, &model.gestures),
            (SHORTCUT_EDITOR_TITLE, &model.editor_shortcuts),
        ] {
            if rows.is_empty() {
                continue;
            }
            let mut section = div().flex().flex_col().mb(px(16.)).child(overline(title));
            for (text, keys) in rows {
                section = section.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.))
                        .h(px(27.5))
                        .child(
                            label(*text)
                                .size(BODY2)
                                .line_height(snap(BODY2 * 1.43))
                                .color(p.text.primary)
                                .grow(),
                        )
                        .child(super::kit::chord_text(keys.clone(), p.text.secondary)),
                );
            }
            content = content.child(section);
        }
        let viewport = window.viewport_size();
        let width = (muxus_ui::zoom::unzoom(viewport.width) - 64.).min(900.);
        let height = muxus_ui::zoom::unzoom(viewport.height) - 64.;
        let title = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(24.))
            .pt(px(16.))
            .pb(px(8.))
            .child(icon("KeyboardOutlined", 22.2857, p.primary.main))
            .child(super::kit::dialog_title(&theme, "Keyboard shortcuts"))
            .child(div().flex_1())
            .child(
                field("shortcuts-search", &self.search)
                    .width(260.)
                    .start_icon("Search", 17.)
                    .render(&theme, window, cx),
            );
        let body = div()
            .id("shortcuts-content")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px(px(24.))
            .py(px(16.))
            .border_t_1()
            .border_b_1()
            .border_color(p.divider)
            .child(content);
        let actions = div()
            .flex()
            .items_center()
            .p(px(8.))
            .child(self.restore_defaults(cx).disabled(!model.customized))
            .child(div().flex_1())
            .child(
                Button::new("shortcuts-done", "Done")
                    .contained()
                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
            );
        let paper = muxus_ui::widgets::dialog::dialog_paper(&theme)
            .w(px(width))
            .h(px(height))
            .max_h(relative(1.))
            .child(title)
            .child(body)
            .child(actions);
        let weak = cx.entity().downgrade();
        div()
            .id("shortcuts-dialog")
            .absolute()
            .inset_0()
            .key_context("ShortcutsDialog")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(muxus_ui::widgets::dialog::modal(
                paper,
                Some(std::rc::Rc::new(move |_, cx: &mut App| {
                    let _ = weak.update(cx, |this, cx| this.close(cx));
                })),
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn recording_adds_replaces_and_deduplicates() {
        let current = strings(&["Ctrl+Shift+ArrowRight", "Alt+Shift+Equal"]);
        assert_eq!(
            chords_after_recording(&current, "Alt+KeyR", None),
            strings(&["Ctrl+Shift+ArrowRight", "Alt+Shift+Equal", "Alt+KeyR"])
        );
        assert_eq!(
            chords_after_recording(&current, "Alt+KeyR", Some(0)),
            strings(&["Alt+KeyR", "Alt+Shift+Equal"])
        );
        // Recording a chord the command already has keeps one copy.
        assert_eq!(
            chords_after_recording(&current, "Alt+Shift+Equal", None),
            strings(&["Ctrl+Shift+ArrowRight", "Alt+Shift+Equal"])
        );
    }

    #[test]
    fn search_matches_titles_categories_and_chords() {
        let none = Default::default();
        let all: usize = matching_commands("", &none, &[])
            .iter()
            .map(|(_, c)| c.len())
            .sum();
        assert_eq!(all, key_commands().len());
        let panes = matching_commands("split pane", &none, &[]);
        assert!(
            panes
                .iter()
                .all(|(category, _)| category.label() == "Panes")
        );
        assert!(!panes.is_empty());
        assert!(matching_commands("no such command at all", &none, &[]).is_empty());
        assert_eq!(editor_shortcuts().len(), 5);
    }

    #[test]
    fn gestures_follow_the_settings_that_make_them_work() {
        use TerminalFileLinkActivation::*;
        let keys = |activation, group_tabs, is_mac| -> Vec<String> {
            shortcut_gestures_on(activation, group_tabs, is_mac)
                .into_iter()
                .map(|(label, keys)| format!("{label}: {keys}"))
                .collect()
        };
        assert_eq!(
            keys(Ctrl, true, false),
            [
                "Zoom the terminal with the mouse: Ctrl+Scroll wheel",
                "Open a terminal path in the editor: Ctrl+Click the underlined path",
                "Resize a split / reset it to half: Drag the divider \u{b7} double-click",
                "Pane actions (split, show alone, hide): Right-click a tab",
                "Rename a tab / close a tab: Double-click it \u{b7} middle-click it",
                "New session to a host with one open: Middle-click it",
                "Find the older / newer match: Enter / Shift+Enter",
            ]
        );
        // A separate strip in each pane has the pane's menu on the strip.
        assert_eq!(
            keys(Direct, false, false)[1..4],
            [
                "Open a terminal path in the editor: Click the underlined path",
                "Resize a split / reset it to half: Drag the divider \u{b7} double-click",
                "Pane actions (split, maximize, close): Right-click the tab strip",
            ]
        );
        assert_eq!(
            keys(Alt, true, false)[1],
            "Open a terminal path in the editor: Alt+Click the underlined path"
        );
        // A Mac writes its keys as symbols, and has no Ctrl-click that is not a right-click.
        let mac = keys(Alt, true, true);
        assert_eq!(
            mac[0],
            "Zoom the terminal with the mouse: \u{2303} Scroll wheel"
        );
        assert_eq!(
            mac[1],
            "Open a terminal path in the editor: \u{2325} Click the underlined path"
        );
        assert_eq!(
            keys(Meta, true, true)[1],
            "Open a terminal path in the editor: \u{2318} Click the underlined path"
        );
    }

    #[test]
    fn the_rows_that_cannot_be_changed_are_found_by_the_same_words() {
        let gestures = || shortcut_gestures_on(TerminalFileLinkActivation::Ctrl, true, false);
        assert_eq!(
            matching_static(SHORTCUT_GESTURES_TITLE, gestures(), "").len(),
            7
        );
        // The list's own title finds all of its rows.
        assert_eq!(
            matching_static(SHORTCUT_GESTURES_TITLE, gestures(), " Gestures ").len(),
            7
        );
        let found = matching_static(SHORTCUT_GESTURES_TITLE, gestures(), "middle-click");
        assert_eq!(
            found.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
            [
                "Rename a tab / close a tab",
                "New session to a host with one open"
            ]
        );
        assert!(
            matching_static(SHORTCUT_EDITOR_TITLE, editor_shortcuts(), "split pane").is_empty()
        );
        assert_eq!(
            matching_static(SHORTCUT_EDITOR_TITLE, editor_shortcuts(), "format")[0].0,
            "Format document"
        );
    }
}
