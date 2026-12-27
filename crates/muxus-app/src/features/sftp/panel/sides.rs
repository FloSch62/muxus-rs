//! The two sides of a file browser: port of the sides of
//! `client/src/components/SftpPanel.tsx`, and of `components/files/FilePaneTitle.tsx`,
//! `FileSideStatus.tsx` and `FileSidePicker.tsx`.
//!
//! The browser of a session keeps its second side as a pane of its own: a browser of the
//! other connection, without a header. Each hands what it copies to the other, which is the
//! one that takes it in.
//!
//! The second side is the window's ([`side_store`]): whichever browser of the window shows
//! it, it shows the same files.

use muxus_core::api::{SavedHostProfile, SshConfigResponse};
use muxus_ui::color::try_hex;
use muxus_ui::theme::{TextVariant, sizes, weight};
use muxus_ui::widgets::Button;
use muxus_ui::widgets::list::{ListItemButton, ListSubheader, list_item_icon, list_item_text};

use super::super::browser_prefs;
use super::super::file_side::{
    FileSide, FileSideSession, FileSideStatus, FileSideStore, SideChoice, SideChoices,
    file_side_host, file_side_host_groups, file_side_session_key, file_side_sessions, side_choices,
    side_store,
};
use super::*;
use crate::features::launcher::kit::snap;
use crate::hosts::managed::{ManagedHost, managed_host_address, managed_host_display_name};
use crate::sidebar::kind_icon::host_kind_icon_name;

/// Below this width the two sides are one above the other (`STACKED_SIDES`).
const STACKED_SIDES: f32 = 640.;
const PICKER_WIDTH: f32 = 320.;

/// Asks the browser a pane is the second side of for other files to show there.
pub(super) type ChangeSource = Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>;

/// What a browser keeps of its second side.
pub(super) struct Sides {
    /// The second side's pane, with what it was built for.
    pane: Option<SidePane>,
    /// What the two sides were last told of each other.
    told: Option<Told>,
    /// The second side where no shared preferences are installed.
    shown: bool,
    /// Where the picker opens, while it is open.
    picker: Option<Point<Pixels>>,
    search: Entity<InputState>,
    /// The window's second side.
    store: Entity<FileSideStore>,
    /// The saved hosts the picker offers, as they were read when it last opened.
    hosts: Option<SavedHosts>,
    reading_hosts: Option<Task<()>>,
    /// The room the two sides share.
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// On the second side: shows other files in its place.
    pub change_source: Option<ChangeSource>,
    _subscriptions: Vec<Subscription>,
}

/// The hosts of the SSH configuration and the saved ones.
struct SavedHosts {
    config: Option<SshConfigResponse>,
    saved: Vec<SavedHostProfile>,
}

struct SidePane {
    key: String,
    conn_id: String,
    panel: Entity<SftpPanel>,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone, PartialEq)]
struct Told {
    key: String,
    conn_id: Option<String>,
    label: String,
    session_name: String,
    in_sidebar: bool,
    shown: bool,
    stacked: bool,
}

impl Sides {
    pub fn new(window: &mut Window, cx: &mut Context<SftpPanel>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx));
        let store = side_store(window, cx);
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => cx.notify(),
                // Enter takes the first row on show.
                InputEvent::PressEnter { .. } => {
                    if let Some(choice) = this.side_choices(cx).first() {
                        this.pick_side(choice, window, cx);
                    }
                }
                _ => {}
            }),
            cx.observe(&store, |_, _, cx| cx.notify()),
        ];
        Self {
            pane: None,
            told: None,
            shown: false,
            picker: None,
            search,
            store,
            hosts: None,
            reading_hosts: None,
            bounds: Rc::new(Cell::new(None)),
            change_source: None,
            _subscriptions: subscriptions,
        }
    }
}

impl SftpPanel {
    /// Whether a second side is shown beside the session's files (`fileBrowserLocalSide`).
    /// The second side itself has none.
    pub fn shows_second_side(&self, cx: &App) -> bool {
        !self.options.pane
            && SettingsPrefs::global(cx).map_or(self.sides.shown, |prefs| {
                browser_prefs::shows_second_side(prefs.read(cx).prefs())
            })
    }

    /// Show the second side, or hide it. Out of sight, it holds on to no connection.
    pub fn set_second_side(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.sides.shown = shown;
        if let Some(prefs) = SettingsPrefs::global(cx) {
            prefs.update(cx, |prefs, cx| {
                prefs.update(cx, |state| browser_prefs::set_second_side(state, shown))
            });
        }
        if !shown {
            self.sides.store.update(cx, FileSideStore::show_local);
        }
        cx.notify();
    }

    /// The second side's pane, while there is one.
    pub fn second_side(&self) -> Option<&Entity<SftpPanel>> {
        self.sides.pane.as_ref().map(|pane| &pane.panel)
    }

    fn show_beside(&mut self, cx: &mut Context<Self>) {
        if self.shows_second_side(cx) {
            return;
        }
        self.set_second_side(true, cx);
        // Two sides want room: the sidebar's browser takes the window for them.
        if self.options.full_toggle && !self.options.full {
            cx.emit(SftpPanelEvent::FullChanged(true));
        }
    }

    /// The session's name, for titles and for messages about its files.
    fn session_label(&self) -> String {
        self.options.host_label.clone().unwrap_or_else(|| {
            if self.is_local() {
                THIS_COMPUTER.into()
            } else {
                "Remote host".into()
            }
        })
    }

    /// The session the browser shows, as the picker offers it; none for a local one, whose
    /// files are this computer's.
    fn own_session(&self) -> Option<FileSideSession> {
        (!self.is_local()).then(|| FileSideSession {
            conn_id: self.options.conn_id.clone(),
            label: self.session_label(),
            profile: None,
            tab_id: self.options.tab_id.clone(),
        })
    }

    /// What the picker offers for what is typed into it.
    pub fn side_choices(&self, cx: &App) -> SideChoices {
        let own = self.own_session();
        let sessions = file_side_sessions(self.sides.store.read(cx).tabs(), own.as_ref());
        let typed = self.sides.search.read(cx).value().to_string();
        let hosts = self.sides.hosts.as_ref().map_or_else(Vec::new, |hosts| {
            file_side_host_groups(hosts.config.as_ref(), &hosts.saved, &typed)
        });
        side_choices(
            &sessions,
            own.as_ref().map(|own| own.conn_id.as_str()),
            hosts,
            &typed,
        )
    }

    /// "Show other files beside", and the title of the second side: what to show there.
    pub fn open_side_picker(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sides.picker = Some(position);
        self.sides.search.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        // The saved hosts as they are now; the ones read before stay on show meanwhile.
        let backend = services(cx).backend;
        self.sides.reading_hosts = Some(cx.spawn(async move |this, cx| {
            let config = backend.ssh_config().await.ok();
            let saved = backend
                .saved_hosts()
                .await
                .map(|saved| saved.profiles)
                .unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                this.sides.hosts = Some(SavedHosts { config, saved });
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The saved hosts the picker offers: a scene's, or a test's.
    pub fn set_side_hosts(
        &mut self,
        config: Option<SshConfigResponse>,
        saved: Vec<SavedHostProfile>,
        cx: &mut Context<Self>,
    ) {
        self.sides.hosts = Some(SavedHosts { config, saved });
        cx.notify();
    }

    /// The window's second side.
    pub fn side_store(&self) -> &Entity<FileSideStore> {
        &self.sides.store
    }

    fn close_side_picker(&mut self, cx: &mut Context<Self>) {
        self.sides.picker = None;
        cx.notify();
    }

    /// A row of the picker was taken: the second side shows its files.
    pub fn pick_side(&mut self, choice: SideChoice, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.sides.store.clone();
        match choice {
            SideChoice::Host(host) => {
                store.update(cx, |store, cx| store.show_host(*host, None, cx))
            }
            SideChoice::Local => store.update(cx, FileSideStore::show_local),
            SideChoice::Session(session) => {
                let key = file_side_session_key(&session);
                // A second look at the session's own files starts from the folder on show.
                let here = (session.conn_id == self.options.conn_id).then(|| self.current_path());
                store.update(cx, |store, cx| {
                    if let Some(here) = here
                        && store.place(&key).is_none()
                    {
                        store.keep_place(&key, SftpPlace::at(here));
                    }
                    store.show_session(&session, cx);
                });
            }
        }
        self.show_beside(cx);
        self.close_side_picker(cx);
        window.focus(&self.listing_focus, cx);
    }

    /// The second side follows what the window shows there, and each side learns what the
    /// other is called.
    pub(super) fn sync_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.pane {
            return;
        }
        if !self.shows_second_side(cx) {
            if self.sides.told.take().is_some() {
                self.sides.pane = None;
                self.peer = None;
            }
            return;
        }
        let side = self.sides.store.read(cx).side().clone();
        let conn_id = side.shown_connection().map(str::to_string);
        let stacked = self.sides_stacked();
        let told = Told {
            key: side.key.clone(),
            conn_id: conn_id.clone(),
            label: side.label.clone(),
            session_name: self.place().unwrap_or_else(|| "Remote host".into()),
            in_sidebar: self.options.in_sidebar,
            shown: self.options.shown,
            stacked,
        };
        if self.sides.told.as_ref() == Some(&told) {
            return;
        }
        let Some(conn_id) = conn_id else {
            self.sides.pane = None;
            self.peer = None;
            self.sides.told = Some(told);
            return;
        };
        // Both sides show one connection's files, so only their folders tell them apart.
        let same_files = conn_id == self.options.conn_id;
        let kept = self
            .sides
            .pane
            .as_ref()
            .is_some_and(|pane| pane.key == side.key && pane.conn_id == conn_id);
        if !kept {
            self.sides.pane = Some(self.side_pane(&side, &conn_id, same_files, window, cx));
        }
        let Some(pane) = &self.sides.pane else {
            return;
        };
        let panel = pane.panel.clone();
        let side_name = if is_local_side(&conn_id) {
            "this computer".to_string()
        } else {
            side.label.clone()
        };
        let other = |name: &str| {
            if same_files {
                "the other side".to_string()
            } else {
                name.to_string()
            }
        };
        // Each side hands what it copies to the other, which is the one that takes it in.
        let session = cx.entity().downgrade();
        let to_session: SendToPeer = Rc::new(move |from, targets, window, cx| {
            let _ = session.update(cx, |session, cx| {
                session.receive(from, targets, None, window, cx)
            });
        });
        let beside = panel.downgrade();
        let to_side: SendToPeer = Rc::new(move |from, targets, window, cx| {
            let _ = beside.update(cx, |beside, cx| {
                beside.receive(from, targets, None, window, cx)
            });
        });
        // Stacked, the other side is above or below.
        let (forward, back) = if stacked {
            ("ArrowDownward", "ArrowUpward")
        } else {
            ("ArrowForward", "ArrowBack")
        };
        let session_name = told.session_name.clone();
        let (in_sidebar, shown) = (told.in_sidebar, told.shown);
        panel.update(cx, |panel, cx| {
            panel.options.in_sidebar = in_sidebar;
            panel.set_shown(shown, cx);
            panel.set_peer(
                Some(CopyPeer {
                    label: other(&session_name),
                    from: session_name.clone(),
                    arrow: forward,
                    send: to_session,
                }),
                cx,
            );
        });
        self.peer = Some(CopyPeer {
            label: other(&side_name),
            from: side_name.clone(),
            arrow: back,
            send: to_side,
        });
        self.sides.told = Some(told);
    }

    fn side_pane(
        &mut self,
        side: &FileSide,
        conn_id: &str,
        same_files: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> SidePane {
        let mut options = SftpPanelOptions::new(conn_id.to_string());
        options.pane = true;
        options.beside = true;
        options.fill = true;
        options.in_sidebar = self.options.in_sidebar;
        options.shown = self.options.shown;
        options.host_label = Some(side.label.clone());
        options.place = self.sides.store.read(cx).place(&side.key).cloned();
        // The editor in reach edits the session's files.
        options.opens_files = same_files;
        // The session's side reports them already.
        options.terminal_uploads = !same_files;
        let panel = cx.new(|cx| SftpPanel::new(options, window, cx));
        let session = cx.entity().downgrade();
        let change_source: ChangeSource = Rc::new(move |position, window, cx| {
            let _ = session.update(cx, |session, cx| {
                session.open_side_picker(position, window, cx)
            });
        });
        panel.update(cx, |panel, _| {
            panel.sides.change_source = Some(change_source)
        });
        let key = side.key.clone();
        let subscriptions = [
            // Where the side is left is kept for the window, whichever session it is beside.
            cx.observe(&panel, move |this, panel, cx| {
                let place = panel.read(cx).place_now();
                this.sides
                    .store
                    .update(cx, |store, _| store.keep_place(&key, place));
            }),
            cx.subscribe(&panel, |_, _, event: &SftpPanelEvent, cx| {
                if let SftpPanelEvent::OpenFile(_) | SftpPanelEvent::PreviewFile(_) = event {
                    cx.emit(event.clone());
                }
            }),
        ];
        SidePane {
            key: side.key.clone(),
            conn_id: conn_id.to_string(),
            panel,
            _subscriptions: subscriptions,
        }
    }

    fn sides_stacked(&self) -> bool {
        self.sides
            .bounds
            .get()
            .is_some_and(|bounds| muxus_ui::zoom::unzoom(bounds.size.width) < STACKED_SIDES)
    }

    /// Whose files a side shows, above them; a button where other files can be shown
    /// instead (`FilePaneTitle`).
    pub(super) fn render_pane_title(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        pane_title(
            "sftp-pane-title",
            self.session_label(),
            self.is_local(),
            self.sides.change_source.clone(),
            theme,
            cx,
        )
    }

    /// The second side, a hairline, and the session's files: side by side where there is
    /// room, one above the other in a narrow sidebar.
    pub(super) fn render_sides(
        &self,
        session: AnyElement,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let stacked = self.sides_stacked();
        let probe = self.sides.bounds.clone();
        let entity = cx.entity().downgrade();
        let was = self.sides.bounds.get().map(|bounds| bounds.size.width);
        let beside = match &self.sides.pane {
            Some(pane) => div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(pane.panel.clone())
                .into_any_element(),
            None => self.render_side_status(theme, cx),
        };
        let mut row = div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .child(
                canvas(
                    move |bounds, window, _| {
                        probe.set(Some(bounds));
                        // The first measure, or another width: the sides may stack, once
                        // this frame is drawn (nothing is told while one is).
                        if was != Some(bounds.size.width) {
                            window.on_next_frame(move |_, cx| {
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(beside);
        row = if stacked {
            row.flex_col()
                .child(div().flex_none().h(px(1.)).bg(p.divider))
        } else {
            row.flex_row()
                .child(div().flex_none().w(px(1.)).bg(p.divider))
        };
        row.child(session).into_any_element()
    }

    /// Stands in for the second side's files while their host is not connected
    /// (`FileSideStatus`).
    fn render_side_status(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let body2 = theme.typography.body2;
        let side = self.sides.store.read(cx).side().clone();
        let session = cx.entity().downgrade();
        let change_source: ChangeSource = Rc::new(move |position, window, cx| {
            let _ = session.update(cx, |session, cx| {
                session.open_side_picker(position, window, cx)
            });
        });
        let connecting = side.status == FileSideStatus::Connecting;
        // Where only its tab can connect it again, there is nothing to press.
        let reconnect = side.offers_reconnect().then(|| {
            let store = self.sides.store.clone();
            div().debug_selector(|| "sftp-side-reconnect".into()).child(
                Button::new("sftp-side-reconnect", "Reconnect")
                    .outlined()
                    .on_click(move |_, _, cx| store.update(cx, FileSideStore::reconnect)),
            )
        });
        let mark = if connecting {
            CircularProgress::new("sftp-side-connecting", 28., p.primary.main).into_any_element()
        } else {
            icon("FolderOffOutlined", 36., p.text.disabled).into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(if self.options.in_sidebar {
                p.sidebar
            } else {
                p.background_paper
            })
            .child(pane_title(
                "sftp-side-title",
                side.label.clone(),
                false,
                Some(change_source),
                theme,
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.))
                    .p(px(24.))
                    .pt(px(40.))
                    .child(mark)
                    .child(
                        muxus_ui::label::paragraph(side.status_text())
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.text.secondary)
                            .center(),
                    )
                    .children(reconnect),
            )
            .into_any_element()
    }

    /// The arrow that copies what is selected to the other side.
    pub(super) fn render_copy_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let peer = self.peer.as_ref()?;
        let copies: Vec<FileRow> = self
            .selected_rows()
            .into_iter()
            .filter(|row| is_file_entry(&row.entry) || is_folder_entry(&row.entry))
            .collect();
        let tip = if copies.len() > 1 {
            format!("Copy {} selected items to {}", copies.len(), peer.label)
        } else {
            format!("Copy to {}", peer.label)
        };
        Some(
            IconButton::new("sftp-copy-to-peer", peer.arrow)
                .color(muxus_ui::widgets::button::ButtonColor::Primary)
                .tooltip(tip)
                .disabled(copies.is_empty())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.send_to_peer(copies.clone(), window, cx)
                }))
                .into_any_element(),
        )
    }

    /// The address under a host's name: `secondary` at `fontSize: 11` on body2's line.
    fn host_address_variant(theme: &Theme) -> TextVariant {
        let body2 = theme.typography.body2;
        TextVariant {
            size: sizes::TEXT_DENSE,
            line_height: sizes::TEXT_DENSE * body2.line_height / body2.size,
            ..body2
        }
    }

    /// A saved host of the picker (`HostPickerRow`): its kind's icon in the host's colour,
    /// its name and its address.
    fn render_side_host(
        &self,
        index: usize,
        host: &ManagedHost,
        extra_bottom: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = &theme.palette;
        let body2 = theme.typography.body2;
        let address = Self::host_address_variant(theme);
        let ink = host
            .metadata()
            .and_then(|metadata| metadata.color.as_deref())
            .and_then(try_hex)
            .unwrap_or(p.text.secondary);
        let target = file_side_host(host);
        ListItemButton::new(("sftp-side-host", index))
            .padding(16., 4.)
            .extra_bottom(extra_bottom)
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(target) = target.clone() {
                    this.pick_side(SideChoice::Host(Box::new(target)), window, cx);
                }
            }))
            .child(list_item_icon(
                34.,
                icon(host_kind_icon_name(host.kind()), 19., ink),
            ))
            .child(list_item_text(
                label(managed_host_display_name(host).to_owned())
                    .size(body2.size)
                    .weight(weight::EMPHASIS)
                    .line_height(snap(body2.line_height))
                    .color(p.text.primary),
                Some(
                    label(managed_host_address(host))
                        .size(address.size)
                        .line_height(snap(address.line_height))
                        .color(p.text.secondary)
                        .into_any_element(),
                ),
            ))
            .into_any_element()
    }

    /// "Show beside": this computer, the same server a second time, another open session,
    /// or a saved host (`FileSidePicker`).
    pub(super) fn render_side_picker(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let position = self.sides.picker?;
        let theme = *cx.theme();
        let p = theme.palette;
        let subtitle2 = theme.typography.subtitle2;
        let body2 = theme.typography.body2;
        let choices = self.side_choices(cx);
        let current = self
            .shows_second_side(cx)
            .then(|| self.sides.store.read(cx).side().key.clone());
        let address = Self::host_address_variant(&theme);
        // What Chrome and GPUI give a row: the 1px collapsed margin, the dense 4px padding,
        // the text's margins (4px, 6px with two lines) and its lines.
        let one = (17. + body2.line_height, 17. + snap(body2.line_height));
        let two = (
            21. + body2.line_height + address.line_height,
            21. + snap(body2.line_height) + snap(address.line_height),
        );
        // Chrome stacks the rows at fractional positions; a row here gets the half pixel it
        // needs to start where Chrome puts it.
        let at = Cell::new(0f32);
        let extra = |(chrome, gpui): (f32, f32)| {
            let here = snap(at.get());
            at.set(at.get() + chrome);
            (snap(at.get()) - here - gpui).max(0.)
        };
        // The last row of a list keeps its bottom margin.
        let gap = |rows: &mut Vec<AnyElement>| {
            at.set(at.get() + 1.);
            rows.push(div().h(px(1.)).flex_none().into_any_element());
        };
        let header = |text: String, rows: &mut Vec<AnyElement>| {
            at.set(at.get() + 26.);
            rows.push(ListSubheader::new(text).caps().into_any_element());
        };
        let row = |id: usize,
                   glyph: &'static str,
                   text: String,
                   hint: Option<&'static str>,
                   key: String,
                   choice: SideChoice,
                   cx: &mut Context<Self>| {
            let selected = current.as_deref() == Some(key.as_str());
            // The theme's selected row: its text at 600, its icon in the text's colour.
            let (ink, heavy) = if selected {
                (p.text.primary, 600.)
            } else {
                (p.action.active, weight::EMPHASIS)
            };
            let mut item = ListItemButton::new(("sftp-side-choice", id))
                .padding(16., 4.)
                .selected(selected)
                .extra_bottom(extra(if hint.is_some() { two } else { one }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick_side(choice.clone(), window, cx)
                }))
                .child(list_item_icon(34., icon(glyph, 19., ink)))
                .child(list_item_text(
                    label(text)
                        .size(body2.size)
                        .weight(heavy)
                        .line_height(snap(body2.line_height))
                        .color(p.text.primary),
                    hint.map(|hint| {
                        label(hint)
                            .size(address.size)
                            .line_height(snap(address.line_height))
                            .color(p.text.secondary)
                            .into_any_element()
                    }),
                ));
            if selected {
                item = item.child(div().flex_none().ml(px(8.)).child(icon(
                    "CheckRounded",
                    16.,
                    p.primary.main,
                )));
            }
            item.into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if choices.local {
            rows.push(row(
                0,
                "ComputerOutlined",
                THIS_COMPUTER.into(),
                None,
                FileSide::local().key,
                SideChoice::Local,
                cx,
            ));
        }
        if let Some(own) = &choices.own {
            rows.push(row(
                1,
                "FolderCopyOutlined",
                own.label.clone(),
                Some("Same server, another folder"),
                file_side_session_key(own),
                SideChoice::Session(Box::new(own.clone())),
                cx,
            ));
        }
        if !rows.is_empty() {
            gap(&mut rows);
        }
        if !choices.others.is_empty() {
            header("Open sessions".into(), &mut rows);
            for (index, other) in choices.others.iter().enumerate() {
                rows.push(row(
                    index + 2,
                    "DnsOutlined",
                    other.label.clone(),
                    None,
                    file_side_session_key(other),
                    SideChoice::Session(Box::new(other.clone())),
                    cx,
                ));
            }
            gap(&mut rows);
        }
        let mut host_index = 0;
        for group in &choices.hosts {
            // A compact popover rather than a tree, but a nested group still reads as a path.
            header(
                group.label.split('/').collect::<Vec<_>>().join(" / "),
                &mut rows,
            );
            for host in &group.hosts {
                rows.push(self.render_side_host(host_index, host, extra(two), &theme, cx));
                host_index += 1;
            }
            gap(&mut rows);
        }
        if choices.first().is_none() {
            rows.push(
                div()
                    .px(px(16.))
                    .py(px(24.))
                    .child(
                        muxus_ui::label::paragraph("No sessions or hosts match your search.")
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(p.text.secondary)
                            .center(),
                    )
                    .into_any_element(),
            );
        }
        let entity = cx.entity().downgrade();
        let paper = menu::popover_paper(&theme)
            .w(px(PICKER_WIDTH))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .p(px(10.))
                    .pb(px(8.))
                    .child(
                        div().px(px(2.)).mb(px(8.)).child(
                            label("Show beside")
                                .size(subtitle2.size)
                                .weight(subtitle2.weight)
                                .line_height(subtitle2.line_height)
                                .color(p.text.primary),
                        ),
                    )
                    .child(
                        FormField::input("sftp-side-search", &self.sides.search)
                            .placeholder("Search sessions and hosts")
                            .start(icon("Search", 20., p.action.active))
                            .flexible(),
                    ),
            )
            .child(div().h(px(1.)).bg(p.divider))
            .child(
                div()
                    .id("sftp-side-choices")
                    .flex()
                    .flex_col()
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .py(px(4.))
                    .children(rows),
            );
        Some(
            menu::popup(
                position,
                move |_, cx| {
                    let _ = entity.update(cx, |this, cx| this.close_side_picker(cx));
                },
                paper,
            )
            .into_any_element(),
        )
    }
}

/// `FilePaneTitle`.
fn pane_title(
    id: &'static str,
    text: String,
    local: bool,
    change_source: Option<ChangeSource>,
    theme: &Theme,
    _cx: &mut Context<SftpPanel>,
) -> AnyElement {
    let p = theme.palette;
    let glyph = if local {
        "ComputerOutlined"
    } else {
        "DnsOutlined"
    };
    let changeable = change_source.is_some();
    let mut title = div()
        .id(id)
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(6.))
        .pl(px(4.))
        .pr(px(if changeable { 2. } else { 4. }))
        .py(px(2.))
        .child(icon(glyph, 15., p.text.secondary))
        .child(
            label(text)
                .size(12.)
                .weight(600.)
                .line_height(12. * 1.5)
                .tracking(0.1)
                .color(p.text.secondary),
        );
    if let Some(change_source) = change_source {
        let hover = alpha(p.text.primary, p.action.hover_opacity);
        title = title
            .rounded(px(theme.radius))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .tooltip(muxus_ui::widgets::Tooltip::text("Show other files here"))
            .on_click(move |event: &ClickEvent, window, cx| {
                change_source(event.position(), window, cx)
            })
            .child(icon("ExpandMore", 15., p.text.secondary));
    }
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(6.))
        .pt(px(6.))
        .min_h(px(22.))
        .child(title)
        .into_any_element()
}
