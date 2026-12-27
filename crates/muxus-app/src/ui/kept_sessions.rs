//! Sessions a server on a host keeps, wired into the window: what a person does with a tab
//! whose terminal such a server holds, and what the window knows of the sessions hosts keep.
//!
//! - Closing by the × (`requestCloseTabTerminal`), "End terminal…" and "End session…"
//!   (`closeKeptTab`, `askEndGroupSession`, `closeKeptAttachment`), with the question that
//!   offers to detach or to end (`TerminalCloseBody` of `components/DialogHost.tsx`).
//! - Another terminal of the session for a split, a duplicate or a new tab view
//!   (`rexSiblingProfile` and its callers in `session-actions.ts` and `pane-actions.ts`).
//! - Reading what hosts keep and remembering it between runs (`refreshRex`, `tendRexHost`,
//!   `connectRexHost`, `openListedRexSession`, `addRexHost` of `rex-sessions.ts`; the store
//!   is the Hosts panel's `kept_hosts`, stored as `muxus-rex-hosts`).
//!
//! The words and the decisions are `muxus_app::state::kept_actions`. Requests go to the
//! server by its kind: [`KeptRequest`] has tmux's arm, and a Rex server's is added beside it,
//! here in [`AppShell::ask_kept_server`] and in `kept_actions`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use muxus_app::features::environments::model::EnvironmentHost;
use muxus_app::features::environments::model::EnvironmentStatus;
use muxus_app::features::forwarding::start::{DialAnswer, DialPrompt, dial};
use muxus_app::features::launcher::sessions::open_local_shell_profile;
use muxus_app::features::settings::section::{SettingsSection, SettingsTarget};
use muxus_app::features::tmux::actions::{TmuxApi, act_for_tab, listed_now, new_session};
use muxus_app::features::tmux::dialogs::{TmuxAnswer, TmuxDialog, TmuxQuestion};
use muxus_app::features::tmux::names::server_name;
use muxus_app::features::tmux::plan::{
    TmuxCanvas, connect_in_tmux, new_session_target, open_made, open_session, open_terminal,
};
use muxus_app::features::tmux::records::{
    HOSTS_STORAGE_NAME, ListedHost, TmuxFound, found_of, keeps_current, new_terminals_server,
    nothing_listed, record_keeps_sessions, record_listed, remember_tmux,
};
use muxus_app::features::wsl::refresh_wsl_distributions;
use muxus_app::hosts::ManagedHost;
use muxus_app::hosts::host_sessions::wsl_host_key;
use muxus_app::hosts::kept_hosts::listed_host_for_managed;
use muxus_app::hosts::sidebar_sessions::{KeptLink, KeptLinkReason, KeptLinkState};
use muxus_app::hosts::wsl::{wsl_running, wsl_source};
use muxus_app::model::SessionProfile;
use muxus_app::sidebar::open_host::OpenableHost;
use muxus_app::state::kept_actions::{
    CHANGE_DEFAULT, DETACH, DETACH_HINT, END_TERMINAL, END_TERMINAL_HINT, FailedReadings,
    KeptClose, KeptEnd, KeptRequest, NEWS_READ_MS, QUIET_PARALLEL, QuietTries, TEND_MS,
    TERMINAL_CHANGED, TerminalClose, affected_tabs, can_end, close_by_button, close_kept_tab,
    end_request, end_session_question, ended_now, link_after_failed_login, quiet_try_due,
    reading_source, retry_unreachable, sibling_profile, sibling_request, still_attached,
    tab_kept_source, tab_on_host, unreachable_link,
};
use muxus_app::state::kept_tabs::{follow_tmux_reading, profile_on, tmux_target};
use muxus_app::state::pane_actions::{
    KeptTabCloseAction, is_kept_tab, member_name, shows_kept_terminal, split_session,
    split_session_to_tab_view,
};
use muxus_app::state::session_actions::{
    connect_target, open_like, open_or_replace, split_active_pane, split_beside,
    split_copies_session, split_tab_view,
};
use muxus_app::state::tab_views::can_add_tab_view;
use muxus_app::state::tabs::{TabPatch, TabStatus, TerminalTab};
use muxus_app::state::workspace_layout::{PaneDirection, find_pane};
use muxus_core::environments::{EnvironmentProvider, HostEnvironment};
use muxus_core::protocol::TerminalClientMessage;
use muxus_core::tmux::{
    SessionServer, TmuxAction, TmuxActionResponse, TmuxPane, TmuxReadingResponse, TmuxSession,
};
use muxus_core::wsl::wsl_distribution_of;
use muxus_session::environments::EnvironmentSource;
use muxus_session::{SessionEvent, SessionHandle};
use muxus_store::prefs::state::{LocalShellProfileConfig, NewTerminalKind};
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Styled, Subscription,
    Task, Window, div, px,
};
use muxus_ui::label::paragraph;
use muxus_ui::theme::{ActiveTheme, Status};
use muxus_ui::widgets::button::ButtonTint;
use muxus_ui::widgets::dialog::{
    compact_dialog_actions, compact_dialog_paper, compact_dialog_title, modal,
};
use muxus_ui::widgets::{Button, ButtonColor, IconButton};

use crate::ui::confirm::ConfirmAction;
use crate::ui::prompts::{PromptReply, SessionPrompt};
use crate::ui::shell::AppShell;
use crate::ui::sidebar::now_ms;
use crate::ui::sidebar_feed::kept_hosts;
use crate::ui::sidebar_menus::KeptAsk;

/// Where the requests about kept sessions go: the backend, and in the window's tests
/// answers that stand in for a server. A test build has no way to the backend from here:
/// on this computer the backend would run the tmux of whoever runs the tests.
#[derive(Clone)]
pub(crate) enum KeptApi {
    #[cfg(not(test))]
    Backend(muxus_session::Backend),
    #[cfg(test)]
    StandIn(std::sync::Arc<StandIn>),
}

impl TmuxApi for KeptApi {
    async fn sessions(
        &self,
        source: EnvironmentSource,
        fresh: bool,
    ) -> Result<TmuxReadingResponse, String> {
        match self {
            #[cfg(not(test))]
            KeptApi::Backend(backend) => TmuxApi::sessions(backend, source, fresh).await,
            #[cfg(test)]
            KeptApi::StandIn(server) => {
                let _ = fresh;
                server.sessions(source)
            }
        }
    }

    async fn act(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> Result<TmuxActionResponse, String> {
        match self {
            #[cfg(not(test))]
            KeptApi::Backend(backend) => TmuxApi::act(backend, source, action).await,
            #[cfg(test)]
            KeptApi::StandIn(server) => server.act(source, action),
        }
    }
}

/// A reading that did not come back: what was said, and the status it was refused with
/// where the backend gave one.
pub(crate) struct ReadingFailed {
    pub said: String,
    pub status: Option<u16>,
}

impl KeptApi {
    /// Look for a place's sessions (`fetchKeptSessions`). A failure keeps its status: a
    /// connection that is gone (404) and a distribution that stopped (409) are not a
    /// reading that slipped.
    async fn read(
        &self,
        source: EnvironmentSource,
        fresh: bool,
    ) -> Result<TmuxReadingResponse, ReadingFailed> {
        match self {
            #[cfg(not(test))]
            KeptApi::Backend(backend) => {
                let read = backend.tmux_sessions(source, fresh).await;
                read.map_err(|error| ReadingFailed {
                    said: error.message,
                    status: Some(error.status),
                })
            }
            #[cfg(test)]
            KeptApi::StandIn(server) => {
                let _ = fresh;
                let status = server.refused.lock().unwrap().get(&source).copied();
                let read = server.sessions(source);
                match status {
                    Some(status) => Err(ReadingFailed {
                        said: "the place refused".into(),
                        status: Some(status),
                    }),
                    None => read.map_err(|said| ReadingFailed { said, status: None }),
                }
            }
        }
    }
}

/// A server's answers as a test gives them, and what the window asked.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct StandIn {
    /// Every action asked for: over which login, and the request as it goes over the wire.
    pub asked: std::sync::Mutex<Vec<(EnvironmentSource, serde_json::Value)>>,
    /// The answers to the actions, in the order they are asked. One more is refused.
    pub answers: std::sync::Mutex<std::collections::VecDeque<Result<TmuxActionResponse, String>>>,
    /// What each place keeps; one that is not here cannot be read.
    pub kept: std::sync::Mutex<HashMap<EnvironmentSource, Result<TmuxReadingResponse, String>>>,
    /// Every reading asked for.
    pub read: std::sync::Mutex<Vec<EnvironmentSource>>,
    /// The places that refuse a reading, with the status they refuse it with.
    pub refused: std::sync::Mutex<HashMap<EnvironmentSource, u16>>,
}

#[cfg(test)]
impl StandIn {
    fn sessions(&self, source: EnvironmentSource) -> Result<TmuxReadingResponse, String> {
        self.read.lock().unwrap().push(source.clone());
        let kept = self.kept.lock().unwrap();
        kept.get(&source)
            .cloned()
            .unwrap_or_else(|| Err("no server stands in for this place".into()))
    }

    fn act(
        &self,
        source: EnvironmentSource,
        action: TmuxAction,
    ) -> Result<TmuxActionResponse, String> {
        self.asked.lock().unwrap().push((source, action.to_wire()));
        let answer = self.answers.lock().unwrap().pop_front();
        answer.unwrap_or_else(|| Err("no answer stands in for this request".into()))
    }
}

/// A connection the window made for a host's sessions and holds without a terminal. Letting
/// go of it closes the connection.
struct KeptConnection {
    conn_id: String,
    /// Watches the connection until it ends, and holds it meanwhile.
    _watch: Task<()>,
}

/// What the window keeps for the sessions servers hold.
#[derive(Default)]
pub struct KeptState {
    /// The question about closing the tab of a kept terminal, and the tab as it was asked.
    closing: Option<(Entity<TerminalCloseDialog>, Subscription, TerminalTab)>,
    /// What the question on screen ends once it is confirmed.
    pending_end: Option<(TerminalTab, KeptEnd)>,
    /// "New tmux session": the name is asked for, and the host it starts on.
    naming: Option<(Entity<TmuxDialog>, Subscription, ListedHost)>,
    /// Hosts with a reading on the way.
    reading: HashSet<String>,
    failed: FailedReadings,
    /// Hosts read again shortly for news of their server, and whether more came meanwhile.
    news: HashMap<String, (bool, Task<()>)>,
    /// Connections held for hosts, by host key.
    held: HashMap<String, KeptConnection>,
    /// Logins under way, by host key: dropping one gives it up. `true` for one a person
    /// waits for.
    dialing: HashMap<String, (bool, Task<()>)>,
    /// What the background tried for each host in this run.
    quiet: HashMap<String, QuietTries>,
    /// Hosts the person disconnected from: the background leaves them alone.
    released: HashSet<String>,
    /// The connection of a tab the window last tried to hold on to, by host key.
    adoption_tried: HashMap<String, String>,
    /// The Workloads reading of each host that was last taken for its tmux, by its time.
    taken: HashMap<String, u64>,
    /// The stored list as it was last read or written.
    stored: Option<String>,
    /// The look at the listed hosts every few seconds.
    watch: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) stand_in: Option<std::sync::Arc<StandIn>>,
}

/// What opens with the terminal a server made beside a tab's own.
pub(crate) enum SiblingUse {
    /// A tab called and colored like the one it duplicates.
    Duplicate,
    /// A pane on that side of the tab, or in the place of the pane `replace` that asked.
    Beside {
        direction: PaneDirection,
        replace: Option<String>,
    },
    /// A new tab view on the right of the tab's own.
    TabView,
    /// The pane that was split off for it, if it is still there.
    InPane(String),
}

/// How the question about closing a kept terminal's tab ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TerminalCloseAnswer {
    Detach,
    End,
    /// The small button beside the title: nothing closes, and Settings open on the choice.
    ChangeDefault,
    Dismissed,
}

/// `TerminalCloseBody`: "Close “…”?" with the session beneath, "End terminal" on the left,
/// "Cancel" and "Detach" on the right. Enter detaches, Escape leaves the tab open.
pub(crate) struct TerminalCloseDialog {
    pub question: TerminalClose,
    focus: FocusHandle,
}

impl EventEmitter<TerminalCloseAnswer> for TerminalCloseDialog {}

impl Focusable for TerminalCloseDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The block padding that makes a small button 32px tall (`closeActions`).
const BUTTON_PAD: f32 = (32. - 13. * 1.75) / 2.;

impl TerminalCloseDialog {
    fn new(question: TerminalClose, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { question, focus }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let answer = match event.keystroke.key.as_str() {
            // The keyboard starts on "Detach".
            "enter" => TerminalCloseAnswer::Detach,
            "escape" => TerminalCloseAnswer::Dismissed,
            _ => return,
        };
        cx.stop_propagation();
        cx.emit(answer);
    }
}

impl Render for TerminalCloseDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let palette = theme.palette;
        let body2 = theme.typography.body2;
        let close = cx.entity().downgrade();
        let on_close = move |_: &mut Window, cx: &mut App| {
            let _ = close.update(cx, |_, cx| cx.emit(TerminalCloseAnswer::Dismissed));
        };
        let error = theme.status_text_color(Status::Error);
        let end = Button::new("terminal-close-end", END_TERMINAL)
            .color(ButtonColor::Error)
            .tint(ButtonTint {
                ink: error,
                border: None,
                background: Some(palette.action.hover),
                hover_border: None,
                hover_background: Some(alpha(palette.error.main, palette.action.hover_opacity)),
            })
            .padding_x(10.)
            .padding_y(BUTTON_PAD)
            .tooltip(END_TERMINAL_HINT)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalCloseAnswer::End)));
        let cancel = Button::new("terminal-close-cancel", "Cancel")
            .color(ButtonColor::Inherit)
            .padding_y(BUTTON_PAD)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalCloseAnswer::Dismissed)));
        let detach = Button::new("terminal-close-detach", DETACH)
            .contained()
            .disable_elevation()
            .padding_x(16.)
            .padding_y(BUTTON_PAD)
            .tooltip(DETACH_HINT)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalCloseAnswer::Detach)));
        let settings = IconButton::new("terminal-close-default", "SettingsOutlined")
            .icon_size(18.)
            .ink(palette.text.secondary)
            .tooltip(CHANGE_DEFAULT)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalCloseAnswer::ChangeDefault)));
        let paper = compact_dialog_paper(&theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        compact_dialog_title(&theme)
                            .flex_1()
                            .min_w_0()
                            .child(self.question.heading()),
                    )
                    .child(div().flex_none().mr(px(-6.)).child(settings)),
            )
            .child(
                div().mt(px(4.)).child(
                    paragraph(self.question.session.clone())
                        .size(body2.size)
                        .line_height(body2.line_height)
                        .color(palette.text.secondary),
                ),
            )
            .child(
                compact_dialog_actions()
                    .child(div().mr_auto().child(end))
                    .child(div().flex().gap(px(8.)).child(cancel).child(detach)),
            );
        div()
            .id("terminal-close-dialog")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .child(modal(paper, Some(Rc::new(on_close))))
    }
}

/// The SSH profile a host's sessions connect with, where it has one.
fn ssh_profile_of(host: &ListedHost) -> Option<muxus_app::model::SshProfile> {
    let profile = host.rest.get("profile")?.clone();
    match serde_json::from_value::<SessionProfile>(profile).ok()? {
        SessionProfile::Ssh(ssh) => Some(ssh),
        _ => None,
    }
}

impl AppShell {
    /// Where requests about kept sessions go; none without the backend.
    #[cfg(not(test))]
    fn kept_api(&self) -> Option<KeptApi> {
        self.data.backend().map(KeptApi::Backend)
    }

    /// In a test of the window the answers of a server are stood in, and no request ever
    /// goes to the backend: a window whose test gave it no answers has every request
    /// refused.
    #[cfg(test)]
    fn kept_api(&self) -> Option<KeptApi> {
        let server = self.kept.stand_in.clone().unwrap_or_default();
        Some(KeptApi::StandIn(server))
    }

    /// Ask the server that keeps a terminal for something, by its kind. The error is what
    /// to show. A Rex server's requests are answered here once its package is in.
    async fn ask_kept_server(
        api: KeptApi,
        source: Option<EnvironmentSource>,
        request: KeptRequest,
    ) -> Result<TmuxActionResponse, String> {
        match request {
            KeptRequest::Tmux(action) => act_for_tab(&api, source, action).await,
        }
    }

    /// The question of this module that is on screen, over the window.
    pub(crate) fn render_kept_dialogs(&self) -> Vec<AnyElement> {
        let closing = self.kept.closing.as_ref();
        let naming = self.kept.naming.as_ref();
        closing
            .map(|(dialog, _, _)| dialog.clone().into_any_element())
            .into_iter()
            .chain(naming.map(|(dialog, _, _)| dialog.clone().into_any_element()))
            .collect()
    }

    // --- Closing and ending ---------------------------------------------------------------

    /// `requestCloseTabTerminal`: the × of a tab, on its strip or on the heading of its pane.
    /// For a live terminal a server keeps the preference decides: ask, detach or end. Every
    /// other tab closes the window's way, and so does every other close of such a tab (the
    /// menus' rows, the shortcuts, closing a pane), which only detaches.
    pub(crate) fn request_close_tab_terminal(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let action = self.prefs.kept_tab_close_action;
        match close_by_button(&tab, &self.tabs.tabs, action, self.prefs.confirm_rex_end) {
            KeptClose::Plain => self.request_close_tabs(vec![tab.id], window, cx),
            plan => self.run_kept_close(tab, plan, window, cx),
        }
    }

    /// "End terminal…" of a tab's menu (`closeKeptTab(tab, memberName(tab, tabs), 'end')`).
    pub(crate) fn end_tab_terminal(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let title = member_name(&tab, Some(&self.tabs.tabs));
        let confirm = self.prefs.confirm_rex_end;
        let plan = close_kept_tab(&tab, &title, KeptTabCloseAction::End, confirm);
        self.run_kept_close(tab, plan, window, cx);
    }

    fn run_kept_close(
        &mut self,
        tab: TerminalTab,
        plan: KeptClose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match plan {
            KeptClose::Plain => {}
            KeptClose::Detach => self.close_kept_attachment(tab, KeptEnd::Detach, window, cx),
            KeptClose::End(None) => {
                self.close_kept_attachment(tab, KeptEnd::CloseTerminal, window, cx)
            }
            KeptClose::End(Some(question)) => {
                self.kept.pending_end = Some((tab, KeptEnd::CloseTerminal));
                self.ask(&question, ConfirmAction::EndKept, window, cx);
            }
            KeptClose::Choose(question) => {
                self.menu = None;
                let dialog = cx.new(|cx| TerminalCloseDialog::new(question, window, cx));
                let subscription = cx.subscribe_in(&dialog, window, Self::on_terminal_close_answer);
                self.kept.closing = Some((dialog, subscription, tab));
                cx.notify();
            }
        }
    }

    fn on_terminal_close_answer(
        &mut self,
        _: &Entity<TerminalCloseDialog>,
        answer: &TerminalCloseAnswer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, tab)) = self.kept.closing.take() else {
            return;
        };
        // The keyboard goes back to the active terminal.
        self.focused_tab = None;
        match answer {
            TerminalCloseAnswer::Detach => {
                self.close_kept_attachment(tab, KeptEnd::Detach, window, cx)
            }
            // Choosing it here already confirms it.
            TerminalCloseAnswer::End => {
                self.close_kept_attachment(tab, KeptEnd::CloseTerminal, window, cx)
            }
            TerminalCloseAnswer::ChangeDefault => {
                self.open_settings(Some(SettingsTarget::section(SettingsSection::Rex)), cx)
            }
            TerminalCloseAnswer::Dismissed => {}
        }
        cx.notify();
    }

    /// `askEndGroupSession`: "End session…" of a group's menu, for the tab of the group
    /// that can end it.
    pub(crate) fn ask_end_group_session(
        &mut self,
        tab_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        match end_session_question(&tab, self.prefs.confirm_rex_end) {
            None => {}
            Some(None) => self.close_kept_attachment(tab, KeptEnd::EndSession, window, cx),
            Some(Some(question)) => {
                self.kept.pending_end = Some((tab, KeptEnd::EndSession));
                self.ask(&question, ConfirmAction::EndKept, window, cx);
            }
        }
    }

    /// The question before an ending was answered with yes (`ConfirmAction::EndKept`).
    pub(crate) fn end_kept_confirmed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((tab, how)) = self.kept.pending_end.take() {
            self.close_kept_attachment(tab, how, window, cx);
        }
    }

    /// `closeKeptAttachment`: detach `tab`, end its terminal or end its session, over the
    /// tab's own login. `tab` is the tab as it was when this was asked for: one that shows
    /// something else by now is left alone, and so is everything if unsaved files of the
    /// tabs that would close are kept.
    fn close_kept_attachment(
        &mut self,
        tab: TerminalTab,
        how: KeptEnd,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !can_end(&tab, how) {
            return;
        }
        let affected = affected_tabs(&self.tabs.tabs, &tab, how);
        let ids = affected.iter().map(|tab| tab.id.clone()).collect();
        self.after_unsaved_files(ids, window, cx, move |this, _, cx| {
            if !still_attached(&this.tabs.tabs, &tab) {
                return this.show_toast(Status::Warning, TERMINAL_CHANGED, cx);
            }
            let Some(request) = end_request(&tab, how) else {
                if how == KeptEnd::Detach {
                    this.close_tabs_now(std::slice::from_ref(&tab.id), cx);
                }
                return;
            };
            let Some(api) = this.kept_api() else {
                return;
            };
            let host = this.kept_host_of_tab(&tab, cx);
            let source = tab_kept_source(&tab);
            cx.spawn(async move |this, cx| {
                let ended = Self::ask_kept_server(api, source, request).await;
                let _ = this.update(cx, |this, cx| {
                    match ended {
                        Ok(_) => {
                            let gone = ended_now(&this.tabs.tabs, &affected);
                            this.close_tabs_now(&gone, cx);
                        }
                        Err(said) => this.show_toast(Status::Error, said, cx),
                    }
                    // The lists say what is left without waiting for the next look.
                    if let Some(host) = host {
                        this.refresh_kept(&host, false, cx).detach();
                    }
                });
            })
            .detach();
        });
    }

    // --- Another terminal of the session -------------------------------------------------

    /// `rexSiblingProfile`, and what its caller opens with the answer: ask the server of
    /// the terminal `tab_id` shows for another one in its session, split off on `direction`
    /// or in a window of its own, and open it as `then` says. A refusal is said and opens
    /// nothing.
    pub(crate) fn kept_sibling(
        &mut self,
        tab_id: &str,
        direction: Option<PaneDirection>,
        then: SiblingUse,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab(tab_id).cloned() else {
            return;
        };
        let (Some(profile), Some(request), Some(api)) = (
            tab.profile.clone(),
            sibling_request(&tab, direction),
            self.kept_api(),
        ) else {
            return;
        };
        let source = tab_kept_source(&tab);
        cx.spawn(async move |this, cx| {
            let made = Self::ask_kept_server(api, source, request).await;
            let sibling = made.and_then(|answer| sibling_profile(&profile, &answer));
            let _ = this.update(cx, |this, cx| match sibling {
                Ok(sibling) => this.open_kept_sibling(&tab, sibling, then, cx),
                Err(said) => this.show_toast(Status::Error, said, cx),
            });
        })
        .detach();
    }

    fn open_kept_sibling(
        &mut self,
        tab: &TerminalTab,
        sibling: SessionProfile,
        then: SiblingUse,
        cx: &mut Context<Self>,
    ) {
        match then {
            SiblingUse::Duplicate => {
                open_like(&mut self.tabs, tab, sibling);
            }
            SiblingUse::Beside { direction, replace } => {
                split_session(
                    &mut self.tabs,
                    &tab.id,
                    Some(sibling),
                    direction,
                    replace.as_deref(),
                );
                self.drop_filled_pages();
            }
            SiblingUse::TabView => {
                split_session_to_tab_view(&mut self.tabs, &tab.id, Some(sibling));
            }
            // The pane may have been closed while the server answered.
            SiblingUse::InPane(pane) => {
                if find_pane(&self.tabs.root, &pane).is_none() {
                    return;
                }
                self.tabs.focus_pane(&pane);
                open_like(&mut self.tabs, tab, sibling);
            }
        }
        self.tabs_changed(cx);
    }

    /// `duplicateTab`: a terminal a server keeps would only mirror itself, so its duplicate
    /// is a new terminal in its session.
    pub(crate) fn duplicate_tab_here(&mut self, tab_id: &str, cx: &mut Context<Self>) -> bool {
        let kept = self
            .tabs
            .tab(tab_id)
            .is_some_and(|tab| tab.tool.is_none() && shows_kept_terminal(tab));
        if kept {
            self.kept_sibling(tab_id, None, SiblingUse::Duplicate, cx);
            return true;
        }
        self.tabs.duplicate_tab(tab_id)
    }

    /// `splitBeside`: a pane beside a tab of the single strip. The session of a kept
    /// terminal is copied by its server, which splits the terminal the way the pane is.
    pub(crate) fn split_beside_here(
        &mut self,
        source: Option<&str>,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) {
        let inherits = self.prefs.split_inherits_session;
        let kept = source
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| split_copies_session(Some(tab), inherits) && is_kept_tab(tab));
        match kept.map(|tab| tab.id.clone()) {
            Some(id) => {
                let then = SiblingUse::Beside {
                    direction,
                    replace: None,
                };
                self.kept_sibling(&id, Some(direction), then, cx);
            }
            None => split_beside(&mut self.tabs, source, direction, inherits, None),
        }
    }

    /// `splitTabView`: the row of tabs split beside a tab.
    pub(crate) fn split_tab_view_here(&mut self, source: Option<&str>, cx: &mut Context<Self>) {
        let inherits = self.prefs.split_inherits_session;
        let kept = source
            .and_then(|id| self.tabs.tab(id))
            .filter(|tab| split_copies_session(Some(tab), inherits) && is_kept_tab(tab));
        match kept.map(|tab| tab.id.clone()) {
            Some(id) => self.kept_sibling(&id, None, SiblingUse::TabView, cx),
            None => split_tab_view(&mut self.tabs, source, inherits, None),
        }
    }

    /// `splitTabPane`: the pane a tab is shown in, from a menu of the tab or of what it
    /// shows.
    pub(crate) fn split_tab_pane_here(
        &mut self,
        tab_id: &str,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tabs.tab(tab_id).is_none() {
            return false;
        }
        if self.tabs.groups.is_some() {
            self.split_beside_here(Some(tab_id), direction, cx);
            return true;
        }
        // A pane with a strip of its own splits around the tab it shows.
        self.tabs.activate(tab_id);
        self.split_active_pane_here(direction, cx)
    }

    /// `splitActivePane`: the focused pane is split at once, and the terminal the server
    /// split off for it opens there when the server has answered.
    pub(crate) fn split_active_pane_here(
        &mut self,
        direction: PaneDirection,
        cx: &mut Context<Self>,
    ) -> bool {
        let source = self.tabs.active_tab().cloned();
        if self.tabs.groups.is_some() {
            let source = source.as_ref().map(|tab| tab.id.as_str());
            self.split_beside_here(source, direction, cx);
            return true;
        }
        let inherits = self.prefs.split_inherits_session;
        if !split_active_pane(&mut self.tabs, direction, inherits, None) {
            return false;
        }
        if let Some(source) = source
            .filter(|tab| split_copies_session(Some(tab), inherits) && shows_kept_terminal(tab))
        {
            let pane = self.tabs.active_pane_id.clone();
            self.kept_sibling(&source.id, Some(direction), SiblingUse::InPane(pane), cx);
        }
        true
    }

    /// The commands of the keymap that copy the focused tab's session, where that tab
    /// shows a terminal a server keeps; None for every other command and tab, which the
    /// keymap runs itself.
    pub(crate) fn run_kept_command(&mut self, id: &str, cx: &mut Context<Self>) -> Option<bool> {
        let active = self
            .tabs
            .active_tab()
            .filter(|tab| is_kept_tab(tab))?
            .id
            .clone();
        let direction = match id {
            "pane.split.left" => Some(PaneDirection::Left),
            "pane.split.right" => Some(PaneDirection::Right),
            "pane.split.up" => Some(PaneDirection::Up),
            "pane.split.down" => Some(PaneDirection::Down),
            _ => None,
        };
        if let Some(direction) = direction {
            return Some(self.split_active_pane_here(direction, cx));
        }
        match id {
            "tab.duplicate" => Some(self.duplicate_tab_here(&active, cx)),
            "tab-view.split" => {
                let may = can_add_tab_view(&self.tabs.tab_views);
                if may {
                    self.split_tab_view_here(Some(&active), cx);
                }
                Some(may)
            }
            _ => None,
        }
    }
}

// --- What hosts keep ---------------------------------------------------------------------

impl AppShell {
    /// Once, when the window opens: take over what was remembered of the hosts, and look at
    /// the listed ones every few seconds while the window is on screen
    /// (`useSidebarSessions`'s `tend`).
    pub(crate) fn start_kept_sessions(&mut self, cx: &mut Context<Self>) {
        if let Some(backend) = self.data.backend() {
            cx.spawn(async move |this, cx| {
                let item = backend.client_state_item(HOSTS_STORAGE_NAME).await;
                let _ = this.update(cx, |this, cx| {
                    let kept = kept_hosts(cx);
                    // Another window of this run has it already, and fresher.
                    if kept.order.is_empty() && kept.collapsed.is_empty() {
                        kept.take_item(item.ok().flatten().as_deref());
                    }
                    this.kept.stored = Some(kept_hosts(cx).to_item());
                    this.tend_kept_hosts(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        self.kept.watch = Some(cx.spawn(async move |this, cx| {
            let mut seen = true;
            loop {
                let tick = Duration::from_millis(TEND_MS);
                cx.background_executor().timer(tick).await;
                let alive = this.update(cx, |this, cx| {
                    let visible = this.window_visible;
                    // Back on screen, perhaps on another network: hosts that could not be
                    // reached are tried at this look.
                    if visible && !seen {
                        retry_unreachable(&mut this.kept.quiet, now_ms());
                    }
                    seen = visible;
                    if visible {
                        this.follow_read_environments(cx);
                        this.tend_kept_hosts(cx);
                    }
                    this.kept_store_changed(cx);
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    /// Write the list of what hosts keep where it changed since it was last read or
    /// written (`muxus-rex-hosts` of the client state), and draw what shows it.
    pub(crate) fn kept_store_changed(&mut self, cx: &mut Context<Self>) {
        let item = kept_hosts(cx).to_item();
        // Not read yet: what is stored must not be written over.
        if self.kept.stored.is_none() || self.kept.stored.as_deref() == Some(item.as_str()) {
            return;
        }
        self.kept.stored = Some(item.clone());
        if let Some(backend) = self.data.backend() {
            cx.spawn(async move |_, _| {
                let _ = backend
                    .set_client_state_item(HOSTS_STORAGE_NAME, Some(&item))
                    .await;
            })
            .detach();
        }
        cx.notify();
    }

    /// This computer, the sidebar's hosts that run commands with the WSL distributions
    /// among them, and the hosts something was found on that the sidebar does not list.
    fn kept_candidates(&self, cx: &mut Context<Self>) -> Vec<ListedHost> {
        let mut hosts = vec![ListedHost::local()];
        hosts.extend(self.kept_rows(cx).into_values());
        let kept = kept_hosts(cx);
        for key in &kept.order {
            if let Some(record) = kept.hosts.get(key)
                && !hosts.iter().any(|host| host.key == *key)
            {
                hosts.push(record.host());
            }
        }
        hosts
    }

    /// The hosts that have a row, by their key: the saved ones and those of the SSH
    /// configuration, and the WSL distributions listed as hosts (`useListedHosts`).
    pub(crate) fn kept_rows(&self, cx: &App) -> HashMap<String, ListedHost> {
        let sidebar = self.sidebar.read(cx);
        let listed = sidebar.all_hosts();
        let rows = listed.iter().chain(&sidebar.wsl_listing().hosts);
        rows.filter_map(listed_host_for_managed)
            .map(|host| (host.key.clone(), host))
            .collect()
    }

    /// The host with this key, as the sidebar has it now.
    pub(crate) fn kept_host(&self, key: &str, cx: &mut Context<Self>) -> Option<ListedHost> {
        self.kept_candidates(cx)
            .into_iter()
            .find(|host| host.key == key)
    }

    /// `rexHostOfTab`: the host whose sessions are remembered that a tab is attached to.
    pub(crate) fn kept_host_of_tab(
        &self,
        tab: &TerminalTab,
        cx: &mut Context<Self>,
    ) -> Option<ListedHost> {
        let kept = kept_hosts(cx);
        let mut hosts = kept.hosts.values().map(|record| record.host());
        hosts.find(|host| tmux_target(tab, host).is_some())
    }

    /// Where a host is read now (`environmentSource`): this computer, a tab's connection,
    /// the connection the window holds for the host's sessions, or a WSL distribution
    /// while it runs. A stopped distribution is started only for something a person asked
    /// for (`interactive`), never to look into it.
    fn kept_source(
        &self,
        host: &ListedHost,
        interactive: bool,
        cx: &App,
    ) -> Option<EnvironmentSource> {
        if let Some(distribution) = host.wsl() {
            let listing = self.sidebar.read(cx).wsl_listing();
            return wsl_source(&listing.distributions, distribution, interactive);
        }
        reading_source(&self.tabs.tabs, host).or_else(|| {
            let held = self.kept.held.get(&host.key)?;
            Some(EnvironmentSource::ssh(held.conn_id.clone()))
        })
    }

    /// `refreshRex`: read what a host keeps again over whatever connection there is, and
    /// remember it. `fresh` asks the host itself where a reading of the last seconds would
    /// do. Nothing while a reading of the host is on its way.
    pub(crate) fn refresh_kept(
        &mut self,
        host: &ListedHost,
        fresh: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        self.read_kept(host, fresh, false, cx)
    }

    /// The reading itself. `started` says that something a person asked for has just run
    /// in the host, so a WSL distribution is read whatever its last listing said of it.
    fn read_kept(
        &mut self,
        host: &ListedHost,
        fresh: bool,
        started: bool,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let key = host.key.clone();
        if self.kept.reading.contains(&key) {
            return Task::ready(());
        }
        let Some(api) = self.kept_api() else {
            return Task::ready(());
        };
        let Some(source) = self.kept_source(host, started, cx) else {
            let kept = kept_hosts(cx);
            let live = |link: &KeptLink| link.state == KeptLinkState::Live;
            // What a stopped distribution kept is gone with it.
            let mut changed = host.wsl().is_some() && kept.stopped(&key, now_ms());
            if kept.links.get(&key).is_some_and(live) {
                changed |= kept.set_link(&key, KeptLink::of(KeptLinkState::Offline));
            }
            if changed {
                self.kept_store_changed(cx);
                cx.notify();
            }
            return Task::ready(());
        };
        self.kept.reading.insert(key);
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            let reading = api.read(source.clone(), fresh).await;
            let _ = this.update(cx, |this, cx| {
                this.kept_was_read(&host, &source, reading, cx)
            });
        })
    }

    fn kept_was_read(
        &mut self,
        host: &ListedHost,
        source: &EnvironmentSource,
        reading: Result<TmuxReadingResponse, ReadingFailed>,
        cx: &mut Context<Self>,
    ) {
        let key = host.key.as_str();
        self.kept.reading.remove(key);
        match (reading, source) {
            (Ok(reading), _) => {
                self.kept.failed.read(key);
                let (found, problem) = found_of(&reading);
                self.remember_kept(host, &found, problem, cx);
            }
            // The connection the reading went over is gone: the next look finds another, or
            // none (`dropConnection`).
            (Err(failed), source) if failed.status == Some(404) => {
                let held = |held: &KeptConnection| matches!(source, EnvironmentSource::Ssh { conn_id } if *conn_id == held.conn_id);
                if self.kept.held.get(key).is_some_and(held) {
                    self.kept.held.remove(key);
                }
            }
            // The distribution stopped since it was last listed, and what it kept with it.
            (Err(failed), EnvironmentSource::Wsl { .. }) if failed.status == Some(409) => {
                let kept = kept_hosts(cx);
                kept.stopped(key, now_ms());
                kept.set_link(key, KeptLink::of(KeptLinkState::Offline));
                refresh_wsl_distributions(cx);
            }
            // One slip is let pass; after two in a row the list says that it is not current.
            (Err(failed), _) => {
                if let Some(link) = self.kept.failed.failed(key, &failed.said) {
                    kept_hosts(cx).set_link(key, link);
                }
            }
        }
        self.kept_store_changed(cx);
        cx.notify();
    }

    /// The distributions that were just seen to run while workloads are not looked for:
    /// their sessions are read (`refreshRex` in the WSL effect of
    /// `useEnvironmentDiscovery`, `WslFollowed::read`).
    pub(crate) fn read_kept_of(&mut self, hosts: &[EnvironmentHost], cx: &mut Context<Self>) {
        for host in hosts {
            if let Some(host) = self.kept_host(&host.key, cx) {
                self.refresh_kept(&host, false, cx).detach();
            }
        }
    }

    /// Keep what a reading found on a host, say so on its row, and let its tabs follow.
    fn remember_kept(
        &mut self,
        host: &ListedHost,
        found: &TmuxFound,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let key = host.key.as_str();
        let kept = kept_hosts(cx);
        let previous = kept.hosts.get(key).cloned();
        kept.remember(key, remember_tmux(host, previous.as_ref(), found, now_ms()));
        let record = kept.hosts.get(key).cloned();
        if record.is_some() || problem.is_some() {
            kept.set_link(
                key,
                KeptLink {
                    state: KeptLinkState::Live,
                    reason: None,
                    problem: problem.clone(),
                },
            );
        }
        // Nothing there keeps a session, or no longer: nothing to stay connected for.
        if !record_keeps_sessions(record.as_ref()) && problem.is_none() {
            self.stop_keeping_kept(key);
        }
        // `followRexReading`: the tabs of its sessions are called what the server says now.
        let sessions = |record: &Option<_>| {
            record.as_ref().map(
                |record: &muxus_app::features::tmux::records::TmuxHostRecord| {
                    record.sessions.clone()
                },
            )
        };
        if let Some(record) = &record
            && sessions(&previous) != Some(record.sessions.clone())
            && follow_tmux_reading(&mut self.tabs, host, &record.tmux_sessions())
        {
            self.tabs_changed(cx);
        }
    }

    /// What the Workloads readings found of tmux is remembered beyond them: the sidebar
    /// lists it (`readHost` of `environments.ts`). Each reading is taken once.
    fn follow_read_environments(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = self.environments_hub(cx) else {
            return;
        };
        let read: Vec<_> = hub
            .read(cx)
            .store()
            .entries()
            .filter(|entry| entry.status == EnvironmentStatus::Ready)
            .filter_map(|entry| {
                let at = entry.sampled_at?;
                (self.kept.taken.get(entry.key()) != Some(&at)).then(|| {
                    let tmux = entry.environments.iter().find_map(|found| match found {
                        HostEnvironment::Tmux(tmux) => Some(tmux.clone()),
                        _ => None,
                    });
                    let provider = |problem: &muxus_core::environments::EnvironmentProblem| {
                        problem.provider == EnvironmentProvider::Tmux
                    };
                    let unread = entry.problems.iter().any(provider);
                    (entry.key().to_owned(), at, tmux, unread)
                })
            })
            .collect();
        for (key, at, tmux, unread) in read {
            self.kept.taken.insert(key.clone(), at);
            let known = kept_hosts(cx).hosts.contains_key(&key);
            if tmux.is_none() && !known {
                continue;
            }
            let Some(host) = self.kept_host(&key, cx) else {
                continue;
            };
            let found = match tmux {
                _ if unread => TmuxFound::Unread,
                Some(tmux) => TmuxFound::Found(tmux),
                None => TmuxFound::Absent,
            };
            self.remember_kept(&host, &found, None, cx);
        }
    }

    /// `readForNews`: a host's server said that something changed, so the host is read
    /// again right away, once for a burst of news and once more for what came meanwhile.
    pub(crate) fn read_kept_for_news(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let key = host.key.clone();
        if let Some((again, _)) = self.kept.news.get_mut(&key) {
            *again = true;
            return;
        }
        // A reading that is on its way may have been taken before the news.
        let again = self.kept.reading.contains(&key);
        let later = host.clone();
        let timer = cx.spawn(async move |this, cx| {
            let wait = Duration::from_millis(NEWS_READ_MS);
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if let Some((true, _)) = this.kept.news.remove(&later.key) {
                    this.read_kept_for_news(&later, cx);
                }
            });
        });
        self.kept.news.insert(key, (again, timer));
        self.refresh_kept(host, false, cx).detach();
    }

    /// `rexTabNews`, the half that reads: the host of a tab whose server told news, where
    /// its sessions are remembered. The caller renames the tab from the name alone where
    /// they are not.
    pub(crate) fn kept_news_host(
        &self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<ListedHost> {
        let tab = self
            .tabs
            .tab(tab_id)
            .filter(|tab| shows_kept_terminal(tab))?;
        self.kept_host_of_tab(tab, cx)
    }

    /// Whether a host is kept current without a person: it is listed, was not disconnected
    /// from, and the setting or its own choice says so (`monitoring`).
    fn kept_monitoring(&self, host: &ListedHost, cx: &mut Context<Self>) -> bool {
        let stay = self.prefs.rex_stay_connected;
        !host.system_open_ssh
            && !self.kept.released.contains(&host.key)
            && keeps_current(kept_hosts(cx).hosts.get(&host.key), stay)
    }

    fn tend_kept_hosts(&mut self, cx: &mut Context<Self>) {
        let listed: Vec<String> = {
            let kept = kept_hosts(cx);
            let listed = |key: &&String| record_listed(kept.hosts.get(*key));
            kept.order.iter().filter(listed).cloned().collect()
        };
        for key in listed {
            if let Some(host) = self.kept_host(&key, cx) {
                self.tend_kept_host(&host, cx);
            }
        }
    }

    /// `tendRexHost`: one look at a host the lists show. One that can be read is read, and
    /// a connection a tab made to it is held on to where the host is kept current. One
    /// that cannot is connected to in the background when that is allowed, its login asks
    /// nothing and a try is due; else its row says that it is not connected.
    fn tend_kept_host(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let key = host.key.clone();
        let background = self.kept_monitoring(host, cx);
        if self.kept_source(host, false, cx).is_some() {
            self.refresh_kept(host, false, cx).detach();
            if !background || !host.is_remote() || self.kept.held.contains_key(&key) {
                return;
            }
            // Joins the tab's transport: no login, and none is attempted behind it.
            let tab = reading_source(&self.tabs.tabs, host);
            let Some(EnvironmentSource::Ssh { conn_id }) = tab else {
                return;
            };
            if self.kept.adoption_tried.get(&key) != Some(&conn_id) {
                self.kept.adoption_tried.insert(key, conn_id);
                self.connect_kept_host(host, true, cx).detach();
            }
            return;
        }
        // Never started for a list: what a stopped distribution kept is gone, and its row
        // says so.
        if host.wsl().is_some() {
            let kept = kept_hosts(cx);
            let mut changed = kept.stopped(&key, now_ms());
            changed |= kept.set_link(&key, KeptLink::of(KeptLinkState::Offline));
            if changed {
                self.kept_store_changed(cx);
                cx.notify();
            }
            return;
        }
        let kept = kept_hosts(cx);
        let asks = kept
            .hosts
            .get(&key)
            .is_some_and(|record| record.asks == Some(true));
        if let Some(link) = unreachable_link(kept.links.get(&key), asks, background) {
            kept.set_link(&key, link);
            cx.notify();
        }
        let quiet = |(asked, _): &(bool, Task<()>)| !asked;
        let running = self
            .kept
            .dialing
            .values()
            .filter(|dial| quiet(dial))
            .count();
        if background
            && !asks
            && !self.kept.dialing.contains_key(&key)
            && running < QUIET_PARALLEL
            && quiet_try_due(self.kept.quiet.get(&key), now_ms())
        {
            self.connect_kept_host(host, true, cx).detach();
        }
    }

    /// Let go of the connection held for a host's sessions. Tabs keep theirs
    /// (`stopKeepingRex`).
    fn stop_keeping_kept(&mut self, key: &str) {
        if let Some(held) = self.kept.held.remove(key) {
            drop(held);
        }
        self.kept.quiet.remove(key);
        self.kept.adoption_tried.remove(key);
    }

    /// `releaseAfterUse`: a login made for one reading, one command or one tab is let go
    /// of once that is done, unless the host is kept current. A tab opened just now makes
    /// its own connection: the login stays until it has, so it need not sign in twice.
    fn release_kept_after_use(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let key = host.key.as_str();
        if !self.kept.held.contains_key(key) || self.kept_monitoring(host, cx) {
            return;
        }
        let attaching = reading_source(&self.tabs.tabs, host).is_none()
            && self.tabs.tabs.iter().any(|tab| {
                tab.connect_on_mount
                    && tab.status == TabStatus::Connecting
                    && tab_on_host(tab, host)
            });
        if attaching {
            let host = host.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let _ = this.update(cx, |this, cx| this.release_kept_after_use(&host, cx));
            })
            .detach();
            return;
        }
        self.stop_keeping_kept(key);
        if self.kept_source(host, false, cx).is_none() {
            kept_hosts(cx).set_link(key, KeptLink::of(KeptLinkState::Offline));
            cx.notify();
        }
    }

    /// `ensureRexConnection` and `connectQuietly`: make sure the host can be read, with a
    /// login of the window's own where no tab is connected. A login a person asked for puts
    /// its questions in this window and says how it ended; a `quiet` one asks nothing and
    /// only its result shows. Resolves to whether the host was reached and read.
    pub(crate) fn connect_kept_host(
        &mut self,
        host: &ListedHost,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        let key = host.key.clone();
        if !quiet {
            // Asking for the host takes back an earlier "disconnect".
            self.kept.released.remove(&key);
            if self.kept_source(host, false, cx).is_some() {
                return Task::ready(true);
            }
        }
        // A test of the window logs in nowhere: what a server says is stood in.
        if cfg!(test) {
            return Task::ready(false);
        }
        let (Some(mut profile), Some(backend)) = (
            ssh_profile_of(host).filter(|_| !host.system_open_ssh),
            self.data.backend(),
        ) else {
            return Task::ready(false);
        };
        match self.kept.dialing.get(&key) {
            // A person waits for it already, and a background login is one too many.
            Some((true, _)) => return Task::ready(false),
            Some((false, _)) if quiet => return Task::ready(false),
            // A person's own attempt takes the place of the background's.
            _ => {}
        }
        profile.keepalive_interval_seconds = self.prefs.ssh_keepalive_field();
        let message = TerminalClientMessage::Dial {
            profile,
            quiet: quiet.then_some(true),
        };
        if !quiet {
            kept_hosts(cx).set_link(&key, KeptLink::of(KeptLinkState::Connecting));
            cx.notify();
        }
        let (done, reached) = async_channel::bounded::<bool>(1);
        let host = host.clone();
        let prompt_key = format!("kept:{key}");
        let asker = cx.entity().downgrade();
        let async_cx = cx.to_async();
        let dial_task = cx.spawn(async move |this, cx| {
            let asked = Rc::new(Cell::new(false));
            let dismissed = Rc::new(Cell::new(false));
            let ask = {
                let (asked, dismissed, key) =
                    (asked.clone(), dismissed.clone(), prompt_key.clone());
                move |prompt: DialPrompt| {
                    let (asked, dismissed) = (asked.clone(), dismissed.clone());
                    let (asker, mut async_cx, key) = (asker.clone(), async_cx.clone(), key.clone());
                    async move {
                        let auth = matches!(prompt, DialPrompt::Auth(_));
                        let no = if auth {
                            DialAnswer::Auth(None)
                        } else {
                            DialAnswer::HostKey(false)
                        };
                        if quiet {
                            // Nothing is answered in the background.
                            asked.set(true);
                            return no;
                        }
                        asked.set(asked.get() || auth);
                        let (reply, answer) = async_channel::bounded::<DialAnswer>(1);
                        let prompt = match prompt {
                            DialPrompt::Auth(info) => SessionPrompt::Auth(info),
                            DialPrompt::HostKey(challenge) => SessionPrompt::HostKey(challenge),
                        };
                        let _ = asker.update(&mut async_cx, |this, cx| {
                            this.queue_prompt(key, prompt, Some(PromptReply::Tunnel(reply)), cx)
                        });
                        let answer = answer.recv().await.unwrap_or(no);
                        match answer {
                            DialAnswer::Auth(None) => dismissed.set(true),
                            // A key that was accepted is known from now on: only a refusal
                            // leaves the question open.
                            DialAnswer::HostKey(false) => {
                                asked.set(true);
                                dismissed.set(true);
                            }
                            _ => {}
                        }
                        answer
                    }
                }
            };
            let dialed = dial(&backend, message, |_| {}, ask).await;
            let _ = this.update(cx, |this, cx| this.close_prompts_of(&prompt_key, cx));
            let (session, conn_id) = match dialed {
                Ok(dialed) => dialed,
                Err(error) => {
                    let own = error.cancelled || dismissed.get();
                    let _ = this.update(cx, |this, cx| {
                        this.kept_login_failed(&host, quiet, asked.get(), own, error.message, cx)
                    });
                    let _ = done.try_send(false);
                    return;
                }
            };
            let asked = asked.get();
            let _ = this.update(cx, |this, cx| {
                this.kept_connected(&host, conn_id, quiet, asked, done, cx)
            });
            // The connection is held until it ends by itself or is let go of.
            wait_closed(&session).await;
            let _ = this.update(cx, |this, cx| this.kept_connection_closed(&host, cx));
        });
        self.kept.dialing.insert(key, (!quiet, dial_task));
        cx.spawn(async move |_, _| reached.recv().await.unwrap_or(false))
    }

    /// A login got through: the connection is held from here on, and the host is read
    /// over it. `done` hears when that reading is in.
    fn kept_connected(
        &mut self,
        host: &ListedHost,
        conn_id: String,
        quiet: bool,
        asked: bool,
        done: async_channel::Sender<bool>,
        cx: &mut Context<Self>,
    ) {
        let key = host.key.clone();
        if let Some((_, watch)) = self.kept.dialing.remove(&key) {
            let held = KeptConnection {
                conn_id,
                _watch: watch,
            };
            self.kept.held.insert(key.clone(), held);
        }
        self.kept
            .quiet
            .insert(key.clone(), QuietTries::reached(now_ms()));
        if quiet && !self.kept_monitoring(host, cx) {
            // The host is no longer kept current: the login that finished late goes.
            self.release_kept_after_use(host, cx);
            let _ = done.try_send(false);
            return;
        }
        if quiet {
            kept_hosts(cx).set_asks(&key, false);
        }
        let read = self.refresh_kept(host, false, cx);
        cx.spawn(async move |this, cx| {
            read.await;
            let _ = this.update(cx, |this, cx| {
                let kept = kept_hosts(cx);
                if !quiet {
                    // After the reading: a host that was added just now is only known
                    // from there on.
                    kept.set_asks(&key, asked);
                }
                // Nothing was read over it after all: say so rather than leave "connecting".
                let connecting = |link: &KeptLink| link.state == KeptLinkState::Connecting;
                if kept.links.get(&key).is_some_and(connecting) {
                    kept.set_link(&key, KeptLink::of(KeptLinkState::Live));
                }
                this.kept_store_changed(cx);
                cx.notify();
            });
            let _ = done.try_send(true);
        })
        .detach();
    }

    fn kept_login_failed(
        &mut self,
        host: &ListedHost,
        quiet: bool,
        asked: bool,
        own_doing: bool,
        said: String,
        cx: &mut Context<Self>,
    ) {
        let key = host.key.as_str();
        if let Some((_, task)) = self.kept.dialing.remove(key) {
            task.detach();
        }
        let problem = Some(said).filter(|said| !said.is_empty());
        let kept = kept_hosts(cx);
        if quiet {
            if asked {
                // Not something waiting helps with, and not something to knock for again.
                kept.set_asks(key, true);
                let login = link_after_failed_login(true, true, true, None);
                kept.set_link(key, login);
            } else {
                let tries = QuietTries::failed(self.kept.quiet.get(key).copied(), now_ms());
                self.kept.quiet.insert(key.to_owned(), tries);
                kept.set_link(
                    key,
                    KeptLink {
                        state: KeptLinkState::Offline,
                        reason: Some(KeptLinkReason::Unreachable),
                        problem,
                    },
                );
            }
        } else {
            if asked {
                kept.set_asks(key, true);
            }
            let asks = kept
                .hosts
                .get(key)
                .is_some_and(|record| record.asks == Some(true));
            let link = link_after_failed_login(asked, asks, own_doing, problem.clone());
            kept.set_link(key, link);
            // Their own doing is nothing to tell them.
            if !own_doing {
                let message = format!("Could not connect to {}.", host.label);
                self.show_toast_with_details(Status::Error, message, problem.map(Into::into), cx);
            }
        }
        self.kept_store_changed(cx);
        cx.notify();
    }

    /// A connection held for a host went away by itself (`keptClosed`): it was up, so it
    /// is made again soon where that takes no answer.
    fn kept_connection_closed(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let key = host.key.as_str();
        if let Some(held) = self.kept.held.remove(key) {
            held._watch.detach();
        }
        self.kept
            .quiet
            .insert(key.to_owned(), QuietTries::reached(now_ms()));
        if self.kept_source(host, false, cx).is_some() {
            return;
        }
        let kept = kept_hosts(cx);
        let asks = kept
            .hosts
            .get(key)
            .is_some_and(|record| record.asks == Some(true));
        kept.set_link(key, link_after_failed_login(false, asks, true, None));
        cx.notify();
    }

    /// Something a person asked of a host needs it readable: sign in where that takes it,
    /// do `then` once the host was reached and read, and let the login go again afterwards
    /// unless the host is kept current (`withRexAccess`).
    fn with_kept_access(
        &mut self,
        host: &ListedHost,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let reached = self.connect_kept_host(host, false, cx);
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            let reached = reached.await;
            let _ = this.update(cx, |this, cx| {
                if reached {
                    then(this, cx);
                }
                this.release_kept_after_use(&host, cx);
            });
        })
        .detach();
    }

    /// `openListedRexSession`: open a session from a list, or one terminal of it. What is
    /// listed of a host nothing is connected to is what was last read, so the host is read
    /// first: a session that ended meanwhile is said to be gone instead of being started
    /// again under its name.
    pub(crate) fn open_listed_kept(
        &mut self,
        host: &ListedHost,
        session: &TmuxSession,
        pane: Option<&TmuxPane>,
        cx: &mut Context<Self>,
    ) {
        let on_screen = self
            .tabs
            .tmux_tabs(host)
            .iter()
            .any(|tab| tab.target.session.as_deref() == Some(session.id.as_str()));
        let live = |link: &KeptLink| link.state == KeptLinkState::Live;
        // A host without a word on its row is this computer, which is always there.
        let there = !host.is_remote() && host.wsl().is_none();
        let current = self.kept_source(host, false, cx).is_some()
            && kept_hosts(cx).links.get(&host.key).map_or(there, live);
        if on_screen || current {
            self.open_kept(host, session, pane, cx);
            return;
        }
        let (host, session, pane) = (host.clone(), session.clone(), pane.cloned());
        let read = host.clone();
        self.with_kept_access(&read, cx, move |this, cx| {
            let reading = this.refresh_kept(&host, false, cx);
            cx.spawn(async move |this, cx| {
                reading.await;
                let _ = this.update(cx, |this, cx| {
                    let record = kept_hosts(cx).hosts.get(&host.key).cloned();
                    let now = record
                        .map(|record| record.tmux_sessions())
                        .unwrap_or_default();
                    match listed_now(&host, &now, &session, pane.as_ref()) {
                        Ok((session, pane)) => {
                            let (session, pane) = (session.clone(), pane.cloned());
                            this.open_kept(&host, &session, pane.as_ref(), cx)
                        }
                        Err(gone) => this.show_toast(Status::Info, gone, cx),
                    }
                });
            })
            .detach();
        });
    }

    fn open_kept(
        &mut self,
        host: &ListedHost,
        session: &TmuxSession,
        pane: Option<&TmuxPane>,
        cx: &mut Context<Self>,
    ) {
        match pane {
            Some(pane) => {
                open_terminal(&mut self.tabs, host, session, pane);
            }
            None => open_session(&mut self.tabs, host, session),
        }
        self.tabs_changed(cx);
    }

    /// `newTerminalsServer`: the server a new terminal on the row `key` is a session of, or
    /// nothing for an ordinary terminal: where new terminals are set to be, and that server
    /// was found on the host.
    fn new_terminals_server_on(&self, key: &str, cx: &mut Context<Self>) -> Option<SessionServer> {
        let wanted = match self.prefs.new_terminals {
            NewTerminalKind::Rex => SessionServer::Rex,
            NewTerminalKind::Tmux => SessionServer::Tmux,
            NewTerminalKind::Normal | NewTerminalKind::Ask => return None,
        };
        new_terminals_server(kept_hosts(cx).hosts.get(key), Some(wanted))
    }

    /// A saved shell of this computer (`openLocalShellProfile`): the shell itself, or for
    /// one that stands for a WSL distribution a session of its own on the server new
    /// terminals are kept by there (`localShellSession`). `plain` asks for the shell
    /// whatever new terminals are.
    pub(crate) fn open_saved_shell(
        &mut self,
        saved: &LocalShellProfileConfig,
        plain: bool,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let distribution = wsl_distribution_of(Some(&saved.shell), &saved.args).filter(|_| !plain);
        let kept = distribution.and_then(|distribution| {
            let mut host = ListedHost {
                key: wsl_host_key(&distribution),
                label: distribution.clone(),
                ..ListedHost::default()
            };
            host.rest.insert("wsl".into(), distribution.clone().into());
            // A Rex server starts its session here once Rex is in the tree.
            let SessionServer::Tmux = self.new_terminals_server_on(&host.key, cx)? else {
                return None;
            };
            let profile = profile_on(&host, &new_session_target())?;
            let named = saved.name.trim();
            let title = if named.is_empty() {
                distribution
            } else {
                named.to_owned()
            };
            Some((format!("kept:{}:tmux", host.key), profile, title))
        });
        match kept {
            Some((key, profile, title)) => {
                self.launch_guard
                    .launch_once(&mut self.tabs, key, now, |tabs| {
                        open_or_replace(tabs, profile, &title, None)
                    });
            }
            None => {
                let (tabs, guard) = (&mut self.tabs, &mut self.launch_guard);
                open_local_shell_profile(tabs, guard, saved, None, now);
            }
        }
        self.tabs_changed(cx);
    }

    /// One more terminal on a host, as the + of its row and a click that connects ask for
    /// it (`openLocalTerminal`, `connectManagedHost` and `connectTarget` with their
    /// `plain`): of the kind new terminals are set to be where that server was found on the
    /// host, which is a session of its own that the server starts for the tab and names;
    /// an ordinary one everywhere else, and where `plain` asks for one whatever new
    /// terminals are. `host` is absent for this computer.
    pub(crate) fn new_on_host(
        &mut self,
        host: Option<&OpenableHost>,
        plain: bool,
        cx: &mut Context<Self>,
    ) {
        // A distribution opens as the shell that enters it does (`connectManagedHost`).
        if let Some(OpenableHost::Saved(ManagedHost::Wsl(entry))) = host {
            self.open_saved_shell(&entry.launcher, plain, cx);
            return;
        }
        let listed = match host {
            None => Some(ListedHost::local()),
            // A saved host that names what it attaches to keeps doing that
            // (`savedHostSessionProfile`).
            Some(OpenableHost::Saved(ManagedHost::Profile(entry)))
                if entry
                    .profile
                    .session_profile()
                    .is_some_and(|profile| is_kept_profile(&profile)) =>
            {
                None
            }
            Some(OpenableHost::Saved(saved)) => listed_host_for_managed(saved),
            // A config host is listed under its alias, a destination that was only typed
            // under what was typed.
            Some(OpenableHost::Typed(target)) => {
                let kept = kept_hosts(cx);
                let keys = [format!("ssh:{target}"), format!("target:{target}")];
                let record = keys.iter().find_map(|key| kept.hosts.get(key));
                record.map(|record| record.host())
            }
        };
        let server = listed
            .as_ref()
            .filter(|_| !plain)
            .and_then(|listed| self.new_terminals_server_on(&listed.key, cx));
        let started = match (&listed, server) {
            // On a WSL distribution the session starts in it (`localShellSession`).
            (Some(listed), Some(SessionServer::Tmux)) => {
                profile_on(listed, &new_session_target()).map(|profile| (listed, profile))
            }
            // A Rex server starts its session here once Rex is in the tree.
            _ => None,
        };
        let now = Instant::now();
        match (started, host) {
            (Some((listed, profile)), _) => {
                let title = host.map_or("Local", |host| host.name()).to_owned();
                let key = format!("kept:{}:tmux", listed.key);
                let id = self
                    .launch_guard
                    .launch_once(&mut self.tabs, key, now, |tabs| {
                        open_or_replace(tabs, profile, &title, None)
                    });
                if let Some(color) = listed.color().filter(|color| !color.is_empty()) {
                    let color = TabPatch {
                        color: Some(Some(color.to_owned())),
                        ..TabPatch::default()
                    };
                    self.tabs.update(&id, color);
                }
            }
            (None, None) => self.open_local(None, cx),
            (None, Some(OpenableHost::Saved(saved))) => {
                self.connect_host(saved, None, cx);
            }
            (None, Some(OpenableHost::Typed(target))) => {
                let (tabs, guard) = (&mut self.tabs, &mut self.launch_guard);
                connect_target(tabs, guard, target, target, None, now);
            }
        }
        self.tabs_changed(cx);
    }

    /// A saved host connected from somewhere other than its row, as a click on the row
    /// connects it (`connectManagedHost`).
    pub(crate) fn connect_saved(&mut self, host: &ManagedHost, cx: &mut Context<Self>) {
        self.new_on_host(Some(&OpenableHost::Saved(host.clone())), false, cx);
    }

    /// A destination that was typed or named by a launch (`connectTarget`).
    pub(crate) fn connect_typed(&mut self, target: &str, cx: &mut Context<Self>) {
        self.new_on_host(Some(&OpenableHost::Typed(target.to_owned())), false, cx);
    }

    /// What a host's menu asks of what keeps sessions on it (`SidebarAction::KeptSessions`).
    pub(crate) fn on_kept_ask(
        &mut self,
        key: &str,
        ask: KeptAsk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.kept_host(key, cx) else {
            return;
        };
        match ask {
            // `connectInRex`: a tab straight into the server's first session.
            KeptAsk::Connect(SessionServer::Tmux) => {
                connect_in_tmux(&mut self.tabs, &host);
                self.tabs_changed(cx);
            }
            KeptAsk::NewSession(SessionServer::Tmux) => {
                let question = TmuxQuestion::NewSession { host: host.clone() };
                let dialog = cx.new(|cx| TmuxDialog::new(question, window, cx));
                let subscription = cx.subscribe_in(&dialog, window, Self::on_kept_name_answer);
                self.kept.naming = Some((dialog, subscription, host));
                cx.notify();
            }
            // A Rex server's are its package's.
            KeptAsk::Connect(SessionServer::Rex) | KeptAsk::NewSession(SessionServer::Rex) => {
                let name = server_name(SessionServer::Rex);
                self.show_toast(
                    Status::Info,
                    format!("{name} sessions are not available yet."),
                    cx,
                )
            }
            KeptAsk::Look => self.add_kept_host(&host, cx),
            KeptAsk::StopConnecting => self.cancel_kept_connect(&host, cx),
            KeptAsk::Read => self.with_kept_access(&host, cx, |_, _| {}),
            KeptAsk::Refresh => {
                let read = host.clone();
                self.with_kept_access(&host, cx, move |this, cx| {
                    this.refresh_kept(&read, true, cx).detach()
                })
            }
            // `setRexMonitoring`.
            KeptAsk::Monitor(enabled) => {
                if enabled {
                    self.kept.released.remove(key);
                }
                kept_hosts(cx).set_monitoring(key, enabled);
                if enabled {
                    self.tend_kept_host(&host, cx);
                } else {
                    self.release_kept_after_use(&host, cx);
                }
                self.kept_store_changed(cx);
            }
            KeptAsk::Hide(hidden) => {
                kept_hosts(cx).set_hidden(key, hidden);
                self.kept_store_changed(cx);
            }
        }
    }

    /// `cancelRexConnect`: give up on a login the person asked for and is waiting on,
    /// taking back its question.
    fn cancel_kept_connect(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let key = host.key.as_str();
        if !matches!(self.kept.dialing.get(key), Some((true, _))) {
            return;
        }
        self.kept.dialing.remove(key);
        self.close_prompts_of(&format!("kept:{key}"), cx);
        let kept = kept_hosts(cx);
        let asks = kept
            .hosts
            .get(key)
            .is_some_and(|record| record.asks == Some(true));
        kept.set_link(key, link_after_failed_login(false, asks, true, None));
        cx.notify();
    }

    /// `addRexHost`: "Look for Rex and tmux sessions" on a host's row. Connect where that
    /// takes it, read, and list what is found; say why where nothing is. A host that was
    /// taken out of the lists comes back, unfolded.
    fn add_kept_host(&mut self, host: &ListedHost, cx: &mut Context<Self>) {
        let reached = self.connect_kept_host(host, false, cx);
        let host = host.clone();
        cx.spawn(async move |this, cx| {
            // A connection that could not be made has said so itself.
            if !reached.await {
                return;
            }
            let read = this.update(cx, |this, cx| this.refresh_kept(&host, true, cx));
            if let Ok(read) = read {
                read.await;
            }
            let _ = this.update(cx, |this, cx| {
                let key = host.key.as_str();
                let kept = kept_hosts(cx);
                let record = kept.hosts.get(key).cloned();
                if record_keeps_sessions(record.as_ref()) {
                    kept.set_hidden(key, false);
                    kept.set_collapsed(key, false);
                } else {
                    let problem = kept.links.get(key).and_then(|link| link.problem.clone());
                    let said = problem.unwrap_or_else(|| nothing_listed(&host, record.as_ref()));
                    this.show_toast(Status::Info, said, cx);
                }
                this.release_kept_after_use(&host, cx);
                this.kept_store_changed(cx);
            });
        })
        .detach();
    }

    fn on_kept_name_answer(
        &mut self,
        _: &Entity<TmuxDialog>,
        answer: &TmuxAnswer,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, _, host)) = self.kept.naming.take() else {
            return;
        };
        self.focused_tab = None;
        cx.notify();
        let TmuxAnswer::NewSession { name } = answer else {
            return;
        };
        self.kept_act(&host, new_session(name.as_deref()), cx);
    }

    /// `rexAct` with `openMade`: ask a host's tmux for something that makes a terminal,
    /// signing in where that takes it, and open what it made.
    pub(crate) fn kept_act(
        &mut self,
        host: &ListedHost,
        action: TmuxAction,
        cx: &mut Context<Self>,
    ) {
        let Some(api) = self.kept_api() else {
            return;
        };
        let asked = host.clone();
        let run = move |this: &mut Self, cx: &mut Context<Self>| {
            let host = asked;
            let source = this.kept_source(&host, true, cx);
            cx.spawn(async move |this, cx| {
                let done = Self::ask_kept_server(api, source, KeptRequest::Tmux(action)).await;
                let _ = this.update(cx, |this, cx| {
                    let done = match done {
                        Ok(answer) => {
                            if let Some(made) = &answer.made {
                                open_made(&mut this.tabs, &host, made, None, None);
                                this.tabs_changed(cx);
                            }
                            true
                        }
                        Err(said) => {
                            this.show_toast(Status::Error, said, cx);
                            false
                        }
                    };
                    // What was asked may have started the distribution: it is read as
                    // running from here on.
                    let started = host.wsl().is_some_and(|distribution| {
                        let listing = this.sidebar.read(cx).wsl_listing();
                        !wsl_running(&listing.distributions, distribution)
                    });
                    if started {
                        refresh_wsl_distributions(cx);
                    }
                    this.read_kept(&host, false, started && done, cx).detach();
                });
            })
            .detach();
        };
        // A distribution that is stopped is started by what is asked of it (`rexSource`).
        if host.wsl().is_some() {
            run(self, cx);
            return;
        }
        self.with_kept_access(host, cx, run);
    }
}

/// Resolves when a held connection has ended.
async fn wait_closed(session: &SessionHandle) {
    loop {
        match session.next_event().await {
            Some(SessionEvent::Closed { .. }) | None => return,
            Some(_) => {}
        }
    }
}

/// Start the session of a tab's terminal (`DataSource::open_terminal`), which is where every
/// terminal of the window starts.
///
/// In a test of the window a terminal that a server keeps is never started: the backend
/// would run the host's tmux for it, and on this computer that is the tmux of whoever runs
/// the tests, with their sessions in it. Such a terminal fails to start instead, and what a
/// server says is stood in ([`StandIn`]).
pub(crate) fn start_session(
    data: &dyn muxus_app::data_source::DataSource,
    connect: TerminalClientMessage,
) -> muxus_app::session::link::SessionLink {
    #[cfg(test)]
    if let TerminalClientMessage::Connect { profile, .. } = &connect
        && muxus_app::state::tab_groups::kept_session(Some(&SessionProfile::from(profile.clone())))
            .is_some()
    {
        return muxus_app::session::link::SessionLink::failed(KEPT_TERMINAL_IN_A_TEST);
    }
    data.open_terminal(connect)
}

/// What a kept terminal says instead of starting in a test of the window.
#[cfg(test)]
pub(crate) const KEPT_TERMINAL_IN_A_TEST: &str =
    "A test of the window starts no terminal that a server keeps.";

/// Whether a profile names a terminal that a server keeps.
fn is_kept_profile(profile: &SessionProfile) -> bool {
    match profile {
        SessionProfile::Ssh(ssh) => ssh.environment.is_some(),
        SessionProfile::Local(local) => local.environment.is_some(),
        _ => false,
    }
}

#[cfg(test)]
#[path = "kept_sessions_tests.rs"]
mod tests;
