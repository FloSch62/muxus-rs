//! Window-wide keyboard shortcuts: `client/src/shortcuts.ts`.
//!
//! One key-down listener on the window root owns every app shortcut. A key
//! press is translated to the DOM `KeyboardEvent` shape the keymap speaks
//! (`ChordEvent`), looked up in the binding index, and the first command that
//! applies runs. While a text field has focus nothing runs, as in the client; a search
//! field keeps only the chords that edit its text.
//!
//! Command button shortcuts go after the chords the user chose and before the defaults,
//! and only while a terminal has focus: a button types into the focused session.

use std::cell::RefCell;

use muxus_app::features::command_buttons::run::run_command_button;
use muxus_app::features::desktop::always_on_top;
use muxus_app::features::settings::vault_secrets::{find_vault_secret, vault_secret_missing};
use muxus_app::keymap::bindings::{BindingIndex, KeybindingOverrides};
use muxus_app::keymap::command_buttons::{command_button_commands, command_button_id};
use muxus_app::keymap::commands::CommandCategory;
use muxus_app::keymap::dispatch::{
    SEARCH_SHORTCUTS_KEY_CONTEXT, TypingTarget, command_answers, runs_once_per_press,
    search_field_keeps_chord,
};
use muxus_app::keymap::keystroke::chord_event;
use muxus_app::keymap::run::{CommandContext, CommandOutcome, run_tabs_command};
use muxus_app::state::workspace_layout::PaneDirection;

/// Whether a command of the tabs opens the session of the tab in front once more, and the
/// side a pane is split on where it splits one: what a terminal a server keeps asks its
/// server for (`splitActivePane`, `splitTabView`, `duplicateTab`).
fn rex_sibling_command(id: &str, inherits: bool) -> Option<Option<PaneDirection>> {
    match id {
        "tab.duplicate" => Some(None),
        "tab-view.split" if inherits => Some(None),
        "pane.split.left" if inherits => Some(Some(PaneDirection::Left)),
        "pane.split.right" if inherits => Some(Some(PaneDirection::Right)),
        "pane.split.up" if inherits => Some(Some(PaneDirection::Up)),
        "pane.split.down" if inherits => Some(Some(PaneDirection::Down)),
        _ => None,
    }
}
use muxus_app::state::tabs::is_multi_exec_target;
use muxus_store::prefs::command_buttons::CommandButton;
use muxus_ui::TERMINAL_KEY_CONTEXT;
use muxus_ui::gpui_kit::{Context, KeyDownEvent, Window};

use crate::ui::shell::AppShell;

thread_local! {
    /// The button or special key whose chord is held: one press runs it once, and its
    /// auto-repeats are swallowed rather than typed into the shell.
    static HELD_COMMAND: RefCell<Option<String>> = const { RefCell::new(None) };
}

impl AppShell {
    /// The user's chord overrides (`keybindings`).
    pub fn keybinding_overrides(&self) -> KeybindingOverrides {
        self.prefs
            .keybindings
            .iter()
            .map(|(id, chords)| (id.clone(), chords.clone()))
            .collect()
    }

    /// `typingTarget`: text entry always wins, so bindings never fire inside inputs. The
    /// terminal is the exception (it is where terminal chords belong), and a search field
    /// keeps only the chords that edit its text.
    fn typing_target(&self, window: &Window, cx: &Context<Self>) -> Option<TypingTarget> {
        let stack = window.context_stack();
        if stack
            .iter()
            .any(|context| context.contains(TERMINAL_KEY_CONTEXT))
        {
            return None;
        }
        if self.sidebar.read(cx).search_focused(window, cx)
            || stack
                .iter()
                .any(|context| context.contains(SEARCH_SHORTCUTS_KEY_CONTEXT))
        {
            return Some(TypingTarget::Search);
        }
        stack
            .iter()
            .any(|context| context.contains("Input"))
            .then_some(TypingTarget::Text)
    }

    pub fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.is_held {
            HELD_COMMAND.with(|held| held.borrow_mut().take());
        }
        // The shortcuts editor is recording a chord: every key belongs to it.
        if muxus_app::features::settings::view::shortcuts::chord_capture_active(cx)
            || self.modal_open()
        {
            return;
        }
        let Some(chord) = chord_event(&event.keystroke) else {
            return;
        };
        let typing = self.typing_target(window, cx);
        if typing == Some(TypingTarget::Text)
            || (typing == Some(TypingTarget::Search) && search_field_keeps_chord(&chord))
        {
            return;
        }
        let in_terminal = window
            .context_stack()
            .iter()
            .any(|context| context.contains(TERMINAL_KEY_CONTEXT));
        let buttons = self.prefs.command_buttons.clone();
        let button_commands = command_button_commands(&buttons);
        let overrides = self.keybinding_overrides();
        let index = BindingIndex::with_extra(&overrides, &button_commands);
        for command in index.commands_for_event(&chord) {
            if !command_answers(command, typing, in_terminal) {
                continue;
            }
            let once = runs_once_per_press(command);
            let handled = if once && event.is_held {
                HELD_COMMAND.with(|held| held.borrow().as_deref() == Some(command.id.as_str()))
            } else if command.category == CommandCategory::Buttons {
                command_button_id(&command.id)
                    .and_then(|id| buttons.iter().find(|button| button.id == id))
                    .is_some_and(|button| self.run_command_button_shortcut(button, window, cx))
            } else {
                self.run_command(&command.id, window, cx)
            };
            if !handled {
                continue;
            }
            if once {
                HELD_COMMAND.with(|held| *held.borrow_mut() = Some(command.id.clone()));
            }
            cx.stop_propagation();
            return;
        }
    }

    /// `runCommandButtonShortcut`: run a button from its shortcut the way a click does. False,
    /// so the key reaches the shell, unless a connected terminal is active and the button has
    /// something to send, as the Ctrl+Space menu judges it.
    fn run_command_button_shortcut(
        &mut self,
        button: &CommandButton,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab_id) = self
            .tabs
            .active_id
            .clone()
            .filter(|id| self.tabs.tab(id).is_some_and(is_multi_exec_target))
        else {
            return false;
        };
        let vault = self
            .features
            .command_buttons
            .as_ref()
            .and_then(|model| model.read(cx).vault().cloned());
        let secret_name = match button.secret_id.as_deref() {
            None => {
                if muxus_core::js::js_trim(&button.command).is_empty() {
                    return false;
                }
                None
            }
            Some(id) => {
                if id.is_empty() || vault_secret_missing(vault.as_ref(), id) == Some(true) {
                    return false;
                }
                find_vault_secret(vault.as_ref(), id).map(|secret| secret.name.clone())
            }
        };
        run_command_button(Some(&tab_id), button, secret_name.as_deref(), window, cx)
    }

    /// Run one keyboard command (`command.run()`); `false` when it does not apply now.
    pub fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let context = CommandContext {
            split_inherits_session: self.prefs.split_inherits_session,
        };
        let handled = match id {
            "app.sidebar" => {
                self.prefs.sidebar_collapsed = !self.prefs.sidebar_collapsed;
                self.prefs_changed(cx);
                true
            }
            "app.focus-mode" => {
                self.focus_mode = !self.focus_mode;
                self.menu = None;
                true
            }
            "app.always-on-top" => match always_on_top::toggle(window, cx) {
                Some(on) => {
                    let said = always_on_top::toggled_message(on);
                    self.show_toast(muxus_ui::theme::Status::Info, said, cx);
                    true
                }
                None => false,
            },
            "app.settings" => {
                self.open_settings(None, cx);
                true
            }
            "app.shortcuts" => {
                self.open_shortcuts(window, cx);
                true
            }
            "app.scripts" => {
                self.open_scripts(None, window, cx);
                true
            }
            "app.quick-launcher" => {
                self.open_launcher(window, cx);
                true
            }
            id => match self.run_ui_command(id, window, cx) {
                Some(handled) => handled,
                None => {
                    // A split or a duplicate of a terminal a server keeps asks that server
                    // for the new one.
                    let sibling = rex_sibling_command(id, context.split_inherits_session)
                        .and_then(|direction| Some((self.tabs.active_tab().cloned()?, direction)));
                    let ran = matches!(
                        run_tabs_command(&mut self.tabs, id, context),
                        CommandOutcome::Ran(true)
                    );
                    if ran && let Some((source, direction)) = sibling {
                        if id == "tab-view.split" {
                            // The row of tabs was not split yet: its new part opens with
                            // the terminal.
                            let then = crate::ui::rex::SiblingUse::TabView;
                            self.open_rex_sibling_as(&source, None, then, cx);
                        } else {
                            self.open_rex_sibling(&source, direction, cx);
                        }
                    }
                    ran
                }
            },
        };
        if handled {
            self.tabs_changed(cx);
        }
        handled
    }
}
