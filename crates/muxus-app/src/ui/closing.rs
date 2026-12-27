//! The questions before tabs and panes close or reconnect: `requestCloseTabs`,
//! `requestClosePane`, `requestForceReconnect`, `requestForceReconnectAll` and the
//! preference-gated "this ends a live session" question (`confirmEndingLiveSessions`) of
//! `client/src/session-actions.ts`. What is asked is the model's
//! ([`muxus_app::state::session_actions`]); here it is put on screen and its answer carried out.

use std::rc::Rc;

use muxus_app::features::sftp::editor::registry::{
    ClosingContext, HostQuestions, confirm_discard_all_remote_editors,
    confirm_discard_remote_editors, has_unsaved_files, unsaved_files,
};
use muxus_app::features::workspaces::view::UnsavedFilesQuestion;
use muxus_app::state::session_actions::{
    CLOSE_PANE_TITLE, DontAskAgain, Question, close_tabs_title, ending_live_sessions,
    force_reconnect_all_question, force_reconnect_question, pane_close_targets,
};
use muxus_app::state::tab_titles::tab_title;
use muxus_app::state::tabs::is_remote_session_tab;
use muxus_ui::gpui_kit::{App, AppContext, Context, Entity, Task, Window};
use muxus_ui::widgets::window_frame::request_close;

use crate::ui::confirm::{ConfirmAction, ConfirmDialog, ConfirmEvent, ConfirmRequest};
use crate::ui::shell::AppShell;

/// Where a window stands with its unsaved files while it closes (`UnsavedFiles` of
/// `electron/src/unsaved-files.ts`, for one window).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Leaving {
    /// Nothing was asked.
    #[default]
    No,
    /// The question is open.
    Asking,
    /// Asked, and the window may close (`released`).
    Released,
}

impl AppShell {
    /// `UnsavedFiles.mayLeave`: whether the text in this window may go with it, which the
    /// person is asked where there is any that is not saved (the window comes forward for
    /// it). What would take every window away (quit, a restart to update) awaits this for
    /// each window, and the first to stay keeps them all.
    pub fn may_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let key = window.window_handle().window_id().as_u64();
        if !has_unsaved_files(Some(key)) {
            return Task::ready(true);
        }
        let Some(context) = self.closing_context(cx) else {
            return Task::ready(true);
        };
        window.activate_window();
        cx.spawn_in(window, async move |_, _| {
            confirm_discard_all_remote_editors(Some(key), context).await
        })
    }

    /// `UnsavedFiles.closeWhenSettled`, from the window's close: true lets it close now.
    /// A window that holds unsaved files stays and asks, and closes once it may go.
    pub fn close_when_settled(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = window.window_handle().window_id().as_u64();
        match self.features.leaving {
            Leaving::Released => return true,
            Leaving::Asking => {
                window.activate_window();
                return false;
            }
            Leaving::No if !has_unsaved_files(Some(key)) => return true,
            Leaving::No => {}
        }
        self.features.leaving = Leaving::Asking;
        let leave = self.may_leave(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let leave = leave.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.features.leaving = if leave {
                    Leaving::Released
                } else {
                    Leaving::No
                };
                if leave {
                    request_close(window, cx);
                }
            });
        })
        .detach();
        false
    }

    /// `confirmEndingLiveSessions`: what closing `targets` asks under the preferences as they
    /// are now. `None` where nothing live ends, or the question was switched off.
    fn ending_live_sessions(&self, targets: &[String], title: &str) -> Option<Question> {
        ending_live_sessions(
            &self.tabs.tabs,
            targets,
            title,
            self.prefs.confirm_close_connected,
            self.prefs.confirm_disconnect_on_close,
        )
    }

    /// What the questions about unsaved files need of this window (`state/dialogs.ts`, the
    /// tab store): where they are asked, what a tab is called, how one comes to the front.
    /// `None` before the window has its question host.
    pub fn closing_context(&self, cx: &mut Context<Self>) -> Option<ClosingContext> {
        let host = self.features.dialog_host.clone()?;
        let (titles, activate) = (cx.weak_entity(), cx.weak_entity());
        let (titles_cx, activate_cx) = (cx.to_async(), cx.to_async());
        Some(ClosingContext {
            questions: HostQuestions::new(host, cx.to_async()),
            tab_title: Rc::new(move |tab_id| {
                titles
                    .read_with(&titles_cx, |shell, _| {
                        shell.tabs.tab(tab_id).map(|tab| tab_title(tab).to_owned())
                    })
                    .ok()
                    .flatten()
            }),
            activate_tab: Rc::new(move |tab_id| {
                let _ = activate.update(&mut activate_cx.clone(), |shell, cx| {
                    shell.tabs.activate(tab_id);
                    shell.tabs_changed(cx);
                });
            }),
        })
    }

    /// `confirmDiscardRemoteEditors`: the unsaved files in `tab_ids` are asked about (one
    /// question covers them all; a single file is offered to be saved), and `then` goes on
    /// once none stands in the way. A window without its question host has no editors.
    pub(crate) fn after_unsaved_files(
        &mut self,
        tab_ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        // Nothing unsaved is nothing to ask: what follows happens in the same turn.
        let key = window.window_handle().window_id().as_u64();
        let unsaved = unsaved_files(Some(key))
            .iter()
            .any(|file| tab_ids.contains(&file.tab_id));
        let context = self.closing_context(cx).filter(|_| unsaved);
        let Some(context) = context else {
            then(self, window, cx);
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            if confirm_discard_remote_editors(tab_ids.clone(), context).await {
                let _ = this.update_in(cx, |this, window, cx| then(this, window, cx));
            } else {
                // The tabs stay: none of them closes by itself any more.
                let _ = this.update(cx, |this, _| this.close_called_off(&tab_ids));
            }
        })
        .detach();
    }

    /// [`AppShell::after_unsaved_files`] over every tab of the window, for a dialog that is
    /// about to put a workspace in their place (`openWorkspaceHere` of the workspace dialog):
    /// asked when the dialog calls it, it resolves to whether none stands in the way.
    pub(crate) fn unsaved_files_question(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> UnsavedFilesQuestion {
        let shell = cx.weak_entity();
        let handle = window.window_handle();
        Rc::new(move |cx: &mut App| {
            let shell = shell.clone();
            // Once what the dialog is doing is done: the window is busy with it until then.
            cx.spawn(async move |cx| {
                let (given_up, answer) = async_channel::bounded::<()>(1);
                let asked = handle.update(cx, |_, window, cx| {
                    shell.update(cx, |shell, cx| {
                        let tabs = shell.tabs.tabs.iter().map(|tab| tab.id.clone()).collect();
                        shell.after_unsaved_files(tabs, window, cx, move |_, _, _| {
                            let _ = given_up.try_send(());
                        });
                    })
                });
                matches!(asked, Ok(Ok(()))) && answer.recv().await.is_ok()
            })
        })
    }

    /// `requestCloseTabs`: close tabs, asking first when any of them still has unsaved files
    /// or a live session (the latter under a preference).
    pub fn request_close_tabs(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets: Vec<String> = ids
            .into_iter()
            .filter(|id| self.tabs.tab(id).is_some())
            .collect();
        if targets.is_empty() {
            return;
        }
        self.after_unsaved_files(targets.clone(), window, cx, move |this, window, cx| {
            this.close_tabs_after_editors(targets, window, cx)
        });
    }

    /// The second half of `requestCloseTabs`, once no unsaved file stands in the way.
    fn close_tabs_after_editors(
        &mut self,
        targets: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.ending_live_sessions(&targets, &close_tabs_title(targets.len())) {
            Some(question) => {
                self.ask(&question, ConfirmAction::CloseTabs(targets), window, cx);
            }
            None => self.close_tabs_now(&targets, cx),
        }
    }

    /// `requestClosePane`: close a split pane and every tab in it, with the same questions.
    pub fn request_close_pane(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(targets) = pane_close_targets(&self.tabs, pane_id) else {
            return;
        };
        let pane_id = pane_id.to_owned();
        self.after_unsaved_files(targets, window, cx, move |this, window, cx| {
            this.close_pane_after_editors(&pane_id, window, cx)
        });
    }

    /// The second half of `requestClosePane`.
    fn close_pane_after_editors(
        &mut self,
        pane_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(targets) = pane_close_targets(&self.tabs, pane_id) else {
            return;
        };
        match self.ending_live_sessions(&targets, CLOSE_PANE_TITLE) {
            Some(question) => {
                let action = ConfirmAction::ClosePane(pane_id.to_owned());
                self.ask(&question, action, window, cx);
            }
            None => self.close_pane_now(pane_id, cx),
        }
    }

    pub fn close_tabs_now(&mut self, ids: &[String], cx: &mut Context<Self>) {
        for id in ids {
            self.tabs.close(id);
        }
        self.tabs_changed(cx);
    }

    fn close_pane_now(&mut self, pane_id: &str, cx: &mut Context<Self>) {
        self.tabs.close_pane(pane_id);
        self.tabs_changed(cx);
    }

    /// `requestForceReconnect`: replace one remote session's connection, warning first when
    /// it is live. One that has ended reconnects unasked.
    pub fn request_force_reconnect(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        if !is_remote_session_tab(&tab) {
            return;
        }
        match force_reconnect_question(&tab) {
            Some(question) => {
                self.ask(&question, ConfirmAction::ForceReconnect(tab.id), window, cx);
            }
            None => self.force_reconnect_after_question(tab.id, window, cx),
        }
    }

    /// The second half of `requestForceReconnect`: unsaved files of the tab are asked about.
    fn force_reconnect_after_question(
        &mut self,
        tab_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.after_unsaved_files(vec![tab_id.clone()], window, cx, move |this, _, cx| {
            this.force_reconnect_now(&tab_id, cx)
        });
    }

    fn force_reconnect_now(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        self.tabs.force_reconnect(tab_id);
        self.tabs_changed(cx);
    }

    /// `requestForceReconnectAll`: replace every remote connection in this window after
    /// warning about live sessions. False without a remote session.
    pub fn request_force_reconnect_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((question, _)) = force_reconnect_all_question(&self.tabs.tabs) else {
            return false;
        };
        self.ask(&question, ConfirmAction::ForceReconnectAll, window, cx);
        true
    }

    /// The second half of `requestForceReconnectAll`.
    fn force_reconnect_all_after_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remote: Vec<String> = self
            .tabs
            .tabs
            .iter()
            .filter(|tab| is_remote_session_tab(tab))
            .map(|tab| tab.id.clone())
            .collect();
        self.after_unsaved_files(remote, window, cx, |this, _, cx| {
            this.force_reconnect_all_now(cx)
        });
    }

    fn force_reconnect_all_now(&mut self, cx: &mut Context<Self>) {
        // What the toast says is the model's too, and counted before anything is replaced.
        let said = force_reconnect_all_question(&self.tabs.tabs).map(|(_, said)| said);
        self.tabs.force_reconnect_all();
        if let Some(said) = said {
            self.show_toast(muxus_ui::theme::Status::Info, said, cx);
        }
        self.tabs_changed(cx);
    }

    /// Put one of the model's questions on screen; `action` is what its yes does.
    pub fn ask(
        &mut self,
        question: &Question,
        action: ConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| ConfirmDialog::asking(question, action, window, cx));
        self.show_confirm(dialog, window, cx);
    }

    pub fn open_confirm(
        &mut self,
        request: ConfirmRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dialog = cx.new(|cx| ConfirmDialog::new(request, window, cx));
        self.show_confirm(dialog, window, cx);
    }

    fn show_confirm(
        &mut self,
        dialog: Entity<ConfirmDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        let subscription = cx.subscribe_in(&dialog, window, Self::on_confirm_event);
        // A question that another takes the place of is a question not answered with yes.
        if let Some((replaced, _)) = self.confirm.replace((dialog, subscription)) {
            let action = replaced.read(cx).request.action.clone();
            self.question_declined(&action);
        }
        cx.notify();
    }

    /// "Don’t ask again", ticked on a question that was answered with yes: the preference
    /// the question is asked under goes off (`checkbox.onChecked`).
    fn dont_ask_again(&mut self, preference: DontAskAgain, cx: &mut Context<Self>) {
        match preference {
            DontAskAgain::CloseConnected => self.prefs.confirm_close_connected = false,
            DontAskAgain::DisconnectOnClose => self.prefs.confirm_disconnect_on_close = false,
            DontAskAgain::EndOnServer => self.prefs.confirm_rex_end = false,
        }
        self.prefs_changed(cx);
    }

    fn on_confirm_event(
        &mut self,
        dialog: &Entity<ConfirmDialog>,
        event: &ConfirmEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (request, dont_ask_again) = {
            let dialog = dialog.read(cx);
            (dialog.request.clone(), dialog.dont_ask_again())
        };
        self.confirm = None;
        // The keyboard goes back to the active terminal.
        self.focused_tab = None;
        if let ConfirmEvent::Confirmed { checked } = event {
            if let Some(preference) = dont_ask_again.filter(|_| *checked) {
                self.dont_ask_again(preference, cx);
            }
            match request.action {
                ConfirmAction::CloseTabs(ids) => self.close_tabs_now(&ids, cx),
                ConfirmAction::ClosePane(pane) => self.close_pane_now(&pane, cx),
                ConfirmAction::DeleteHosts(keys) => self.delete_hosts_now(&keys, cx),
                ConfirmAction::OpenHosts(keys) => self.open_hosts_confirmed(&keys, window, cx),
                ConfirmAction::ForceReconnect(id) => {
                    self.force_reconnect_after_question(id, window, cx)
                }
                ConfirmAction::ForceReconnectAll => {
                    self.force_reconnect_all_after_question(window, cx)
                }
                ConfirmAction::DeleteFolder { key, path, label } => {
                    self.delete_folder_now(&key, &path, &label, cx)
                }
            }
        } else {
            self.question_declined(&request.action);
        }
        cx.notify();
    }

    /// A question was answered with no, or put away: tabs it would have closed stay, and
    /// none of them closes by itself any more (`ui::canvas::tab_closes_by_itself`).
    fn question_declined(&mut self, action: &ConfirmAction) {
        if let ConfirmAction::CloseTabs(ids) = action {
            self.close_called_off(ids);
        }
    }
}
