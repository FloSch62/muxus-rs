//! `tests/unit/client/rex-open.test.ts`. The dialog, the forward and the browser are the
//! window's: a case answers the question, says what became of a forward, and looks at the
//! link that is left to open.

use std::time::Instant;

use muxus_core::protocol::TerminalClientMessage;
use muxus_store::prefs::state::RexOpenLinks;
use url::Url;

use crate::features::rex::RexPrefs;
use crate::features::rex::open::{
    LinkForward, LinkForwarding, RexOpenContext, RexOpenDecision, RexOpenGate, RexOpenQuestion,
    RexOpenResult, rex_link_host_ports, rex_openable_link,
};

/// A tab of its own for every case: what one tab was asked lately counts against it.
fn local() -> RexOpenContext {
    RexOpenContext {
        tab_id: "tab-1".into(),
        title: "work".into(),
        remote: false,
        conn_id: None,
    }
}

fn remote() -> RexOpenContext {
    RexOpenContext {
        tab_id: "tab-2".into(),
        title: "work · build-01".into(),
        remote: true,
        conn_id: Some("conn-1".into()),
    }
}

fn refused(message: &str) -> RexOpenDecision {
    RexOpenDecision::Refuse(message.into())
}

fn question(decision: RexOpenDecision) -> RexOpenQuestion {
    match decision {
        RexOpenDecision::Ask(question) => question,
        other => panic!("expected a question, not {other:?}"),
    }
}

fn opening(decision: RexOpenDecision) -> LinkForwarding {
    match decision {
        RexOpenDecision::Open(forwarding) => forwarding,
        other => panic!("expected the link to open, not {other:?}"),
    }
}

/// A gate, and a request of a tab under a setting.
fn decide(
    gate: &mut RexOpenGate,
    url: &str,
    context: &RexOpenContext,
    mode: RexOpenLinks,
) -> RexOpenDecision {
    gate.decide(url, context, mode, Instant::now())
}

/// Open a link of the far tab right away, with each of its ports answering on `answers` here.
fn forwarded(url: &str, answers: &[u16]) -> (Vec<LinkForward>, String) {
    let mut gate = RexOpenGate::default();
    let mut forwarding = opening(decide(&mut gate, url, &remote(), RexOpenLinks::Open));
    let mut asked = Vec::new();
    for local_port in answers {
        asked.push(forwarding.next().expect("a port to forward"));
        assert_eq!(forwarding.forwarded(Ok(*local_port)), Ok(None));
    }
    assert_eq!(forwarding.next(), None);
    (asked, forwarding.link().to_string())
}

// a link a program asks for

#[test]
fn is_one_a_browser_opens_or_is_refused_with_the_reason() {
    assert!(rex_openable_link("https://example.test/a?b=c#d").is_ok());
    assert!(rex_openable_link("http://localhost:3000/").is_ok());
    assert_eq!(
        rex_openable_link("file:///etc/passwd"),
        Err("Muxus opens web links, not files of the host.".into())
    );
    assert_eq!(
        rex_openable_link("javascript:alert(1)"),
        Err("Muxus opens http and https links only, not javascript://".into())
    );
    assert!(
        rex_openable_link("vscode://file/etc/hosts")
            .unwrap_err()
            .contains("vscode:")
    );
    assert_eq!(
        rex_openable_link("not a link"),
        Err("Muxus could not read the link.".into())
    );
    assert_eq!(
        rex_openable_link("https://admin:secret@example.test/"),
        Err("Muxus does not open links that carry a user name.".into())
    );
}

#[test]
fn names_the_ports_of_the_host_it_needs_its_own_and_where_a_sign_in_comes_back_to() {
    let ports = |url: &str| rex_link_host_ports(&Url::parse(url).unwrap());
    assert_eq!(ports("https://example.test/"), [0u16; 0]);
    assert_eq!(ports("http://localhost:3000/app"), [3000]);
    assert_eq!(ports("http://127.0.0.1/"), [80]);
    assert_eq!(ports("https://[::1]/"), [443]);
    assert_eq!(ports("http://0.0.0.0:8001"), [8001]);
    assert_eq!(
        ports(
            "https://auth.example.test/authorize?client_id=x&redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback&state=1"
        ),
        [8976]
    );
    assert_eq!(
        ports("http://localhost:5173/?next=http://127.0.0.1:9000/done"),
        [5173, 9000]
    );
    // A page somewhere else, and text that is no link, need nothing here.
    assert_eq!(
        ports(
            "https://auth.example.test/authorize?redirect_uri=https%3A%2F%2Fapp.example.test%2Fcb&q=localhost:1"
        ),
        [0u16; 0]
    );
}

// opening it

#[test]
fn asks_first_by_default_without_keeping_the_program_waiting_for_the_person() {
    let mut gate = RexOpenGate::default();
    let link = "https://example.test/device?code=ABCD";
    // Asking is what the preferences start with.
    let decision = decide(
        &mut gate,
        link,
        &local(),
        RexPrefs::default().rex_open_links,
    );
    // The server gives up on a program's request after seconds: it hears that the link is with the person.
    assert_eq!(decision.told_at_once(), Some(RexOpenResult::Ok));
    let question = question(decision);
    assert_eq!(question.title, "Open this link?");
    assert_eq!(question.confirm_label, "Open");
    assert_eq!(
        question.text(),
        "A program in work asks to open a page on example.test in your browser."
    );
    assert_eq!(question.link, link);
    let forwarding = gate.answered("tab-1", true).expect("the link to open");
    assert_eq!(forwarding.next(), None);
    assert_eq!(forwarding.link().as_str(), link);
    // The answer as the session takes it.
    assert_eq!(
        RexOpenResult::Ok.message("7"),
        TerminalClientMessage::RexOpenResult {
            id: "7".into(),
            ok: true,
            message: None
        }
    );
}

#[test]
fn opens_nothing_when_the_person_declines() {
    let mut gate = RexOpenGate::default();
    question(decide(
        &mut gate,
        "https://example.test/",
        &local(),
        RexOpenLinks::Ask,
    ));
    assert_eq!(gate.answered("tab-1", false), None);
    assert_eq!(gate.answered("tab-1", true), None);
}

#[test]
fn asks_about_one_link_of_a_tab_at_a_time() {
    let mut gate = RexOpenGate::default();
    let context = local();
    question(decide(
        &mut gate,
        "https://example.test/1",
        &context,
        RexOpenLinks::Ask,
    ));
    let second = decide(
        &mut gate,
        "https://example.test/2",
        &context,
        RexOpenLinks::Ask,
    );
    assert_eq!(
        second,
        refused("Muxus is still asking about the link before this one.")
    );
    assert_eq!(
        second.told_at_once(),
        Some(RexOpenResult::Refused(
            "Muxus is still asking about the link before this one.".into()
        ))
    );
    assert!(gate.is_asking("tab-1"));
    // Another tab has a question of its own.
    question(decide(
        &mut gate,
        "https://example.test/2",
        &remote(),
        RexOpenLinks::Ask,
    ));
    gate.answered("tab-1", false);
    // The question is over: the next link is asked about again.
    let next = question(decide(
        &mut gate,
        "https://example.test/3",
        &context,
        RexOpenLinks::Ask,
    ));
    assert_eq!(next.link, "https://example.test/3");
    gate.answered("tab-1", false);
    assert!(!gate.is_asking("tab-1"));
}

#[test]
fn stops_asking_once_the_box_is_ticked() {
    let mut gate = RexOpenGate::default();
    let asked = question(decide(
        &mut gate,
        "https://example.test/",
        &local(),
        RexOpenLinks::Ask,
    ));
    assert_eq!(
        asked.checkbox_label,
        "Open links from Rex terminals without asking"
    );
    // Ticked, the setting is this from then on.
    let mode = RexOpenQuestion::TICKED;
    assert_eq!(mode, RexOpenLinks::Open);
    assert!(gate.answered("tab-1", true).is_some());

    let decision = decide(&mut gate, "https://example.test/next", &local(), mode);
    // The program hears once the link has opened.
    assert_eq!(decision.told_at_once(), None);
    let forwarding = opening(decision);
    assert_eq!(forwarding.next(), None);
    assert_eq!(forwarding.link().as_str(), "https://example.test/next");
    assert!(!gate.is_asking("tab-1"));
}

#[test]
fn tells_the_program_when_links_are_turned_off_or_the_link_is_none_a_browser_opens() {
    let mut gate = RexOpenGate::default();
    let answers = [
        decide(
            &mut gate,
            "https://example.test/",
            &local(),
            RexOpenLinks::Never,
        ),
        decide(
            &mut gate,
            "file:///home/alice/report.html",
            &local(),
            RexOpenLinks::Open,
        ),
    ];
    assert_eq!(
        answers,
        [
            refused("Opening links for programs is turned off in the Muxus settings."),
            refused("Muxus opens web links, not files of the host."),
        ]
    );
    assert_eq!(
        answers[0].told_at_once().map(|result| result.message("9")),
        Some(TerminalClientMessage::RexOpenResult {
            id: "9".into(),
            ok: false,
            message: Some("Opening links for programs is turned off in the Muxus settings.".into()),
        })
    );
    assert!(!gate.is_asking("tab-1"));
}

#[test]
fn does_not_let_a_program_open_one_page_after_another_without_end() {
    let mut gate = RexOpenGate::default();
    let context = local();
    let now = Instant::now();
    let decisions: Vec<RexOpenDecision> = (0..7)
        .map(|index| {
            let url = format!("https://example.test/{index}");
            gate.decide(&url, &context, RexOpenLinks::Open, now)
        })
        .collect();
    let opened = decisions
        .iter()
        .filter(|decision| matches!(decision, RexOpenDecision::Open(_)))
        .count();
    assert_eq!(opened, 5);
    assert_eq!(
        decisions[5..],
        [
            refused(
                "Muxus opened several links for this terminal just now. Try again in a moment."
            ),
            refused(
                "Muxus opened several links for this terminal just now. Try again in a moment."
            ),
        ]
    );
    // Another tab is not held back by it, and neither is this one a while later.
    opening(gate.decide("https://example.test/", &remote(), RexOpenLinks::Open, now));
    let later = now + std::time::Duration::from_millis(10_000);
    opening(gate.decide(
        "https://example.test/7",
        &context,
        RexOpenLinks::Open,
        later,
    ));
}

// a link to the far host itself

#[test]
fn opens_as_it_is_on_this_computer() {
    let mut gate = RexOpenGate::default();
    let forwarding = opening(decide(
        &mut gate,
        "http://localhost:3000/app",
        &local(),
        RexOpenLinks::Open,
    ));
    assert_eq!(forwarding.next(), None);
    assert_eq!(forwarding.link().as_str(), "http://localhost:3000/app");
}

#[test]
fn has_its_port_forwarded_first_and_opens_where_the_forward_answers() {
    let forward = |target: &'static str, port: u16| LinkForward { target, port };
    assert_eq!(
        forwarded("http://localhost:3000/app?x=1", &[3000]),
        (
            vec![forward("localhost", 3000)],
            "http://localhost:3000/app?x=1".to_owned()
        )
    );

    // The number was taken here: the link goes to the one the forward got.
    assert_eq!(
        forwarded("http://[::1]:8080/", &[41234]),
        (
            vec![forward("::1", 8080)],
            "http://127.0.0.1:41234/".to_owned()
        )
    );

    // A server that listens on every address prints 0.0.0.0: the host itself as well.
    assert_eq!(
        forwarded("http://0.0.0.0:8001/docs/", &[8001]),
        (
            vec![forward("127.0.0.1", 8001)],
            "http://127.0.0.1:8001/docs/".to_owned()
        )
    );
}

#[test]
fn forwards_the_port_a_sign_in_comes_back_to_and_leaves_the_link_as_it_is() {
    let link =
        "https://auth.example.test/authorize?redirect_uri=http%3A%2F%2Flocalhost%3A8976%2Fcallback";
    assert_eq!(
        forwarded(link, &[8976]),
        (
            vec![LinkForward {
                target: "localhost",
                port: 8976
            }],
            link.to_owned()
        )
    );

    // The number is taken here: the page opens, and the person is told why coming back may fail.
    let mut gate = RexOpenGate::default();
    let mut forwarding = opening(decide(&mut gate, link, &remote(), RexOpenLinks::Open));
    let notice = forwarding.forwarded(Ok(40001)).unwrap().expect("a warning");
    assert_eq!(notice.message, "Port 8976 is taken on this computer.");
    assert_eq!(
        notice.details,
        "The page may not find its way back to the program: the host's port 8976 answers on 40001 here."
    );
    assert_eq!(forwarding.link().as_str(), link);

    // It could not be forwarded at all: the page opens as well, and that is said.
    let mut forwarding = opening(decide(&mut gate, link, &remote(), RexOpenLinks::Open));
    let notice = forwarding
        .forwarded(Err("the tab is not connected".into()))
        .unwrap()
        .expect("a warning");
    assert_eq!(
        notice.message,
        "Port 8976 of the host could not be forwarded."
    );
    assert_eq!(notice.details, "the tab is not connected");
    assert_eq!(forwarding.link().as_str(), link);
}

#[test]
fn is_not_opened_when_its_port_cannot_be_forwarded_and_the_program_hears_why() {
    let mut gate = RexOpenGate::default();
    let mut forwarding = opening(decide(
        &mut gate,
        "http://localhost:3000/",
        &remote(),
        RexOpenLinks::Open,
    ));
    let failed = forwarding
        .forwarded(Err(
            "Opening ports is not available with system OpenSSH.".into()
        ))
        .unwrap_err();
    assert_eq!(
        failed,
        "Muxus could not forward port 3000 of the host: Opening ports is not available with system OpenSSH."
    );
    // Nothing is left to forward for a link that does not open.
    assert_eq!(forwarding.next(), None);
    assert_eq!(
        RexOpenResult::Refused(failed.clone()).message("3"),
        TerminalClientMessage::RexOpenResult {
            id: "3".into(),
            ok: false,
            message: Some(failed)
        }
    );
}

#[test]
fn says_in_the_question_which_port_is_forwarded() {
    let mut gate = RexOpenGate::default();
    let asked = question(decide(
        &mut gate,
        "http://localhost:3000/",
        &remote(),
        RexOpenLinks::Ask,
    ));
    assert_eq!(
        asked.text(),
        "A program in work · build-01 asks to open a page on localhost:3000 in your browser. Port 3000 of the host is forwarded to this computer for it."
    );
    // Nothing is forwarded before the person agreed.
    let mut forwarding = gate.answered("tab-2", true).expect("the link to open");
    assert_eq!(
        forwarding.next(),
        Some(LinkForward {
            target: "localhost",
            port: 3000
        })
    );
    assert_eq!(forwarding.forwarded(Ok(3000)), Ok(None));
    assert_eq!(forwarding.next(), None);
    assert_eq!(forwarding.link().as_str(), "http://localhost:3000/");

    // Two ports are named together.
    let both = question(decide(
        &mut gate,
        "http://localhost:5173/?next=http://127.0.0.1:9000/done",
        &remote(),
        RexOpenLinks::Ask,
    ));
    assert!(
        both.after_host
            .ends_with(" Ports 5173 and 9000 of the host are forwarded to this computer for it.")
    );
}
