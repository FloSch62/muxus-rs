//! The questions before tabs and panes close or reconnect: `requestCloseTabs`,
//! `requestClosePane`, `requestForceReconnect`, `requestForceReconnectAll` and the
//! preference-gated "this ends a live session" question (`confirmEndingLiveSessions`) of
//! `client/src/session-actions.ts`. What is asked is the model's
//! ([`muxus_app::state::session_actions`]); here it is put on screen and its answer carried out.

use muxus_app::features::sftp::editor::registry::confirm_discard_remote_editors;
use muxus_app::state::session_actions::{
    CLOSE_PANE_TITLE, DontAskAgain, Question, close_tabs_title, ending_live_sessions,
    force_reconnect_all_question, force_reconnect_question, pane_close_targets,
};
use muxus_app::state::tabs::is_remote_session_tab;
use muxus_ui::gpui_kit::{AppContext, Context, Entity, Window};

use crate::ui::confirm::{ConfirmAction, ConfirmDialog, ConfirmEvent, ConfirmRequest};
use crate::ui::shell::AppShell;

impl AppShell {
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

    /// `confirmDiscardRemoteEditors`: one question covers every unsaved file in `tab_ids`.
    /// True when it was put on screen; `then` is what its yes goes on with.
    fn ask_about_unsaved_files(
        &mut self,
        tab_ids: &[String],
        then: ConfirmAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ids: Vec<&str> = tab_ids.iter().map(String::as_str).collect();
        let Some(options) = confirm_discard_remote_editors(&ids) else {
            return false;
        };
        self.open_confirm(
            ConfirmRequest {
                title: options.title,
                description: options.description,
                confirm_label: options.confirm_label,
                destructive: options.destructive,
                checkbox: None,
                action: then,
            },
            window,
            cx,
        );
        true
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
        let then = ConfirmAction::DiscardAndCloseTabs(targets.clone());
        if !self.ask_about_unsaved_files(&targets, then, window, cx) {
            self.close_tabs_after_editors(targets, window, cx);
        }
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
        let then = ConfirmAction::DiscardAndClosePane(pane_id.to_owned());
        if !self.ask_about_unsaved_files(&targets, then, window, cx) {
            self.close_pane_after_editors(pane_id, window, cx);
        }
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
        let then = ConfirmAction::DiscardAndForceReconnect(tab_id.clone());
        if !self.ask_about_unsaved_files(std::slice::from_ref(&tab_id), then, window, cx) {
            self.force_reconnect_now(&tab_id, cx);
        }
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
        let then = ConfirmAction::DiscardAndForceReconnectAll;
        if !self.ask_about_unsaved_files(&remote, then, window, cx) {
            self.force_reconnect_all_now(cx);
        }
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
        self.confirm = Some((dialog, subscription));
        cx.notify();
    }

    /// "Don’t ask again", ticked on a question that was answered with yes: the preference
    /// the question is asked under goes off (`checkbox.onChecked`).
    fn dont_ask_again(&mut self, preference: DontAskAgain, cx: &mut Context<Self>) {
        match preference {
            DontAskAgain::CloseConnected => self.prefs.confirm_close_connected = false,
            DontAskAgain::DisconnectOnClose => self.prefs.confirm_disconnect_on_close = false,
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
                ConfirmAction::DiscardAndCloseTabs(ids) => {
                    self.close_tabs_after_editors(ids, window, cx)
                }
                ConfirmAction::DiscardAndClosePane(pane) => {
                    self.close_pane_after_editors(&pane, window, cx)
                }
                ConfirmAction::CloseTabs(ids) => self.close_tabs_now(&ids, cx),
                ConfirmAction::ClosePane(pane) => self.close_pane_now(&pane, cx),
                ConfirmAction::DeleteHosts(keys) => self.delete_hosts_now(&keys, cx),
                ConfirmAction::ForceReconnect(id) => {
                    self.force_reconnect_after_question(id, window, cx)
                }
                ConfirmAction::DiscardAndForceReconnect(id) => self.force_reconnect_now(&id, cx),
                ConfirmAction::ForceReconnectAll => {
                    self.force_reconnect_all_after_question(window, cx)
                }
                ConfirmAction::DiscardAndForceReconnectAll => self.force_reconnect_all_now(cx),
                ConfirmAction::DeleteFolder { key, path, label } => {
                    self.delete_folder_now(&key, &path, &label, cx)
                }
            }
        }
        cx.notify();
    }
}
