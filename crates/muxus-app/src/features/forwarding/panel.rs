//! `components/ForwardingPanel.tsx`: port forwarding in the sidebar, and for one
//! connection as a tool of its tab.
//!
//! In the sidebar it lists the saved tunnels, which start and stop without a terminal
//! (each running tunnel holds its own lease on its transport), and under them the live
//! forwards of every open SSH connection, which can be saved as a tunnel or into the
//! host's ssh config. As a tool pane ([`ForwardingPanel::new`] with a connection's ID) it
//! is that connection's forwards alone, without the title row and the tunnels.
//!
//! The address of a forward that is up is a link to the page behind it, and its menu
//! (the button at the end of the row, or a right-click) opens it or copies it.
//!
//! A forward shows the moment the backend has it: its list is pushed, not asked for. The
//! connections are read again whenever that list changes, and the window says when its own
//! tabs connect or close ([`ForwardingPanel::connections_changed`]).
//!
//! Sign-in questions of a tunnel's dial arrive as [`ForwardingPanelEvent::Prompt`]; the
//! window shows its auth or host-key dialog and sends the answer back on the event's
//! channel (a dropped channel cancels the dial, and a cancelled sign-in is no failure).

use std::collections::HashMap;

use muxus_core::api::{
    ConfigForward, ConnectionInfo, ForwardInfo, ForwardOrigin, ForwardType, SshHostEntry,
    TunnelRecord,
};
use muxus_session::Backend;
use muxus_ui::color::alpha;
use muxus_ui::gpui_kit::prelude::*;
use muxus_ui::gpui_kit::{
    AnyElement, App, ClipboardItem, Context, Div, ElementId, Entity, EventEmitter, Hsla,
    MouseButton, MouseDownEvent, Pixels, Point, SharedString, Subscription, Task, Window, div, px,
};
use muxus_ui::icon::{SMALL, icon};
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts, layout, sizes, weight};
use muxus_ui::widgets::display::divider;
use muxus_ui::widgets::layer::{DIALOG_LAYER, window_layer};
use muxus_ui::widgets::menu::{self, MenuItem, menu_divider};
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::tooltip::{AnchorBounds, Tooltip, bounds_probe};
use muxus_ui::widgets::typography::{VariantExt, body2, caption, para, subtitle2, text};
use muxus_ui::widgets::{Button, ButtonColor, Chip, IconButton};
use muxus_ui::zoom::{css, unzoom};

use super::dialog::{SessionForwardDialog, SessionForwardEvent};
use super::model::{
    AddressActions, ForwardsLayout, NO_CONNECTIONS, NO_FORWARDS, NO_TUNNELS, SAVED_AS_TUNNEL,
    SAVED_TO_CONFIG, TunnelAction, TunnelDot, TunnelStatusLine, TunnelSwitch, address_actions,
    adhoc_forward_request, bookmark_request, config_rule, connection_address, copied_message,
    delete_confirmation, describe_tunnel_connection, forward_flag, forwards_layout, host_entry_for,
    needs_start, open_url, rule_halves, running_by_tunnel, save_as_tunnel_input,
    session_forwards_by_conn, shown_connections, shown_rule, stop_forward_tooltip,
    system_openssh_tooltip, target_text, toggled_input, tunnel_action, tunnel_dot,
    tunnel_status_line, tunnel_title, tunnel_up_message,
};
use super::refresh::{SETTLE, forwards_poll_interval};
use super::start::{DialAnswer, DialPrompt, start};
use super::tunnel_draft::TunnelEditorState;
use super::tunnel_editor::{TunnelEditorDialog, TunnelEditorEvent, open_tunnel_editor};
use crate::features::launcher::kit::{show_error_toast, show_toast};
use crate::features::sftp::dialogs::{ConfirmOptions, DialogQueue};
use crate::hosts::system_openssh::{SYSTEM_OPENSSH_UNAVAILABLE, tunnel_uses_system_open_ssh};

/// ssh_config is read again this often (`useSshConfig`).
const CONFIG_POLL: std::time::Duration = std::time::Duration::from_secs(15);

/// The panel's title, also what the rail and a tool pane's tab call it.
pub const TITLE: &str = "Port forwarding";

/// What the panel tells its window.
pub enum ForwardingPanelEvent {
    /// A tunnel's dial asks a sign-in question; answer on `reply`.
    Prompt {
        prompt: DialPrompt,
        reply: async_channel::Sender<DialAnswer>,
    },
}

/// Where a menu opens.
#[derive(Clone, Copy, Debug, PartialEq)]
enum MenuAt {
    /// Under the button at the end of the row.
    Button,
    /// Where a right-click was.
    Pointer(Point<Pixels>),
}

/// A tunnel's menu.
struct TunnelMenu {
    tunnel: TunnelRecord,
    at: MenuAt,
}

/// The menu of a session forward that is up: what its address offers.
struct ForwardMenu {
    forward: ForwardInfo,
    at: MenuAt,
}

/// "Forward on …" for a live connection.
struct SessionForward {
    conn: ConnectionInfo,
    dialog: Entity<SessionForwardDialog>,
    _events: Subscription,
}

pub struct ForwardingPanel {
    backend: Backend,
    /// Set in a tab's tool pane: the one connection the panel is for.
    conn_id: Option<String>,
    forwards: Vec<ForwardInfo>,
    connections: Vec<ConnectionInfo>,
    tunnels: Vec<TunnelRecord>,
    hosts: Vec<SshHostEntry>,
    keepalive: Option<f64>,
    /// Tunnel id → progress message while a start (dial + forward) is in flight.
    starting: HashMap<String, String>,
    save_pending: bool,
    tunnel_menu: Option<TunnelMenu>,
    forward_menu: Option<ForwardMenu>,
    /// Where the menu buttons were painted, by tunnel or forward ID.
    menu_anchors: HashMap<String, AnchorBounds>,
    editor: Option<(Entity<TunnelEditorDialog>, Subscription)>,
    session_forward: Option<SessionForward>,
    dialogs: DialogQueue,
    /// Where the list was painted last: its width places the buttons of a forward.
    painted: AnchorBounds,
    /// The second look after a connection of the window came or went.
    settle: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<ForwardingPanelEvent> for ForwardingPanel {}

impl ForwardingPanel {
    /// The panel on `backend`: for every connection with the saved tunnels (`conn_id`
    /// `None`, the sidebar's), or for the one connection of a tab (its tool pane).
    pub fn new(backend: Backend, conn_id: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut tasks = Vec::new();
        // Forwards as the backend has them: a new one is listed at once.
        let mut watch = backend.subscribe_forwards();
        tasks.push(cx.spawn(async move |this, cx| {
            loop {
                let forwards = watch.borrow_and_update().clone();
                if this
                    .update(cx, |this, cx| {
                        if this.forwards != forwards {
                            this.forwards = forwards;
                            // A forward comes and goes with its connection.
                            this.read_connections(cx);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                if watch.changed().await.is_err() {
                    break;
                }
            }
        }));
        // What nothing announces is asked for: the connections, and the tunnels another
        // window may have saved. Faster while a forward is on its way up.
        let poll_backend = backend.clone();
        tasks.push(cx.spawn(async move |this, cx| {
            loop {
                let connections = poll_backend.connections_list().await;
                let forwards = poll_backend.forwards(None).await;
                let tunnels = poll_backend.tunnels().await;
                let Ok(wait) = this.update(cx, |this, cx| {
                    if let Ok(response) = connections {
                        this.connections = response.connections;
                    }
                    if let Ok(forwards) = forwards {
                        this.forwards = forwards;
                    }
                    if let Ok(response) = tunnels {
                        this.tunnels = response.tunnels;
                    }
                    cx.notify();
                    forwards_poll_interval(&this.forwards)
                }) else {
                    break;
                };
                cx.background_executor().timer(wait).await;
            }
        }));
        let config_backend = backend.clone();
        tasks.push(cx.spawn(async move |this, cx| {
            if let Ok(prefs) = config_backend.prefs().await {
                let _ = this.update(cx, |this, _| {
                    this.keepalive = Some(prefs.ssh_keepalive_interval_seconds);
                });
            }
            loop {
                let config = config_backend.ssh_config().await;
                let alive = this
                    .update(cx, |this, cx| {
                        if let Ok(config) = config {
                            this.hosts = config.hosts;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                cx.background_executor().timer(CONFIG_POLL).await;
            }
        }));
        Self {
            backend,
            conn_id,
            forwards: Vec::new(),
            connections: Vec::new(),
            tunnels: Vec::new(),
            hosts: Vec::new(),
            keepalive: None,
            starting: HashMap::new(),
            save_pending: false,
            tunnel_menu: None,
            forward_menu: None,
            menu_anchors: HashMap::new(),
            editor: None,
            session_forward: None,
            dialogs: DialogQueue::new(),
            painted: AnchorBounds::default(),
            settle: None,
            _tasks: tasks,
        }
    }

    /// The connection a tool pane's panel is for; `None` in the sidebar.
    pub fn connection(&self) -> Option<&str> {
        self.conn_id.as_deref()
    }

    /// Show another connection's forwards (the pane's tab connected again), or all of them.
    pub fn set_connection(&mut self, conn_id: Option<String>, cx: &mut Context<Self>) {
        if self.conn_id != conn_id {
            self.conn_id = conn_id;
            self.forward_menu = None;
            self.session_forward = None;
            cx.notify();
        }
    }

    fn read_connections(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(response) = backend.connections_list().await {
                let _ = this.update(cx, |this, cx| {
                    if this.connections != response.connections {
                        this.connections = response.connections;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// Read forwards, connections and tunnels again (`invalidate`).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let forwards = backend.forwards(None).await;
            let connections = backend.connections_list().await;
            let tunnels = backend.tunnels().await;
            let _ = this.update(cx, |this, cx| {
                if let Ok(forwards) = forwards {
                    this.forwards = forwards;
                }
                if let Ok(response) = connections {
                    this.connections = response.connections;
                }
                if let Ok(response) = tunnels {
                    this.tunnels = response.tunnels;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `useForwardingRefresh`: a connection of this window came or went. A session's own
    /// forwards start while it connects and end with it, so look now, and once more a
    /// moment later, when a closed session's transport and its forwards are gone too.
    pub fn connections_changed(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        }));
    }

    fn ask(
        &mut self,
        prompt: DialPrompt,
        cx: &mut Context<Self>,
    ) -> async_channel::Receiver<DialAnswer> {
        let (reply, answer) = async_channel::bounded(1);
        cx.emit(ForwardingPanelEvent::Prompt { prompt, reply });
        answer
    }

    /// `startFlow`: start a tunnel, with its progress in its row, its questions through
    /// the window and a toast when it is up. A sign-in the person cancelled says nothing.
    pub fn start(&mut self, tunnel: TunnelRecord, cx: &mut Context<Self>) {
        self.starting
            .insert(tunnel.id.clone(), "Starting\u{2026}".into());
        cx.notify();
        let backend = self.backend.clone();
        let keepalive = self.keepalive;
        cx.spawn(async move |this, cx| {
            let status_this = this.clone();
            let status_cx = cx.clone();
            let ask_this = this.clone();
            let ask_cx = cx.clone();
            let id = tunnel.id.clone();
            let result = start(
                &backend,
                &tunnel,
                keepalive,
                |message| {
                    let id = id.clone();
                    let mut cx = status_cx.clone();
                    let _ = status_this.update(&mut cx, |this, cx| {
                        if let Some(progress) = this.starting.get_mut(&id) {
                            *progress = message;
                            cx.notify();
                        }
                    });
                },
                |prompt| {
                    let mut cx = ask_cx.clone();
                    let answer = ask_this
                        .update(&mut cx, |this, cx| this.ask(prompt.clone(), cx))
                        .ok();
                    let is_auth = matches!(prompt, DialPrompt::Auth(_));
                    async move {
                        let cancelled = if is_auth {
                            DialAnswer::Auth(None)
                        } else {
                            DialAnswer::HostKey(false)
                        };
                        match answer {
                            Some(answer) => answer.recv().await.unwrap_or(cancelled),
                            None => cancelled,
                        }
                    }
                },
            )
            .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => show_toast(Status::Success, tunnel_up_message(&tunnel), cx),
                    Err(error) if error.cancelled => {}
                    Err(error) => show_error_toast(error.message, cx),
                }
                this.starting.remove(&tunnel.id);
                this.refresh(cx);
            });
        })
        .detach();
    }

    fn stop(&mut self, forward_id: String, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend.stop_forward(&forward_id).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.refresh(cx),
                Err(error) => show_error_toast(error.message, cx),
            });
        })
        .detach();
    }

    fn toggle_switch(
        &mut self,
        tunnel: TunnelRecord,
        switch: TunnelSwitch,
        cx: &mut Context<Self>,
    ) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend.save_tunnel(toggled_input(&tunnel, switch)).await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(_) => this.refresh(cx),
                Err(error) => show_error_toast(error.message, cx),
            });
        })
        .detach();
    }

    fn delete(&mut self, tunnel: TunnelRecord, window: &mut Window, cx: &mut Context<Self>) {
        let running = running_by_tunnel(&self.forwards).get(&tunnel.id).cloned();
        let (title, description) = delete_confirmation(&tunnel, running.is_some());
        let answer = self.dialogs.confirm(
            ConfirmOptions {
                title,
                description: Some(description),
                confirm_label: "Delete".into(),
                destructive: true,
                ..ConfirmOptions::default()
            },
            window,
            cx,
        );
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            if !answer.await.confirmed {
                return;
            }
            let result = async {
                if let Some(running) = running {
                    backend.stop_forward(&running.id).await?;
                }
                backend.delete_tunnel(&tunnel.id).await.map(|_| ())
            }
            .await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.refresh(cx),
                Err(error) => show_error_toast(error.message, cx),
            });
        })
        .detach();
    }

    fn save_as_tunnel(&mut self, forward: ForwardInfo, cx: &mut Context<Self>) {
        let Some(conn) = self
            .connections
            .iter()
            .find(|conn| conn.id == forward.conn_id)
            .cloned()
        else {
            show_error_toast("connection is gone", cx);
            return;
        };
        self.save_pending = true;
        cx.notify();
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = async {
                let record = backend
                    .save_tunnel(save_as_tunnel_input(&conn, &forward))
                    .await?;
                backend.assign_forward_tunnel(&forward.id, &record.id).await
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.save_pending = false;
                match result {
                    Ok(_) => {
                        show_toast(Status::Success, SAVED_AS_TUNNEL, cx);
                        this.refresh(cx);
                    }
                    Err(error) => show_error_toast(error.message, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn bookmark(&mut self, conn: &ConnectionInfo, forward: &ForwardInfo, cx: &mut Context<Self>) {
        let Some(entry) = host_entry_for(&self.hosts, conn) else {
            return;
        };
        let request = bookmark_request(entry, forward);
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend.upsert_ssh_host(request).await;
            let config = backend.ssh_config().await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => show_toast(Status::Success, SAVED_TO_CONFIG, cx),
                    Err(error) => show_error_toast(error.message, cx),
                }
                if let Ok(config) = config {
                    this.hosts = config.hosts;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the tunnel editor on a new tunnel or a saved one.
    pub fn edit_tunnel(
        &mut self,
        tunnel: Option<TunnelRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_editor(
            TunnelEditorState {
                tunnel,
                prefill_target: None,
            },
            window,
            cx,
        );
    }

    /// Open the tunnel editor on `state` (a new tunnel for a host, say).
    pub fn open_editor(
        &mut self,
        state: TunnelEditorState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = open_tunnel_editor(window, cx, self.backend.clone(), state);
        let subscription = cx.subscribe(&editor, |this, _, event: &TunnelEditorEvent, cx| {
            this.editor = None;
            if let TunnelEditorEvent::Saved { record, start } = event {
                this.on_tunnel_saved((**record).clone(), *start, cx);
            }
            cx.notify();
        });
        self.editor = Some((editor, subscription));
        cx.notify();
    }

    /// `onTunnelSaved`: list it, and for "Save & start" start it, in place of what runs.
    fn on_tunnel_saved(&mut self, record: TunnelRecord, start: bool, cx: &mut Context<Self>) {
        // It is in the list before the answer to the next question is.
        match self
            .tunnels
            .iter_mut()
            .find(|tunnel| tunnel.id == record.id)
        {
            Some(tunnel) => *tunnel = record.clone(),
            None => self.tunnels.push(record.clone()),
        }
        self.refresh(cx);
        if !start {
            return;
        }
        let running = running_by_tunnel(&self.forwards).get(&record.id).cloned();
        match running {
            // Save & restart: replace the live forward with the new definition.
            Some(running) => {
                let backend = self.backend.clone();
                cx.spawn(async move |this, cx| {
                    let _ = backend.stop_forward(&running.id).await;
                    let _ = this.update(cx, |this, cx| this.start(record, cx));
                })
                .detach();
            }
            None => self.start(record, cx),
        }
    }

    fn open_session_forward(
        &mut self,
        conn: ConnectionInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = conn.target.clone();
        let dialog = cx.new(|cx| SessionForwardDialog::new(target, window, cx));
        let events = cx.subscribe(&dialog, |this, _, event: &SessionForwardEvent, cx| {
            match event {
                SessionForwardEvent::Close => this.session_forward = None,
                SessionForwardEvent::Start(rule) => this.start_session_forward(rule.clone(), cx),
            }
            cx.notify();
        });
        self.session_forward = Some(SessionForward {
            conn,
            dialog,
            _events: events,
        });
        cx.notify();
    }

    /// `adhocStart`: the forward on the connection; the dialog closes once it is there.
    fn start_session_forward(&mut self, rule: ConfigForward, cx: &mut Context<Self>) {
        let Some(open) = &self.session_forward else {
            return;
        };
        let dialog = open.dialog.clone();
        dialog.update(cx, |dialog, cx| dialog.set_busy(true, cx));
        let request = adhoc_forward_request(&open.conn.id, &rule);
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let result = backend.start_forward(request).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.session_forward = None;
                        this.refresh(cx);
                    }
                    Err(error) => {
                        dialog.update(cx, |dialog, cx| dialog.set_busy(false, cx));
                        show_error_toast(error.message, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_address(&mut self, url: &str, cx: &mut Context<Self>) {
        cx.open_url(url);
    }

    fn copy_address(&mut self, address: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(address.to_owned()));
        show_toast(Status::Success, copied_message(address), cx);
    }

    fn close_menus(&mut self, cx: &mut Context<Self>) {
        self.tunnel_menu = None;
        self.forward_menu = None;
        cx.notify();
    }

    /// Open a tunnel's menu under its button (the scenes do this instead of a click).
    pub fn show_menu(&mut self, tunnel_id: &str, cx: &mut Context<Self>) {
        self.tunnel_menu = self
            .tunnels
            .iter()
            .find(|tunnel| tunnel.id == tunnel_id)
            .cloned()
            .map(|tunnel| TunnelMenu {
                tunnel,
                at: MenuAt::Button,
            });
        cx.notify();
    }

    /// Open the menu of a session forward: under its button, or where a right-click on its
    /// row was.
    pub fn show_forward_menu(
        &mut self,
        forward_id: &str,
        pointer: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        self.forward_menu = self
            .forwards
            .iter()
            .find(|forward| forward.id == forward_id)
            .cloned()
            .map(|forward| ForwardMenu {
                forward,
                at: pointer.map_or(MenuAt::Button, MenuAt::Pointer),
            });
        cx.notify();
    }

    /// Open "Forward on …" for a live connection.
    pub fn show_session_forward(
        &mut self,
        conn_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(conn) = self
            .connections
            .iter()
            .find(|conn| conn.id == conn_id)
            .cloned()
        {
            self.open_session_forward(conn, window, cx);
        }
    }

    pub fn tunnels(&self) -> &[TunnelRecord] {
        &self.tunnels
    }

    pub fn forwards(&self) -> &[ForwardInfo] {
        &self.forwards
    }

    pub fn connections(&self) -> &[ConnectionInfo] {
        &self.connections
    }

    /// The tunnel editor on screen.
    pub fn editor(&self) -> Option<Entity<TunnelEditorDialog>> {
        self.editor.as_ref().map(|(editor, _)| editor.clone())
    }

    /// "Forward on …" on screen.
    pub fn session_forward(&self) -> Option<Entity<SessionForwardDialog>> {
        self.session_forward
            .as_ref()
            .map(|open| open.dialog.clone())
    }

    /// Scene access: the lists as the panel shows them from now on; the backend is no longer
    /// asked or listened to.
    pub fn set_lists(
        &mut self,
        tunnels: Vec<TunnelRecord>,
        forwards: Vec<ForwardInfo>,
        connections: Vec<ConnectionInfo>,
        cx: &mut Context<Self>,
    ) {
        self._tasks.clear();
        self.tunnels = tunnels;
        self.forwards = forwards;
        self.connections = connections;
        cx.notify();
    }

    /// Scene access: a start in flight, with what its row says.
    pub fn set_starting(&mut self, tunnel_id: &str, progress: &str, cx: &mut Context<Self>) {
        self.starting.insert(tunnel_id.into(), progress.into());
        cx.notify();
    }
}

/// Geometry `ForwardingPanel.tsx` sets in px.
const TUNNEL_DOT: f32 = 8.;
const CONNECTION_DOT: f32 = 7.;
const CONFIG_CHIP_HEIGHT: f32 = 18.;
const SPINNER_SIZE: f32 = 18.;
/// The header's icon and what it keeps from the title (`fontSize: 18`, `mr: 0.75`), and
/// the gap between the header's parts (`gap: 0.25`).
const HEADER_ICON: f32 = 18.;
const HEADER_ICON_GAP: f32 = 6.;
const HEADER_GAP: f32 = 2.;
/// A section's label: `fontSize: 12, fontWeight: 550, letterSpacing: -0.1`.
const SECTION_SIZE: f32 = 12.;
const SECTION_TRACKING: f32 = -0.1;
/// A rule's text: `fontSize: 11` on the caption's line, in the monospace face, and the
/// space between its two halves.
const RULE_SIZE: f32 = 11.;
const RULE_SPACE: f32 = RULE_SIZE * 0.6;
/// Where the underline of a forward's address runs, under its baseline
/// (`textUnderlineOffset: '2px'`).
const LINK_UNDERLINE_TOP: f32 = 15.;
const LINK_UNDERLINE_REST: f32 = 0.45;
/// The address of a session forward keeps this much before its buttons go below
/// (`flex: '1 1 120px'`), a tunnel's name this much (`flex: '1 1 80px'`).
const ADDRESS_BASIS: f32 = 120.;
const NAME_BASIS: f32 = 80.;
/// A window this wide shows a row's menu button only under the pointer (`md`).
const POINTER_WINDOW: f32 = 900.;

/// `SectionLabel`: the sidebar's own label type, a size down.
fn section_label(theme: &Theme, content: &'static str) -> impl IntoElement {
    div().px(Theme::spacing(1.5)).pb(Theme::spacing(0.5)).child(
        label(content)
            .size(SECTION_SIZE)
            .weight(weight::EMPHASIS)
            .line_height(SECTION_SIZE * 1.5)
            .tracking(SECTION_TRACKING)
            .color(theme.palette.text.secondary),
    )
}

fn dot(size: f32, color: Hsla) -> impl IntoElement {
    div().size(px(size)).flex_none().rounded_full().bg(color)
}

/// The caption's line at `fontSize: 11`.
fn dense_line(theme: &Theme) -> f32 {
    RULE_SIZE * theme.typography.caption.line_height / theme.typography.caption.size
}

/// The line under a line of the dense caption. The engine rounds each measured line of text
/// up to a device pixel, where the client adds its lines up before it places them: the
/// second of two gets what is left of the pair on the window's pixel grid, so a row is as
/// tall as the client's.
fn dense_line_below(theme: &Theme, window: &Window) -> f32 {
    let line = dense_line(theme);
    let grid = window.scale_factor() * css(1.);
    ((2. * line * grid).round() - (line * grid).ceil()) / grid
}

/// `ForwardTarget`: where a forward leads, the arrow held to it. The monospace face has no
/// arrow; the system's draws it, as `"JetBrains Mono", monospace` has it in the client.
fn target_line(target: &str, color: Hsla, theme: &Theme) -> Div {
    let text = target_text(target);
    let (arrow, rest) = text.split_at(text.chars().next().map_or(0, char::len_utf8));
    div()
        .flex()
        .min_w_0()
        .max_w_full()
        .child(
            rule_text(arrow.to_owned(), color, theme)
                .family(fonts::system_mono())
                .no_truncate(),
        )
        .child(rule_text(rest.to_owned(), color, theme))
}

/// Words of a rule that go on where the line ends (`overflowWrap: 'anywhere'`). The kit
/// wraps text in the interface's face only, so each word is a piece of a wrapping row; one
/// wider than the row is cut.
fn rule_words(row: Div, words: &str, color: Hsla, theme: &Theme) -> Div {
    words
        .split(' ')
        .filter(|word| !word.is_empty())
        .fold(row, |row, word| {
            row.child(rule_text(word.to_owned(), color, theme))
        })
}

/// `RULE_TEXT`: a caption at 11px in the monospace face.
fn rule_text(content: impl Into<SharedString>, color: Hsla, theme: &Theme) -> Label {
    label(content)
        .family(fonts::MONO)
        .size(RULE_SIZE)
        .weight(theme.typography.caption.weight)
        .line_height(dense_line(theme))
        .color(color)
}

/// A small icon with a tooltip (the marks of a tunnel that starts or reconnects by itself).
fn marked_icon(
    id: String,
    glyph: &'static str,
    size: f32,
    tip: &'static str,
    color: Hsla,
) -> impl IntoElement {
    div()
        .id(ElementId::Name(id.into()))
        .flex()
        .flex_none()
        .child(icon(glyph, size, color))
        .tooltip(Tooltip::text(tip))
}

/// A share of a wrapping row: `flex: 1 1 <basis>px`.
fn growing(mut element: Div, basis: f32) -> Div {
    let style = element.style();
    style.flex_grow = Some(1.);
    style.flex_shrink = Some(1.);
    style.flex_basis = Some(px(basis).into());
    element.min_w_0()
}

impl ForwardingPanel {
    /// The list's width as it was painted last, in CSS pixels.
    fn width(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<f32> {
        let painted = self.painted.clone();
        let used = painted.get().map(|bounds| bounds.size.width);
        cx.on_next_frame(window, move |_, _, cx| {
            if painted.get().map(|bounds| bounds.size.width) != used {
                cx.notify();
            }
        });
        used.map(unzoom)
    }

    fn anchor(&mut self, id: &str) -> AnchorBounds {
        self.menu_anchors.entry(id.to_owned()).or_default().clone()
    }

    /// `ForwardSource`: what a forward listens on. The address of one that is up opens the
    /// page behind it.
    fn source(
        &self,
        theme: &Theme,
        id: &str,
        rule: &ConfigForward,
        active: bool,
        color: Hsla,
        cx: &mut Context<Self>,
    ) -> Div {
        let (source, _) = rule_halves(rule);
        let flag = div()
            .flex_none()
            .child(rule_text(forward_flag(rule.kind), color, theme).no_truncate());
        let row = div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_x(px(RULE_SPACE))
            .child(flag);
        let Some(url) = open_url(rule, active) else {
            // The flag and an address that opens stay in one piece; other words go on.
            return rule_words(row.flex_wrap(), &source, color, theme);
        };
        let group: SharedString = format!("forward-link-{id}").into();
        let open = url.clone();
        row.child(
            div()
                .id(ElementId::Name(group.clone()))
                .group(group.clone())
                .relative()
                .min_w_0()
                .cursor_pointer()
                .child(rule_text(source, color, theme))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(px(LINK_UNDERLINE_TOP))
                        .h(px(1.))
                        .bg(alpha(color, LINK_UNDERLINE_REST))
                        .group_hover(group, move |style| style.bg(color)),
                )
                .tooltip(Tooltip::text(format!("Open {url}")))
                .on_click(cx.listener(move |this, _, _, cx| this.open_address(&open, cx))),
        )
    }

    /// The button that opens a row's menu. With a pointer it shows while the row is under it.
    fn menu_button(
        &mut self,
        id: &str,
        group: &SharedString,
        window: &Window,
        on_open: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let anchor = self.anchor(id);
        let button = IconButton::new(
            SharedString::from(format!("forward-options-{id}")),
            "MoreVert",
        )
        .icon_size(sizes::ICON_DENSE)
        .track_bounds(&anchor)
        .on_click(cx.listener(move |this, _, _, cx| {
            on_open(this, cx);
            cx.notify();
        }));
        let slot = div().flex().child(button);
        if unzoom(window.viewport_size().width) >= POINTER_WINDOW {
            slot.opacity(0.)
                .group_hover(group.clone(), |style| style.opacity(1.))
        } else {
            slot
        }
    }

    fn render_tunnel(
        &mut self,
        theme: &Theme,
        tunnel: &TunnelRecord,
        running: Option<&ForwardInfo>,
        any_starting: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let id = tunnel.id.clone();
        let busy = self.starting.get(&id).cloned();
        let dot_color = match tunnel_dot(running) {
            TunnelDot::Idle => p.text.disabled,
            TunnelDot::Active => theme.status_text_color(Status::Success),
            TunnelDot::Pending => theme.status_text_color(Status::Warning),
            TunnelDot::Error => theme.status_text_color(Status::Error),
        };
        let mut name = growing(
            div().flex().items_center().gap(Theme::spacing(0.5)),
            NAME_BASIS,
        )
        .child(para(
            tunnel_title(tunnel),
            body2().weight(weight::SEMIBOLD),
            p.text.primary,
        ));
        if tunnel.auto_start {
            name = name.child(marked_icon(
                format!("tunnel-autostart-{id}"),
                "PowerSettingsNew",
                sizes::ICON_TINY,
                "Starts with Muxus",
                p.text.secondary,
            ));
        }
        if tunnel.auto_reconnect {
            name = name.child(marked_icon(
                format!("tunnel-reconnect-{id}"),
                "Autorenew",
                sizes::ICON_COMPACT,
                "Reconnects automatically",
                p.text.secondary,
            ));
        }

        let mut action = tunnel_action(tunnel, running, busy.is_some(), any_starting);
        // A tunnel dials with the built-in client: one linked to a host that connects with
        // the computer's `ssh` cannot start.
        if let TunnelAction::Start { tooltip, disabled } = &mut action
            && tunnel_uses_system_open_ssh(tunnel, &self.hosts)
        {
            *tooltip = system_openssh_tooltip(SYSTEM_OPENSSH_UNAVAILABLE, tunnel);
            *disabled = true;
        }
        let forward_id = running
            .map(|forward| forward.id.clone())
            .unwrap_or_default();
        let action: AnyElement = match action {
            TunnelAction::Busy => div()
                .mx(Theme::spacing(0.75))
                .flex()
                .child(CircularProgress::new(
                    SharedString::from(format!("tunnel-spinner-{id}")),
                    SPINNER_SIZE,
                    p.primary.main,
                ))
                .into_any_element(),
            TunnelAction::Stop { tooltip } => {
                let forward_id = forward_id.clone();
                IconButton::new(SharedString::from(format!("tunnel-stop-{id}")), "Stop")
                    .tooltip(tooltip)
                    .on_click(cx.listener(move |this, _, _, cx| this.stop(forward_id.clone(), cx)))
                    .into_any_element()
            }
            TunnelAction::Start { tooltip, disabled } => {
                let tunnel = tunnel.clone();
                IconButton::new(
                    SharedString::from(format!("tunnel-start-{id}")),
                    "PlayArrow",
                )
                .color(ButtonColor::Primary)
                .disabled(disabled)
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| this.start(tunnel.clone(), cx)))
                .into_any_element()
            }
        };
        let group: SharedString = format!("tunnel-row-{id}").into();
        let mut buttons = div()
            .flex()
            .items_center()
            .ml_auto()
            .my(px(-4.))
            .child(action);
        if needs_start(running) {
            let forward_id = forward_id.clone();
            buttons = buttons.child(
                IconButton::new(SharedString::from(format!("tunnel-dismiss-{id}")), "Close")
                    .icon_size(sizes::ICON_DENSE)
                    .tooltip("Dismiss")
                    .on_click(cx.listener(move |this, _, _, cx| this.stop(forward_id.clone(), cx))),
            );
        }
        let for_menu = tunnel.clone();
        buttons = buttons.child(self.menu_button(
            &id,
            &group,
            window,
            move |this, _| {
                this.tunnel_menu = Some(TunnelMenu {
                    tunnel: for_menu.clone(),
                    at: MenuAt::Button,
                });
            },
            cx,
        ));

        // The buttons share the first line only, so the addresses below have the whole width.
        let first = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(Theme::spacing(1.))
            .child(dot(TUNNEL_DOT, dot_color))
            .child(name)
            .child(buttons);

        let mut detail = div().flex().flex_col().pl(Theme::spacing(2.));
        detail = detail.child(match &busy {
            Some(progress) => div().child(rule_text(progress.clone(), p.text.secondary, theme)),
            None => {
                let rule = shown_rule(tunnel, running);
                let active =
                    running.is_some_and(|forward| address_actions(Some(forward)).is_some());
                let (_, target) = rule_halves(&rule);
                let mut line = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(RULE_SPACE))
                    .child(self.source(theme, &id, &rule, active, p.text.secondary, cx));
                if let Some(target) = target {
                    line = line.child(target_line(&target, p.text.secondary, theme));
                }
                line
            }
        });
        detail = detail.child(
            label(describe_tunnel_connection(tunnel))
                .size(RULE_SIZE)
                .weight(theme.typography.caption.weight)
                .line_height(dense_line_below(theme, window))
                .color(p.text.disabled),
        );
        match tunnel_status_line(running) {
            Some(TunnelStatusLine::Starting) => {
                detail = detail.child(text("Starting\u{2026}", caption(), p.text.secondary));
            }
            Some(TunnelStatusLine::Reconnecting { text, tooltip }) => {
                detail = detail.child(
                    div()
                        .id(ElementId::Name(format!("tunnel-status-{id}").into()))
                        .child(para(
                            text,
                            caption(),
                            theme.status_text_color(Status::Warning),
                        ))
                        .tooltip(Tooltip::text(tooltip)),
                );
            }
            Some(TunnelStatusLine::Failed(error)) => {
                detail = detail.child(
                    div()
                        .id(ElementId::Name(format!("tunnel-status-{id}").into()))
                        .child(para(error.clone(), caption(), p.error.main))
                        .tooltip(Tooltip::text(error)),
                );
            }
            None => {}
        }

        let for_menu = tunnel.clone();
        div()
            .id(ElementId::Name(group.clone()))
            .group(group)
            .flex()
            .flex_col()
            .px(Theme::spacing(1.5))
            .py(Theme::spacing(0.75))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.forward_menu = None;
                    this.tunnel_menu = Some(TunnelMenu {
                        tunnel: for_menu.clone(),
                        at: MenuAt::Pointer(event.position),
                    });
                    cx.notify();
                }),
            )
            .child(first)
            .child(detail)
            .into_any_element()
    }

    /// The buttons at the end of a session forward's row.
    fn forward_buttons(
        &mut self,
        conn: &ConnectionInfo,
        forward: &ForwardInfo,
        has_host_entry: bool,
        group: &SharedString,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let fid = forward.id.clone();
        let mut buttons = div().flex().items_center().ml_auto();
        if forward.origin == ForwardOrigin::Config {
            buttons = buttons.child(
                Chip::new("config")
                    .outlined()
                    .height(CONFIG_CHIP_HEIGHT)
                    .font_size(sizes::TEXT_MICRO)
                    .tooltip(
                        SharedString::from(format!("forward-config-{fid}")),
                        "Declared in ssh config — starts and stops with this terminal",
                    ),
            );
        } else {
            let save = forward.clone();
            buttons = buttons.child(
                IconButton::new(
                    SharedString::from(format!("forward-save-{fid}")),
                    "SaveOutlined",
                )
                .icon_size(sizes::ICON_DENSE)
                .disabled(self.save_pending)
                .tooltip("Save as tunnel — start it later without a terminal")
                .on_click(cx.listener(move |this, _, _, cx| this.save_as_tunnel(save.clone(), cx))),
            );
            if has_host_entry {
                let (bconn, bforward) = (conn.clone(), forward.clone());
                buttons = buttons.child(
                    IconButton::new(
                        SharedString::from(format!("forward-bookmark-{fid}")),
                        "BookmarkAddOutlined",
                    )
                    .icon_size(sizes::ICON_DENSE)
                    .tooltip(format!(
                        "Save to {}'s ssh config — starts on every connect",
                        conn.metadata_alias.clone().unwrap_or_default()
                    ))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.bookmark(&bconn, &bforward, cx)),
                    ),
                );
            }
        }
        let stop_id = fid.clone();
        buttons = buttons.child(
            IconButton::new(SharedString::from(format!("forward-stop-{fid}")), "Stop")
                .icon_size(sizes::ICON_DENSE)
                .tooltip(stop_forward_tooltip(forward))
                .on_click(cx.listener(move |this, _, _, cx| this.stop(stop_id.clone(), cx))),
        );
        if address_actions(Some(forward)).is_some() {
            let for_menu = forward.clone();
            buttons = buttons.child(self.menu_button(
                &fid,
                group,
                window,
                move |this, _| {
                    this.forward_menu = Some(ForwardMenu {
                        forward: for_menu.clone(),
                        at: MenuAt::Button,
                    });
                },
                cx,
            ));
        }
        buttons
    }

    fn render_connection(
        &mut self,
        theme: &Theme,
        conn: &ConnectionInfo,
        forwards: &[ForwardInfo],
        placing: ForwardsLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let has_host_entry = host_entry_for(&self.hosts, conn).is_some();
        let add_conn = conn.clone();
        let header = div()
            .flex()
            .items_center()
            .gap(Theme::spacing(0.75))
            .px(Theme::spacing(1.5))
            .child(dot(
                CONNECTION_DOT,
                theme.status_text_color(Status::Success),
            ))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_baseline()
                    .overflow_hidden()
                    .child(
                        text(
                            conn.target.clone(),
                            body2().weight(weight::SEMIBOLD),
                            p.text.primary,
                        )
                        .no_truncate(),
                    )
                    .child(div().ml(Theme::spacing(0.75)).min_w_0().child(text(
                        connection_address(conn),
                        caption(),
                        p.text.secondary,
                    ))),
            )
            .child(
                IconButton::new(SharedString::from(format!("conn-add-{}", conn.id)), "Add")
                    .icon_size(sizes::ICON_DENSE)
                    .tooltip("Start a forward on this connection")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_session_forward(add_conn.clone(), window, cx)
                    })),
            );
        let mut group = div()
            .flex()
            .flex_col()
            .pb(Theme::spacing(0.5))
            .child(header);
        for forward in forwards {
            let fid = forward.id.clone();
            let rule = config_rule(forward);
            let active = address_actions(Some(forward)).is_some();
            let row_group: SharedString = format!("forward-row-{fid}").into();
            let source = self.source(theme, &fid, &rule, active, p.text.primary, cx);
            // Where it leads; a SOCKS proxy leads anywhere, and says only what went wrong.
            let target =
                (forward.kind != ForwardType::Dynamic || forward.error.is_some()).then(|| {
                    let mut line = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .min_w_0()
                        .gap_x(px(RULE_SPACE));
                    if let (_, Some(target)) = rule_halves(&rule) {
                        line = line.child(target_line(&target, p.text.primary, theme));
                    }
                    if let Some(error) = &forward.error {
                        line = rule_words(line, &format!("— {error}"), p.error.main, theme);
                    }
                    line
                });
            let buttons =
                self.forward_buttons(conn, forward, has_host_entry, &row_group, window, cx);
            let mut row = div()
                .id(ElementId::Name(row_group.clone()))
                .group(row_group)
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(Theme::spacing(0.75))
                .pl(Theme::spacing(3.))
                .pr(Theme::spacing(1.5))
                .py(Theme::spacing(0.25));
            if active {
                let for_menu = forward.clone();
                row = row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.tunnel_menu = None;
                        this.forward_menu = Some(ForwardMenu {
                            forward: for_menu.clone(),
                            at: MenuAt::Pointer(event.position),
                        });
                        cx.notify();
                    }),
                );
            }
            row = match placing {
                // One line: the rule, then its buttons.
                ForwardsLayout::BesideRule => row
                    .child(source.flex_none())
                    .child(div().flex_1().min_w_0().children(target))
                    .child(buttons),
                // The sidebar: the buttons beside the address, where it leads below.
                ForwardsLayout::BesideAddress => row
                    .child(growing(source, ADDRESS_BASIS))
                    .child(buttons)
                    .children(target.map(|target| target.w_full())),
                // No room beside even the address: the buttons go below.
                ForwardsLayout::Below => row
                    .child(growing(source, ADDRESS_BASIS))
                    .children(target.map(|target| target.w_full()))
                    .child(buttons),
            };
            group = group.child(row);
        }
        if forwards.is_empty() {
            group = group.child(div().pl(Theme::spacing(3.)).child(text(
                NO_FORWARDS,
                caption(),
                p.text.secondary,
            )));
        }
        group.into_any_element()
    }

    /// Where a menu opens: at the pointer, or under the row's button.
    fn menu_position(&self, at: MenuAt, id: &str) -> Option<Point<Pixels>> {
        match at {
            MenuAt::Pointer(position) => Some(position),
            MenuAt::Button => self.menu_anchors.get(id).and_then(menu::below),
        }
    }

    /// `forwardAddressItems`: open the page behind a forward that is up, copy its address.
    fn address_items(&self, actions: AddressActions, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if let Some(url) = actions.url {
            items.push(
                MenuItem::new("forward-open-in-browser", "Open in browser")
                    .icon("OpenInBrowserOutlined")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menus(cx);
                        this.open_address(&url, cx);
                    }))
                    .into_any_element(),
            );
        }
        let address = actions.address;
        items.push(
            MenuItem::new("forward-copy-address", "Copy address")
                .icon("ContentCopy")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menus(cx);
                    this.copy_address(&address, cx);
                }))
                .into_any_element(),
        );
        items
    }

    fn render_tunnel_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.tunnel_menu.as_ref()?;
        let tunnel = open.tunnel.clone();
        let position = self.menu_position(open.at, &tunnel.id)?;
        let p = theme.palette;
        let running = running_by_tunnel(&self.forwards);
        let mut content = menu::paper(theme);
        if let Some(actions) = address_actions(running.get(&tunnel.id)) {
            content = content
                .children(self.address_items(actions, cx))
                .child(menu_divider(theme));
        }
        for switch in TunnelSwitch::ALL {
            let on = switch.is_on(&tunnel);
            let tunnel = tunnel.clone();
            content = content.child(
                MenuItem::new(
                    SharedString::from(format!("tunnel-switch-{switch:?}")),
                    switch.label(),
                )
                .leading(icon(
                    if on {
                        "CheckBox"
                    } else {
                        "CheckBoxOutlineBlank"
                    },
                    SMALL,
                    if on { p.primary.main } else { p.action.active },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.close_menus(cx);
                    this.toggle_switch(tunnel.clone(), switch, cx);
                })),
            );
        }
        content = content.child(menu_divider(theme));
        let edit = tunnel.clone();
        content = content.child(
            MenuItem::new("tunnel-edit", "Edit tunnel\u{2026}")
                .icon("EditOutlined")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_menus(cx);
                    this.edit_tunnel(Some(edit.clone()), window, cx);
                })),
        );
        content = content.child(
            MenuItem::new("tunnel-delete", "Delete tunnel\u{2026}")
                .icon("DeleteOutlined")
                .destructive()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_menus(cx);
                    this.delete(tunnel.clone(), window, cx);
                })),
        );
        let dismiss = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| this.close_menus(cx));
                },
                content,
            )
            .into_any_element(),
        )
    }

    fn render_forward_menu(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.forward_menu.as_ref()?;
        // What runs now: a forward that went down has nothing to offer any more.
        let forward = self
            .forwards
            .iter()
            .find(|forward| forward.id == open.forward.id)?;
        let actions = address_actions(Some(forward))?;
        let position = self.menu_position(open.at, &forward.id)?;
        let content = menu::paper(theme).children(self.address_items(actions, cx));
        let dismiss = cx.entity().downgrade();
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = dismiss.update(cx, |this, cx| this.close_menus(cx));
                },
                content,
            )
            .into_any_element(),
        )
    }

    /// `PanelHeader`: the title row a sidebar panel opens with, as tall as a pane's tab
    /// strip and ending on the same hairline.
    fn render_header(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let p = theme.palette;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(HEADER_GAP))
            .h(px(layout::TAB_STRIP_HEIGHT))
            .pl(Theme::spacing(1.5))
            .pr(Theme::spacing(0.75))
            .border_b_1()
            .border_color(p.divider)
            .child(div().flex().flex_none().mr(px(HEADER_ICON_GAP)).child(icon(
                "SwapHorizOutlined",
                HEADER_ICON,
                p.primary.main,
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text(TITLE, subtitle2(), p.text.primary)),
            )
            .child(
                div().flex_none().mr(Theme::spacing(0.5)).child(
                    Button::new("forwarding-add-tunnel", "Tunnel")
                        .outlined()
                        .start_icon("Add")
                        .padding_y(2.)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.edit_tunnel(None, window, cx)),
                        ),
                ),
            )
    }
}

impl Render for ForwardingPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let running = running_by_tunnel(&self.forwards);
        let by_conn = session_forwards_by_conn(&self.forwards, &self.tunnels);
        let any_starting = !self.starting.is_empty();
        let placing = forwards_layout(self.width(window, cx));
        let whole = self.conn_id.is_none();
        // Only what is listed keeps a place for its menu.
        let listed = |id: &String| {
            self.tunnels.iter().any(|tunnel| &tunnel.id == id)
                || self.forwards.iter().any(|forward| &forward.id == id)
        };
        let gone: Vec<String> = self
            .menu_anchors
            .keys()
            .filter(|id| !listed(id))
            .cloned()
            .collect();
        for id in gone {
            self.menu_anchors.remove(&id);
        }

        let empty_note = |words: &'static str| {
            div()
                .px(Theme::spacing(1.5))
                .pb(Theme::spacing(1.))
                .child(para(words, body2(), p.text.secondary))
        };
        let mut list = div().relative().flex().flex_col();
        if whole {
            list = list.child(section_label(&theme, "Tunnels"));
            if self.tunnels.is_empty() {
                list = list.child(empty_note(NO_TUNNELS));
            }
            for tunnel in self.tunnels.clone() {
                let row = self.render_tunnel(
                    &theme,
                    &tunnel,
                    running.get(&tunnel.id),
                    any_starting,
                    window,
                    cx,
                );
                list = list.child(row);
            }
            list = list
                .child(div().my(Theme::spacing(1.)).child(divider(&theme)))
                .child(section_label(&theme, "Connections"));
        }
        let connections: Vec<ConnectionInfo> =
            shown_connections(&self.connections, self.conn_id.as_deref())
                .into_iter()
                .cloned()
                .collect();
        if connections.is_empty() {
            list = list.child(empty_note(NO_CONNECTIONS));
        }
        for conn in connections {
            let forwards = by_conn.get(&conn.id).cloned().unwrap_or_default();
            let group = self.render_connection(&theme, &conn, &forwards, placing, window, cx);
            list = list.child(group);
        }
        list = list.child(bounds_probe(&self.painted));

        let tunnel_menu = self.render_tunnel_menu(&theme, cx);
        let forward_menu = self.render_forward_menu(&theme, cx);
        let editor = self
            .editor
            .as_ref()
            .map(|(editor, _)| window_layer(window, DIALOG_LAYER, editor.clone()));
        let session_forward = self
            .session_forward
            .as_ref()
            .map(|open| window_layer(window, DIALOG_LAYER, open.dialog.clone()));
        let dialogs = self
            .dialogs
            .render(|this: &mut Self| &mut this.dialogs, window, cx);
        let mut panel = div()
            .id("forwarding-panel")
            .flex_1()
            .w_full()
            .h_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            // The sidebar's sheet; as a tool of a tab the panel lies on the frame's colour.
            .bg(if whole { p.sidebar_sheet } else { p.sidebar })
            .font_family(fonts::UI);
        if whole {
            panel = panel.child(self.render_header(&theme, cx));
        }
        panel
            .child(
                div()
                    .id("forwarding-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .py(Theme::spacing(1.))
                    .child(list),
            )
            .children(tunnel_menu)
            .children(forward_menu)
            .children(editor)
            .children(session_forward)
            .children(dialogs)
    }
}

/// Create the panel for a window: the sidebar's (`conn_id` `None`), or the tool pane of the
/// tab on connection `conn_id`.
pub fn forwarding_panel(
    backend: Backend,
    conn_id: Option<String>,
    cx: &mut App,
) -> Entity<ForwardingPanel> {
    cx.new(|cx| ForwardingPanel::new(backend, conn_id, cx))
}
