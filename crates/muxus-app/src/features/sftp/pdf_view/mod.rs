//! Chromium's PDF reader, as the client shows it where it leaves a PDF to an `<iframe>`
//! (`PdfViewer` of `FilePreview.tsx`): the toolbar with the page number, the zoom, the
//! fit, the turn and the menu, the thumbnails beside the pages, the pages one below the
//! other in a room that scrolls, and the dialogs for a password, for what the document
//! says of itself and for a file that is no PDF. The sizes, the colors and the font are
//! the reader's own (`viewer-toolbar`, `viewer-thumbnail`, `viewer-page-selector`,
//! `cr-dialog`), the same in a light window and in a dark one. [`super::pdf`] reads and
//! draws the document.

mod dialogs;
pub(super) mod scroll;
mod typed;

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use muxus_ui::color::{alpha, hex};
use muxus_ui::gpui_kit::prelude::FluentBuilder;
use muxus_ui::gpui_kit::{
    AnyElement, App, BoxShadow, Context, Div, EventEmitter, FocusHandle, Global, Hsla, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ObjectFit, ParentElement, Render,
    RenderImage, ScrollEvent, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, Subscription, Task, Window, canvas, deferred, div, img, point, px,
};
use muxus_ui::icon::icon;
use muxus_ui::label::{Label, label};
use muxus_ui::widgets::Tooltip;
use muxus_ui::zoom::{unzoom, zoom as interface_zoom};

use self::scroll::ReaderScroll;
use self::typed::{Typed, Typing};
use super::palette::pdf_reader as colors;
use super::pdf::{
    Document, Draw, Fit, Layout, OpenError, PageRect, SCROLLBAR, Thumbnail, WHOLE_PAGE_PIXELS,
    ZOOM_FACTORS, fitting_zoom, on_screen, page_insets, shadow_depth, shadow_pieces, thumbnail,
    typed_zoom, zoom_in, zoom_label, zoom_out,
};
use super::preview_page::font_bytes;

/// `--viewer-pdf-toolbar-height`.
const TOOLBAR_HEIGHT: f32 = 56.;
/// `--viewer-pdf-sidenav-width`; the line to the pages comes on top of it.
const SIDEBAR_WIDTH: f32 = 300.;
/// A `cr-icon-button` and the icon in it.
const TOOL: f32 = 32.;
const TOOL_ICON: f32 = 20.;
/// The reader's text (`81.25%` of the browser's 16px) and its title (`0.87rem`).
const TEXT: f32 = 13.;
const TITLE: f32 = 13.92;
/// A digit of the reader's font at that size (`1ch`). The page number's field holds two,
/// or as many as the last page has, and a pixel (and 4px on each side); the zoom's five.
const DIGIT: f32 = 7.3;
const FIELD_HEIGHT: f32 = 20.;
/// A thumbnail: the room above it, below it down to its number, and the ring around the
/// one of the page in view.
const THUMBNAIL_ABOVE: f32 = 24.;
const THUMBNAIL_BELOW: f32 = 12.;
const THUMBNAIL_RING: f32 = 6.;
/// An arrow key scrolls by this much (`SCROLL_INCREMENT`), as does a scrollbar's arrow,
/// and a page key by this much of the room (`MIN_FRACTION_TO_STEP_WHEN_PAGING`).
const LINE: f32 = 40.;
const PAGE_STEP: f32 = 0.875;
/// A row of the menu, and the room above and below its rows.
const MENU_ROW: f32 = 36.;
const MENU_EDGE: f32 = 8.;
/// The reader's font, which Chromium brings along, and the weight of its medium face.
const FAMILY: &str = "Roboto";
const MEDIUM: f32 = 500.;

/// Chromium's reader keeps whether its sidebar is shut in a store of its own, which has no
/// counterpart here: it is remembered until the app ends.
static SIDEBAR_SHUT: AtomicBool = AtomicBool::new(false);

fn tint(color: (&str, f32)) -> Hsla {
    alpha(hex(color.0), color.1)
}

/// Text of the reader in its regular face, on one line.
fn words(text: impl Into<SharedString>, size: f32, line: f32, ink: Hsla) -> Label {
    label(text)
        .family(FAMILY)
        .size(size)
        .line_height(line)
        .color(ink)
        .no_truncate()
}

/// The reader's font is in the app as Chromium carries it, packed; it is unpacked and
/// made known to the text system when a reader is first opened.
fn load_fonts(cx: &mut App) {
    struct Loaded;
    impl Global for Loaded {}
    if cx.has_global::<Loaded>() {
        return;
    }
    cx.set_global(Loaded);
    // The player of a sound asks the system for Roboto; it is asked before this one is here.
    super::sound_view::system_sans(cx);
    macro_rules! font {
        ($file:literal) => {
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../assets/fonts/",
                $file
            ))
            .as_slice()
        };
    }
    let fonts = [font!("Roboto-400.woff2"), font!("Roboto-500.woff2")]
        .into_iter()
        .filter_map(|font| font_bytes(font).map(|font| Cow::Owned(font.into_owned())))
        .collect();
    // Without them the text falls back to the system's font; the reader still works.
    let _ = cx.text_system().add_fonts(fonts);
}

/// What Chromium calls a file it was handed as a blob, as the client hands it a PDF: the
/// blob's id, a random UUID. The reader shows it as the file's name and as the title of a
/// document that has none.
fn blob_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let half = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    let (high, low) = (half(), half());
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        high >> 32,
        (high >> 16) & 0xffff,
        high & 0xfff,
        0x8000 | ((low >> 48) & 0x3fff),
        low & 0xffff_ffff_ffff
    )
}

/// What the reader asks of the page it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfViewEvent {
    /// Its download button: the file is to be saved.
    Download,
    /// "Reload" of a file that could not be read: it is to be fetched again.
    Reload,
}

/// How far the reader has come with its document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfStage {
    /// The file is being read.
    Opening,
    /// It asks for a password; `denied` once one was turned down.
    Locked {
        denied: bool,
    },
    /// It is no PDF that can be read.
    Failed,
    Open,
}

enum Stage {
    Opening,
    Locked,
    Failed,
    Open(Box<Document>),
}

/// What a drawing was asked for: a page as it is shown, a part of one zoomed far in, or a
/// thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Page,
    Part,
    Thumbnail,
}

/// A drawing in hand, and what was asked to get it.
struct Held {
    draw: Draw,
    image: Arc<RenderImage>,
}

/// The reader's fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Page,
    Zoom,
    Password,
}

pub struct PdfView {
    bytes: Arc<Vec<u8>>,
    /// What the reader calls the file ([`blob_id`]).
    name: SharedString,
    stage: Stage,
    opening: Option<Task<()>>,
    /// Each page in points; none until the document is open.
    sizes: Arc<[(f32, f32)]>,
    /// The password typed so far, whether the last one was turned down, whether one is
    /// being tried, and whether the field was given the keyboard.
    secret: Typed,
    denied: bool,
    trying: bool,
    asked: bool,
    zoom: f32,
    /// The document follows its room this way; `None` while the zoom is as it was set.
    fit: Option<Fit>,
    /// What the fit button does next.
    next_fit: Fit,
    turns: u8,
    two_up: bool,
    annotations: bool,
    sidebar: bool,
    /// The page most in view.
    page: usize,
    pages: ScrollHandle,
    thumbnails: ScrollHandle,
    focus: FocusHandle,
    fields: [FocusHandle; 3],
    blurs: Option<[Subscription; 2]>,
    /// The field of the toolbar being typed into.
    editing: Option<(Field, Typed)>,
    /// The room the pages have, in CSS pixels, once it was measured, and whether the
    /// document was given its first zoom in it.
    room: Rc<Cell<Option<(f32, f32)>>>,
    sized: bool,
    /// The room the document was last fitted into, and where the room is in the window.
    fitted: Option<(f32, f32)>,
    origin: Rc<Cell<(f32, f32)>>,
    /// Device pixels to a CSS pixel, as of the last frame.
    density: f32,
    drawn: HashMap<(Kind, usize), Held>,
    waiting: HashMap<(Kind, usize), (Draw, Task<()>)>,
    /// The pieces of the pages' shadow, for the depth it has at this zoom.
    shadow: Option<(u32, [Arc<RenderImage>; 8])>,
    menu: bool,
    properties: bool,
}

impl EventEmitter<PdfViewEvent> for PdfView {}

impl PdfView {
    /// A reader for the file's `bytes`, which it starts to read.
    pub fn new(bytes: Arc<Vec<u8>>, cx: &mut Context<Self>) -> Self {
        load_fonts(cx);
        let mut view = Self {
            bytes,
            name: blob_id().into(),
            stage: Stage::Opening,
            opening: None,
            sizes: Arc::from([]),
            secret: Typed::default(),
            denied: false,
            trying: false,
            asked: false,
            zoom: 1.,
            fit: None,
            next_fit: Fit::Page,
            turns: 0,
            two_up: false,
            annotations: true,
            sidebar: !SIDEBAR_SHUT.load(Ordering::Relaxed),
            page: 0,
            pages: ScrollHandle::new(),
            thumbnails: ScrollHandle::new(),
            focus: cx.focus_handle(),
            fields: [cx.focus_handle(), cx.focus_handle(), cx.focus_handle()],
            blurs: None,
            editing: None,
            room: Rc::new(Cell::new(None)),
            sized: false,
            fitted: None,
            origin: Rc::new(Cell::new((0., 0.))),
            density: 1.,
            drawn: HashMap::new(),
            waiting: HashMap::new(),
            shadow: None,
            menu: false,
            properties: false,
        };
        view.open(None, cx);
        view
    }

    fn open(&mut self, password: Option<String>, cx: &mut Context<Self>) {
        let bytes = self.bytes.clone();
        self.opening = Some(cx.spawn(async move |this, cx| {
            let tried = password.is_some();
            let opened = Document::open(bytes, password).await;
            let _ = this.update(cx, |this, cx| {
                this.trying = false;
                this.stage = match opened {
                    Ok(document) => {
                        this.sizes = document.sizes.clone();
                        Stage::Open(Box::new(document))
                    }
                    Err(OpenError::Password) => {
                        // The one that was turned down stays, selected, to be typed over
                        // (`deny`).
                        this.denied = tried;
                        this.secret.select_all();
                        this.asked = false;
                        Stage::Locked
                    }
                    Err(OpenError::Invalid) => Stage::Failed,
                };
                cx.notify();
            });
        }));
    }

    pub fn stage(&self) -> PdfStage {
        match self.stage {
            Stage::Opening => PdfStage::Opening,
            Stage::Locked => PdfStage::Locked {
                denied: self.denied,
            },
            Stage::Failed => PdfStage::Failed,
            Stage::Open(_) => PdfStage::Open,
        }
    }

    fn document(&self) -> Option<&Document> {
        match &self.stage {
            Stage::Open(document) => Some(document),
            _ => None,
        }
    }

    /// What the reader calls the file: not its name, which Chromium is not told.
    pub fn file_name(&self) -> SharedString {
        self.name.clone()
    }

    /// The toolbar's title: the document's own, or the file's name.
    pub fn title(&self) -> SharedString {
        let title = self
            .document()
            .map(|document| document.properties.title.trim())
            .unwrap_or_default();
        if title.is_empty() {
            self.name.clone()
        } else {
            title.to_string().into()
        }
    }

    pub fn page_count(&self) -> usize {
        self.sizes.len()
    }

    /// The page most in view, counted from 1 as the toolbar does.
    pub fn page_number(&self) -> usize {
        self.page + 1
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn turns(&self) -> u8 {
        self.turns
    }

    pub fn shows_thumbnails(&self) -> bool {
        self.sidebar
    }

    pub fn two_pages(&self) -> bool {
        self.two_up
    }

    pub fn shows_properties(&self) -> bool {
        self.properties
    }

    /// The pages whose drawing is in hand.
    pub fn drawn_pages(&self) -> Vec<usize> {
        let mut pages: Vec<_> = self
            .drawn
            .keys()
            .filter(|(kind, _)| *kind == Kind::Page)
            .map(|(_, page)| *page)
            .collect();
        pages.sort_unstable();
        pages
    }

    fn layout(&self) -> Layout {
        Layout::new(&self.sizes, self.turns, self.two_up)
    }

    /// How far the pages are scrolled, in CSS pixels.
    fn scrolled(&self) -> (f32, f32) {
        let offset = self.pages.offset();
        (unzoom(-offset.x).max(0.), unzoom(-offset.y).max(0.))
    }

    fn scroll_to(&self, x: f32, y: f32) {
        self.pages.set_offset(point(px(-x.max(0.)), px(-y.max(0.))));
    }

    /// The zoom the fit asks for in the room there is.
    fn refit(&mut self) {
        let (Some(fit), Some(room)) = (self.fit, self.room.get()) else {
            return;
        };
        let zoom = fitting_zoom(&self.layout(), fit, self.page, room);
        self.rescale(zoom);
    }

    /// Another zoom, with what is at the top left of the room staying there
    /// (`setZoomInternal_`).
    fn rescale(&mut self, zoom: f32) {
        if (zoom - self.zoom).abs() < 1e-6 {
            return;
        }
        let (x, y) = self.scrolled();
        let by = zoom / self.zoom;
        self.zoom = zoom;
        self.scroll_to(x * by, y * by);
    }

    pub fn go_to_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let page = page.min(self.page_count().saturating_sub(1));
        // To the corner of the room kept around the page (`goToPage`).
        let (x, y) = self.layout().position_of(page, self.zoom);
        self.scroll_to(x, y);
        self.page = page;
        self.show_thumbnail(page);
        cx.notify();
    }

    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.fit = None;
        self.rescale(zoom);
        cx.notify();
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.set_zoom(zoom_in(self.zoom), cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.set_zoom(zoom_out(self.zoom), cx);
    }

    /// The fit button: the page whole, then the width, and so on (`fitToggle`).
    pub fn toggle_fit(&mut self, cx: &mut Context<Self>) {
        let fit = self.next_fit;
        self.next_fit = match fit {
            Fit::Page => Fit::Width,
            Fit::Width => Fit::Page,
        };
        self.fit = Some(fit);
        self.refit();
        if fit == Fit::Page {
            // The page it was fitted to is shown from its top.
            let (_, top) = self.layout().position_of(self.page, self.zoom);
            self.scroll_to(0., top);
        }
        cx.notify();
    }

    /// A quarter turn against the clock, with the page in view staying in view.
    pub fn rotate(&mut self, cx: &mut Context<Self>) {
        self.turns = (self.turns + 1) % 4;
        self.relaid(cx);
    }

    pub fn toggle_two_pages(&mut self, cx: &mut Context<Self>) {
        self.two_up = !self.two_up;
        self.relaid(cx);
    }

    /// The pages are laid out anew: nothing drawn fits any more, and the page that was in
    /// view is gone to.
    fn relaid(&mut self, cx: &mut Context<Self>) {
        self.drawn.clear();
        self.waiting.clear();
        self.refit();
        let page = self.page;
        self.go_to_page(page, cx);
    }

    pub fn toggle_annotations(&mut self, cx: &mut Context<Self>) {
        self.annotations = !self.annotations;
        cx.notify();
    }

    /// The menu behind the three dots, opened or closed.
    pub fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = !self.menu;
        cx.notify();
    }

    pub fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        SIDEBAR_SHUT.store(!self.sidebar, Ordering::Relaxed);
        cx.notify();
    }

    /// "Document properties", shown or put away.
    pub fn show_properties(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.properties = shown && self.document().is_some();
        self.menu = false;
        cx.notify();
    }

    /// Puts `password` into the field of a document that asks for one.
    pub fn type_password(&mut self, password: &str, cx: &mut Context<Self>) {
        self.secret = Typed::default();
        self.secret.insert(password);
        cx.notify();
    }

    /// "Submit": the password typed is tried. An empty one is not (`onSubmitClick_`).
    pub fn submit_password(&mut self, cx: &mut Context<Self>) {
        if self.trying || self.secret.text.is_empty() || !matches!(self.stage, Stage::Locked) {
            return;
        }
        self.trying = true;
        self.open(Some(self.secret.string()), cx);
        cx.notify();
    }

    /// Where each page's thumbnail starts in its column, and its sizes.
    fn thumbnail_rows(&self) -> Vec<(f32, Thumbnail)> {
        let mut top = 0.;
        self.sizes
            .iter()
            .map(|size| {
                let thumbnail = thumbnail(*size, self.turns, self.density);
                let row = (top, thumbnail);
                top += THUMBNAIL_ABOVE + thumbnail.shown.1 + THUMBNAIL_BELOW + TEXT;
                row
            })
            .collect()
    }

    /// Scrolls the thumbnails as little as it takes to show a page's
    /// (`scrollIntoView({block: "nearest"})`).
    fn show_thumbnail(&self, page: usize) {
        let rows = self.thumbnail_rows();
        let Some((top, thumbnail)) = rows.get(page).copied() else {
            return;
        };
        let bottom = top + THUMBNAIL_ABOVE + thumbnail.shown.1 + THUMBNAIL_BELOW + TEXT;
        let room = unzoom(self.thumbnails.bounds().size.height);
        if room <= 0. {
            return;
        }
        let scrolled = unzoom(-self.thumbnails.offset().y);
        let to = if top < scrolled {
            top
        } else if bottom > scrolled + room {
            bottom - room
        } else {
            return;
        };
        self.thumbnails.set_offset(point(px(0.), px(-to.max(0.))));
    }

    /// The thumbnails within the column and a few beyond.
    fn thumbnails_in_view(&self) -> std::ops::Range<usize> {
        if !self.sidebar {
            return 0..0;
        }
        let rows = self.thumbnail_rows();
        let scrolled = unzoom(-self.thumbnails.offset().y);
        let room = unzoom(self.thumbnails.bounds().size.height).max(600.);
        let first = rows
            .iter()
            .rposition(|(top, _)| *top <= scrolled)
            .unwrap_or(0);
        let after = rows
            .iter()
            .position(|(top, _)| *top > scrolled + room)
            .unwrap_or(rows.len());
        first.saturating_sub(4)..(after + 4).min(rows.len())
    }

    /// Asks for a drawing unless it is in hand or on its way; another one that was on its
    /// way for the same place is given up.
    fn ask(&mut self, kind: Kind, draw: Draw, cx: &mut Context<Self>) {
        let key = (kind, draw.page);
        if self.drawn.get(&key).is_some_and(|held| held.draw == draw)
            || self
                .waiting
                .get(&key)
                .is_some_and(|(asked, _)| *asked == draw)
        {
            return;
        }
        let Some(document) = self.document() else {
            return;
        };
        let drawing = document.draw(draw);
        let task = cx.spawn(async move |this, cx| {
            let image = drawing.recv().await.ok().flatten();
            let _ = this.update(cx, |this, cx| {
                this.waiting.remove(&key);
                if let Some(image) = image {
                    this.drawn.insert(key, Held { draw, image });
                }
                cx.notify();
            });
        });
        self.waiting.insert(key, (draw, task));
    }

    /// Keeps the drawings of the pages in view and beside them and asks for the ones
    /// missing; everything else is let go. `view` is what shows of the zoomed document
    /// (left, top, width and height), `aside` how far the document is from the room's
    /// left in device pixels.
    fn sync(
        &mut self,
        layout: &Layout,
        view: (f32, f32, f32, f32),
        aside: i32,
        cx: &mut Context<Self>,
    ) {
        let (left, top, width, height) = view;
        let (density, zoom) = (self.density, self.zoom);
        let count = layout.pages.len();
        let shown = layout.in_view(top / zoom, (top + height) / zoom);
        let near = shown.start.saturating_sub(1)..(shown.end + 1).min(count);
        let thumbnails = self.thumbnails_in_view();
        let kept = |kind: &Kind, page: &usize| match kind {
            Kind::Page => near.contains(page),
            Kind::Part => shown.contains(page),
            Kind::Thumbnail => thumbnails.contains(page),
        };
        self.drawn.retain(|(kind, page), _| kept(kind, page));
        self.waiting.retain(|(kind, page), _| kept(kind, page));
        for page in near.clone() {
            // The pixels Chromium gives the page: it is drawn into just these.
            let insets = page_insets(page, count, self.two_up);
            let on = on_screen(layout.pages[page], insets, zoom * density);
            let whole = (
                (on.drawing[2] - on.drawing[0]).max(1) as u32,
                (on.drawing[3] - on.drawing[1]).max(1) as u32,
            );
            // A page zoomed far in is drawn whole only coarsely, and sharp where it shows.
            let coarse = (WHOLE_PAGE_PIXELS / (whole.0 as f32 * whole.1 as f32)).sqrt();
            let size = if coarse < 1. {
                let side = |length: u32| ((length as f32 * coarse).round() as u32).max(1);
                (side(whole.0), side(whole.1))
            } else {
                whole
            };
            let draw = Draw {
                page,
                size,
                turns: self.turns,
                annotations: self.annotations,
                clip: None,
            };
            self.ask(Kind::Page, draw, cx);
            if coarse >= 1. || !shown.contains(&page) {
                self.drawn.remove(&(Kind::Part, page));
                self.waiting.remove(&(Kind::Part, page));
                continue;
            }
            // What shows of the page and half a room around it, in pixels of its whole
            // drawing and on a grid, so that a little scrolling asks for nothing new.
            const GRID: f32 = 256.;
            let origin = ((on.drawing[0] + aside) as f32, on.drawing[1] as f32);
            let from = |start: f32, room: f32, origin: f32, limit: u32| {
                ((((start - room / 2.) * density - origin) / GRID).floor() * GRID)
                    .clamp(0., limit as f32) as u32
            };
            let to = |start: f32, room: f32, origin: f32, limit: u32| {
                ((((start + room * 1.5) * density - origin) / GRID).ceil() * GRID)
                    .clamp(0., limit as f32) as u32
            };
            let (x0, x1) = (
                from(left, width, origin.0, whole.0),
                to(left, width, origin.0, whole.0),
            );
            let (y0, y1) = (
                from(top, height, origin.1, whole.1),
                to(top, height, origin.1, whole.1),
            );
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            self.ask(
                Kind::Part,
                Draw {
                    size: whole,
                    clip: Some([x0, y0, x1 - x0, y1 - y0]),
                    ..draw
                },
                cx,
            );
        }
        for page in thumbnails {
            let drawn = thumbnail(self.sizes[page], self.turns, density).drawn;
            let draw = Draw {
                page,
                size: if self.turns % 2 == 1 {
                    (drawn.1, drawn.0)
                } else {
                    drawn
                },
                turns: self.turns,
                annotations: self.annotations,
                clip: None,
            };
            self.ask(Kind::Thumbnail, draw, cx);
        }
    }

    fn field_text(&self, field: Field) -> String {
        match field {
            Field::Page => self.page_number().to_string(),
            Field::Zoom => zoom_label(self.zoom),
            Field::Password => self.secret.string(),
        }
    }

    /// A field of the toolbar is clicked: it is typed into, all of it selected.
    fn edit(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some((field, Typed::selected(&self.field_text(field))));
        window.focus(&self.fields[field as usize], cx);
        cx.notify();
    }

    /// What was typed is taken: a page there is, a zoom that reads as one. Anything else
    /// leaves things as they were.
    fn commit(&mut self, cx: &mut Context<Self>) {
        let Some((field, typed)) = self.editing.take() else {
            return;
        };
        let text = typed.string();
        match field {
            Field::Page => {
                if let Ok(page) = text.trim().parse::<usize>()
                    && (1..=self.page_count()).contains(&page)
                    && page != self.page_number()
                {
                    self.go_to_page(page - 1, cx);
                }
            }
            Field::Zoom => {
                if text != zoom_label(self.zoom)
                    && let Some(zoom) = typed_zoom(&text)
                {
                    self.set_zoom(zoom, cx);
                }
            }
            Field::Password => {}
        }
        cx.notify();
    }

    fn on_field_key(
        &mut self,
        field: Field,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let pasted = |cx: &mut Context<Self>| cx.read_from_clipboard().and_then(|item| item.text());
        if field == Field::Password {
            // While a password is tried the field takes nothing.
            if self.trying {
                return;
            }
            match self.secret.key(&event.keystroke) {
                Typing::Submitted => self.submit_password(cx),
                Typing::Paste => {
                    if let Some(text) = pasted(cx) {
                        self.secret.insert(&text);
                    }
                }
                Typing::Left | Typing::Edited => {}
            }
            cx.notify();
            return;
        }
        let Some((_, typed)) = self
            .editing
            .as_mut()
            .filter(|(editing, _)| *editing == field)
        else {
            return;
        };
        match typed.key(&event.keystroke) {
            Typing::Submitted => {
                self.commit(cx);
                window.focus(&self.focus, cx);
            }
            Typing::Left => {
                self.editing = None;
                window.focus(&self.focus, cx);
            }
            Typing::Paste => {
                if let Some(text) = pasted(cx)
                    && let Some((_, typed)) = self.editing.as_mut()
                {
                    typed.insert(&text);
                }
            }
            Typing::Edited => {}
        }
        cx.notify();
    }

    /// The keys of the pages, as the reader's viewport takes them: the arrows scroll a
    /// line, or go to the page before or after where there is nothing to scroll sideways;
    /// the page keys and the space bar scroll most of a room, or go from page to page
    /// while the page is fitted; Home and End go to the ends. With Ctrl, the brackets turn
    /// the pages and the backslash is the fit button. Zooming with Ctrl and plus or minus
    /// is the app's, as it is the browser's upstream.
    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let held = keystroke.modifiers;
        if keystroke.key == "escape" && (self.menu || self.properties) {
            self.menu = false;
            self.properties = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.document().is_none() || self.properties {
            return;
        }
        let layout = self.layout();
        let (x, y) = self.scrolled();
        let room = self.room.get().unwrap_or((0., 0.));
        let content = layout.content(self.zoom);
        let plain = !held.modified();
        let chord = held.control && !(held.shift || held.alt || held.platform || held.function);
        // The page before or after the one in view.
        let step = |this: &mut Self, forward: bool, cx: &mut Context<Self>| {
            let page = if forward {
                layout.next_page(this.page)
            } else {
                layout.previous_page(this.page)
            };
            this.go_to_page(page, cx);
        };
        let key = keystroke.key.as_str();
        match key {
            "[" if chord => self.rotate(cx),
            "]" if chord => {
                // With the clock: three quarter turns against it.
                self.turns = (self.turns + 2) % 4;
                self.rotate(cx);
            }
            "\\" if chord => self.toggle_fit(cx),
            "down" if plain => self.scroll_to(x, y + LINE),
            "up" if plain => self.scroll_to(x, y - LINE),
            "left" | "right" if plain => {
                let forward = key == "right";
                if content.0 > room.0 {
                    self.scroll_to(x + if forward { LINE } else { -LINE }, y);
                } else {
                    step(self, forward, cx);
                }
            }
            "pagedown" | "pageup" | "space"
                if plain || (key == "space" && held.shift && !held.control) =>
            {
                let forward = key == "pagedown" || (key == "space" && !held.shift);
                if self.fit == Some(Fit::Page) {
                    step(self, forward, cx);
                } else {
                    let by = room.1 * PAGE_STEP;
                    self.scroll_to(x, y + if forward { by } else { -by });
                }
            }
            "home" if plain => self.scroll_to(x, 0.),
            "end" if plain => self.scroll_to(x, content.1),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The wheel with Ctrl zooms about the pointer, by a quarter at most at a time
    /// (`onWheel_`, `setPinchZoomInternal_`). Without it the room scrolls.
    fn on_wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !event.modifiers.control {
            return;
        }
        cx.stop_propagation();
        if self.document().is_none() {
            return;
        }
        // A notch of the wheel is a hundred of the web's pixels, counted downward.
        let down = -unzoom(event.delta.pixel_delta(px(100.)).y);
        let by = (-down / 100.).exp().clamp(0.75, 1.25);
        let zoom = (self.zoom * by).clamp(ZOOM_FACTORS[0], ZOOM_FACTORS[ZOOM_FACTORS.len() - 1]);
        // What is under the pointer stays under it.
        let origin = self.origin.get();
        let at = (
            unzoom(event.position.x) - origin.0,
            unzoom(event.position.y) - origin.1,
        );
        let (x, y) = self.scrolled();
        let by = zoom / self.zoom;
        self.zoom = zoom;
        self.scroll_to((x + at.0) * by - at.0, (y + at.1) * by - at.1);
        cx.notify();
    }

    /// A button of the toolbar.
    fn tool(
        &self,
        id: &'static str,
        glyph: &'static str,
        title: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        on_click: fn(&mut Self, &mut Window, &mut Context<Self>),
    ) -> AnyElement {
        let mut color = hex(colors::ICON);
        if !enabled {
            color = alpha(color, colors::DISABLED);
        }
        let mut tool = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(TOOL))
            .rounded_full()
            .child(icon(glyph, TOOL_ICON, color))
            .tooltip(Tooltip::text(title));
        if enabled {
            tool = tool
                .cursor_pointer()
                .hover(|style| style.bg(tint(colors::HOVER)))
                .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)));
        }
        if id == "pdf-more" && self.menu {
            tool = tool.bg(tint(colors::PRESSED));
        }
        tool.into_any_element()
    }

    fn separator(before: f32, after: f32) -> AnyElement {
        div()
            .flex_none()
            .ml(px(before))
            .mr(px(after))
            .w(px(1.))
            .h(px(20.))
            .bg(tint(colors::SEPARATOR))
            .into_any_element()
    }

    /// What is typed in a field: all of it marked when it is selected, and else the caret
    /// where it is. `shown` makes the text of some of its letters.
    fn typed_line(
        typed: &Typed,
        focused: bool,
        (size, line): (f32, f32),
        (ink, caret): (Hsla, Hsla),
        shown: &dyn Fn(&[char]) -> String,
    ) -> Div {
        if typed.all && focused {
            return div().bg(hex(colors::SELECTED)).child(words(
                shown(&typed.text),
                size,
                line,
                hex(colors::SELECTED_TEXT),
            ));
        }
        let at = typed.caret.min(typed.text.len());
        div()
            .flex()
            .child(words(shown(&typed.text[..at]), size, line, ink))
            .when(focused, |written| {
                // The caret takes no room of its own.
                written.child(
                    div().relative().w(px(0.)).h(px(line)).child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(0.))
                            .w(px(1.))
                            .h(px(line))
                            .bg(caret),
                    ),
                )
            })
            .child(words(shown(&typed.text[at..]), size, line, ink))
    }

    /// The page number or the zoom: what it is now, or what is being typed.
    fn field(
        &self,
        field: Field,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ink = hex(colors::TEXT);
        let (id, title) = match field {
            Field::Zoom => ("pdf-zoom-level", "Zoom level"),
            _ => ("pdf-page-number", "Page number"),
        };
        let handle = &self.fields[field as usize];
        let focused = handle.is_focused(window);
        let typed = self
            .editing
            .as_ref()
            .filter(|(editing, _)| *editing == field && focused);
        let written = match typed {
            Some((_, typed)) => {
                Self::typed_line(typed, true, (TEXT, FIELD_HEIGHT), (ink, ink), &|letters| {
                    letters.iter().collect()
                })
            }
            None => div().child(words(self.field_text(field), TEXT, FIELD_HEIGHT, ink)),
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .track_focus(handle)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(width))
            .h(px(FIELD_HEIGHT))
            .overflow_hidden()
            .bg(tint(colors::FIELD))
            .cursor_text()
            .child(written)
            .tooltip(Tooltip::text(title))
            .on_click(cx.listener(move |this, _, window, cx| this.edit(field, window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_field_key(field, event, window, cx);
            }))
            .into_any_element()
    }

    fn render_toolbar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let ink = hex(colors::TEXT);
        let start = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .overflow_hidden()
            .pr(px(20.))
            .child(self.tool(
                "pdf-sidebar",
                "PdfReaderMenu",
                "Toggle sidebar",
                true,
                cx,
                |this, _, cx| this.toggle_sidebar(cx),
            ))
            .child(
                div()
                    .debug_selector(|| "pdf-title".into())
                    .ml(px(16.))
                    .min_w_0()
                    .child(
                        label(self.title())
                            .family(FAMILY)
                            .weight(MEDIUM)
                            .size(TITLE)
                            .line_height(TOOLBAR_HEIGHT)
                            .color(ink),
                    ),
            );
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(TOOLBAR_HEIGHT))
            .px(px(16.))
            .bg(hex(colors::TOOLBAR))
            .child(start);
        // Until the document is open there is nothing to page through or to save: the
        // middle and the end keep their room and are not shown, so the title is cut where
        // it always is.
        let hidden = self.document().is_none();
        let digits = self.page_count().to_string().len().max(2) as f32;
        let number_width = digits * DIGIT + 1.;
        let fit = match self.next_fit {
            Fit::Page => ("PdfReaderFitPageHeight", "Fit to page"),
            Fit::Width => ("PdfReaderFitPageWidth", "Fit to width"),
        };
        let center = div()
            .flex()
            .flex_none()
            .items_center()
            .child(self.field(Field::Page, number_width + 8., window, cx))
            .child(div().mx(px(4.)).child(words("/", TEXT, FIELD_HEIGHT, ink)))
            .child(
                div()
                    .flex()
                    .justify_center()
                    .w(px(number_width))
                    .child(words(
                        self.page_count().to_string(),
                        TEXT,
                        FIELD_HEIGHT,
                        ink,
                    )),
            )
            .child(Self::separator(20., 4.))
            .child(self.tool(
                "pdf-zoom-out",
                "PdfReaderRemove",
                "Zoom out",
                self.zoom > ZOOM_FACTORS[0],
                cx,
                |this, _, cx| this.zoom_out(cx),
            ))
            .child(
                div()
                    .mx(px(4.))
                    .child(self.field(Field::Zoom, 5. * DIGIT + 9., window, cx)),
            )
            .child(self.tool(
                "pdf-zoom-in",
                "PdfReaderAdd",
                "Zoom in",
                self.zoom < ZOOM_FACTORS[ZOOM_FACTORS.len() - 1],
                cx,
                |this, _, cx| this.zoom_in(cx),
            ))
            .child(Self::separator(4., 12.))
            .child(self.tool("pdf-fit", fit.0, fit.1, true, cx, |this, _, cx| {
                this.toggle_fit(cx);
            }))
            .child(self.tool(
                "pdf-rotate",
                "PdfReaderRotateCcw",
                "Rotate counterclockwise",
                true,
                cx,
                |this, _, cx| this.rotate(cx),
            ))
            .child(Self::separator(12., 6.))
            // Drawing on a page, and with it undoing and redoing, is not here: nothing
            // writes into the file (docs/parity/sftp.md).
            .child(self.tool(
                "pdf-draw",
                "PdfReaderGesture",
                "Draw",
                false,
                cx,
                |_, _, _| {},
            ))
            .child(Self::separator(6., 6.))
            .child(self.tool("pdf-undo", "PdfReaderUndo", "Undo", false, cx, |_, _, _| {}))
            .child(self.tool("pdf-redo", "PdfReaderRedo", "Redo", false, cx, |_, _, _| {}));
        let end = div()
            .flex()
            .flex_1()
            .items_center()
            .justify_end()
            .pl(px(20.))
            .child(self.tool(
                "pdf-download",
                "PdfReaderDownload",
                "Download",
                true,
                cx,
                |_, _, cx| cx.emit(PdfViewEvent::Download),
            ))
            .child(div().ml(px(4.)).child(self.tool(
                "pdf-print",
                "PdfReaderPrint",
                "Print",
                false,
                cx,
                |_, _, _| {},
            )))
            .child(div().ml(px(4.)).child(self.tool(
                "pdf-more",
                "PdfReaderMoreVert",
                "More actions",
                true,
                cx,
                |this, _, cx| this.toggle_menu(cx),
            )));
        bar.child(center.when(hidden, |center| center.invisible()))
            .child(end.when(hidden, |end| end.invisible()))
            .into_any_element()
    }

    /// The menu behind the three dots: under the button, its right edge on the button's.
    fn render_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let ink = hex(colors::MENU_TEXT);
        let row = |id: &'static str, checked: bool, text: &'static str, enabled: bool| {
            let mut ink = ink;
            if !enabled {
                ink = alpha(ink, colors::DISABLED);
            }
            // A row with its check mark is half a pixel higher, as the mark's line is.
            let mut row = div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .h(px(MENU_ROW + if checked { 0.5 } else { 0. }))
                .pl(px(12.))
                .pr(px(16.))
                .child(
                    // The mark is wider than its place and reaches into the gap.
                    div()
                        .flex_none()
                        .w(px(16.))
                        .h(px(TOOL_ICON))
                        .mr(px(12.))
                        .when(checked, |mark| {
                            mark.child(icon("PdfReaderCheckSmall", TOOL_ICON, ink))
                        }),
                )
                .child(words(text, TEXT, MENU_ROW, ink));
            if enabled {
                row = row
                    .cursor_pointer()
                    .hover(|style| style.bg(hex(colors::MENU_POINTED)));
            }
            row
        };
        let [near, far] = colors::MENU_SHADOWS;
        let menu = div()
            .id("pdf-menu")
            .debug_selector(|| "pdf-menu".into())
            .occlude()
            .absolute()
            .top(px(TOOLBAR_HEIGHT / 2. + TOOL / 2.))
            .right(px(16.))
            .py(px(MENU_EDGE))
            .rounded(px(4.))
            .bg(hex(colors::MENU))
            .shadow(vec![
                BoxShadow {
                    color: tint(near),
                    offset: point(px(0.), px(1.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: false,
                },
                BoxShadow {
                    color: tint(far),
                    offset: point(px(0.), px(3.)),
                    blur_radius: px(6.),
                    spread_radius: px(2.),
                    inset: false,
                },
            ])
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = false;
                cx.notify();
            }))
            .child(
                row("pdf-two-pages", self.two_up, "Two page view", true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.menu = false;
                        this.toggle_two_pages(cx);
                    },
                )),
            )
            .child(
                row("pdf-annotations", self.annotations, "Annotations", true).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.menu = false;
                        this.toggle_annotations(cx);
                    }),
                ),
            )
            .child(div().my(px(6.5)).h(px(1.)).bg(tint(colors::MENU_LINE)))
            // Chromium offers "Present" only to a reader that fills its window: where the
            // client shows it, the row is there and cannot be chosen.
            .child(row("pdf-present", false, "Present", false))
            .child(
                row("pdf-properties", false, "Document properties", true)
                    .on_click(cx.listener(|this, _, _, cx| this.show_properties(true, cx))),
            );
        deferred(menu).with_priority(1).into_any_element()
    }

    fn render_thumbnails(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.thumbnail_rows();
        let height = rows.last().map_or(0., |(top, thumbnail)| {
            top + THUMBNAIL_ABOVE + thumbnail.shown.1 + THUMBNAIL_BELOW + TEXT
        }) + THUMBNAIL_ABOVE;
        let room = unzoom(self.thumbnails.bounds().size.height);
        let scrolls = room > 0. && height > room;
        let ink = hex(colors::TEXT);
        let mut column = div()
            .flex()
            .flex_col()
            .items_center()
            .pb(px(THUMBNAIL_ABOVE));
        for (page, (_, thumbnail)) in rows.iter().enumerate() {
            let size = thumbnail.shown;
            let current = page == self.page;
            let mut paper = div()
                .id(("pdf-thumbnail", page))
                .debug_selector(move || format!("pdf-thumbnail-{page}"))
                .relative()
                .flex_none()
                .w(px(size.0))
                .h(px(size.1))
                .overflow_hidden()
                .bg(hex(colors::PAPER))
                .cursor_pointer()
                .tooltip(Tooltip::text(format!("Thumbnail for page {}", page + 1)))
                .on_click(cx.listener(move |this, _, _, cx| this.go_to_page(page, cx)));
            if let Some(held) = self.drawn.get(&(Kind::Thumbnail, page)) {
                // The drawing has a few pixels more than its place: it is given the
                // place's size, or it would take its own.
                let image = img(ImageSource::Render(held.image.clone()))
                    .w(px(size.0))
                    .h(px(size.1))
                    .object_fit(ObjectFit::Fill);
                paper = paper.child(
                    div()
                        .w(px(size.0))
                        .h(px(size.1))
                        .opacity(if current { 1. } else { 0.5 })
                        .hover(|style| style.opacity(0.7))
                        .child(image),
                );
            }
            let ring = div()
                .absolute()
                .top(px(-THUMBNAIL_RING))
                .left(px(-THUMBNAIL_RING))
                .w(px(size.0 + 2. * THUMBNAIL_RING))
                .h(px(size.1 + 2. * THUMBNAIL_RING))
                .bg(hex(colors::CURRENT));
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(px(THUMBNAIL_ABOVE))
                    .child(
                        div()
                            .relative()
                            .mb(px(THUMBNAIL_BELOW))
                            .when(current, |around| around.child(ring))
                            .child(paper),
                    )
                    .child(words((page + 1).to_string(), TEXT, TEXT, ink)),
            );
        }
        let mut side = div()
            .debug_selector(|| "pdf-sidebar-column".into())
            .flex()
            .flex_none()
            .w(px(SIDEBAR_WIDTH + 1.))
            .h_full()
            .border_r_1()
            .border_color(hex(colors::BORDER))
            .bg(hex(colors::ROOM))
            .child(
                div()
                    .id("pdf-thumbnails")
                    .debug_selector(|| "pdf-thumbnails".into())
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.thumbnails)
                    .child(column),
            );
        if scrolls {
            side = side.child(div().flex_none().w(px(SCROLLBAR)).h_full().child(
                ReaderScroll::new("pdf-thumbnails-scroll", &self.thumbnails, true),
            ));
        }
        side.into_any_element()
    }

    /// The shadow of a page, which is within `around` (left, top, right and bottom in
    /// device pixels of the sheet): its corners and its sides. The paper lies on it.
    fn shadow_of(&mut self, page: usize, around: [i32; 4]) -> Vec<AnyElement> {
        let density = self.density;
        let scale = f64::from(self.zoom * density);
        let insets = page_insets(page, self.page_count(), self.two_up)
            .map(|inset| (f64::from(inset) * scale - 1e-3).ceil().max(0.) as u32);
        let depth = shadow_depth(insets);
        if self.shadow.as_ref().map(|(held, _)| *held) != Some(depth) {
            self.shadow = Some((depth, shadow_pieces(depth)));
        }
        let Some((_, pieces)) = &self.shadow else {
            return Vec::new();
        };
        let deep = depth as i32;
        let [x0, y0, x1, y1] = around;
        let (wide, high) = (x1 - x0 - 2 * deep, y1 - y0 - 2 * deep);
        // A page too small for its corners has no shadow to speak of.
        if wide < 0 || high < 0 {
            return Vec::new();
        }
        let places = [
            (x0, y0, deep, deep),
            (x1 - deep, y0, deep, deep),
            (x0, y1 - deep, deep, deep),
            (x1 - deep, y1 - deep, deep, deep),
            (x0, y0 + deep, deep, high),
            (x0 + deep, y0, wide, deep),
            (x1 - deep, y0 + deep, deep, high),
            (x0 + deep, y1 - deep, wide, deep),
        ];
        let css = |at: i32| px(at as f32 / density);
        pieces
            .iter()
            .zip(places)
            .map(|(piece, (x, y, width, height))| {
                img(ImageSource::Render(piece.clone()))
                    .absolute()
                    .left(css(x))
                    .top(css(y))
                    .w(css(width))
                    .h(css(height))
                    .object_fit(ObjectFit::Fill)
                    .into_any_element()
            })
            .collect()
    }

    fn render_pages(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let (probe, origin) = (self.room.clone(), self.origin.clone());
        let was = probe.get();
        let entity = cx.entity();
        let mut room = div()
            .id("pdf-room")
            .debug_selector(|| "pdf-room".into())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(hex(colors::PAGES))
            .on_scroll(cx.listener(Self::on_wheel))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        let size = (unzoom(bounds.size.width), unzoom(bounds.size.height));
                        probe.set(Some(size));
                        origin.set((unzoom(bounds.origin.x), unzoom(bounds.origin.y)));
                        // The first measure, or another room: the pages are fitted anew
                        // once this frame is drawn.
                        if was != Some(size) {
                            window.on_next_frame(move |_, cx| {
                                entity.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        let (Some(size), true) = (was, self.document().is_some()) else {
            return room.into_any_element();
        };
        let layout = self.layout();
        if !self.sized {
            // A document opens as wide as its room, and no larger than life
            // (`setDocumentDimensions`); after that it keeps its zoom.
            self.sized = true;
            self.zoom = fitting_zoom(&layout, Fit::Width, 0, size).min(1.);
        }
        if self.fitted != Some(size) {
            // Another room: a document that is fitted is fitted anew (`resize_`).
            self.fitted = Some(size);
            self.refit();
        }
        let zoom = self.zoom;
        let content = layout.content(zoom);
        // Which scrollbars the document needs: one may ask for the other.
        let mut down = content.1 > size.1;
        let across = content.0 > size.0 - if down { SCROLLBAR } else { 0. };
        down |= across && content.1 > size.1 - SCROLLBAR;
        let view = (
            size.0 - if down { SCROLLBAR } else { 0. },
            size.1 - if across { SCROLLBAR } else { 0. },
        );
        let reach = ((content.0 - view.0).max(0.), (content.1 - view.1).max(0.));
        let (x, y) = self.scrolled();
        let (x, y) = (x.min(reach.0), y.min(reach.1));
        // The page the toolbar names is the one most of which is in the room, scrollbars
        // and all.
        let page = layout.most_visible(PageRect {
            x: x / zoom,
            y: y / zoom,
            width: size.0 / zoom,
            height: size.1 / zoom,
        });
        if page != self.page {
            self.page = page;
            self.show_thumbnail(page);
        }
        // Chromium puts every page on whole device pixels, and a document narrower than
        // its room in the middle of it (`RecalculateAreas`).
        let density = self.density;
        let scale = zoom * density;
        let wide = (f64::from(layout.width) * f64::from(scale) - 1e-3).ceil() as i32;
        let aside = (((view.0 * density).round() as i32 - wide) / 2).max(0);
        self.sync(&layout, (x, y, view.0, view.1), aside, cx);
        let css = |at: i32| px(at as f32 / density);
        let mut sheet = div()
            .relative()
            .flex_none()
            .w(px(content.0.max(view.0)))
            .h(px(content.1));
        let count = layout.pages.len();
        let shown = layout.in_view(y / zoom, (y + view.1) / zoom);
        let around = shown.start.saturating_sub(1)..(shown.end + 1).min(count);
        for page in around {
            let insets = page_insets(page, count, self.two_up);
            let mut on = on_screen(layout.pages[page], insets, scale);
            for rect in [&mut on.shadow, &mut on.paper, &mut on.drawing] {
                rect[0] += aside;
                rect[2] += aside;
            }
            sheet = sheet.children(self.shadow_of(page, on.shadow));
            let (left, top) = (on.drawing[0] - on.paper[0], on.drawing[1] - on.paper[1]);
            let mut paper = div()
                .debug_selector(move || format!("pdf-page-{page}"))
                .absolute()
                .left(css(on.paper[0]))
                .top(css(on.paper[1]))
                .w(css(on.paper[2] - on.paper[0]))
                .h(css(on.paper[3] - on.paper[1]))
                .overflow_hidden()
                .bg(hex(colors::PAPER));
            if let Some(held) = self.drawn.get(&(Kind::Page, page)) {
                paper = paper.child(
                    img(ImageSource::Render(held.image.clone()))
                        .absolute()
                        .left(css(left))
                        .top(css(top))
                        .w(css(on.drawing[2] - on.drawing[0]))
                        .h(css(on.drawing[3] - on.drawing[1]))
                        .object_fit(ObjectFit::Fill),
                );
            }
            if let Some(held) = self.drawn.get(&(Kind::Part, page))
                && let Some([x, y, width, height]) = held.draw.clip
            {
                paper = paper.child(
                    img(ImageSource::Render(held.image.clone()))
                        .absolute()
                        .left(css(left + x as i32))
                        .top(css(top + y as i32))
                        .w(css(width as i32))
                        .h(css(height as i32))
                        .object_fit(ObjectFit::Fill),
                );
            }
            sheet = sheet.child(paper);
        }
        room = room.child(
            div()
                .id("pdf-pages")
                .debug_selector(|| "pdf-pages".into())
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .w(px(view.0))
                .h(px(view.1))
                .overflow_scroll()
                .track_scroll(&self.pages)
                .child(sheet),
        );
        if down {
            room = room.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .right(px(0.))
                    .w(px(SCROLLBAR))
                    .h(px(view.1))
                    .child(ReaderScroll::new("pdf-pages-down", &self.pages, true)),
            );
        }
        if across {
            room = room.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .bottom(px(0.))
                    .w(px(view.0))
                    .h(px(SCROLLBAR))
                    .child(ReaderScroll::new("pdf-pages-across", &self.pages, false)),
            );
        }
        if down && across {
            room = room.child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .size(px(SCROLLBAR))
                    .bg(hex(colors::SCROLL_TRACK)),
            );
        }
        room.into_any_element()
    }
}

impl Render for PdfView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.blurs.is_none() {
            // A field that is left takes what was typed, as a field of a page does.
            let blur = |field: Field, this: &Self, window: &mut Window, cx: &mut Context<Self>| {
                cx.on_blur(&this.fields[field as usize], window, move |this, _, cx| {
                    if this
                        .editing
                        .as_ref()
                        .is_some_and(|(editing, _)| *editing == field)
                    {
                        this.commit(cx);
                    }
                })
            };
            self.blurs = Some([
                blur(Field::Page, self, window, cx),
                blur(Field::Zoom, self, window, cx),
            ]);
        }
        self.density = window.scale_factor() * interface_zoom();
        if matches!(self.stage, Stage::Locked) && !self.asked {
            // The password is typed without a click first (`autofocus`).
            self.asked = true;
            window.focus(&self.fields[Field::Password as usize], cx);
        }
        let pages = self.render_pages(cx);
        let mut body = div().flex().flex_1().min_h_0();
        body = if self.sidebar {
            body.child(self.render_thumbnails(cx))
        } else {
            // The line of a sidebar that is shut stays, in the color of the pages' room.
            body.child(div().flex_none().w(px(1.)).h_full().bg(hex(colors::PAGES)))
        };
        let mut reader = div()
            .id("pdf-reader")
            .debug_selector(|| "pdf-reader".into())
            .track_focus(&self.focus)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key))
            .child(self.render_toolbar(window, cx))
            .child(body.child(pages));
        if self.menu {
            reader = reader.child(self.render_menu(cx));
        }
        reader.children(self.render_dialog(window, cx))
    }
}
