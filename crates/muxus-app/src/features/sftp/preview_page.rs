//! A file shown as itself, and the page that stands where a file cannot be shown: port of
//! `client/src/components/FilePreview.tsx` (`FilePreview`, `FileFallback`) with the header
//! and the ways out `RemoteEditorWorkspace.tsx` gives them.
//!
//! Pictures and fonts are drawn here, a PDF is read in its reader and a sound file is played
//! by its player. Video has no player in this app: it gets the same page as a file the
//! editor turned down, which hands it to the programs of this computer (**Open with default
//! program**, **Open with…**, **Show in file manager**, **Download**).
//!
//! The page is a view for the editor's tab strip: [`FilePreviewPage::new`] with the file and
//! what the tab offers ([`PreviewHooks`]). [`shows_file`], [`also_text`] and [`stands_in_for`]
//! say which files it takes.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use muxus_core::api::{LocalOpenTarget, SftpEntryType};
use muxus_ssh::sftp::local::local_native_path;
use muxus_ui::color::hex;
use muxus_ui::gpui_kit::{
    AnyElement, App, AppContext, Bounds, Context, DevicePixels, Entity, Font, FontFeatures,
    FontStyle, FontWeight, Image, ImageFormat, ImageSource, InteractiveElement, IntoElement,
    ObjectFit, ParentElement, ParsedSvg, Pixels, Render, RenderImage, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, StyledText, Subscription, SvgSize, Task,
    TextRun, Window, canvas, div, fill, img, point, px, size,
};
use muxus_ui::label::{label, paragraph};
use muxus_ui::theme::{ActiveTheme, Status, Theme, fonts};
use muxus_ui::widgets::button::ButtonColor;
use muxus_ui::widgets::progress::CircularProgress;
use muxus_ui::widgets::progress::{linear_progress_determinate, linear_progress_indeterminate};
use muxus_ui::widgets::{Button, IconButton, Tooltip};

use super::copy::is_local_side;
use super::download::{DownloadSink, local_file_name};
use super::download_file::{PickedDownload, PickedSink};
use super::file_preview::{
    FileFallbackReason, FilePreviewFormat, FilePreviewKind, MAX_PREVIEW_BYTES, editor_refusal,
    file_fallback_text, file_preview_format,
};
use super::format::format_size;
use super::icons::file_type_icon_scaled;
use super::local_open::{self, DownloadedFile, OpenWithChooser, RemoteFile};
use super::open_with::{OpenWithDialog, OpenWithEvent, PICKED_PREFIX};
use super::palette::{PICTURE_SQUARE, PICTURE_SQUARES_DARK, PICTURE_SQUARES_LIGHT};
use super::pdf_view::{PdfView, PdfViewEvent};
use super::picture::{Decoded, decoded_picture, enlarged};
use super::services::{notify, services};
use super::sound_view::{SoundView, SoundViewEvent};
use super::video_view::{VideoView, VideoViewEvent};

/// Something the tab around the page does for it.
pub type Hook = Rc<dyn Fn(&mut Window, &mut App)>;
/// Something the page asks of its host.
pub type Asked = Rc<dyn Fn(&App) -> bool>;

/// What the tab around the page offers.
#[derive(Clone, Default)]
pub struct PreviewHooks {
    /// Show the file as text instead (**Edit as text**, **Open as text**).
    pub show_as_text: Option<Hook>,
    /// Save the unsaved files of the other tabs.
    pub save_all: Option<Hook>,
    /// Whether another tab has an unsaved file now; where nothing says, one has as long as
    /// `save_all` is there.
    pub unsaved: Option<Asked>,
    /// Ask the file's server for its text again, where the page stands in for a file the
    /// editor turned down (**Reload**).
    pub reload: Option<Hook>,
    /// Close the tab.
    pub close: Option<Hook>,
}

/// Why the editor turned a file down: the code and the message of its server's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused {
    pub code: Option<String>,
    pub message: String,
}

/// A file to show.
pub struct FilePreviewRequest {
    /// The connection the file is on, `local` for this computer's; none while the session is
    /// not connected.
    pub conn_id: Option<String>,
    /// The file's path, as a file browser writes it.
    pub path: String,
    /// The session's name, for the copy a program opens.
    pub host: Option<String>,
    /// Set where the page stands in for a file the editor turned down.
    pub refused: Option<Refused>,
    pub hooks: PreviewHooks,
}

/// Whether a file is shown as itself rather than as text (`filePreviewFormat`).
pub fn shows_file(path: &str) -> bool {
    file_preview_format(base_name(path)).is_some()
}

/// Whether a file shown as itself can also be edited as text, as an SVG can.
pub fn also_text(path: &str) -> bool {
    file_preview_format(base_name(path)).is_some_and(|format| format.text)
}

/// Whether the page stands in for a file the editor's server answered `code` for.
pub fn stands_in_for(code: Option<&str>) -> bool {
    editor_refusal(code).is_some()
}

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageZoom {
    Fit,
    Actual,
    Fill,
}

/// What a page shows, for whoever looks at it from outside.
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewState {
    Loading,
    Picture,
    Typeface,
    /// A PDF in its reader.
    Document,
    /// A sound file in its player.
    Sound,
    /// A video file in its player.
    Video,
    Fallback(FileFallbackReason),
    Failed(String),
}

enum Shown {
    /// Being fetched: how much has arrived, of how much.
    Loading {
        loaded: u64,
        total: Option<u64>,
    },
    Picture(Picture),
    /// A typeface, as its file names it.
    Typeface(Typeface),
    /// A PDF, in the reader that draws its pages.
    Document(Entity<PdfView>),
    /// A sound file, in the player that plays it.
    Sound(Entity<SoundView>),
    /// A video file, in the player that plays it.
    Film(Entity<VideoView>),
    /// What stands where the file cannot be shown.
    Fallback(FileFallbackReason),
    /// The file could not be fetched: trying again may show it.
    Failed(String),
}

/// A picture as it was made for a size on the screen, in pixels of the screen.
type Drawn = ((u32, u32), Arc<RenderImage>);

/// A picture to draw.
#[derive(Clone)]
struct Picture {
    source: ImageSource,
    /// Its own size; a drawing has none.
    size: Option<(u32, u32)>,
    /// Some of it lets through what is behind it.
    transparent: bool,
    /// Its pixels, where it is made of pixels, and its drawing, where it is a drawing.
    pixels: Option<Arc<RenderImage>>,
    drawing: Option<Rc<ParsedSvg>>,
    /// What was last made of it for the size it is drawn at, in pixels of the screen: a
    /// drawing in exactly that size, or a picture enlarged without smoothing.
    drawn: Rc<RefCell<Option<Drawn>>>,
}

/// The bytes of a file as they were fetched.
#[derive(Clone)]
struct Fetched {
    bytes: Arc<Vec<u8>>,
    mtime_ms: Option<i64>,
}

/// What a video said of itself when it was open.
struct FilmOpened {
    /// The size of its pictures, where it has any that are decoded.
    size: Option<(u32, u32)>,
    controls: Option<Entity<SoundView>>,
}

pub struct FilePreviewPage {
    conn_id: Option<String>,
    path: String,
    name: String,
    host: Option<String>,
    refused: Option<Refused>,
    hooks: PreviewHooks,
    format: Option<FilePreviewFormat>,
    shown: Shown,
    fetched: Option<Fetched>,
    zoom: ImageZoom,
    /// Of a video that is open: the size of its pictures, and its controls.
    film: Option<FilmOpened>,
    /// The room the picture has, to tell whether it was scaled down.
    room: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// A program is being started for the file.
    opening: bool,
    open_with: Option<(Entity<OpenWithDialog>, Subscription)>,
    load: Option<Task<()>>,
    /// What a PDF's reader or a sound's player asks of the page.
    reader: Option<Subscription>,
}

impl From<Decoded> for Picture {
    fn from(decoded: Decoded) -> Self {
        Self {
            source: ImageSource::Render(decoded.image.clone()),
            size: Some(decoded.size),
            transparent: decoded.transparent,
            pixels: Some(decoded.image),
            drawing: None,
            drawn: Rc::default(),
        }
    }
}

/// The lines a text takes in a width, broken where the engine breaks it: between words, the
/// space at the end of a line hanging over its edge, and inside a word only where the word
/// alone is too long for a line (`overflowWrap: 'anywhere'`).
fn broken(text: &str, width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let longer = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if measure(&longer) <= width {
            line = longer;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        line = word.to_string();
        while measure(&line) > width {
            // As many of its letters as fit, and one at least.
            let fits = line
                .char_indices()
                .map(|(at, letter)| at + letter.len_utf8())
                .take_while(|end| measure(&line[..*end]) <= width)
                .last();
            let end = fits.unwrap_or_else(|| line.chars().next().map_or(0, char::len_utf8));
            if end == 0 || end >= line.len() {
                break;
            }
            let rest = line.split_off(end);
            lines.push(std::mem::replace(&mut line, rest));
        }
    }
    lines.push(line);
    lines
}

/// The first of Chromium's standard fonts that this system has.
fn standard_font(window: &Window) -> Option<SharedString> {
    static FOUND: OnceLock<Option<&'static str>> = OnceLock::new();
    let found = FOUND.get_or_init(|| {
        let have = window.text_system().all_font_names();
        STANDARD_FONTS
            .into_iter()
            .find(|family| have.iter().any(|name| name == family))
    });
    found.map(SharedString::from)
}

/// How large a picture is drawn while it is made to fit: never larger than it is, and
/// within the room.
fn fitted(natural: (u32, u32), room: (f32, f32)) -> (f32, f32) {
    let (width, height) = (natural.0 as f32, natural.1 as f32);
    if width <= 0. || height <= 0. {
        return (0., 0.);
    }
    let scale = (room.0 / width).min(room.1 / height).clamp(0., 1.);
    (width * scale, height * scale)
}

/// A font file's face: what to ask the text system for to get this file's letters.
#[derive(Clone, Debug, PartialEq)]
pub struct Typeface {
    pub family: SharedString,
    pub weight: f32,
    pub italic: bool,
    /// The signs of the page's lines that the font has none for.
    pub lacks: Arc<BTreeSet<char>>,
}

/// A font file as the text system reads it: a WOFF or WOFF2 file is unpacked into the
/// OpenType font it wraps (the engine's `FontFace` does the same with the bytes it is given).
/// `None` for a wrapper that is broken.
pub fn font_bytes(bytes: &[u8]) -> Option<Cow<'_, [u8]>> {
    match bytes.get(..4) {
        Some(b"wOFF") => wuff::decompress_woff1(bytes).ok().map(Cow::Owned),
        Some(b"wOF2") => wuff::decompress_woff2(bytes).ok().map(Cow::Owned),
        _ => Some(Cow::Borrowed(bytes)),
    }
}

/// The face a font file holds: its family (the typographic one where it names one), its
/// weight and whether it slants.
pub fn typeface(bytes: &[u8]) -> Option<Typeface> {
    let face = ttf_parser::Face::parse(bytes, 0).ok()?;
    Some(Typeface {
        family: font_family(&face)?.into(),
        weight: f32::from(face.weight().to_number()),
        italic: face.is_italic(),
        lacks: Arc::new(
            SPECIMEN_GLYPHS
                .iter()
                .chain([&SPECIMEN_LINE])
                .flat_map(|line| line.chars())
                .filter(|sign| face.glyph_index(*sign).is_none())
                .collect(),
        ),
    })
}

fn font_family(face: &ttf_parser::Face<'_>) -> Option<String> {
    let named = |id: u16| {
        let names = face.names();
        let mut found = None;
        for name in names {
            if name.name_id != id || !name.is_unicode() {
                continue;
            }
            let Some(text) = name.to_string() else {
                continue;
            };
            // English (United States) where the file has it.
            if name.language_id == 0x0409 {
                return Some(text);
            }
            found.get_or_insert(text);
        }
        found
    };
    // The family as programs list it comes first: it is the one the text system files the
    // face under.
    named(ttf_parser::name_id::FAMILY).or_else(|| named(ttf_parser::name_id::TYPOGRAPHIC_FAMILY))
}

/// The room left around a picture that is made to fit.
const PICTURE_MARGIN: f32 = 16.;

/// Chromium's standard font (`Times New Roman`, on macOS `Times`) and the fonts a Linux
/// system has in its place.
const STANDARD_FONTS: [&str; 6] = [
    "Times New Roman",
    "Times",
    "Liberation Serif",
    "Tinos",
    "Nimbus Roman",
    "DejaVu Serif",
];
const SPECIMEN_SIZES: [f32; 5] = [48., 32., 24., 18., 14.];
const SPECIMEN_LINE: &str = "The quick brown fox jumps over the lazy dog";
const SPECIMEN_GLYPHS: [&str; 3] = [
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "abcdefghijklmnopqrstuvwxyz",
    "0123456789 .,:;!? @#&%$ ()[]{} +-=/*<>",
];

/// Squares behind a picture, so what is transparent reads as transparent.
fn picture_squares(theme: &Theme) -> impl IntoElement {
    let (even, odd) = if theme.mode.is_dark() {
        PICTURE_SQUARES_DARK
    } else {
        PICTURE_SQUARES_LIGHT
    };
    let (even, odd) = (hex(even), hex(odd));
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, even));
            let side = px(PICTURE_SQUARE);
            let columns = (f32::from(bounds.size.width) / PICTURE_SQUARE).ceil() as usize;
            let rows = (f32::from(bounds.size.height) / PICTURE_SQUARE).ceil() as usize;
            for row in 0..rows {
                // Every other square of a row, starting one further in on every other row.
                for column in ((row + 1) % 2..columns).step_by(2) {
                    let origin = bounds.origin + point(side * column as f32, side * row as f32);
                    let square = Bounds::new(origin, size(side, side)).intersect(&bounds);
                    window.paint_quad(fill(square, odd));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

impl FilePreviewPage {
    pub fn new(request: FilePreviewRequest, cx: &mut Context<Self>) -> Self {
        let name = base_name(&request.path).to_string();
        let mut page = Self {
            format: file_preview_format(&name),
            conn_id: request.conn_id,
            path: request.path,
            name,
            host: request.host,
            refused: request.refused,
            hooks: request.hooks,
            shown: Shown::Loading {
                loaded: 0,
                total: None,
            },
            fetched: None,
            zoom: ImageZoom::Fit,
            film: None,
            room: Rc::new(Cell::new(None)),
            opening: false,
            open_with: None,
            load: None,
            reader: None,
        };
        page.load(cx);
        page
    }

    fn is_local(&self) -> bool {
        self.conn_id.as_deref().is_some_and(is_local_side)
    }

    /// The kind of preview the file gets here: pictures, fonts and PDFs are drawn, sound
    /// and video are played.
    fn drawn(&self) -> Option<FilePreviewKind> {
        self.format.map(|format| format.kind)
    }

    /// What the page shows now.
    pub fn state(&self) -> PreviewState {
        match &self.shown {
            Shown::Loading { .. } => PreviewState::Loading,
            Shown::Picture(_) => PreviewState::Picture,
            Shown::Typeface(_) => PreviewState::Typeface,
            Shown::Document(_) => PreviewState::Document,
            Shown::Sound(_) => PreviewState::Sound,
            Shown::Film(_) => PreviewState::Video,
            Shown::Fallback(reason) => PreviewState::Fallback(*reason),
            Shown::Failed(message) => PreviewState::Failed(message.clone()),
        }
    }

    /// The reader of a PDF, once the document is open.
    pub fn reader(&self) -> Option<Entity<PdfView>> {
        match &self.shown {
            Shown::Document(reader) => Some(reader.clone()),
            _ => None,
        }
    }

    /// The player of a sound file, once the file is here.
    pub fn player(&self) -> Option<Entity<SoundView>> {
        match &self.shown {
            Shown::Sound(player) => Some(player.clone()),
            Shown::Film(_) => self.film.as_ref().and_then(|film| film.controls.clone()),
            _ => None,
        }
    }

    /// What the tab around the page offers it.
    pub fn hooks(&self) -> &PreviewHooks {
        &self.hooks
    }

    /// Something worth saying beside the file's kind, such as a picture's size.
    pub fn detail(&self) -> Option<String> {
        match &self.shown {
            Shown::Picture(Picture {
                size: Some((width, height)),
                ..
            }) => Some(format!("{width} × {height}")),
            // As the client says it of a video (`onLoadedMetadata`).
            Shown::Film(_) => self
                .film
                .as_ref()
                .and_then(|film| film.size)
                .map(|(width, height)| format!("{width} × {height}")),
            _ => None,
        }
    }

    /// **Reload**: the file is fetched anew; a file the editor turned down is asked of its
    /// server again, where the tab around the page does that.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.hooks.reload.clone().filter(|_| self.refused.is_some()) {
            Some(reload) => reload(window, cx),
            None => self.load(cx),
        }
    }

    /// Fetch the file and show it.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.fetched = None;
        self.zoom = ImageZoom::Fit;
        if let Some(refused) = &self.refused
            && let Some(refusal) = editor_refusal(refused.code.as_deref())
        {
            self.shown = Shown::Fallback(FileFallbackReason::Editor(refusal));
            cx.notify();
            return;
        }
        let Some(kind) = self.drawn() else {
            self.shown = Shown::Fallback(FileFallbackReason::PreviewFailed);
            cx.notify();
            return;
        };
        let Some(conn_id) = self.conn_id.clone() else {
            self.shown = Shown::Failed("The session is not connected.".into());
            cx.notify();
            return;
        };
        self.shown = Shown::Loading {
            loaded: 0,
            total: None,
        };
        let backend = services(cx).backend;
        let path = self.path.clone();
        let name = self.name.clone();
        let vector = self
            .format
            .is_some_and(|format| format.mime == "image/svg+xml");
        self.load = Some(cx.spawn(async move |this, cx| {
            let fetched = async {
                let stream = backend.sftp_download(&conn_id, &path).await?;
                if stream.size.is_some_and(|size| size > MAX_PREVIEW_BYTES) {
                    return Ok(None);
                }
                let (mtime_ms, total) = (stream.mtime_ms, stream.size);
                let mut bytes = Vec::with_capacity(total.unwrap_or_default() as usize);
                while let Some(chunk) = stream.next_chunk().await {
                    bytes.extend_from_slice(&chunk?);
                    // A file that grew past what its server said is still too large.
                    if bytes.len() as u64 > MAX_PREVIEW_BYTES {
                        return Ok(None);
                    }
                    let loaded = bytes.len() as u64;
                    let _ = this.update(cx, |this, cx| {
                        this.shown = Shown::Loading { loaded, total };
                        cx.notify();
                    });
                }
                Ok::<_, muxus_session::ApiError>(Some(Fetched {
                    bytes: Arc::new(bytes),
                    mtime_ms,
                }))
            }
            .await;
            let fetched = match fetched {
                Ok(Some(fetched)) => fetched,
                Ok(None) => {
                    let _ = this.update(cx, |this, cx| {
                        this.shown = Shown::Fallback(FileFallbackReason::PreviewTooLarge);
                        cx.notify();
                    });
                    return;
                }
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.shown = Shown::Failed(error.message);
                        cx.notify();
                    });
                    return;
                }
            };
            let bytes = fetched.bytes.clone();
            let shown = match kind {
                FilePreviewKind::Image if vector => {
                    // A drawing has the size it says it has, and is drawn anew at every
                    // size it is shown at.
                    let drawing = cx.update(|cx| {
                        let renderer = cx.svg_renderer();
                        let parsed = renderer.parse_svg(&bytes).ok()?;
                        // The renderer draws twice as large as it is asked to, so that it is
                        // smooth: half of that is the drawing's own size.
                        let once = renderer
                            .render_parsed(&parsed, SvgSize::ScaleFactor(0.5))
                            .ok()?;
                        let size = once.size(0);
                        let natural = |side: i32| u32::try_from(side).unwrap_or_default();
                        Some((parsed, (natural(size.width.0), natural(size.height.0))))
                    });
                    let (drawing, size) = match drawing {
                        Some((parsed, size)) => (Some(Rc::new(parsed)), Some(size)),
                        None => (None, None),
                    };
                    Some(Shown::Picture(Picture {
                        source: ImageSource::Image(Arc::new(Image::from_bytes(
                            ImageFormat::Svg,
                            bytes.to_vec(),
                        ))),
                        size,
                        transparent: drawing.is_some(),
                        pixels: None,
                        drawing,
                        drawn: Rc::default(),
                    }))
                }
                FilePreviewKind::Image => cx
                    .background_executor()
                    .spawn(async move { decoded_picture(&bytes) })
                    .await
                    .map(|decoded| Shown::Picture(decoded.into())),
                // The reader opens the document itself: it may ask for a password, or
                // say that the file is no PDF.
                FilePreviewKind::Pdf => Some(Shown::Document(cx.new(|cx| PdfView::new(bytes, cx)))),
                // The player reads the file itself, and says so where nothing decodes it.
                FilePreviewKind::Audio => {
                    Some(Shown::Sound(cx.new(|cx| SoundView::new(bytes, &name, cx))))
                }
                FilePreviewKind::Video => {
                    Some(Shown::Film(cx.new(|cx| VideoView::new(bytes, &name, cx))))
                }
                _ => {
                    let font = cx
                        .background_executor()
                        .spawn(async move {
                            let font = font_bytes(&bytes)?.into_owned();
                            Some((typeface(&font)?, font))
                        })
                        .await;
                    font.and_then(|(face, font)| {
                        // From the bytes: the typeface is this file's, whatever is installed.
                        cx.update(|cx| cx.text_system().add_fonts(vec![Cow::Owned(font)]).ok())
                            .map(|()| Shown::Typeface(face))
                    })
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.fetched = Some(fetched);
                // The reader's own download button saves the file as the page's does, and
                // its "Reload" fetches the file again.
                this.reader = match &shown {
                    Some(Shown::Document(reader)) => {
                        Some(cx.subscribe(reader, |this, _, event, cx| match event {
                            PdfViewEvent::Download => this.download(cx),
                            PdfViewEvent::Reload => this.load(cx),
                        }))
                    }
                    // The player's "Download" saves the file as the page's does; a file
                    // nothing here decodes gets the page of one that could not be shown,
                    // as the client's player says so of it (`onFailed`).
                    Some(Shown::Sound(player)) => {
                        Some(cx.subscribe(player, |this, _, event, cx| match event {
                            SoundViewEvent::Download => this.download(cx),
                            SoundViewEvent::Failed => {
                                this.shown = Shown::Fallback(FileFallbackReason::PreviewFailed);
                                cx.notify();
                            }
                            _ => {}
                        }))
                    }
                    // The same of a video; once it is open the page's header says its size.
                    Some(Shown::Film(video)) => {
                        Some(cx.subscribe(video, |this, video, event, cx| match event {
                            VideoViewEvent::Download => this.download(cx),
                            VideoViewEvent::Failed => {
                                this.shown = Shown::Fallback(FileFallbackReason::PreviewFailed);
                                cx.notify();
                            }
                            VideoViewEvent::Opened => {
                                let video = video.read(cx);
                                this.film = Some(FilmOpened {
                                    size: video.size(),
                                    controls: video.controls(),
                                });
                                cx.notify();
                            }
                        }))
                    }
                    _ => None,
                };
                // The bytes are not what the name promised, or nothing here can read them.
                this.shown = shown.unwrap_or(Shown::Fallback(FileFallbackReason::PreviewFailed));
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// This computer's files open where they are. A remote file is copied here first, and
    /// saves in the program are offered for upload back to the file.
    fn open_externally(&mut self, target: LocalOpenTarget, cx: &mut Context<Self>) {
        if self.is_local() {
            let Some(native) = local_native_path(&self.path, cfg!(windows)) else {
                return;
            };
            cx.spawn(async move |_, cx| {
                let opened = cx
                    .background_executor()
                    .spawn(async move { local_open::open_local_copy(Path::new(&native), &target) })
                    .await;
                if let Err(message) = opened {
                    cx.update(|cx| notify(Status::Error, message, cx));
                }
            })
            .detach();
            return;
        }
        let Some(conn_id) = self.conn_id.clone() else {
            return;
        };
        if self.opening {
            return;
        }
        // What is on screen is what opens: a file already fetched is not fetched twice.
        if let Some(fetched) = self.fetched.clone() {
            local_open::open_downloaded_file(
                DownloadedFile {
                    conn_id,
                    remote_path: self.path.clone(),
                    name: self.name.clone(),
                    host: self.host.clone(),
                    remote_mtime_ms: fetched.mtime_ms,
                    bytes: fetched.bytes.to_vec(),
                },
                target,
                cx,
            );
            return;
        }
        self.opening = true;
        cx.notify();
        let opened = local_open::open_remote_file(
            RemoteFile {
                conn_id,
                remote_path: self.path.clone(),
                name: self.name.clone(),
                host: self.host.clone(),
            },
            target,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let opened = opened.await;
            let _ = this.update(cx, |this, cx| {
                this.opening = false;
                cx.notify();
                if let Err(message) = opened {
                    notify(Status::Error, message, cx);
                }
            });
        })
        .detach();
    }

    /// "Open with…": the system's own chooser, the list of this computer's programs, or a
    /// program picked from its files.
    fn open_with(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match local_open::open_with_chooser() {
            Some(OpenWithChooser::System) => {
                self.open_externally(LocalOpenTarget::SystemChooser, cx)
            }
            Some(OpenWithChooser::ApplicationList) => {
                let dialog = cx.new(|cx| OpenWithDialog::new(self.name.clone(), window, cx));
                let subscription = cx.subscribe(&dialog, |this, _, event: &OpenWithEvent, cx| {
                    let event = event.clone();
                    this.open_with = None;
                    if let OpenWithEvent::Open(target) = event {
                        this.open_externally(target, cx);
                    }
                    cx.notify();
                });
                self.open_with = Some((dialog, subscription));
                cx.notify();
            }
            Some(OpenWithChooser::ProgramPicker) => {
                let picked = crate::util::file_dialog::pick_paths(
                    muxus_ui::gpui_kit::PathPromptOptions {
                        files: true,
                        directories: false,
                        multiple: false,
                        prompt: Some("Open".into()),
                    },
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    let Some(program) = picked.await.and_then(|paths| paths.into_iter().next())
                    else {
                        return;
                    };
                    let _ = this.update(cx, |this, cx| {
                        if let Err(message) = local_open::check_picked_program(&program) {
                            notify(Status::Error, message, cx);
                            return;
                        }
                        let id = format!("{PICKED_PREFIX}{}", program.display());
                        this.open_externally(LocalOpenTarget::Application { id }, cx);
                    });
                })
                .detach();
            }
            None => {}
        }
    }

    /// "Download": what is on screen is saved as it is; any other file goes to disk as it
    /// arrives, where the save dialog said before its first byte was asked for.
    fn download(&mut self, cx: &mut Context<Self>) {
        let name = self.name.clone();
        if let Some(fetched) = self.fetched.clone() {
            super::panel::save_bytes(name, fetched.bytes.to_vec(), cx);
            return;
        }
        let Some(conn_id) = self.conn_id.clone() else {
            return;
        };
        let backend = services(cx).backend;
        let path = self.path.clone();
        let target = crate::util::file_dialog::ask_save_path(
            &super::panel::downloads_dir(),
            &local_file_name(&name),
            cx,
        );
        cx.spawn(async move |_, cx| {
            let Some(target) = target.await.path().map(Path::to_path_buf) else {
                return;
            };
            let executor = cx.background_executor().clone();
            let mut sink = PickedSink::new(PickedDownload::new(target), move |work| {
                executor.spawn(async move { work() })
            })
            .named(&name);
            let saved = async {
                let stream = backend.sftp_download(&conn_id, &path).await?;
                while let Some(chunk) = stream.next_chunk().await {
                    sink.write(chunk?).await?;
                }
                sink.finish().await
            }
            .await;
            // Stopped early, nothing stays where it was to be saved.
            drop(sink);
            cx.update(|cx| match saved {
                Ok(()) => notify(Status::Success, format!("Downloaded {name}"), cx),
                Err(error) => notify(Status::Error, error.message, cx),
            });
        })
        .detach();
    }

    fn reveal(&self, cx: &mut Context<Self>) {
        if let Some(native) = local_native_path(&self.path, cfg!(windows)) {
            cx.reveal_path(Path::new(&native));
        }
    }

    fn can_open_externally(&self) -> bool {
        self.is_local() || (self.conn_id.is_some() && local_open::can_open_locally())
    }

    /// The room a picture has inside the page's margin.
    fn picture_room(&self) -> Option<(f32, f32)> {
        let room = self.room.get()?;
        Some((
            (f32::from(room.size.width) - 2. * PICTURE_MARGIN).max(0.),
            (f32::from(room.size.height) - 2. * PICTURE_MARGIN).max(0.),
        ))
    }

    /// A click on the picture: enlarged where it was scaled down to fit, filling the room
    /// where it is smaller, and back.
    fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = match (self.zoom, &self.shown) {
            (
                ImageZoom::Fit,
                Shown::Picture(Picture {
                    size: Some(natural),
                    ..
                }),
            ) => {
                let scaled_down = self.picture_room().is_some_and(|room| {
                    let (width, height) = fitted(*natural, room);
                    natural.0 as f32 > width + 1. || natural.1 as f32 > height + 1.
                });
                if scaled_down {
                    ImageZoom::Actual
                } else {
                    ImageZoom::Fill
                }
            }
            (ImageZoom::Fit, _) => ImageZoom::Fill,
            _ => ImageZoom::Fit,
        };
        cx.notify();
    }

    /// The row above the file: where it is, what it is, and what to do with it.
    fn render_header(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let caption = theme.typography.caption;
        let local = self.is_local();
        // Beside the kind: a picture's size, and how much was fetched.
        let said = match (&self.shown, self.format) {
            (Shown::Fallback(FileFallbackReason::Editor(_)), _) | (_, None) => String::new(),
            (_, Some(format)) => [
                Some(format.kind.name().to_string()),
                self.detail(),
                self.fetched
                    .as_ref()
                    .map(|fetched| format_size(Some(fetched.bytes.len() as u64))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · "),
        };
        let reload = if local {
            "Reload from disk"
        } else {
            "Reload from remote"
        };
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .min_h(px(38.))
            .px(px(10.))
            .border_b_1()
            .border_color(p.divider)
            .child(file_type_icon_scaled(&self.name, SftpEntryType::File, 1.))
            .child(
                div()
                    .id("preview-path")
                    .flex_1()
                    .min_w_0()
                    .tooltip(Tooltip::text(self.path.clone()))
                    .child(
                        label(self.path.clone())
                            .family(fonts::MONO)
                            .size(caption.size)
                            .line_height(caption.line_height)
                            .color(p.text.secondary),
                    ),
            )
            .child(
                div().mr(px(4.)).child(
                    label(said)
                        .size(caption.size)
                        .line_height(caption.line_height)
                        .color(p.text.disabled)
                        .no_truncate(),
                ),
            )
            .child(
                IconButton::new("preview-reload", "Refresh")
                    .tooltip(reload)
                    .disabled(matches!(self.shown, Shown::Loading { .. }))
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            );
        if self.format.is_some_and(|format| format.text)
            && let Some(show_as_text) = self.hooks.show_as_text.clone()
        {
            row = row.child(
                IconButton::new("preview-as-text", "CodeOutlined")
                    .tooltip("Edit as text")
                    .on_click(move |_, window, cx| show_as_text(window, cx)),
            );
        }
        if self.can_open_externally() {
            row = row.child(
                IconButton::new("preview-open", "LaunchOutlined")
                    .tooltip("Open with default program")
                    .disabled(self.opening)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_externally(LocalOpenTarget::Default, cx)
                    })),
            );
        }
        if !local {
            row = row.child(
                IconButton::new("preview-download", "DownloadOutlined")
                    .tooltip("Download")
                    .disabled(self.conn_id.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.download(cx))),
            );
        }
        // A file shown as itself has nothing to save; the other files of the strip may.
        row = row.child(
            IconButton::new("preview-save", "SaveOutlined")
                .tooltip("Save (Ctrl/Cmd+S)")
                .disabled(true),
        );
        let unsaved = self
            .hooks
            .unsaved
            .as_ref()
            .is_none_or(|unsaved| unsaved(cx));
        let save_all = self.hooks.save_all.clone().filter(|_| unsaved);
        let mut save_all_button = IconButton::new("preview-save-all", "SaveAsOutlined")
            .tooltip("Save all (Ctrl/Cmd+K, S)")
            .disabled(save_all.is_none());
        if let Some(hook) = save_all {
            save_all_button = save_all_button
                .color(ButtonColor::Primary)
                .on_click(move |_, window, cx| hook(window, cx));
        }
        row = row.child(save_all_button);
        if let Some(close) = self.hooks.close.clone() {
            row = row.child(
                IconButton::new("preview-close", "Close")
                    .on_click(move |_, window, cx| close(window, cx)),
            );
        }
        row.into_any_element()
    }

    fn render_picture(
        &self,
        picture: &Picture,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = *cx.theme();
        let probe = self.room.clone();
        let was = probe.get().map(|room| room.size);
        let entity = cx.entity().downgrade();
        let shown = img(picture.source.clone()).id("preview-picture");
        // A picture with a size of its own is laid out at the size it is drawn, so the
        // squares behind it end where it ends.
        let fit = picture
            .size
            .zip(self.picture_room())
            .map(|(natural, room)| fitted(natural, room));
        // Filling the room: as large as fits, whatever its own size.
        let filling = picture
            .size
            .zip(self.picture_room())
            .and_then(|(natural, room)| {
                let (width, height) = (natural.0 as f32, natural.1 as f32);
                let scale = (room.0 / width).min(room.1 / height);
                (scale.is_finite() && scale > 0.).then_some((width * scale, height * scale))
            });
        // The size it has on the screen, and what is drawn of it there: a drawing in
        // exactly that size, a picture larger than it is with its pixels as blocks
        // (`imageRendering: pixelated` of the room it fills).
        let laid = match (self.zoom, picture.size) {
            (ImageZoom::Actual, Some((width, height))) => Some((width as f32, height as f32)),
            (ImageZoom::Fit, Some(_)) => fit,
            (ImageZoom::Fill, Some(_)) => filling,
            _ => None,
        };
        let exact = laid.and_then(|(width, height)| {
            let scale = window.scale_factor();
            let wanted = (
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            );
            let natural = picture.size?;
            let larger = wanted.0 > natural.0 || wanted.1 > natural.1;
            if picture.drawing.is_none() && !(self.zoom == ImageZoom::Fill && larger) {
                return None;
            }
            let mut drawn = picture.drawn.borrow_mut();
            if let Some((size, image)) = &*drawn
                && *size == wanted
            {
                return Some(image.clone());
            }
            let image = match (&picture.drawing, &picture.pixels) {
                (Some(drawing), _) => cx
                    .svg_renderer()
                    .render_parsed(
                        drawing,
                        SvgSize::ExactSize(size(
                            DevicePixels(wanted.0 as i32),
                            DevicePixels(wanted.1 as i32),
                        )),
                    )
                    .ok(),
                (None, Some(pixels)) => enlarged(pixels, wanted),
                _ => None,
            }?;
            if let Some((_, old)) = drawn.replace((wanted, image.clone())) {
                // The renderer keeps what it drew: what is replaced is given back.
                cx.drop_image(old, None);
            }
            Some(image)
        });
        let shown = match exact {
            Some(image) => img(ImageSource::Render(image)).id("preview-picture"),
            None => shown,
        };
        let (shown, squares) = match (self.zoom, picture.size, fit) {
            // In reach of the scrollbars once it does not fit.
            (ImageZoom::Actual, Some((width, height)), _) => (
                shown.flex_none().w(px(width as f32)).h(px(height as f32)),
                true,
            ),
            (ImageZoom::Fit, Some(_), Some((width, height))) => {
                (shown.flex_none().w(px(width)).h(px(height)), true)
            }
            (ImageZoom::Fill, Some(_), _) if filling.is_some() => {
                let (width, height) = filling.unwrap_or_default();
                (shown.flex_none().w(px(width)).h(px(height)), false)
            }
            (ImageZoom::Fit, _, _) => (shown.size_full().object_fit(ObjectFit::ScaleDown), false),
            _ => (shown.size_full().object_fit(ObjectFit::Contain), false),
        };
        // The engine's `title`, which says what a click does now, not when the pointer came.
        let page = cx.entity().downgrade();
        let shown = shown
            .cursor_pointer()
            .tooltip(move |window, cx| {
                let fits = page
                    .upgrade()
                    .is_none_or(|page| page.read(cx).zoom == ImageZoom::Fit);
                let title = if fits {
                    "Click to enlarge"
                } else {
                    "Click to fit"
                };
                Tooltip::text(title)(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_zoom(cx)));
        let shown = if squares && picture.transparent {
            div()
                .relative()
                .flex_none()
                .child(picture_squares(&theme))
                .child(shown)
                .into_any_element()
        } else {
            shown.into_any_element()
        };
        let actual = self.zoom == ImageZoom::Actual && picture.size.is_some();
        let mut frame = div()
            .id("preview-picture-room")
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(
                canvas(
                    move |bounds, window, _| {
                        probe.set(Some(bounds));
                        // The first measure, or another room: the picture is fitted anew,
                        // once this frame is drawn (nothing is told while one is).
                        if was != Some(bounds.size) {
                            window.on_next_frame(move |_, cx| {
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        frame = if actual {
            frame.overflow_scroll()
        } else {
            frame.p(px(PICTURE_MARGIN)).items_center().justify_center()
        };
        frame.child(shown).into_any_element()
    }

    fn render_typeface(
        &self,
        face: Typeface,
        theme: &Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        // How far below the top of its line a line of text has its baseline: the leading
        // split evenly, the font's ascent and descent in whole pixels as the engine has them.
        let baseline = |font: &Font, size: f32, line_height: f32| {
            let system = window.text_system();
            let id = system.resolve_font(font);
            let ascent = f32::from(system.ascent(id, px(size))).round();
            // Below the baseline, which some platforms say as a number below nought.
            let descent = f32::from(system.descent(id, px(size))).abs().round();
            (ascent + (line_height - ascent - descent) / 2.).floor()
        };
        let sample = Font {
            family: face.family.clone(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight(face.weight),
            style: if face.italic {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        };
        let small = Font {
            family: fonts::UI.into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        };
        // The page's room, once it is known: the lines are broken here, as the engine
        // breaks them, and each is drawn as one.
        let room = self
            .room
            .get()
            .map(|room| f32::from(room.size.width) - 2. * 24.);
        // What the file has no sign for is written in the engine's own font, upright and
        // of normal weight: the renderer would take a font of its own choosing, and asks
        // nobody for a sign below 128.
        let standard = standard_font(window).map(|family| Font {
            family,
            features: FontFeatures::default(),
            fallbacks: None,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
        });
        let runs = |text: &str| {
            let mut runs: Vec<TextRun> = Vec::new();
            let mut before = None;
            for sign in text.chars() {
                let other = standard.as_ref().filter(|_| face.lacks.contains(&sign));
                match runs.last_mut() {
                    Some(run) if before == Some(other.is_some()) => run.len += sign.len_utf8(),
                    _ => runs.push(TextRun {
                        len: sign.len_utf8(),
                        font: other.unwrap_or(&sample).clone(),
                        color: p.text.primary,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }),
                }
                before = Some(other.is_some());
            }
            runs
        };
        let lettered = |size: f32, line_height: f32, text: &'static str, less: f32| {
            let wide = |text: &str| {
                let line = window.text_system().shape_line(
                    SharedString::from(text.to_string()),
                    px(size),
                    &runs(text),
                    None,
                );
                f32::from(line.width)
            };
            let lines = match room {
                Some(room) => broken(text, room - less, wide),
                None => vec![text.to_string()],
            };
            div()
                .flex()
                .flex_col()
                .font(sample.clone())
                .text_size(px(size))
                .line_height(px(line_height))
                .whitespace_nowrap()
                .children(lines.into_iter().map(|line| {
                    let runs = runs(&line);
                    div().child(StyledText::new(line).with_runs(runs))
                }))
        };
        let probe = self.room.clone();
        let was = probe.get().map(|room| room.size);
        let entity = cx.entity().downgrade();
        let caption = theme.typography.caption;
        let mut page = div()
            .id("preview-typeface")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(24.))
            .text_color(p.text.primary)
            .child(
                canvas(
                    move |bounds, window, _| {
                        probe.set(Some(bounds));
                        if was != Some(bounds.size) {
                            window.on_next_frame(move |_, cx| {
                                let _ = entity.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        for line in SPECIMEN_GLYPHS {
            page = page.child(lettered(22., 33., line, 0.));
        }
        let mut sizes = div().mt(px(24.)).flex().flex_col();
        for size in SPECIMEN_SIZES {
            // `alignItems: 'baseline'`: the first lines of the two stand on one line, so the
            // one whose baseline is higher moves down by the difference. A line too long for
            // the page goes on below (`overflowWrap: 'anywhere'`).
            let down = baseline(&sample, size, size * 1.25)
                - baseline(&small, caption.size, caption.line_height);
            sizes = sizes.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .mb(px(8.))
                    .child(
                        div()
                            .mt(px(down.max(0.)))
                            .w(px(28.))
                            .flex_none()
                            .flex()
                            .justify_end()
                            .child(
                                label(format!("{size}"))
                                    .size(caption.size)
                                    .line_height(caption.line_height)
                                    .color(p.text.disabled)
                                    .no_truncate(),
                            ),
                    )
                    .child(
                        lettered(size, size * 1.25, SPECIMEN_LINE, 28. + 16.)
                            .mt(px((-down).max(0.)))
                            .flex_1()
                            .min_w_0(),
                    ),
            );
        }
        page.child(sizes).into_any_element()
    }

    /// What stands where a file cannot be shown: what it is, why it is not here, and the
    /// ways that do open it (`FileFallback`).
    fn render_fallback(
        &self,
        reason: FileFallbackReason,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = theme.palette;
        let subtitle1 = theme.typography.subtitle1;
        let body2 = theme.typography.body2;
        let text = file_fallback_text(
            &self.name,
            reason,
            self.format.map(|format| format.kind),
            self.refused
                .as_ref()
                .map(|refused| refused.message.as_str()),
        );
        let mut ways: Vec<AnyElement> = Vec::new();
        if self.can_open_externally() {
            ways.push(
                Button::new("fallback-open", "Open with default program")
                    .contained()
                    .start_icon("LaunchOutlined")
                    .disabled(self.opening)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_externally(LocalOpenTarget::Default, cx)
                    }))
                    .into_any_element(),
            );
            if local_open::open_with_chooser().is_some() {
                ways.push(
                    Button::new("fallback-open-with", "Open with…")
                        .start_icon("AppsOutlined")
                        .disabled(self.opening)
                        .on_click(cx.listener(|this, _, window, cx| this.open_with(window, cx)))
                        .into_any_element(),
                );
            }
        }
        if self.is_local() {
            ways.push(
                Button::new("fallback-reveal", "Show in file manager")
                    .start_icon("FolderOpenOutlined")
                    .on_click(cx.listener(|this, _, _, cx| this.reveal(cx)))
                    .into_any_element(),
            );
        } else if self.conn_id.is_some() {
            ways.push(
                Button::new("fallback-download", "Download")
                    .start_icon("DownloadOutlined")
                    .on_click(cx.listener(|this, _, _, cx| this.download(cx)))
                    .into_any_element(),
            );
        }
        // A picture or a font that could not be read may still be text.
        if reason == FileFallbackReason::PreviewFailed
            && self.drawn().is_some()
            && let Some(show_as_text) = self.hooks.show_as_text.clone()
        {
            ways.push(
                Button::new("fallback-as-text", "Open as text")
                    .start_icon("CodeOutlined")
                    .on_click(move |_, window, cx| show_as_text(window, cx))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(24.))
            .child(div().flex().mb(px(12.)).child(file_type_icon_scaled(
                &self.name,
                SftpEntryType::File,
                2.4,
            )))
            .child(
                div().max_w(px(520.)).child(
                    paragraph(text.title)
                        .size(subtitle1.size)
                        .weight(subtitle1.weight)
                        .line_height(subtitle1.line_height)
                        .color(p.text.primary)
                        .center(),
                ),
            )
            .child(
                div().max_w(px(520.)).child(
                    paragraph(text.detail)
                        .size(body2.size)
                        .line_height(body2.line_height)
                        .color(p.text.secondary)
                        .center(),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .pt(px(4.))
                    .children(ways),
            )
            .into_any_element()
    }

    /// A sound file as the client shows it (`AudioViewer`): its icon, its name and under
    /// them the player, in the middle of the page.
    fn render_sound(&self, player: Entity<SoundView>, theme: &Theme) -> AnyElement {
        /// The icon as the lists draw it and how much larger it is here (`scale(2.4)`,
        /// which leaves its place in the column as small as it was); the room between the
        /// three (`spacing={2}`).
        const ICON: f32 = 19.;
        const SCALE: f32 = 2.4;
        const BETWEEN: f32 = 16.;
        let body2 = theme.typography.body2;
        let outside = ICON * (1. - SCALE) / 2.;
        div()
            .debug_selector(|| "preview-sound".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .p(px(24.))
            .child(
                div()
                    .debug_selector(|| "preview-sound-icon".into())
                    .relative()
                    .flex_none()
                    .size(px(ICON))
                    .child(div().absolute().left(px(outside)).top(px(outside)).child(
                        file_type_icon_scaled(&self.name, SftpEntryType::File, SCALE),
                    )),
            )
            .child(
                div()
                    .debug_selector(|| "preview-sound-name".into())
                    .flex_none()
                    .max_w_full()
                    .mt(px(BETWEEN))
                    .child(
                        label(self.name.clone())
                            .size(body2.size)
                            .line_height(body2.line_height)
                            .color(theme.palette.text.primary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w_full()
                    .mt(px(BETWEEN))
                    .child(player),
            )
            .into_any_element()
    }

    /// The bar under the header while the file is fetched or a program is started for it.
    fn progress_bar(&self, theme: &Theme) -> Option<AnyElement> {
        match self.shown {
            Shown::Loading {
                loaded,
                total: Some(total),
            } if total > 0 => Some(
                linear_progress_determinate(
                    theme,
                    theme.palette.primary.main,
                    (loaded as f32 / total as f32 * 100.).min(100.),
                    0.,
                )
                .into_any_element(),
            ),
            Shown::Loading { .. } => {
                Some(linear_progress_indeterminate(theme, 4.).into_any_element())
            }
            _ if self.opening => Some(linear_progress_indeterminate(theme, 4.).into_any_element()),
            _ => None,
        }
    }

    fn render_failed(&self, message: String, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let p = theme.palette;
        let body2 = theme.typography.body2;
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(24.))
            .child(
                paragraph(message)
                    .size(body2.size)
                    .line_height(body2.line_height)
                    .color(p.error.main)
                    .center(),
            )
            .child(
                Button::new("preview-try-again", "Try again")
                    .start_icon("Refresh")
                    .disabled(self.conn_id.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
            )
            .into_any_element()
    }
}

impl Render for FilePreviewPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = *cx.theme();
        let p = theme.palette;
        let caption = theme.typography.caption;
        let body = match &self.shown {
            Shown::Loading { loaded, total } => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(CircularProgress::new(
                    "preview-loading",
                    22.,
                    p.primary.main,
                ))
                .children(total.filter(|total| *total > 0).map(|total| {
                    label(format!(
                        "{} / {}",
                        format_size(Some(*loaded)),
                        format_size(Some(total))
                    ))
                    .size(caption.size)
                    .line_height(caption.line_height)
                    .color(p.text.secondary)
                    .no_truncate()
                }))
                .into_any_element(),
            Shown::Picture(picture) => self.render_picture(&picture.clone(), window, cx),
            Shown::Typeface(face) => self.render_typeface(face.clone(), &theme, window, cx),
            Shown::Document(reader) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(reader.clone())
                .into_any_element(),
            Shown::Sound(player) => self.render_sound(player.clone(), &theme),
            Shown::Film(video) => div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(video.clone())
                .into_any_element(),
            Shown::Fallback(reason) => self.render_fallback(*reason, &theme, cx),
            Shown::Failed(message) => self.render_failed(message.clone(), &theme, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background_paper)
            .font_family(fonts::UI)
            .text_color(p.text.primary)
            .child(self.render_header(&theme, cx))
            .children(self.progress_bar(&theme))
            .child(body)
            .children(self.open_with.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_files_shown_as_themselves_and_the_ones_the_editor_turns_down() {
        assert!(shows_file("/home/deploy/shot.png"));
        assert!(shows_file("/home/deploy/Inter.ttf"));
        assert!(shows_file("/home/deploy/manual.pdf"));
        assert!(!shows_file("/home/deploy/notes.txt"));
        // A drawing is a picture and text at once.
        assert!(also_text("/srv/logo.svg"));
        assert!(!also_text("/srv/shot.png"));
        assert!(stands_in_for(Some("EDITOR_BINARY_FILE")));
        assert!(!stands_in_for(Some("SFTP_STATUS")));
        assert!(!stands_in_for(None));
    }

    /// No test of the client's: the engine breaks the lines of its page itself.
    #[test]
    fn a_line_is_broken_between_words_and_inside_one_too_long() {
        let wide = |text: &str| text.chars().count() as f32 * 10.;
        assert_eq!(broken("The quick brown", 200., wide), ["The quick brown"]);
        // The space a line ends on hangs over the edge: nine letters fit ninety.
        assert_eq!(broken("The quick brown", 90., wide), ["The quick", "brown"]);
        assert_eq!(
            broken("The quick brown", 89., wide),
            ["The", "quick", "brown"]
        );
        // A word alone on its line and still too long goes on below, wherever it must.
        assert_eq!(broken("The quick", 30., wide), ["The", "qui", "ck"]);
        assert_eq!(broken("ab", 5., wide), ["a", "b"]);
        assert_eq!(broken("", 5., wide), [""]);
    }

    #[test]
    fn reads_a_picture_with_its_size_and_nothing_from_what_is_none() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(3, 2, image::Rgba([10, 20, 30, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let picture = decoded_picture(&png).expect("a picture");
        assert_eq!(picture.size, (3, 2));
        assert!(!picture.transparent);
        let mut clear = Vec::new();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 0]))
            .write_to(
                &mut std::io::Cursor::new(&mut clear),
                image::ImageFormat::Png,
            )
            .unwrap();
        assert!(decoded_picture(&clear).expect("a picture").transparent);
        assert!(decoded_picture(b"not a picture").is_none());
        assert!(typeface(b"not a font").is_none());
    }

    #[test]
    fn a_picture_is_fitted_into_its_room_and_never_enlarged() {
        assert_eq!(fitted((480, 300), (1000., 800.)), (480., 300.));
        assert_eq!(fitted((2000, 1000), (1000., 800.)), (1000., 500.));
        assert_eq!(fitted((1000, 2000), (1000., 800.)), (400., 800.));
        assert_eq!(fitted((0, 10), (1000., 800.)), (0., 0.));
    }

    #[test]
    fn a_font_file_says_its_family_its_weight_and_its_slant() {
        let fonts = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let regular = typeface(&std::fs::read(fonts.join("Inter-400.ttf")).unwrap()).unwrap();
        assert_eq!(regular.family.as_ref(), "Inter");
        assert_eq!((regular.weight, regular.italic), (400., false));
        // It has every sign of the page's lines.
        assert!(regular.lacks.is_empty());
        let slanted =
            typeface(&std::fs::read(fonts.join("JetBrainsMono-700-Italic.ttf")).unwrap()).unwrap();
        assert_eq!(slanted.family.as_ref(), "JetBrains Mono");
        assert_eq!((slanted.weight, slanted.italic), (700., true));
    }

    /// A font packed as the WOFF it would be served as: its tables deflated one by one.
    fn woff(sfnt: &[u8]) -> Vec<u8> {
        use std::io::Write;

        let word = |at: usize| u32::from_be_bytes(sfnt[at..at + 4].try_into().unwrap());
        let tables = usize::from(u16::from_be_bytes([sfnt[4], sfnt[5]]));
        let mut directory = Vec::new();
        let mut data = Vec::new();
        let mut unpacked = 12 + 16 * tables;
        for table in 0..tables {
            let record = 12 + 16 * table;
            let (offset, length) = (word(record + 8) as usize, word(record + 12) as usize);
            let mut deflate =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            deflate.write_all(&sfnt[offset..offset + length]).unwrap();
            let deflated = deflate.finish().unwrap();
            // A table that does not shrink is kept as it is.
            let stored = if deflated.len() < length {
                &deflated[..]
            } else {
                &sfnt[offset..offset + length]
            };
            directory.extend_from_slice(&sfnt[record..record + 4]);
            let at = 44 + 20 * tables + data.len();
            for value in [at, stored.len(), length] {
                directory.extend_from_slice(&(value as u32).to_be_bytes());
            }
            directory.extend_from_slice(&sfnt[record + 4..record + 8]);
            data.extend_from_slice(stored);
            data.resize(data.len().next_multiple_of(4), 0);
            unpacked += length.next_multiple_of(4);
        }
        let mut file = b"wOFF".to_vec();
        file.extend_from_slice(&sfnt[..4]);
        file.extend_from_slice(&((44 + directory.len() + data.len()) as u32).to_be_bytes());
        file.extend_from_slice(&(tables as u16).to_be_bytes());
        file.extend_from_slice(&[0; 2]);
        file.extend_from_slice(&(unpacked as u32).to_be_bytes());
        // Its version, and neither metadata nor private data.
        file.extend_from_slice(&[0; 24]);
        file.extend_from_slice(&directory);
        file.extend_from_slice(&data);
        file
    }

    fn fixture(name: &str) -> Vec<u8> {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/previews");
        std::fs::read(fixtures.join(name)).unwrap()
    }

    #[test]
    fn a_woff_or_woff2_file_is_unpacked_into_the_font_it_wraps() {
        let packed = fixture("box-drawing.woff2");
        assert!(typeface(&packed).is_none(), "the wrapper itself is no font");
        let font = font_bytes(&packed).expect("a WOFF2 file");
        let face = typeface(&font).expect("the font inside");
        assert_eq!(face.family.as_ref(), "Muxus Box Drawing");
        // A font of lines and corners has no letter of the page's lines.
        assert!(SPECIMEN_LINE.chars().all(|sign| face.lacks.contains(&sign)));
        // The same font as a WOFF: its tables deflated.
        let wrapped = woff(&font);
        assert!(wrapped.len() < font.len());
        let again = font_bytes(&wrapped).expect("a WOFF file");
        assert_eq!(typeface(&again), Some(face));
        // A font that is not wrapped is read as it is.
        let fonts = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let plain = std::fs::read(fonts.join("Inter-400.ttf")).unwrap();
        assert!(matches!(font_bytes(&plain), Some(Cow::Borrowed(_))));
        // A wrapper that is cut short holds no font.
        assert!(font_bytes(&packed[..packed.len() / 2]).is_none());
        assert!(font_bytes(&wrapped[..wrapped.len() / 2]).is_none());
        assert!(font_bytes(b"wOFF").is_none());
    }
}
