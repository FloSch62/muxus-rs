//! The view of a page's tab, against a page process that only records what it is asked.

use std::cell::RefCell;

use gpui::{TestAppContext, VisualTestContext, point, size};

use super::*;

const URL: &str = "https://grafana.lab.example/dashboards";

#[derive(Default)]
struct Asked {
    commands: RefCell<Vec<PageCommand>>,
    held: RefCell<Vec<bool>>,
    events: RefCell<Vec<String>>,
}

impl Asked {
    fn commands(&self) -> Vec<PageCommand> {
        self.commands.borrow().clone()
    }

    fn events(&self) -> Vec<String> {
        self.events.borrow().clone()
    }

    fn last(&self) -> PageCommand {
        self.commands.borrow().last().cloned().expect("a command")
    }
}

fn page() -> WebProfile {
    WebProfile {
        profile_id: Some("page-1".into()),
        url: URL.into(),
        ssh_gateway: None,
        ssh_gateway_fallbacks: None,
        direct_first: None,
        open_in_browser: None,
    }
}

fn session() -> WebPageSession {
    WebPageSession {
        partition: "persist:muxus-web-page-1".into(),
        proxy: None,
        forward_id: None,
        gateway: None,
    }
}

fn named(event: &WebPageViewEvent) -> String {
    match event {
        WebPageViewEvent::Route { fresh } => format!("route fresh={fresh}"),
        WebPageViewEvent::Status { status, failure } => match failure {
            Some(failure) => format!("{status:?}: {failure}"),
            None => format!("{status:?}"),
        },
        WebPageViewEvent::OpenInBrowser { url, .. } => format!("browser {url}"),
        WebPageViewEvent::Keyboard { held } => format!("keyboard held={held}"),
        WebPageViewEvent::Ready => "ready".into(),
    }
}

/// A view in a window of its own. `parent` is the window a page can be put inside.
fn open_view(
    parent: Option<u64>,
    connect_on_mount: bool,
    cx: &mut TestAppContext,
) -> (Entity<WebPageView>, Rc<Asked>, &mut VisualTestContext) {
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let asked = Rc::new(Asked::default());
    let (sent, held) = (asked.clone(), asked.clone());
    let options = WebPageViewOptions {
        id: 1,
        profile: page(),
        current: page(),
        title: "Grafana".into(),
        connect_on_mount,
        desktop: true,
        parent,
        link: PageLink {
            send: Rc::new(move |command, _| {
                sent.commands.borrow_mut().push(command);
                true
            }),
            hold: Rc::new(move |hold, _| held.held.borrow_mut().push(hold)),
        },
    };
    let (view, cx) = cx.add_window_view(|window, cx| WebPageView::new(options, window, cx));
    let told = asked.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event: &WebPageViewEvent, _| {
            told.events.borrow_mut().push(named(event));
        })
        .detach();
    });
    (view, asked, cx)
}

/// The page is up: it has its route, its view is there and has told where it is.
fn up(view: &Entity<WebPageView>, embedded: bool, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.routed(&session(), window, cx);
            view.opened(embedded, cx);
            view.told(URL, false, true, false, window, cx);
        });
    });
    cx.run_until_parked();
}

/// Draw the tab again and put its page where it was drawn.
fn placed(
    view: &Entity<WebPageView>,
    layers: &[Bounds<Pixels>],
    dragging: bool,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.place(layers, dragging, window, cx));
    });
}

#[gpui::test]
fn a_tab_that_was_just_opened_looks_for_its_route(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    view.update(cx, |view, cx| view.start(cx));
    cx.run_until_parked();
    assert_eq!(asked.events(), ["Connecting", "route fresh=false"]);
    assert_eq!(
        view.read_with(cx, |view, _| view.state().phase_name()),
        "routing"
    );
    assert!(asked.commands().is_empty());
}

#[gpui::test]
fn a_tab_that_was_restored_waits_to_be_asked(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), false, cx);
    view.update(cx, |view, cx| view.start(cx));
    cx.run_until_parked();
    assert!(asked.events().is_empty());
    assert_eq!(
        view.read_with(cx, |view, _| view.state().phase_name()),
        "idle"
    );

    // "Open page".
    view.update(cx, |view, cx| view.open(false, cx));
    cx.run_until_parked();
    assert_eq!(asked.events(), ["Connecting", "route fresh=false"]);
}

#[gpui::test]
fn a_page_with_its_route_is_asked_for_inside_the_window(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.routed(&session(), window, cx)));
    cx.run_until_parked();
    let commands = asked.commands();
    // Out of sight until the tab has drawn where it goes.
    let [
        PageCommand::Open {
            view: 1,
            url,
            title,
            parent: Some(77),
            bounds: Some(_),
            visible: false,
        },
    ] = commands.as_slice()
    else {
        panic!("{commands:?}");
    };
    assert_eq!((url.as_str(), title.as_str()), (URL, "Grafana"));
    assert_eq!(*asked.held.borrow(), [true]);
    assert!(asked.events().contains(&"Connected".to_string()));

    // Asked to try again, a page that was up loads again on the route that was found.
    cx.update(|window, cx| view.update(cx, |view, cx| view.routed(&session(), window, cx)));
    assert_eq!(
        asked.last(),
        PageCommand::Navigate {
            view: 1,
            url: URL.into()
        }
    );
    assert_eq!(*asked.held.borrow(), [true]);
}

#[gpui::test]
fn a_page_that_cannot_be_put_inside_the_window_gets_one_of_its_own(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(None, true, cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.routed(&session(), window, cx)));
    assert_eq!(
        asked.commands(),
        [PageCommand::Open {
            view: 1,
            url: URL.into(),
            title: "Grafana".into(),
            parent: None,
            bounds: None,
            visible: true,
        }]
    );

    // The tab comes to the front: so does the page's window.
    view.update(cx, |view, cx| view.opened(false, cx));
    cx.update(|window, cx| view.update(cx, |view, cx| view.take_keyboard(window, cx)));
    assert_eq!(asked.last(), PageCommand::Focus { view: 1 });

    // Its window is never placed.
    let before = asked.commands().len();
    placed(&view, &[], false, cx);
    assert_eq!(asked.commands().len(), before);
}

#[gpui::test]
fn closing_the_page_s_own_window_leaves_the_tab_to_open_it_again(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(None, true, cx);
    up(&view, false, cx);
    view.update(cx, |view, cx| view.window_closed(cx));
    cx.run_until_parked();
    assert_eq!(*asked.held.borrow(), [true, false]);
    assert_eq!(
        view.read_with(cx, |view, _| view.state().phase_name()),
        "idle"
    );
    assert_eq!(asked.events().last().map(String::as_str), Some("Closed"));

    view.update(cx, |view, cx| view.open(false, cx));
    cx.update(|window, cx| view.update(cx, |view, cx| view.routed(&session(), window, cx)));
    assert!(matches!(asked.last(), PageCommand::Open { view: 1, .. }));
    assert_eq!(*asked.held.borrow(), [true, false, true]);
}

#[gpui::test]
fn a_view_says_once_that_it_is_there(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    up(&view, true, cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| view.told(URL, true, true, false, window, cx));
    });
    cx.run_until_parked();
    let ready = asked
        .events()
        .iter()
        .filter(|event| *event == "ready")
        .count();
    assert_eq!(ready, 1);

    // Its process started again: the view it shows then is a new one.
    view.update(cx, |view, cx| view.host_started(cx));
    placed(&view, &[], false, cx);
    assert!(matches!(asked.last(), PageCommand::Open { view: 1, .. }));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.told(URL, false, false, false, window, cx)
        });
    });
    cx.run_until_parked();
    let ready = asked
        .events()
        .iter()
        .filter(|event| *event == "ready")
        .count();
    assert_eq!(ready, 2);
}

#[gpui::test]
fn the_page_goes_where_its_tab_drew_it_without_what_is_drawn_over_it(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    up(&view, true, cx);
    // A menu that reaches from the bar into the page, and a tooltip beside the page.
    let menu = Bounds::new(point(px(20.), px(10.)), size(px(100.), px(200.)));
    let beside = Bounds::new(point(px(20.), px(0.)), size(px(60.), px(20.)));
    placed(&view, &[menu, beside], false, cx);
    let scale = cx.update(|window, _| window.scale_factor());
    let PageCommand::Place {
        view: 1,
        bounds,
        visible: true,
        holes,
    } = asked.last()
    else {
        panic!("{:?}", asked.last());
    };
    // Below the bar (36) and the row of the progress (2).
    assert_eq!((bounds.x, bounds.y), (0, (38. * scale) as i32));
    assert!(bounds.width > 0 && bounds.height > 0);
    let below_bar = Bounds::new(point(px(20.), px(38.)), size(px(100.), px(172.)));
    assert_eq!(holes, [device_bounds(below_bar, scale)]);

    // Nothing changed: nothing is said.
    let before = asked.commands().len();
    placed(&view, &[menu, beside], false, cx);
    assert_eq!(asked.commands().len(), before);

    // Something is dragged over the window: the page would take the drop for itself.
    placed(&view, &[], true, cx);
    assert_eq!(
        asked.last(),
        PageCommand::Place {
            view: 1,
            bounds,
            visible: false,
            holes: Vec::new(),
        }
    );
    placed(&view, &[], false, cx);
    assert_eq!(
        asked.last(),
        PageCommand::Place {
            view: 1,
            bounds,
            visible: true,
            holes: Vec::new(),
        }
    );

    // A page that did not load is covered by what the tab says instead.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.load_failed(-105, "ERR_NAME_NOT_RESOLVED", URL, window, cx);
        });
    });
    placed(&view, &[], false, cx);
    assert!(matches!(
        asked.last(),
        PageCommand::Place { visible: false, .. }
    ));
}

#[gpui::test]
fn the_page_has_the_keyboard_while_its_tab_has(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    up(&view, true, cx);
    placed(&view, &[], false, cx);
    assert!(!asked.commands().contains(&PageCommand::Focus { view: 1 }));

    cx.update(|window, cx| view.update(cx, |view, cx| view.take_keyboard(window, cx)));
    placed(&view, &[], false, cx);
    assert_eq!(asked.last(), PageCommand::Focus { view: 1 });
    view.update(cx, |view, cx| view.keyboard_told(true, cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.has_keyboard()));
    assert_eq!(
        asked.events().last().map(String::as_str),
        Some("keyboard held=true")
    );

    // Something else of the window takes it.
    cx.update(|window, cx| window.blur(cx));
    placed(&view, &[], false, cx);
    assert_eq!(asked.last(), PageCommand::Blur { view: 1 });
    assert!(!view.read_with(cx, |view, _| view.has_keyboard()));
}

#[gpui::test]
fn the_buttons_ask_the_page_only_for_what_it_can_do(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    // Nothing is up yet.
    view.update(cx, |view, cx| {
        view.go_back(cx);
        view.reload(cx);
    });
    assert!(asked.commands().is_empty());

    up(&view, true, cx);
    let before = asked.commands().len();
    view.update(cx, |view, cx| {
        view.go_back(cx);
        view.go_forward(cx);
        view.reload(cx);
    });
    assert_eq!(
        asked.commands()[before..],
        [
            PageCommand::Back { view: 1 },
            PageCommand::Reload {
                view: 1,
                ignore_cache: false
            },
        ]
    );

    // A page that did not load asks for its route again instead.
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.load_failed(-105, "ERR_NAME_NOT_RESOLVED", URL, window, cx);
        });
    });
    let before = asked.commands().len();
    view.update(cx, |view, cx| view.reload(cx));
    cx.run_until_parked();
    assert_eq!(asked.commands().len(), before);
    assert_eq!(
        asked.events().last().map(String::as_str),
        Some("route fresh=false")
    );
}

#[gpui::test]
fn a_page_whose_process_ended_says_so(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    up(&view, true, cx);
    view.update(cx, |view, cx| view.host_exited(None, cx));
    cx.run_until_parked();
    assert_eq!(*asked.held.borrow(), [true, false]);
    assert_eq!(
        view.read_with(cx, |view, _| view.state().phase_name()),
        "failed"
    );
    assert_eq!(
        asked.events().last().cloned(),
        Some(format!("Closed: {PROCESS_ENDED}"))
    );
}

#[gpui::test]
fn a_view_the_process_would_not_show_says_why(cx: &mut TestAppContext) {
    let (view, asked, cx) = open_view(Some(77), true, cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.routed(&session(), window, cx)));
    view.update(cx, |view, cx| {
        view.refused(
            "ftp://files.example is not an address a tab can show.".into(),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(*asked.held.borrow(), [true, false]);
    assert_eq!(
        asked.events().last().map(String::as_str),
        Some("Closed: ftp://files.example is not an address a tab can show.")
    );
}
