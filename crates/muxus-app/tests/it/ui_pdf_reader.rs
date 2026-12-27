//! The PDF reader as a window drives it: what it shows of a document and where, its
//! toolbar, its fields and its menu, and its dialogs for a password, for a file that is no
//! PDF and for what a document says of itself.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeZone;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use muxus_app::features::sftp::pdf_view::{PdfStage, PdfView, PdfViewEvent};
use muxus_ui::gpui_kit::{
    AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Pixels, Render, Styled,
    Window, div, px,
};

use crate::support::wait_until;

/// Three pages of A4 that say who wrote them, and the same kind of document behind the
/// password "secret".
const TITLED: &[u8] = include_bytes!("../fixtures/previews/titled.pdf");
const LOCKED: &[u8] = include_bytes!("../fixtures/previews/locked.pdf");

const WAIT: Duration = Duration::from_secs(20);

/// The reader in the room the client's reference picture gives it.
struct Holder {
    reader: Entity<PdfView>,
}

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(1077.)).h(px(676.)).child(self.reader.clone())
    }
}

type Seen = Rc<RefCell<Vec<PdfViewEvent>>>;

fn open(bytes: &[u8], cx: &mut TestAppContext) -> (Entity<PdfView>, VisualTestContext, Seen) {
    cx.executor().allow_parking();
    cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
    let seen = Seen::default();
    let bytes = Arc::new(bytes.to_vec());
    let window = cx.add_window({
        let seen = seen.clone();
        move |_, cx| {
            let reader = cx.new(|cx| PdfView::new(bytes, cx));
            cx.subscribe(&reader, move |_, _, event: &PdfViewEvent, _| {
                seen.borrow_mut().push(*event);
            })
            .detach();
            Holder { reader }
        }
    });
    let reader = window
        .update(cx, |holder, _, _| holder.reader.clone())
        .expect("the window");
    let cx = VisualTestContext::from_window(window.into(), cx);
    (reader, cx, seen)
}

fn stage(reader: &Entity<PdfView>, cx: &mut TestAppContext) -> PdfStage {
    reader.read_with(cx, |reader, _| reader.stage())
}

/// Waits for the document to be open and its first page drawn.
fn drawn(reader: &Entity<PdfView>, cx: &mut VisualTestContext) {
    wait_until(cx, WAIT, "the first page", |cx| {
        reader.read_with(cx, |reader, _| reader.drawn_pages().contains(&0))
    });
}

fn place(cx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is drawn"))
}

/// Left, top, width and height.
fn rect(cx: &mut VisualTestContext, name: &'static str) -> (f32, f32, f32, f32) {
    let place = place(cx, name);
    (
        place.origin.x.into(),
        place.origin.y.into(),
        place.size.width.into(),
        place.size.height.into(),
    )
}

fn press(cx: &mut VisualTestContext, name: &'static str) {
    let place = place(cx, name);
    cx.simulate_click(place.center(), Modifiers::none());
    cx.run_until_parked();
}

fn zoom(reader: &Entity<PdfView>, cx: &mut VisualTestContext) -> f32 {
    reader.read_with(cx, |reader, _| reader.zoom())
}

#[gpui::test]
fn a_document_opens_with_its_toolbar_its_thumbnails_and_its_pages(cx: &mut TestAppContext) {
    let (reader, mut cx, _) = open(TITLED, cx);
    let cx = &mut cx;
    drawn(&reader, cx);
    reader.read_with(cx, |reader, _| {
        assert_eq!(reader.stage(), PdfStage::Open);
        assert_eq!(reader.title(), "Operations manual");
        assert_eq!((reader.page_count(), reader.page_number()), (3, 1));
        assert!(reader.shows_thumbnails());
        assert!(!reader.two_pages());
    });
    // The toolbar is 56 high, the thumbnails take 300 and a line, and the pages the rest.
    assert_eq!(rect(cx, "pdf-sidebar-column"), (0., 56., 301., 620.));
    assert_eq!(rect(cx, "pdf-room"), (301., 56., 776., 620.));
    // The document is as wide as its room with the scrollbar its three pages need: 761 of
    // the 803 it has at 100%.
    assert!((zoom(&reader, cx) - 761. / 803.).abs() < 1e-5);
    // Where Chromium has the first page and its thumbnail on a screen of twice the size.
    assert_eq!(cx.update(|window, _| window.scale_factor()), 2.);
    assert_eq!(rect(cx, "pdf-page-0"), (306., 59., 751., 1063.));
    assert_eq!(rect(cx, "pdf-thumbnail-0"), (89., 80., 107., 151.));
    assert_eq!(rect(cx, "pdf-thumbnail-1"), (89., 280., 107., 151.));
    // The toolbar's middle is in the middle.
    let (left, _, width, height) = rect(cx, "pdf-zoom-level");
    assert_eq!((width, height), (45.5, 20.));
    assert!(left > 400. && left < 600.);
}

#[gpui::test]
fn the_toolbar_zooms_fits_turns_and_lays_two_pages_side_by_side(cx: &mut TestAppContext) {
    let (reader, mut cx, seen) = open(TITLED, cx);
    let cx = &mut cx;
    drawn(&reader, cx);
    // The next step up from 95% is 100%, and down from there 90%.
    press(cx, "pdf-zoom-in");
    assert_eq!(zoom(&reader, cx), 1.);
    press(cx, "pdf-zoom-out");
    assert!((zoom(&reader, cx) - 0.9).abs() < 1e-6);
    // The fit button fits the page, then the width, which the room then keeps.
    press(cx, "pdf-fit");
    assert!((zoom(&reader, cx) - 620. / 1132.).abs() < 1e-5);
    press(cx, "pdf-fit");
    assert!((zoom(&reader, cx) - 761. / 803.).abs() < 1e-5);
    // A quarter turn lays the pages on their side: 1132 wide at 100%.
    press(cx, "pdf-rotate");
    assert_eq!(reader.read_with(cx, |reader, _| reader.turns()), 1);
    assert!((zoom(&reader, cx) - 761. / 1132.).abs() < 1e-5);
    // The menu: two pages side by side, and the row is gone with the choice.
    assert!(cx.debug_bounds("pdf-menu").is_none());
    press(cx, "pdf-more");
    assert!(cx.debug_bounds("pdf-menu").is_some());
    press(cx, "pdf-two-pages");
    assert!(cx.debug_bounds("pdf-menu").is_none());
    assert!(reader.read_with(cx, |reader, _| reader.two_pages()));
    let (first, second) = (rect(cx, "pdf-page-0"), rect(cx, "pdf-page-1"));
    assert_eq!(first.1, second.1);
    assert!(second.0 > first.0 + first.2);
    // Nothing of this asked the page for anything; the download button does.
    assert!(seen.borrow().is_empty());
    press(cx, "pdf-download");
    assert_eq!(*seen.borrow(), [PdfViewEvent::Download]);
    // What is not here cannot be pressed.
    for dead in ["pdf-draw", "pdf-undo", "pdf-redo", "pdf-print"] {
        press(cx, dead);
    }
    assert_eq!(seen.borrow().len(), 1);
}

#[gpui::test]
fn the_page_number_and_the_zoom_are_typed(cx: &mut TestAppContext) {
    let (reader, mut cx, _) = open(TITLED, cx);
    let cx = &mut cx;
    drawn(&reader, cx);
    press(cx, "pdf-page-number");
    cx.simulate_keystrokes("3 enter");
    assert_eq!(reader.read_with(cx, |reader, _| reader.page_number()), 3);
    // A page there is not leaves the reader where it is.
    press(cx, "pdf-page-number");
    cx.simulate_keystrokes("9 enter");
    assert_eq!(reader.read_with(cx, |reader, _| reader.page_number()), 3);
    // Escape gives up what was typed.
    press(cx, "pdf-zoom-level");
    cx.simulate_keystrokes("2 0 0 escape");
    assert!((zoom(&reader, cx) - 761. / 803.).abs() < 1e-5);
    press(cx, "pdf-zoom-level");
    cx.simulate_keystrokes("1 5 0 enter");
    assert_eq!(zoom(&reader, cx), 1.5);
    // A thumbnail goes to its page.
    press(cx, "pdf-thumbnail-0");
    assert_eq!(reader.read_with(cx, |reader, _| reader.page_number()), 1);
}

#[gpui::test]
fn the_menu_shows_what_the_document_says_of_itself(cx: &mut TestAppContext) {
    let (reader, mut cx, _) = open(TITLED, cx);
    let cx = &mut cx;
    drawn(&reader, cx);
    press(cx, "pdf-more");
    press(cx, "pdf-properties");
    assert!(reader.read_with(cx, |reader, _| reader.shows_properties()));
    let rows = reader.read_with(cx, |reader, _| reader.shown_properties());
    let said = |name: &str| {
        let row = rows.iter().find(|(row, _)| *row == name);
        row.unwrap_or_else(|| panic!("{name} is a row")).1.clone()
    };
    // Chromium is handed a blob and calls the file by the blob's id.
    let file = said("File name:");
    assert_eq!(file.len(), 36);
    assert_eq!(file, reader.read_with(cx, |reader, _| reader.file_name()));
    assert_eq!(said("File size:"), "1,804 B");
    assert_eq!(said("Title:"), "Operations manual");
    assert_eq!(said("Author:"), "Ada Lovelace");
    // The file's time, said in this computer's.
    let created = chrono::Utc
        .with_ymd_and_hms(2026, 7, 25, 18, 17, 0)
        .unwrap()
        .with_timezone(&chrono::Local);
    assert_eq!(
        said("Created:"),
        created
            .format("%-m/%-d/%y, %-I:%M:%S\u{202f}%p")
            .to_string()
    );
    assert_eq!(said("Application:"), "Writer");
    assert_eq!(said("PDF producer:"), "hand made");
    assert_eq!(said("Page count:"), "3");
    assert_eq!(said("Page size:"), "8.26 × 11.69 in (portrait)");
    assert_eq!(said("Fast web view:"), "No");
    assert_eq!(
        rows.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
        [
            "File name:",
            "File size:",
            "Title:",
            "Author:",
            "Subject:",
            "Keywords:",
            "Created:",
            "Modified:",
            "Application:",
            "PDF producer:",
            "PDF version:",
            "Page count:",
            "Page size:",
            "Fast web view:"
        ]
    );
    // The dialog is as high as Chromium's: its title, fourteen rows in four groups, and
    // its button.
    assert_eq!(rect(cx, "pdf-properties").3, 472.);
    press(cx, "pdf-close");
    assert!(!reader.read_with(cx, |reader, _| reader.shows_properties()));
    assert!(cx.debug_bounds("pdf-properties").is_none());
}

#[gpui::test]
fn a_locked_document_asks_for_its_password_until_it_is_right(cx: &mut TestAppContext) {
    let (reader, mut cx, _) = open(LOCKED, cx);
    let cx = &mut cx;
    wait_until(cx, WAIT, "the question", |cx| {
        stage(&reader, cx) == PdfStage::Locked { denied: false }
    });
    cx.run_until_parked();
    // The dialog is in the middle of the reader; the toolbar has its title and no more.
    assert_eq!(rect(cx, "pdf-locked"), (282.5, 233., 512., 210.));
    assert!(cx.debug_bounds("pdf-sidebar").is_some());
    assert!(cx.debug_bounds("pdf-zoom-in").is_none());
    assert!(cx.debug_bounds("pdf-download").is_none());
    // Nothing typed is nothing to try.
    press(cx, "pdf-submit");
    assert_eq!(stage(&reader, cx), PdfStage::Locked { denied: false });
    // The field has the keyboard without a click.
    cx.simulate_keystrokes("n o p e enter");
    wait_until(cx, WAIT, "the refusal", |cx| {
        stage(&reader, cx) == PdfStage::Locked { denied: true }
    });
    cx.run_until_parked();
    // The line under the field makes the dialog higher.
    assert_eq!(rect(cx, "pdf-locked").3, 215.);
    // What was turned down is selected: the next password takes its place.
    cx.simulate_keystrokes("s e c r e t");
    press(cx, "pdf-submit");
    wait_until(cx, WAIT, "the document", |cx| {
        stage(&reader, cx) == PdfStage::Open
    });
    drawn(&reader, cx);
    assert!(cx.debug_bounds("pdf-locked").is_none());
    assert!(cx.debug_bounds("pdf-zoom-in").is_some());
    assert_eq!(reader.read_with(cx, |reader, _| reader.page_count()), 3);
}

#[gpui::test]
fn a_file_that_is_no_pdf_is_said_to_have_failed_and_can_be_fetched_again(cx: &mut TestAppContext) {
    let (reader, mut cx, seen) = open(b"%PDF-1.7\nnot a document at all\n", cx);
    let cx = &mut cx;
    wait_until(cx, WAIT, "the failure", |cx| {
        stage(&reader, cx) == PdfStage::Failed
    });
    cx.run_until_parked();
    assert_eq!(rect(cx, "pdf-failed"), (282.5, 267.5, 512., 141.));
    assert!(cx.debug_bounds("pdf-zoom-in").is_none());
    press(cx, "pdf-reload");
    assert_eq!(*seen.borrow(), [PdfViewEvent::Reload]);
}
