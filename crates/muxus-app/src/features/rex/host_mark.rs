//! What a host's row says of the servers that keep its sessions
//! (`components/sidebar/RexHostMark.tsx`): at the row's end nothing while the sessions are
//! read as they are, and otherwise why they are not, with one click to do something about
//! it; in the room the host's name leaves, that the host cannot be reached and how old the
//! sessions listed beneath it are; and on the row of a session, which server keeps it
//! (`RexMark` of `SessionRow.tsx`).
//!
//! What is said is data ([`host_mark`], [`host_notes`]), so the Hosts panel and the hosts
//! tab say the same and the words can be tested. The drawing is beside it.

use muxus_core::environments::SessionServer;
use muxus_ui::gpui_kit::{
    AnyElement, App, Div, ElementId, Hsla, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::theme::{Status, Theme};
use muxus_ui::widgets::{CircularProgress, IconButton, Tooltip};

use crate::features::environments::logos::{environment_logo, row_mark_size};
use crate::features::environments::model::EnvironmentKind;
use crate::features::tmux::names::server_name;
use crate::features::tmux::records::{kept_servers_label, record_has_server};
use crate::hosts::sidebar_sessions::{KeptLinkReason, KeptLinkState, KeptListing, read_ago};

/// How often "read 5 min ago" is written again while it shows (`AGO_TICK_MS`).
pub const AGO_TICK_MS: u64 = 30_000;

/// The gap a row keeps between its parts (`ROW_GAP`).
const ROW_GAP: f32 = 6.;
/// The space between two of a note's words (`WORD_SPACE`).
const WORD_SPACE: f32 = 3.;
/// The height the quiet text of a row is held to (`DETAIL_LINE`).
const DETAIL_LINE: f32 = 18.;

/// Whether what is listed of a host's kept sessions is what was last seen, not what is
/// there now (`rexListingStale`).
pub fn listing_stale(kept: Option<&KeptListing>) -> bool {
    kept.is_some_and(|kept| {
        !matches!(
            kept.link.state,
            KeptLinkState::Live | KeptLinkState::Connecting
        )
    })
}

fn unreachable(kept: &KeptListing) -> bool {
    kept.link.state == KeptLinkState::Offline
        && kept.link.reason == Some(KeptLinkReason::Unreachable)
}

/// What a try or the server said, where it said something.
fn problem(kept: &KeptListing) -> Option<&str> {
    kept.link.problem.as_deref().filter(|said| !said.is_empty())
}

/// Whether a host's Rex server is there and known not to run: something its mark offers to
/// start (`rexStopped`).
fn rex_stopped(kept: &KeptListing) -> bool {
    record_has_server(Some(&kept.record), SessionServer::Rex) && !kept.record.running
}

/// Whether the mark of a host's kept sessions is spelled out in words, which take the room
/// of a row (`rexHostMarkSpeaks`).
pub fn host_mark_speaks(kept: &KeptListing) -> bool {
    match kept.link.state {
        KeptLinkState::Connecting => false,
        KeptLinkState::Live => problem(kept).is_none() && rex_stopped(kept),
        KeptLinkState::Offline => kept.link.reason.is_some(),
    }
}

/// What a click on a host's mark asks of what keeps its sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostMarkAsk {
    /// `cancelRexConnect`.
    StopConnecting,
    /// `rexAct` with `start-server`.
    StartServer,
    /// `connectRexHost`: sign in, try again, or read.
    Connect,
}

/// The mark beside a host whose sessions are listed (`RexHostMark`). `label` names what
/// a click does, as the client names it for assistive technology.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostMark {
    /// A ring that turns while Muxus connects; a click stops that.
    Connecting { label: String },
    /// The sessions are read, and the server said that something is wrong.
    Problem(String),
    /// A word on the row that is also the way out of the state it names (`MarkLink`).
    Words {
        words: &'static str,
        label: String,
        tooltip: String,
        /// In the colour of a warning.
        warning: bool,
        /// It ends a sentence the row began in a note: a space after that, not the row's gap.
        joined: bool,
        ask: HostMarkAsk,
    },
    /// Merely not connected, which is how every host starts before Muxus has looked at it:
    /// a small mark.
    NotConnected { label: String, tooltip: String },
}

impl HostMark {
    /// What a click on it asks; a problem is only said.
    pub fn ask(&self) -> Option<HostMarkAsk> {
        match self {
            HostMark::Connecting { .. } => Some(HostMarkAsk::StopConnecting),
            HostMark::Problem(_) => None,
            HostMark::Words { ask, .. } => Some(*ask),
            HostMark::NotConnected { .. } => Some(HostMarkAsk::Connect),
        }
    }

    /// What it says on hover.
    pub fn tooltip(&self) -> &str {
        match self {
            HostMark::Connecting { .. } => "Connecting… Click to stop.",
            HostMark::Problem(said) => said,
            HostMark::Words { tooltip, .. } | HostMark::NotConnected { tooltip, .. } => tooltip,
        }
    }
}

/// Beside a host whose Rex or tmux sessions are listed: nothing while they are read as they
/// are, and otherwise why they are not, with one click to do something about it. A login
/// that needs the person and a host that cannot be reached say so in words; a host that is
/// merely not connected keeps to a small mark. `terse`: the row says the rest in its notes,
/// which a narrow row can do without. `now` in milliseconds since the epoch.
pub fn host_mark(kept: &KeptListing, terse: bool, now: i64) -> Option<HostMark> {
    let host = &kept.host.label;
    match kept.link.state {
        KeptLinkState::Connecting => {
            return Some(HostMark::Connecting {
                label: format!("Stop connecting to {host}"),
            });
        }
        KeptLinkState::Live => {
            if let Some(said) = problem(kept) {
                return Some(HostMark::Problem(said.to_owned()));
            }
            return rex_stopped(kept).then(|| HostMark::Words {
                words: "Start Rex",
                label: format!("Start the Rex server on {host}"),
                tooltip: "The Rex server is not running. Start it, as rex server start would."
                    .into(),
                warning: false,
                joined: false,
                ask: HostMarkAsk::StartServer,
            });
        }
        KeptLinkState::Offline => {}
    }
    let servers = kept_servers_label(Some(&kept.record));
    let read = format!(
        "Its {servers} sessions are shown as read {}.",
        read_ago(kept.record.seen_at, now)
    );
    Some(match kept.link.reason {
        Some(KeptLinkReason::Login) => HostMark::Words {
            words: "Sign in",
            label: format!("Sign in to {host}"),
            tooltip: format!(
                "Its login needs you, so Muxus does not connect in the background. {read}"
            ),
            warning: false,
            joined: false,
            ask: HostMarkAsk::Connect,
        },
        Some(KeptLinkReason::Unreachable) => {
            let said = problem(kept)
                .map(|said| said.trim_end_matches(|c: char| c == '.' || c.is_whitespace()))
                .filter(|said| !said.is_empty())
                .map(|said| format!(": {said}"))
                .unwrap_or_default();
            HostMark::Words {
                words: if terse {
                    "retry"
                } else {
                    "Unreachable · retry"
                },
                label: format!("Try {host} again"),
                tooltip: format!("{host} cannot be reached{said}. {read} Click to try again."),
                warning: true,
                joined: terse,
                ask: HostMarkAsk::Connect,
            }
        }
        None => HostMark::NotConnected {
            label: format!("Read the {servers} sessions on {host}"),
            tooltip: format!("Not connected. {read} Click to refresh."),
        },
    })
}

/// One of the notes a row says in the room its name leaves (`RowEndNote`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostNote {
    pub text: String,
    /// The dot that leads from the note to the mark behind it, which a hovered row hides:
    /// its buttons are in between then (`row-note-joint`).
    pub joint: bool,
    pub warning: bool,
}

/// What a row says of its host's servers ahead of a terse mark: that the host cannot be
/// reached, and how old the sessions listed beneath it are (`RexHostNotes`). In the order
/// they are read from the row's end towards its name: a narrow row drops the age first and
/// then the rest, and keeps the mark.
pub fn host_notes(kept: &KeptListing, now: i64) -> Vec<HostNote> {
    let mut notes = Vec::new();
    if unreachable(kept) {
        notes.push(HostNote {
            text: "Unreachable".into(),
            joint: true,
            warning: true,
        });
    }
    if listing_stale(Some(kept)) {
        notes.push(HostNote {
            text: format!("read {}", read_ago(kept.record.seen_at, now)),
            joint: false,
            warning: false,
        });
    }
    notes
}

/// `rowNoteTextSx`: the quiet text of a row, on one line; cut short where it is given less.
fn note_text(text: impl Into<SharedString>, color: Hsla) -> Label {
    label(text)
        .size(11.5)
        .tracking(-0.1)
        .line_height(DETAIL_LINE)
        .color(color)
}

/// `RowEndNotes` with a host's notes: at the end of the room a name leaves, each shown
/// whole or not at all. They are laid from the row's end, so the first is the last to go:
/// one that does not fit wraps onto a second line, which the box does not show, and takes
/// those after it along. `group` is the row's, whose hover hides the dot of a note.
pub fn host_notes_element(notes: &[HostNote], group: &SharedString, theme: &Theme) -> Div {
    let p = theme.palette;
    let mut row = div()
        .flex()
        .flex_row_reverse()
        .flex_wrap()
        .flex_grow(1.)
        .flex_shrink(1000.)
        .flex_basis(px(0.))
        .min_w_0()
        .h(px(DETAIL_LINE))
        .overflow_hidden()
        // Holds the first line, so that even the first note has a second one to go to.
        .child(div().flex_none().w(px(0.)).h(px(DETAIL_LINE)));
    for note in notes {
        let color = if note.warning {
            theme.status_text_color(Status::Warning)
        } else {
            p.text.secondary
        };
        let mut said = div()
            .flex()
            .flex_none()
            .h(px(DETAIL_LINE))
            // Apart from the note before it; ahead of the first it is room the name is owed
            // anyway.
            .ml(px(ROW_GAP))
            .child(note_text(note.text.clone(), color).no_truncate());
        if note.joint {
            said = said.child(
                div()
                    .flex_none()
                    .group_hover(group.clone(), |style| style.invisible())
                    .child(note_text(" ·", color).no_truncate()),
            );
        }
        row = row.child(said);
    }
    row
}

/// A word on a row that is also the way out of the state it names (`MarkLink`).
pub struct MarkLink {
    pub words: SharedString,
    pub tooltip: SharedString,
    /// In the colour of a warning.
    pub warning: bool,
    /// It ends a sentence the row began in a note: a space after that, not the row's gap.
    pub joined: bool,
    /// The room to leave after it, in a row whose last button reaches past the row's padding.
    pub end_inset: f32,
    /// It gives way where the row is too narrow for all of it, and is cut short.
    pub shrinks: bool,
}

/// `MarkLink`, drawn: the row's quiet type in the colour of a link, underlined while the
/// pointer is on it. `name` tells the links of a list apart.
pub fn mark_link(
    name: &str,
    link: MarkLink,
    theme: &Theme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let color = if link.warning {
        theme.status_text_color(Status::Warning)
    } else {
        theme.palette.primary.main
    };
    let group: SharedString = format!("kept-host-mark-{name}").into();
    let mut words = note_text(link.words, color);
    if !link.shrinks {
        words = words.no_truncate();
    }
    let named = group.to_string();
    let mut element = div()
        .id(ElementId::Name(group.clone()))
        .debug_selector(move || named)
        .group(group.clone())
        .relative()
        .flex()
        .h(px(DETAIL_LINE))
        .ml(px(if link.joined {
            WORD_SPACE - ROW_GAP
        } else {
            0.
        }))
        .mr(px(link.end_inset))
        .cursor_pointer();
    element = if link.shrinks {
        element.flex_shrink(1.).min_w_0().overflow_hidden()
    } else {
        element.flex_none()
    };
    element
        .child(words)
        // `textDecoration: underline` while hovered.
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(3.))
                .h(px(1.))
                .bg(color)
                .invisible()
                .group_hover(group, |style| style.visible()),
        )
        .tooltip(Tooltip::text(link.tooltip))
        // The row beneath neither takes the press nor opens for the click.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
}

/// `RexHostMark`, drawn: see [`host_mark`]. `name` tells the marks of a list apart;
/// `end_inset` is the room to leave after a mark that is spelled out, in a row whose last
/// button reaches past the row's padding. `on_ask` is given what a click asks.
pub fn host_mark_element(
    name: &str,
    mark: &HostMark,
    end_inset: f32,
    theme: &Theme,
    on_ask: impl Fn(HostMarkAsk, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let p = theme.palette;
    let named = format!("kept-host-mark-{name}");
    let id = ElementId::Name(named.clone().into());
    let tooltip = mark.tooltip().to_owned();
    let Some(ask) = mark.ask() else {
        // What the server said is wrong: said on hover, with nothing to click.
        return div()
            .id(id)
            .debug_selector(move || named)
            .flex()
            .flex_none()
            .child(icon(
                "ErrorOutlineOutlined",
                14.,
                theme.status_text_color(Status::Warning),
            ))
            .tooltip(Tooltip::text(tooltip))
            .into_any_element();
    };
    match mark {
        HostMark::Words {
            words,
            warning,
            joined,
            ..
        } => mark_link(
            name,
            MarkLink {
                words: (*words).into(),
                tooltip: tooltip.into(),
                warning: *warning,
                joined: *joined,
                end_inset,
                shrinks: false,
            },
            theme,
            move |window, cx| on_ask(ask, window, cx),
        )
        .into_any_element(),
        HostMark::NotConnected { .. } => div()
            .debug_selector(move || named)
            .flex()
            .flex_none()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                IconButton::new(id, "LinkOffOutlined")
                    .icon_size(14.)
                    .padding(1.)
                    .ink(p.text.disabled)
                    .skip_tab()
                    .tooltip(tooltip)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_ask(ask, window, cx);
                    }),
            )
            .into_any_element(),
        // A ring that turns while Muxus connects; a problem was said above.
        HostMark::Connecting { .. } | HostMark::Problem(_) => div()
            .id(id.clone())
            .debug_selector(move || named)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .p(px(2.))
            .rounded_full()
            .cursor_pointer()
            .hover(move |style| style.bg(p.action.hover))
            .child(CircularProgress::new(id, 11., p.text.secondary).thickness(5.))
            .tooltip(Tooltip::text(tooltip))
            // The row beneath neither takes the press nor opens for the click.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_ask(ask, window, cx);
            })
            .into_any_element(),
    }
}

/// The mark that says a row is a session Rex or tmux keeps: it goes on running when its tab
/// closes (`RexMark`). The server's tile, then its name.
pub fn session_mark(
    name: &str,
    server: SessionServer,
    theme: &Theme,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let kind = match server {
        SessionServer::Rex => EnvironmentKind::Rex,
        SessionServer::Tmux => EnvironmentKind::Tmux,
    };
    let said = server_name(server);
    div()
        .id(ElementId::Name(format!("kept-session-mark-{name}").into()))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .child(environment_logo(kind, row_mark_size(kind), window, cx))
        .child(
            label(said)
                .size(11.)
                .line_height(16.5)
                .color(theme.palette.text.secondary)
                .no_truncate(),
        )
        .tooltip(Tooltip::text(format!(
            "{said} session: it keeps running when its tab closes"
        )))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosts::sidebar_sessions::fixtures::{build, listing, listing_with, session};
    use crate::hosts::sidebar_sessions::{KeptLink, KeptListing};

    /// Five minutes after the fixtures' reading.
    const NOW: i64 = 1_000 + 5 * 60_000;

    fn offline(reason: Option<KeptLinkReason>, problem: Option<&str>) -> KeptListing {
        listing_with(
            &build(),
            &[session("main")],
            KeptLink {
                state: KeptLinkState::Offline,
                reason,
                problem: problem.map(Into::into),
            },
        )
    }

    fn words(mark: &Option<HostMark>) -> Option<&'static str> {
        match mark {
            Some(HostMark::Words { words, .. }) => Some(words),
            _ => None,
        }
    }

    // The TypeScript build has no tests of `RexHostMark.tsx`; these follow its branches.

    #[test]
    fn says_nothing_while_the_sessions_are_read_as_they_are() {
        let live = listing(&build(), &[session("main")]);
        assert_eq!(host_mark(&live, false, NOW), None);
        assert!(!listing_stale(Some(&live)));
        assert!(!host_mark_speaks(&live));
        assert!(host_notes(&live, NOW).is_empty());
        assert!(!listing_stale(None));
    }

    #[test]
    fn a_ring_stops_the_connecting() {
        let connecting = listing_with(
            &build(),
            &[session("main")],
            KeptLink::of(KeptLinkState::Connecting),
        );
        let mark = host_mark(&connecting, false, NOW).expect("a mark");
        assert_eq!(
            mark,
            HostMark::Connecting {
                label: "Stop connecting to build-01".into()
            }
        );
        assert_eq!(mark.tooltip(), "Connecting… Click to stop.");
        assert_eq!(mark.ask(), Some(HostMarkAsk::StopConnecting));
        // What is listed while connecting is not called old.
        assert!(!listing_stale(Some(&connecting)));
        assert!(!host_mark_speaks(&connecting));
    }

    #[test]
    fn a_server_that_reports_a_problem_says_it_and_offers_nothing() {
        let mut said = listing(&build(), &[session("main")]);
        said.link.problem = Some("The server is older than this Muxus.".into());
        // A stopped server is not offered beside a problem.
        said.record.running = false;
        let mark = host_mark(&said, false, NOW).expect("a mark");
        assert_eq!(
            mark,
            HostMark::Problem("The server is older than this Muxus.".into())
        );
        assert_eq!(mark.ask(), None);
        assert!(!host_mark_speaks(&said));
    }

    #[test]
    fn a_rex_server_that_does_not_run_is_offered_to_start() {
        let mut stopped = listing(&build(), &[]);
        stopped.record.running = false;
        let mark = host_mark(&stopped, false, NOW).expect("a mark");
        assert_eq!(words(&Some(mark.clone())), Some("Start Rex"));
        assert_eq!(
            mark.tooltip(),
            "The Rex server is not running. Start it, as rex server start would."
        );
        assert_eq!(mark.ask(), Some(HostMarkAsk::StartServer));
        assert!(host_mark_speaks(&stopped));
        // Where only tmux was found there is no Rex server to start.
        stopped.record.servers = Some(vec![SessionServer::Tmux]);
        assert_eq!(host_mark(&stopped, false, NOW), None);
        assert!(!host_mark_speaks(&stopped));
    }

    #[test]
    fn a_login_that_needs_the_person_says_sign_in() {
        let login = offline(Some(KeptLinkReason::Login), None);
        let mark = host_mark(&login, true, NOW).expect("a mark");
        assert_eq!(
            mark,
            HostMark::Words {
                words: "Sign in",
                label: "Sign in to build-01".into(),
                tooltip: "Its login needs you, so Muxus does not connect in the background. \
                          Its Rex sessions are shown as read 5 min ago."
                    .into(),
                warning: false,
                joined: false,
                ask: HostMarkAsk::Connect,
            }
        );
        assert!(host_mark_speaks(&login));
        assert_eq!(
            host_notes(&login, NOW),
            [HostNote {
                text: "read 5 min ago".into(),
                joint: false,
                warning: false
            }]
        );
    }

    #[test]
    fn a_host_out_of_reach_says_so_and_offers_another_try() {
        let away = offline(
            Some(KeptLinkReason::Unreachable),
            Some("connect ETIMEDOUT 10.0.0.7:22. \n"),
        );
        let mark = host_mark(&away, false, NOW).expect("a mark");
        assert_eq!(words(&Some(mark.clone())), Some("Unreachable · retry"));
        assert_eq!(
            mark.tooltip(),
            "build-01 cannot be reached: connect ETIMEDOUT 10.0.0.7:22. \
             Its Rex sessions are shown as read 5 min ago. Click to try again."
        );
        assert!(matches!(
            mark,
            HostMark::Words {
                warning: true,
                joined: false,
                ..
            }
        ));
        // Beside the notes of its row it ends their sentence.
        let terse = host_mark(&away, true, NOW);
        assert_eq!(words(&terse), Some("retry"));
        assert!(matches!(terse, Some(HostMark::Words { joined: true, .. })));
        assert_eq!(
            host_notes(&away, NOW),
            [
                HostNote {
                    text: "Unreachable".into(),
                    joint: true,
                    warning: true
                },
                HostNote {
                    text: "read 5 min ago".into(),
                    joint: false,
                    warning: false
                },
            ]
        );
        // Nothing was said of why: the sentence ends after the host.
        let silent = offline(Some(KeptLinkReason::Unreachable), None);
        assert_eq!(
            host_mark(&silent, false, NOW).expect("a mark").tooltip(),
            "build-01 cannot be reached. Its Rex sessions are shown as read 5 min ago. \
             Click to try again."
        );
    }

    #[test]
    fn a_host_that_is_merely_not_connected_keeps_to_a_small_mark() {
        let mut idle = offline(None, None);
        idle.record.servers = Some(vec![SessionServer::Rex, SessionServer::Tmux]);
        idle.record.sessions[0]["server"] = "tmux".into();
        let mark = host_mark(&idle, true, NOW).expect("a mark");
        assert_eq!(
            mark,
            HostMark::NotConnected {
                label: "Read the Rex and tmux sessions on build-01".into(),
                tooltip: "Not connected. Its Rex and tmux sessions are shown as read 5 min ago. \
                          Click to refresh."
                    .into(),
            }
        );
        assert_eq!(mark.ask(), Some(HostMarkAsk::Connect));
        assert!(listing_stale(Some(&idle)));
        assert!(!host_mark_speaks(&idle));
    }
}
