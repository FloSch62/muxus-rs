//! The terminal view entity.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{
    App, AppContext, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, DispatchPhase,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollDelta, ScrollEvent,
    ScrollHandle, SharedString, Size, StatefulInteractiveElement, Styled, Task, UTF16Selection,
    Window, canvas, div, point, size,
};
use muxus_core::input_modes::{keyboard_input_data, local_echo_text};
use muxus_core::stream::{TerminalSize, TransportChannels, TransportEvent, TransportInput};
use muxus_term::buffer::TextBuffer;
use muxus_term::color::{Rgba, parse_css_color};
use muxus_term::find::{
    self, CURRENT_MATCH_BACKGROUND, CURRENT_MATCH_OVERVIEW_RULER, Find, FindOptions, FindTerminal,
    MATCH_BACKGROUND, MATCH_OVERVIEW_RULER, MAX_FIND_MATCHES, can_search_for,
};
use muxus_term::fit::{
    FontMetrics, cell_metrics, chromium_font_height, css_cell, fit_grid, should_fit_terminal,
};
use muxus_term::font_catalog::terminal_font_stack;
use muxus_term::keyboard::{KeyAction, KeyEncodeContext, key_down};
use muxus_term::keywords::{KeywordDecoration, keyword_decorations};
use muxus_term::links::{ActionWords, LinkActivation, action_links_at};
use muxus_term::links::{
    BufferLink, LinkClick, LinkTarget, alt_click_moves_cursor, link_activation_for_platform,
    link_activation_matches, link_at, terminal_file_target, terminal_link_hint, web_link_target,
};
use muxus_term::mac_option_key::{HeldOptionKeys, option_is_meta};
use muxus_term::middle_click::{TerminalMiddleClick, terminal_middle_click};
use muxus_term::mouse::{
    MouseAction, MouseButton as ReportButton, MouseReport, MouseReporter, protocol_active,
};
use muxus_term::move_to_cell::{MoveToCell, move_to_cell_sequence};
use muxus_term::paste::{flag_paste_characters, requires_paste_confirmation, terminal_paste_data};
use muxus_term::pinned_size::{TerminalCells, pinned_size_noted};
use muxus_term::right_click::{
    RightClickContext, RightClickIntent, right_click_owned_by_program, right_click_selects_word,
    right_click_taken_from_program, terminal_right_click_intent,
};
use muxus_term::selection::{BufferPoint, Selection, SelectionMode};
use muxus_term::shell_integration::ERROR_MARK_COLOR;
use muxus_term::style::{CellContext, EffectiveColors, resolve_cell};
use muxus_term::terminal::{
    ACTIVE_IMAGE_STORAGE_MB, BACKGROUND_IMAGE_STORAGE_MB, ChangedRows, Emulator, EmulatorConfig,
    EmulatorEvent, Picture,
};
use muxus_ui::zoom::{css, layout_px, px};

use gpui_kit::base::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use muxus_ui::color::alpha;
use muxus_ui::composition::Composition;
use muxus_ui::label::label;
use muxus_ui::theme::ActiveTheme;
use muxus_ui::theme::layout::SCROLLBAR_SIZE;
use muxus_ui::widgets::button::elevation;
use muxus_ui::widgets::scrollbar as pane_scrollbar;
use muxus_ui::widgets::typography::{VariantExt, caption, text};
use muxus_ui::widgets::{IconButton, TextField, Tooltip};

/// `MuiToggleButton`'s weight in the Muxus theme.
const TOGGLE_WEIGHT: f32 = 550.0;

use crate::keys::keyboard_event;
use crate::paint::{
    CellSize, FontSet, Frame, FrameCursor, FrameImage, FramePreedit, FrameRows, ImageLayer,
    PaintCell, RulerLane, RulerMark, Scrollbar, hsla, padding, paint_frame, scrollbar_width,
};
use crate::pictures::{
    RunBox, drawn_size, placeholder_box, placeholder_pixels, placeholder_size, run_box, tile_runs,
};
use crate::scrollbar::{
    MINIMUM_SLIDER_SIZE, POINTER_DRAG_RESET_DISTANCE, ScrollbarState, line_for_position,
};
use crate::{
    ClearScrollback, CloseFind, Copy, Find as FindAction, FindNewer, FindOlder, Paste,
    ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop, SelectAll, TerminalSettings,
    TerminalViewEvent, ZoomIn, ZoomOut, ZoomReset,
};

const MIN_FONT_SIZE: f32 = 6.0;
const MAX_FONT_SIZE: f32 = 40.0;
/// Quiet period a size has to hold before the terminal refits.
const RESIZE_SETTLE: Duration = Duration::from_millis(90);
/// xterm's cursor blink: half a second on, half off.
const BLINK_INTERVAL: Duration = Duration::from_millis(500);
/// The scrollbar hides this long after the pointer leaves or scrolling stops, then fades.
const SCROLLBAR_HIDE_AFTER: Duration = Duration::from_millis(500);
const SCROLLBAR_FADE: Duration = Duration::from_millis(800);
/// Type-ahead held while the transport is busy.
const OUTPUT_BATCH: usize = 64;
/// An Alt+click moves the cursor only when released this soon (xterm's
/// `ALT_CLICK_MOVE_CURSOR_TIME`).
const ALT_CLICK_MOVE_CURSOR_TIME: Duration = Duration::from_millis(500);

/// Finds the words of a line that act when clicked.
pub type LineActions = Rc<dyn Fn(&str) -> Vec<ActionWords>>;

/// A slider drag in progress: where it was grabbed and the scrollbar as it was then.
#[derive(Clone, Copy, Debug)]
struct ScrollbarDrag {
    press: Point<Pixels>,
    state: ScrollbarState,
    /// The scroll position when the drag began (a drag strayed too far snaps back to it).
    start: f32,
}

/// What a frame was built for, besides the terminal's content.
#[derive(Clone, Copy, PartialEq)]
struct HeldKey {
    rows: usize,
    cols: usize,
    cell: CellSize,
    settings: u64,
}

/// How long a terminal rests before its scrollback is packed: after the app has stored its
/// snapshot of the quiet tab, which reads the newest thousand lines.
const COMPACT_AFTER: Duration =
    Duration::from_millis(muxus_term::scrollback::TERMINAL_SNAPSHOT_QUIET_MS + 1000);
/// The pause after each packed block.
const COMPACT_PAUSE: Duration = Duration::from_millis(1);

/// How long a synchronized update may hold the frame back: xterm.js's and the engine's second,
/// and a moment for the engine's clock to pass it.
const UPDATE_TIMEOUT: Duration = Duration::from_millis(1020);

/// The inputs the painted rows were built from (see `TerminalView::rows_key`).
#[derive(PartialEq)]
struct RowsKey {
    content: u64,
    top: usize,
    rows: usize,
    cols: usize,
    alt: bool,
    colors: EffectiveColors,
    selection: Option<Selection>,
    /// Counts what Find did, while it is open.
    find: Option<u64>,
    hovered: Option<BufferLink>,
    focused: bool,
    /// The blink phase, only when a cell blinks.
    blink: Option<bool>,
    settings: u64,
}

struct RowsCache {
    key: RowsKey,
    rows: FrameRows,
    /// The rows that hold a blinking cell.
    blinks: Vec<bool>,
}

impl RowsCache {
    fn has_blink(&self) -> bool {
        self.blinks.contains(&true)
    }
}

/// What the cells of a row are resolved with.
struct RowPaint {
    colors: EffectiveColors,
    cols: usize,
    top: usize,
    decorations: Vec<KeywordDecoration>,
    /// Find's marks in the viewport.
    marks: Vec<find::FindMark>,
    match_bg: Rgba,
    current_bg: Rgba,
}

/// Where the terminal was laid out last, for mapping the pointer to cells.
#[derive(Clone, Copy, Debug, Default)]
struct Layout {
    /// The `.xterm` padding box: as large as the inside of the pane, and moved by what the pane
    /// is scrolled by.
    bounds: Option<Bounds<Pixels>>,
    /// The inside of the pane, where the terminal shows: the pane without the scrollbars it
    /// has while it scrolls.
    pane: Option<Bounds<Pixels>>,
    /// The size of the pane, the container `FitAddon` measures.
    container: Option<Size<Pixels>>,
}

/// The size a server holds a terminal to, where that is not the size that fits its pane
/// (the `pinned` state of `useTerminalDisplay`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PinnedSize {
    pub cols: u16,
    pub rows: u16,
    /// It differs enough from the pane's to say so
    /// ([`muxus_term::pinned_size::pinned_size_noted`]).
    pub noted: bool,
}

/// What the note of a pinned size says when pointed at.
const PINNED_SIZE_HINT: &str = "tmux decides how large this pane is: another client of its session, or the panes beside it, have a say. It takes the size of this tab when it can.";

/// What the note of a pinned size reads: the columns and rows with a multiplication sign.
fn pinned_size_text(pinned: PinnedSize) -> String {
    format!("{}×{}", pinned.cols, pinned.rows)
}

/// Held by a frame of the window that shows the terminal, and dropped with it. The count is
/// that of such frames: none while the tab is behind another one, where the terminal has no
/// laid-out box (`display: none`) and nothing can be measured.
struct InFrame(Rc<Cell<usize>>);

impl InFrame {
    fn new(frames: &Rc<Cell<usize>>) -> Self {
        frames.set(frames.get() + 1);
        Self(frames.clone())
    }
}

impl Drop for InFrame {
    fn drop(&mut self) {
        self.0.set(self.0.get().saturating_sub(1));
    }
}

/// The grid that fits a pane of `container`, as `FitAddon` fits it into the container without
/// the `.xterm` padding and the scrollbar's width. None where there is nothing to measure.
fn fit_container(container: Size<Pixels>, cell: CellSize, scrollback: usize) -> Option<(u16, u16)> {
    let padding = padding();
    let width = f32::from(container.width) - padding.left - padding.right;
    let height = f32::from(container.height) - padding.top - padding.bottom;
    if !should_fit_terminal(Some((width, height))) {
        return None;
    }
    let scrollbar = if scrollback == 0 {
        0.0
    } else {
        scrollbar_width()
    };
    fit_grid(
        width - scrollbar,
        height,
        muxus_term::fit::CellMetrics {
            width: cell.width,
            height: cell.height,
        },
    )
}

/// The scrollbars of a box with `overflow: auto`, `room` large, over `content`: whether it has
/// the one along its bottom and the one down its side. A scrollbar takes its thickness from
/// the room the other direction has, which can call for the other one too.
fn overflow_auto(room: (f32, f32), content: (f32, f32), bar: f32) -> (bool, bool) {
    let mut across = content.0 > room.0;
    let mut down = content.1 > room.1;
    if across && !down {
        down = content.1 > room.1 - bar;
    } else if down && !across {
        across = content.0 > room.0 - bar;
    }
    (across, down)
}

/// The thickness of the scrollbars of a pane that scrolls (`layout.scrollbarSize`), in layout
/// space.
fn pane_scrollbar_size() -> f32 {
    css(SCROLLBAR_SIZE)
}

fn cells(size: (u16, u16)) -> TerminalCells {
    TerminalCells {
        cols: usize::from(size.0),
        rows: usize::from(size.1),
    }
}

/// A terminal: an emulator, a transport and a GPUI view that paints and drives it.
pub struct TerminalView {
    emulator: Emulator,
    settings: TerminalSettings,
    focus: FocusHandle,
    input: async_channel::Sender<TransportInput>,
    closed: bool,
    /// Pastes the view starts itself go to the app ([`TerminalView::set_app_pastes`]).
    app_pastes: bool,
    zoom: f32,
    layout: Rc<Cell<Layout>>,
    cell: CellSize,
    fonts: FontSet,
    metrics_key: Option<(SharedString, u32, u32, u32, u32)>,
    fitted: bool,
    size: TerminalSize,
    resize_task: Option<Task<()>>,
    /// The frames of the window that show the terminal ([`InFrame`]).
    frames: Rc<Cell<usize>>,
    /// The size the server gives this terminal, where that is not the size that fits here
    /// (`pinRef`). tmux decides how large a pane is: another client of its session may be
    /// the one that says, and panes of one window share its room.
    pin: Option<(u16, u16)>,
    /// The size last asked of the server on the connection that is open (`wantedRef`).
    wanted: Option<TerminalSize>,
    /// The size the server gives the terminal, and whether it differs enough from the
    /// pane's to say so (`pinned`).
    pinned: Option<PinnedSize>,
    /// The font, the zoom or another setting a fit follows changed: the next frame fits.
    fit_asked: bool,
    /// Fits a terminal whose tab became the active one, a moment later.
    fit_wake: async_channel::Sender<()>,
    /// Where the pane is scrolled to: a pane tmux keeps larger than this tab has room for is
    /// scrolled to, not cut off.
    pane_scroll: ScrollHandle,
    selection: Option<Selection>,
    selecting: bool,
    /// When the left button went down on the grid, for Alt+click cursor moves.
    mouse_down_at: Option<Instant>,
    scrollbar_drag: Option<ScrollbarDrag>,
    /// The pointer is over the scrollbar's slider.
    slider_hovered: bool,
    /// The tab is the one shown in the focused pane (`active` in the client).
    active: bool,
    lines_trimmed: u64,
    find: Find,
    /// Bumped whenever Find marked or moved, for the rows cache.
    find_version: u64,
    /// Bumped with every output while Find is open; the matches are marked again once it rests.
    find_output: u64,
    find_task: Option<Task<()>>,
    search_term: String,
    search_options: FindOptions,
    search_open: bool,
    search_input: Option<Entity<InputState>>,
    _search_subscription: Option<gpui_kit::Subscription>,
    hovered_link: Option<BufferLink>,
    /// What hovering the link says: the gesture that opens it, or where an OSC 8 link leads.
    link_hint: Option<SharedString>,
    /// A press on a link was kept from the program that reads the mouse; its release opens it.
    link_press: bool,
    /// Finds the words of the line above the cursor that act when clicked
    /// ([`Self::set_line_actions`]).
    line_actions: Option<LineActions>,
    /// The middle button went down here and was not the program's.
    middle_press: bool,
    mouse: MouseReporter,
    reporting_button: Option<ReportButton>,
    blink_started: Instant,
    blink_visible: bool,
    focused: bool,
    hovered: bool,
    scrolled_at: Option<Instant>,
    left_at: Option<Instant>,
    scroll_remainder: f32,
    images: HashMap<u64, CachedImage>,
    /// The pattern shown where a picture was that the terminal holds no more.
    placeholder: Option<CachedImage>,
    /// Images replaced or gone since the last frame; they leave the atlas at the next one,
    /// once no painted frame shows them.
    retired_images: Vec<Arc<RenderImage>>,
    scale_factor: f32,
    preedit: Composition,
    /// Bumped with every settings change, for the rows cache.
    settings_version: u64,
    rows_cache: Option<RowsCache>,
    /// The frame last built, and what it was built for: it is shown again while the program
    /// holds a synchronized update open, see [`TerminalView::frame`].
    held_frame: Option<(HeldKey, Frame)>,
    /// Draws again once a synchronized update has been open for too long.
    update_wake: Option<Task<()>>,
    /// Counts what leaves rows of the scrollback unpacked: output, and looks into it.
    scrollback_use: u64,
    /// Packs the scrollback once the terminal has rested, see
    /// [`TerminalView::compact_after_rest`].
    compact_task: Option<Task<()>>,
    /// Counts the rows resolved for painting.
    #[cfg(test)]
    rows_built: Cell<usize>,
    /// Runs while the cursor blinks or the scrollbar fades, and only then: an
    /// idle, unfocused terminal wakes nothing.
    tick_task: Option<Task<()>>,
    _tasks: Vec<Task<()>>,
    _subscriptions: Vec<gpui_kit::Subscription>,
}

/// A picture's sprite for a frame.
struct PictureSprite {
    image: Arc<RenderImage>,
    /// The size the whole picture is drawn in, in logical pixels.
    size: (f64, f64),
    /// The sprite's border outside that size on each side.
    border: (f32, f32),
    layer: ImageLayer,
}

/// A picture as the atlas holds it.
struct CachedImage {
    /// The pixels it was made from.
    pixels: Arc<Vec<u8>>,
    /// Its size in device pixels.
    size: (u32, u32),
    image: Arc<RenderImage>,
}

impl EventEmitter<TerminalViewEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn parse_color(value: &str) -> Rgba {
    parse_css_color(value).unwrap_or_default()
}

/// RGBA `pixels` with a one-pixel border around them that repeats their edge pixels.
fn with_edge_border(pixels: &[u8], width: usize, height: usize) -> Vec<u8> {
    let row_bytes = width * 4;
    let mut out = Vec::with_capacity((width + 2) * (height + 2) * 4);
    for y in 0..height + 2 {
        let source = y.saturating_sub(1).min(height - 1) * row_bytes;
        let row = &pixels[source..source + row_bytes];
        out.extend_from_slice(&row[..4]);
        out.extend_from_slice(row);
        out.extend_from_slice(&row[row_bytes - 4..]);
    }
    out
}

impl TerminalView {
    /// A terminal on `channels`. Output arriving on the channels is shown; keystrokes, pastes and
    /// resizes go back on them.
    pub fn new(
        channels: TransportChannels,
        settings: TerminalSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let emulator = {
            let mut emulator = Emulator::new(
                EmulatorConfig {
                    cols: 80,
                    rows: 24,
                    scrollback: settings.scrollback,
                },
                &settings.theme,
            );
            emulator.set_allow_osc52_write(settings.allow_osc52_write);
            emulator.set_implicit_cr(settings.input_modes.implicit_cr);
            emulator.set_program_status(settings.program_status);
            emulator.set_cursor_options(settings.cursor_style, settings.cursor_blink);
            emulator
        };
        let focus = cx.focus_handle();
        let (input_tx, input_rx) = async_channel::unbounded::<TransportInput>();
        let transport_input = channels.input.clone();
        let mut tasks = Vec::new();
        // Keystrokes and resizes go out in order through one pump.
        tasks.push(cx.background_spawn(async move {
            while let Ok(message) = input_rx.recv().await {
                if transport_input.send(message).await.is_err() {
                    break;
                }
            }
        }));
        // A tab that becomes the active one is fitted in the frame after (`requestAnimationFrame`
        // in the client).
        let (fit_wake, fit_woken) = async_channel::bounded::<()>(1);
        tasks.push(cx.spawn(async move |this, cx| {
            while fit_woken.recv().await.is_ok() {
                let fitted = this.update(cx, |view, cx| {
                    // Not drawn yet: the frame that shows the terminal fits it.
                    if !view.fit_terminal(cx) {
                        view.fit_asked = true;
                    }
                });
                if fitted.is_err() {
                    break;
                }
            }
        }));
        let events = channels.events.clone();
        tasks.push(cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < OUTPUT_BATCH {
                    match events.try_recv() {
                        Ok(more) => batch.push(more),
                        Err(_) => break,
                    }
                }
                if this
                    .update(cx, |view, cx| view.handle_transport(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        let subscriptions = vec![
            cx.on_focus(&focus, window, |view, _, cx| view.set_focused(true, cx)),
            cx.on_blur(&focus, window, |view, _, cx| view.set_focused(false, cx)),
            cx.on_release(|view, cx| {
                let cached = view.images.drain().map(|(_, cached)| cached.image);
                let pattern = view.placeholder.take().map(|cached| cached.image);
                for image in view.retired_images.drain(..).chain(cached).chain(pattern) {
                    cx.drop_image(image, None);
                }
            }),
        ];
        let fonts = FontSet {
            family: "JetBrains Mono".into(),
            fallbacks: Vec::new(),
            size: px(settings.font_size),
        };
        Self {
            emulator,
            settings,
            focus,
            input: input_tx,
            closed: false,
            app_pastes: false,
            zoom: 0.0,
            layout: Rc::default(),
            cell: CellSize {
                width: 8.4,
                height: 18.5,
                baseline_shift: 0.0,
            },
            fonts,
            metrics_key: None,
            fitted: false,
            size: TerminalSize {
                cols: 80,
                rows: 24,
                pixel_width: 0,
                pixel_height: 0,
            },
            resize_task: None,
            frames: Rc::default(),
            pin: None,
            wanted: None,
            pinned: None,
            fit_asked: false,
            fit_wake,
            pane_scroll: ScrollHandle::new(),
            selection: None,
            selecting: false,
            mouse_down_at: None,
            scrollbar_drag: None,
            slider_hovered: false,
            active: true,
            lines_trimmed: 0,
            find: Find::new(),
            find_version: 0,
            find_output: 0,
            find_task: None,
            search_term: String::new(),
            search_options: FindOptions::default(),
            search_open: false,
            search_input: None,
            _search_subscription: None,
            hovered_link: None,
            link_hint: None,
            link_press: false,
            line_actions: None,
            middle_press: false,
            mouse: MouseReporter::default(),
            reporting_button: None,
            blink_started: Instant::now(),
            blink_visible: true,
            focused: false,
            hovered: false,
            scrolled_at: None,
            left_at: None,
            scroll_remainder: 0.0,
            images: HashMap::new(),
            placeholder: None,
            retired_images: Vec::new(),
            scale_factor: 1.0,
            preedit: Composition::default(),
            settings_version: 0,
            rows_cache: None,
            held_frame: None,
            update_wake: None,
            scrollback_use: 0,
            compact_task: None,
            #[cfg(test)]
            rows_built: Cell::new(0),
            tick_task: None,
            _tasks: tasks,
            _subscriptions: subscriptions,
        }
    }

    // ---- public API ----------------------------------------------------------------------

    /// The emulator, for reading the buffer (text export, snapshots, recent lines).
    pub fn emulator(&self) -> &Emulator {
        &self.emulator
    }

    /// The grid's size: the one last sent to the transport, or the one its server gave it
    /// ([`Self::apply_server_size`]).
    pub fn size(&self) -> TerminalSize {
        self.size
    }

    /// The size the terminal has on its server, where that is not this window's to decide
    /// (`applyServerSize`): a tmux pane follows the client typed into last, and shares its
    /// window with the panes beside it. The grid takes the size, and keeps it where it is
    /// not the one that fits the pane: it is then drawn with room to spare or scrolled to,
    /// and every fit tells the transport what would fit instead of resizing the grid, until
    /// the server gives that size or the pane comes to fit the one it gave.
    pub fn apply_server_size(&mut self, cols: u32, rows: u32, cx: &mut Context<Self>) {
        let narrow = |cells: u32| u16::try_from(cells).unwrap_or(u16::MAX);
        let (cols, rows) = (narrow(cols), narrow(rows));
        // The size the pane has on the server, which is what its program draws for.
        let fits = self.fitting_size();
        let same = fits == Some((cols, rows));
        // Before the terminal takes the size, so that it is not asked for as this window's own.
        self.pin = (!same).then_some((cols, rows));
        self.show_pinned(fits, cx);
        self.resize_grid(cols, rows, cx);
    }

    /// A new connection: what a server said of the size, and what it was asked, held for the
    /// connection before (`resetSize`). The grid keeps its size until the next fit.
    pub fn reset_size(&mut self, cx: &mut Context<Self>) {
        self.pin = None;
        self.wanted = None;
        if self.pinned.take().is_some() {
            cx.notify();
        }
    }

    /// The size the server holds the terminal to, while it is not the one that fits.
    pub fn pinned_size(&self) -> Option<PinnedSize> {
        self.pinned
    }

    /// Apply new settings; they take effect on the running terminal.
    pub fn set_settings(&mut self, settings: TerminalSettings, cx: &mut Context<Self>) {
        self.emulator.set_theme(&settings.theme);
        self.emulator
            .set_cursor_options(settings.cursor_style, settings.cursor_blink);
        // A program that asked to hear of changed colors (`CSI ? 2031 h`) is told of the theme.
        self.feed(&[], cx);
        self.emulator
            .set_allow_osc52_write(settings.allow_osc52_write);
        // Implicit CR follows the host live, like its keys.
        self.emulator
            .set_implicit_cr(settings.input_modes.implicit_cr);
        self.emulator.set_program_status(settings.program_status);
        // The scrollback size is live too (xterm trims the oldest lines when it shrinks).
        self.emulator.set_scrollback_limit(settings.scrollback);
        self.sync_trimmed_lines();
        self.find_after_output(cx);
        // The client fits whenever one of these preferences changes.
        let old = &self.settings;
        self.fit_asked |= old.font_size != settings.font_size
            || old.font_family != settings.font_family
            || old.line_height != settings.line_height
            || old.cursor_blink != settings.cursor_blink
            || old.cursor_style != settings.cursor_style
            || old.scrollback != settings.scrollback
            || old.theme != settings.theme;
        self.settings = settings;
        self.settings_version += 1;
        self.metrics_key = None;
        cx.notify();
    }

    pub fn settings(&self) -> &TerminalSettings {
        &self.settings
    }

    /// Whether the tab is the one shown in the focused pane. A terminal in the background keeps
    /// less image data (16 MB instead of 64 MB), as the client's image addon does.
    pub fn set_active(&mut self, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        self.emulator.set_image_storage_limit(if active {
            ACTIVE_IMAGE_STORAGE_MB
        } else {
            BACKGROUND_IMAGE_STORAGE_MB
        });
        // Refit when this tab becomes visible: behind another one it had no size.
        if active {
            let _ = self.fit_wake.try_send(());
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Show output that did not come from the transport (status notices, a restored snapshot).
    pub fn write_output(&mut self, data: &[u8], cx: &mut Context<Self>) {
        self.feed(data, cx);
        cx.notify();
    }

    /// Send raw input to the session, as if typed. Returns `false` when the session has ended.
    pub fn send_input(&mut self, data: impl Into<Vec<u8>>) -> bool {
        if self.closed {
            return false;
        }
        self.input
            .try_send(TransportInput::Data(data.into()))
            .is_ok()
    }

    /// Paste text the way xterm does: line breaks become Enter, wrapped in bracketed-paste
    /// markers when the program asked for them. A multi-line paste, or one with invisible or
    /// look-alike characters, asks the app to confirm first ([`TerminalViewEvent::ConfirmPaste`])
    /// when the settings say so.
    pub fn paste(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        if (self.settings.paste_warn_multiline && requires_paste_confirmation(text))
            || (self.settings.paste_warn_lookalikes && !flag_paste_characters(text).is_empty())
        {
            cx.emit(TerminalViewEvent::ConfirmPaste(text.to_string()));
            return;
        }
        self.paste_confirmed(text, cx);
    }

    /// Paste without asking (after the app's confirmation dialog), and tell the app
    /// ([`TerminalViewEvent::Pasted`]).
    pub fn paste_confirmed(&mut self, text: &str, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        if self.closed {
            let data = self.paste_data(text);
            cx.emit(TerminalViewEvent::InputAfterExit(data.into_bytes()));
            return;
        }
        if self.send_paste(text, cx) {
            cx.emit(TerminalViewEvent::Pasted(text.to_string()));
        }
    }

    /// A paste as the session receives it: bracketed when the program asked for it, otherwise
    /// with the host's Enter key for every line break.
    fn paste_data(&self, text: &str) -> String {
        terminal_paste_data(
            text,
            self.emulator.bracketed_paste(),
            self.settings.input_modes.enter_key,
        )
    }

    /// Send a paste unpaced, the way xterm's own paste does, without telling the app; `false`
    /// when the session has ended.
    pub fn send_paste(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if text.is_empty() {
            return true;
        }
        let data = self.paste_data(text);
        if !self.send_input(data.into_bytes()) {
            return false;
        }
        self.after_input(cx);
        self.echo_input(text, cx);
        true
    }

    /// Show what was sent when the host does not echo it (local echo); nothing extra is sent.
    pub fn echo_input(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.settings.input_modes.local_echo {
            return;
        }
        let shown = local_echo_text(text);
        if !shown.is_empty() {
            self.feed(shown.as_bytes(), cx);
            cx.notify();
        }
    }

    /// Keystrokes typed here or mirrored from another terminal, sent with this host's keys and
    /// echoed when it echoes locally; `false` when the session has ended.
    pub fn send_keyboard_input(&mut self, data: &[u8], cx: &mut Context<Self>) -> bool {
        let sent = match std::str::from_utf8(data) {
            Ok(text) => {
                let keys = keyboard_input_data(text, &self.settings.input_modes);
                let sent = self.send_input(keys.into_bytes());
                if sent {
                    self.echo_input(text, cx);
                }
                sent
            }
            Err(_) => self.send_input(data.to_vec()),
        };
        if sent {
            self.after_input(cx);
        }
        sent
    }

    /// Send BREAK on the session's line (serial, telnet, SSH).
    pub fn send_break(&mut self, duration_ms: u32) -> bool {
        !self.closed
            && self
                .input
                .try_send(TransportInput::Break { duration_ms })
                .is_ok()
    }

    /// Close the session from the user's side.
    pub fn close(&mut self) {
        let _ = self.input.try_send(TransportInput::Close);
        self.closed = true;
    }

    /// The selected text, as copying it would put it on the clipboard.
    pub fn selection_text(&self) -> String {
        self.selection
            .as_ref()
            .map(|s| s.text(&self.emulator, line_ending()))
            .unwrap_or_default()
    }

    pub fn has_selection(&self) -> bool {
        self.selection
            .as_ref()
            .is_some_and(|s| !s.is_empty(&self.emulator))
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = Some(Selection::all());
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        cx.notify();
    }

    /// Clear the screen and scrollback, keeping the prompt line.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.emulator.clear();
        self.selection = None;
        self.lines_trimmed = self.emulator.lines_trimmed();
        cx.notify();
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.apply_zoom(1.0, cx);
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.apply_zoom(-1.0, cx);
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.zoom = 0.0;
        self.metrics_key = None;
        self.fit_asked = true;
        cx.notify();
    }

    /// Zoom as a percentage of the preference font size.
    pub fn zoom_percent(&self) -> u32 {
        ((self.settings.font_size + self.zoom) / self.settings.font_size * 100.0).round() as u32
    }

    /// Persist-ready scrollback snapshot (see `muxus_term::serialize::snapshot`).
    pub fn snapshot(&self, max_body_bytes: Option<usize>) -> Option<String> {
        muxus_term::serialize::snapshot(&self.emulator, max_body_bytes)
    }

    /// Open the search box ("Find in terminal") and focus it.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        let input = match &self.search_input {
            Some(input) => input.clone(),
            None => {
                let input =
                    cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal"));
                self._search_subscription = Some(cx.subscribe_in(
                    &input,
                    window,
                    |view, input, event: &InputEvent, _, cx| match event {
                        InputEvent::Change => {
                            let term = input.read(cx).value().to_string();
                            let options = view.search_options;
                            view.set_search(&term, options, cx);
                        }
                        // Enter goes up from the newest match, Shift+Enter back down.
                        InputEvent::PressEnter { shift, .. } => {
                            if *shift {
                                view.find_newer(cx);
                            } else {
                                view.find_older(cx);
                            }
                        }
                        _ => {}
                    },
                ));
                self.search_input = Some(input.clone());
                input
            }
        };
        // Asked for again while it is open, Find takes the keyboard back. A new word replaces
        // the last one.
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.apply_search(cx);
        cx.emit(TerminalViewEvent::SearchOpened);
        cx.notify();
    }

    /// Open the search box with a query already typed (the app's "find selection" and tests).
    pub fn set_search_query(
        &mut self,
        query: &str,
        options: FindOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_search(window, cx);
        if let Some(input) = &self.search_input {
            let query = query.to_string();
            input.update(cx, |input, cx| input.set_value(query, window, cx));
        }
        self.set_search(query, options, cx);
    }

    /// Close the search box; the marks go and the terminal takes the focus back. Find remembers
    /// the match it was on, for the next search to go on from.
    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.apply_search(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn toggle_search_option(
        &mut self,
        toggle: impl FnOnce(&mut FindOptions),
        cx: &mut Context<Self>,
    ) {
        let mut options = self.search_options;
        toggle(&mut options);
        let term = self.search_term.clone();
        self.set_search(&term, options, cx);
    }

    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    /// Update the query as the user types. A word that goes on from the last one is looked for
    /// from the current match on; any other starts at the newest match.
    pub fn set_search(&mut self, term: &str, options: FindOptions, cx: &mut Context<Self>) {
        self.search_term = term.to_string();
        self.search_options = options;
        self.apply_search(cx);
    }

    /// Whether the field holds something to search for. A pattern may not be finished yet.
    fn can_search(&self) -> bool {
        can_search_for(&self.search_term, self.search_options.regex)
    }

    /// Search for what the field says now, or take the marks away (the client's effect on
    /// `searchOpen`, the query and the options).
    fn apply_search(&mut self, cx: &mut Context<Self>) {
        let searching = self.search_open && self.can_search();
        let (term, options) = (self.search_term.clone(), self.search_options);
        self.with_find(cx, |find, terminal| {
            if searching {
                find.start(terminal, &term, options);
            } else {
                find.clear(terminal);
            }
        });
    }

    /// Run Find on this terminal and its selection, and paint what it did.
    fn with_find(
        &mut self,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Find, &mut FindTerminal),
    ) {
        let mut terminal = FindTerminal {
            emulator: &mut self.emulator,
            selection: &mut self.selection,
        };
        run(&mut self.find, &mut terminal);
        self.find_version += 1;
        cx.notify();
    }

    /// The match above the current one (Enter in the search box). After the oldest comes the
    /// newest.
    pub fn find_older(&mut self, cx: &mut Context<Self>) {
        if self.search_open && self.can_search() {
            self.with_find(cx, |find, terminal| find.older(terminal));
        }
    }

    /// The match below the current one (Shift+Enter). After the newest comes the oldest.
    pub fn find_newer(&mut self, cx: &mut Context<Self>) {
        if self.search_open && self.can_search() {
            self.with_find(cx, |find, terminal| find.newer(terminal));
        }
    }

    /// Which of the counted matches is the current one, and how many are counted.
    pub fn search_result(&self) -> find::FindResult {
        self.find.result()
    }

    /// Whether the selection is the match Find is on, which it selected itself.
    pub fn find_selected(&mut self) -> bool {
        let terminal = FindTerminal {
            emulator: &mut self.emulator,
            selection: &mut self.selection,
        };
        self.find.selected(&terminal)
    }

    /// Drop the selection; one that Find made stays for the next search to go on from
    /// (`clearSelection` of the client's terminal handle).
    pub fn clear_selection_unless_found(&mut self, cx: &mut Context<Self>) {
        if !self.find_selected() {
            self.clear_selection(cx);
        }
    }

    /// Output arrived or lines were trimmed: while Find is open, its matches are marked again
    /// once the output has rested. One timer follows a flood instead of one per chunk, so the
    /// marks come between one and two rests after the last output.
    fn find_after_output(&mut self, cx: &mut Context<Self>) {
        if !self.find.on_output() {
            return;
        }
        self.find_output += 1;
        if self.find_task.is_some() {
            return;
        }
        self.find_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(seen) = this.update(cx, |view, _| view.find_output) else {
                    return;
                };
                cx.background_executor().timer(find::SETTLE).await;
                let settled = this.update(cx, |view, cx| {
                    if view.find_output != seen {
                        return false;
                    }
                    view.find_task = None;
                    view.with_find(cx, |find, terminal| find.after_output(terminal));
                    true
                });
                if !matches!(settled, Ok(false)) {
                    return;
                }
            }
        }));
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    // ---- transport ---------------------------------------------------------------------

    fn handle_transport(&mut self, batch: Vec<TransportEvent>, cx: &mut Context<Self>) {
        for event in batch {
            match event {
                TransportEvent::Data(data) => self.feed(&data, cx),
                TransportEvent::Exit { code, signal } => {
                    self.closed = true;
                    cx.emit(TerminalViewEvent::Exited { code, signal });
                }
                TransportEvent::Error(message) => {
                    self.closed = true;
                    cx.emit(TerminalViewEvent::Failed(message));
                }
            }
        }
        cx.notify();
    }

    fn feed(&mut self, data: &[u8], cx: &mut Context<Self>) {
        self.emulator.write(data);
        for event in self.emulator.take_events() {
            match event {
                EmulatorEvent::Reply(reply) => {
                    if !self.closed {
                        let _ = self.input.try_send(TransportInput::Data(reply));
                    }
                }
                EmulatorEvent::TitleChanged(title) => {
                    cx.emit(TerminalViewEvent::TitleChanged(title))
                }
                EmulatorEvent::Bell => cx.emit(TerminalViewEvent::Bell),
                EmulatorEvent::CwdChanged(cwd) => cx.emit(TerminalViewEvent::CwdChanged(cwd)),
                EmulatorEvent::ClipboardWrite(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text))
                }
                EmulatorEvent::ProgramStatus(signal) => {
                    cx.emit(TerminalViewEvent::ProgramStatus(signal))
                }
            }
        }
        self.sync_trimmed_lines();
        self.find_after_output(cx);
        self.compact_after_rest(cx);
        self.restart_blink();
    }

    /// Output, or a look into the scrollback, left rows of it unpacked: pack them once the
    /// terminal has rested, a block at a time with a pause after each, so a frame or new
    /// output never waits for more than one. A terminal that rests wakes for this once.
    fn compact_after_rest(&mut self, cx: &mut Context<Self>) {
        self.scrollback_use += 1;
        if self.compact_task.is_some() {
            return;
        }
        self.compact_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(seen) = this.update(cx, |view, _| view.scrollback_use) else {
                    return;
                };
                cx.background_executor().timer(COMPACT_AFTER).await;
                let rested = loop {
                    let step = this.update(cx, |view, _| {
                        (view.scrollback_use == seen).then(|| view.emulator.compact_scrollback(1))
                    });
                    match step {
                        Ok(Some(true)) => cx.background_executor().timer(COMPACT_PAUSE).await,
                        Ok(Some(false)) => break true,
                        Ok(None) => break false,
                        Err(_) => return,
                    }
                };
                // Whatever came while the last block was packed starts the rest over.
                let done = this.update(cx, |view, _| {
                    let done = rested && view.scrollback_use == seen;
                    if done {
                        view.compact_task = None;
                    }
                    done
                });
                if !matches!(done, Ok(false)) {
                    return;
                }
            }
        }));
    }

    /// Keep the selection on its lines while the scrollback trims.
    fn sync_trimmed_lines(&mut self) {
        let trimmed = self.emulator.lines_trimmed();
        if trimmed > self.lines_trimmed {
            let delta = (trimmed - self.lines_trimmed) as usize;
            if let Some(selection) = &mut self.selection
                && !selection.shift_up(delta)
            {
                self.selection = None;
            }
        }
        self.lines_trimmed = trimmed;
    }

    /// Keys the user typed: sent with the host's keys, then it scrolls to the bottom, clears the
    /// selection and is mirrored by the app when multi-execution is on.
    fn user_input(&mut self, data: Vec<u8>, cx: &mut Context<Self>) {
        if data.is_empty() {
            return;
        }
        if self.closed {
            self.after_input(cx);
            cx.emit(TerminalViewEvent::InputAfterExit(data));
        } else if self.send_keyboard_input(&data, cx) {
            cx.emit(TerminalViewEvent::Input(data));
        }
    }

    /// Input reached the session: the view follows it like a terminal does, to the bottom and
    /// without the selection. For input sent past the view, such as a paste the backend paces.
    pub fn after_input(&mut self, cx: &mut Context<Self>) {
        self.emulator.scroll_to_bottom();
        self.selection = None;
        self.restart_blink();
        cx.notify();
    }

    // ---- sizing --------------------------------------------------------------------------

    fn apply_zoom(&mut self, step: f32, cx: &mut Context<Self>) {
        let base = self.settings.font_size;
        let next = (base + self.zoom + step).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self.zoom = next - base;
        self.metrics_key = None;
        self.fit_asked = true;
        cx.notify();
    }

    fn font_size(&self) -> f32 {
        (self.settings.font_size + self.zoom).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    }

    /// Measure the font the way xterm's DOM renderer does and derive the cell size.
    fn update_metrics(&mut self, window: &mut Window) {
        let size = self.font_size();
        let key = (
            SharedString::from(self.settings.font_family.clone()),
            size.to_bits(),
            self.settings.line_height.to_bits(),
            window.scale_factor().to_bits(),
            // The interface's scale is in every length here.
            muxus_ui::zoom::zoom().to_bits(),
        );
        if self.metrics_key.as_ref() == Some(&key) {
            return;
        }
        // The first family of the list that the machine has draws the text, as with a CSS
        // `font-family`; the others stand in for the glyphs it lacks.
        let stack =
            muxus_ui::fonts::installed_stack(&terminal_font_stack(&self.settings.font_family));
        let fonts = FontSet {
            family: stack[0].clone(),
            fallbacks: stack[1..].iter().map(ToString::to_string).collect(),
            size: px(size),
        };
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&fonts.font(false, false));
        let advance = text_system
            .advance(font_id, px(size), 'W')
            .map(|s| f32::from(s.width))
            .unwrap_or(size * 0.6);
        let ascent = f32::from(text_system.ascent(font_id, px(size)));
        let descent = f32::from(text_system.descent(font_id, px(size))).abs();
        let metrics = cell_metrics(
            FontMetrics {
                char_width: advance,
                char_height: chromium_font_height(ascent, descent),
            },
            self.settings.line_height,
            0.0,
            window.scale_factor(),
        );
        let chromium_ascent = ascent.round();
        let chromium_height = chromium_font_height(ascent, descent);
        let baseline_shift = (ascent + descent - chromium_height) / 2.0 + chromium_ascent - ascent;
        let cell = CellSize {
            width: metrics.width,
            height: metrics.height,
            baseline_shift,
        };
        // Other cells fit another grid, whatever gave them: the display's scale and the
        // interface's are not the view's to hear of.
        self.fit_asked |= cell != self.cell;
        self.cell = cell;
        // The cell in CSS pixels as JavaScript has it, for pictures and size reports.
        let (width, height, ratio) = css_cell(metrics, window.scale_factor());
        self.emulator.set_pixel_ratio(ratio);
        self.emulator.set_cell_size(width, height);
        self.fonts = fonts;
        self.metrics_key = Some(key);
        self.scale_factor = window.scale_factor();
    }

    /// The size that fits the pane, where there is something to measure (`fittingSize`): a
    /// tab behind another one has no laid-out box.
    fn fitting_size(&self) -> Option<(u16, u16)> {
        if self.frames.get() == 0 {
            return None;
        }
        fit_container(
            self.layout.get().container?,
            self.cell,
            self.settings.scrollback,
        )
    }

    /// The pane has another size, or is laid out again after its tab was behind another one
    /// (the client's `ResizeObserver`).
    fn pane_resized(&mut self, cx: &mut Context<Self>) {
        if !self.fitted {
            // The first measurable size is not a drag: apply it at once so the session starts at
            // the right width.
            self.fitted = self.fit_terminal(cx);
            if self.fitted {
                return;
            }
        }
        // Dragging a side panel changes the width every frame; refit once it holds still so the
        // remote shell is not SIGWINCHed dozens of times.
        self.resize_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESIZE_SETTLE).await;
            let _ = this.update(cx, |view, cx| {
                view.fit_terminal(cx);
            });
        }));
    }

    /// Refit, unless the pane is hidden and there is nothing to measure (`fitTerminal`).
    fn fit_terminal(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(fits) = self.fitting_size() else {
            return false;
        };
        let Some(pin) = self.pin else {
            self.resize_grid(fits.0, fits.1, cx);
            return true;
        };
        // The server decides this terminal's size: it is told what would fit, and says what
        // it gives.
        if fits == pin {
            self.pin = None;
        }
        self.show_pinned(Some(fits), cx);
        // Once per size in cells: the pixels of a grid the server does not give are no news.
        if self.wanted.map(|wanted| (wanted.cols, wanted.rows)) != Some(fits) {
            self.send_wanted_size(self.sized(fits.0, fits.1));
        }
        true
    }

    /// The pin as the view shows it (`showPinned`).
    fn show_pinned(&mut self, fits: Option<(u16, u16)>, cx: &mut Context<Self>) {
        let next = self.pin.map(|pin| PinnedSize {
            cols: pin.0,
            rows: pin.1,
            noted: pinned_size_noted(cells(pin), fits.map(cells)),
        });
        if next != self.pinned {
            self.pinned = next;
            cx.notify();
        }
    }

    /// Ask the server for a size, once per size (`sendWantedSize`).
    fn send_wanted_size(&mut self, size: TerminalSize) {
        if self.closed || self.wanted == Some(size) {
            return;
        }
        self.wanted = Some(size);
        let _ = self.input.try_send(TransportInput::Resize(size));
    }

    /// A grid of `cols` by `rows` with the cells as they are now.
    fn sized(&self, cols: u16, rows: u16) -> TerminalSize {
        TerminalSize {
            cols,
            rows,
            pixel_width: (self.cell.width * f32::from(cols)).round() as u16,
            pixel_height: (self.cell.height * f32::from(rows)).round() as u16,
        }
    }

    /// Give the grid a size (`term.resize`, and what xterm's `onResize` leads to).
    fn resize_grid(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        self.emulator.resize(cols, rows);
        // Another width rewraps the scrollback, which leaves it unpacked.
        self.compact_after_rest(cx);
        // The size the grid has: it is never smaller than xterm's least.
        let size = self.sized(self.emulator.cols() as u16, self.emulator.rows() as u16);
        if (size.cols, size.rows) != (self.size.cols, self.size.rows) {
            // The lines moved under the selection (the scrollback reflows with the width);
            // xterm clears it when the rows change.
            self.selection = None;
            // The matches are on other rows now: mark them where they are, and stay on the
            // current one.
            if self.find.on_resize() {
                self.with_find(cx, |find, terminal| find.after_output(terminal));
            }
        }
        if size != self.size {
            self.size = size;
            // A size the server gave is not one to ask it for.
            if self.pin.is_none() {
                self.send_wanted_size(size);
            }
            cx.emit(TerminalViewEvent::Resized(size));
        }
        cx.notify();
    }

    /// The grid with the `.xterm` padding before it: what the pane has to show, and scrolls
    /// to where it has less room.
    fn grid_extent(&self) -> (f32, f32) {
        let padding = padding();
        (
            padding.left + self.emulator.cols() as f32 * self.cell.width,
            padding.top + self.emulator.rows() as f32 * self.cell.height,
        )
    }

    /// The scrollbars of the pane, along its bottom and down its side: a pane whose grid the
    /// server keeps larger than the pane scrolls (`overflow: pinned ? 'auto' : 'hidden'`).
    fn pane_bars(&self) -> (bool, bool) {
        let Some(container) = self.layout.get().container else {
            return (false, false);
        };
        if self.pinned.is_none() {
            return (false, false);
        }
        overflow_auto(
            (f32::from(container.width), f32::from(container.height)),
            self.grid_extent(),
            pane_scrollbar_size(),
        )
    }

    /// Whether the wheel can move the pane: it scrolls, and has somewhere to scroll to.
    fn pane_scrolls(&self) -> bool {
        let max = self.pane_scroll.max_offset();
        self.pinned.is_some() && (max.x > layout_px(0.0) || max.y > layout_px(0.0))
    }

    /// Scroll the pane by a wheel's distance, as the browser scrolls a box with scrollbars.
    fn scroll_pane(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.pane_scrolls() {
            return;
        }
        let max = self.pane_scroll.max_offset();
        let before = self.pane_scroll.offset();
        let zero = layout_px(0.0);
        let after = point(
            (before.x + delta.x).clamp(-max.x, zero),
            (before.y + delta.y).clamp(-max.y, zero),
        );
        if after != before {
            self.pane_scroll.set_offset(after);
            cx.notify();
        }
    }

    // ---- timing --------------------------------------------------------------------------

    fn restart_blink(&mut self) {
        self.blink_started = Instant::now();
        self.blink_visible = true;
    }

    /// How long until the next blink phase or fade step, or `None` when
    /// nothing animates.
    fn next_tick_delay(&self) -> Option<Duration> {
        let mut next: Option<Duration> = None;
        if self.blink_animates() {
            let elapsed = self.blink_started.elapsed().as_millis();
            let period = BLINK_INTERVAL.as_millis();
            let left = period - elapsed % period;
            next = Some(Duration::from_millis(left as u64 + 1));
        }
        if self.scrollbar_alpha_changes() {
            let fade = Duration::from_millis(100);
            next = Some(next.map_or(fade, |n| n.min(fade)));
        }
        next
    }

    /// Start the animation timer when something begins to animate.
    fn schedule_tick(&mut self, cx: &mut Context<Self>) {
        if self.tick_task.is_some() || self.next_tick_delay().is_none() {
            return;
        }
        self.tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(delay)) = this.update(cx, |view, _| view.next_tick_delay()) else {
                    break;
                };
                cx.background_executor().timer(delay).await;
                if this.update(cx, |view, cx| view.tick(cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |view, cx| {
                view.tick_task = None;
                // Something may have started animating while the task wound down.
                view.schedule_tick(cx);
            });
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        let blinking = self.focused && self.cursor_blink();
        let visible = !blinking
            || (self.blink_started.elapsed().as_millis() / BLINK_INTERVAL.as_millis())
                .is_multiple_of(2);
        if visible != self.blink_visible {
            self.blink_visible = visible;
            changed = true;
        }
        if self.scrollbar_alpha_changes() {
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// Whether a blink phase would change what is painted: a focused terminal whose cursor
    /// blinks and is shown, or one with blinking text. A hidden cursor, one scrolled out of
    /// view and an ended session leave the timer off, so an idle terminal draws no frames.
    fn blink_animates(&self) -> bool {
        if !(self.focused && self.cursor_blink()) {
            return false;
        }
        let cursor = self.emulator.cursor();
        let top = self.emulator.viewport_top();
        let shown = cursor.visible
            && !self.closed
            && cursor.line >= top
            && cursor.line < top + self.emulator.rows();
        shown || self.rows_cache.as_ref().is_some_and(RowsCache::has_blink)
    }

    fn cursor_blink(&self) -> bool {
        self.emulator
            .cursor()
            .blink
            .unwrap_or(self.settings.cursor_blink)
    }

    fn set_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        self.focused = focused;
        self.restart_blink();
        self.schedule_tick(cx);
        // The emulator answers a program that turns focus reports on later.
        self.emulator.set_focused(focused);
        if self.emulator.focus_reporting() && !self.closed {
            let report = if focused {
                b"\x1b[I".to_vec()
            } else {
                b"\x1b[O".to_vec()
            };
            let _ = self.input.try_send(TransportInput::Data(report));
        }
        cx.notify();
    }

    /// Opacity of the scrollbar slider: shown while hovered or scrolling, hidden 500 ms later and
    /// faded over 800 ms.
    fn scrollbar_opacity(&self) -> f32 {
        // A dragged slider stays shown even when the pointer leaves the terminal.
        if self.hovered || self.scrollbar_drag.is_some() {
            return 1.0;
        }
        let last = match (self.scrolled_at, self.left_at) {
            (Some(a), Some(b)) => a.max(b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return 0.0,
        };
        let elapsed = last.elapsed();
        if elapsed < SCROLLBAR_HIDE_AFTER {
            return 1.0;
        }
        let fade = (elapsed - SCROLLBAR_HIDE_AFTER).as_secs_f32() / SCROLLBAR_FADE.as_secs_f32();
        (1.0 - fade).max(0.0)
    }

    fn scrollbar_alpha_changes(&self) -> bool {
        let opacity = self.scrollbar_opacity();
        opacity > 0.0 && opacity < 1.0 || {
            let last = self.scrolled_at.into_iter().chain(self.left_at).max();
            last.is_some_and(|l| {
                l.elapsed() < SCROLLBAR_HIDE_AFTER + SCROLLBAR_FADE + Duration::from_millis(150)
            })
        }
    }

    // ---- selection and search ----------------------------------------------------------

    fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.selection_text();
        if text.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    /// Hand the pastes the view starts itself (a right click that pastes, its paste action) to
    /// the app ([`TerminalViewEvent::PasteRequested`]), which pastes the clipboard the way its
    /// own paste command does: previewed, then paced by the host's settings. Off, the view
    /// pastes them itself, unpaced, as xterm does.
    pub fn set_app_pastes(&mut self, on: bool) {
        self.app_pastes = on;
    }

    /// Leave what programs ask of the terminal unanswered: the server that keeps this
    /// terminal has answered already (see `Emulator::set_replies_muted`). Keys, pastes and
    /// clicks are sent as ever.
    pub fn set_replies_muted(&mut self, muted: bool) {
        self.emulator.set_replies_muted(muted);
    }

    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        if self.app_pastes {
            cx.emit(TerminalViewEvent::PasteRequested);
            return;
        }
        match cx.read_from_clipboard() {
            Some(item) => match item.text() {
                Some(text) => self.paste(&text, cx),
                None => cx.emit(TerminalViewEvent::ClipboardWithoutText),
            },
            None => cx.emit(TerminalViewEvent::ClipboardWithoutText),
        }
    }

    // ---- pointer -------------------------------------------------------------------------

    /// Where menus opened "at the caret" go (`cursorAnchorPosition`): the middle of the
    /// cursor cell's bottom edge, in window coordinates. `None` before the first layout.
    pub fn cursor_anchor(&self) -> Option<Point<Pixels>> {
        let origin = self.grid_origin()?;
        if self.size.cols == 0 || self.size.rows == 0 {
            return None;
        }
        let cursor = self.emulator.cursor();
        let row = cursor
            .line
            .saturating_sub(self.emulator.viewport_top())
            .min(usize::from(self.size.rows) - 1);
        let column = cursor.col.min(usize::from(self.size.cols) - 1);
        Some(point(
            origin.x + layout_px(((column as f32 + 0.5) * self.cell.width).round()),
            origin.y + layout_px(((row + 1) as f32 * self.cell.height).round()),
        ))
    }

    /// Whether a window position is over the terminal: inside its pane.
    fn over_pane(&self, position: Point<Pixels>) -> bool {
        self.layout
            .get()
            .pane
            .is_some_and(|pane| pane.contains(&position))
    }

    fn grid_origin(&self) -> Option<Point<Pixels>> {
        let bounds = self.layout.get().bounds?;
        Some(point(
            bounds.origin.x + layout_px(padding().left),
            bounds.origin.y + layout_px(padding().top),
        ))
    }

    /// Viewport height, content height and scroll position in px, as xterm's viewport hands
    /// them to its scrollable element (`Viewport._sync`).
    fn scroll_dimensions(&self) -> (f32, f32, f32) {
        let height = self.cell.height;
        (
            self.emulator.rows() as f32 * height,
            self.emulator.length() as f32 * height,
            self.emulator.viewport_top() as f32 * height,
        )
    }

    /// The scrollbar's slider, when the content does not fit (and there is a scrollback).
    fn scrollbar_state(&self) -> Option<ScrollbarState> {
        if self.settings.scrollback == 0 {
            return None;
        }
        let (visible, scroll_size, position) = self.scroll_dimensions();
        let state = ScrollbarState::new(visible, scroll_size, position, css(MINIMUM_SLIDER_SIZE));
        state.needed.then_some(state)
    }

    /// Where a window position falls on the scrollbar: the offset below the track's top, when
    /// it is on the track. The track runs down the right edge of the padding box, as tall as
    /// the rows.
    fn scrollbar_offset(&self, position: Point<Pixels>) -> Option<f32> {
        let bounds = self.layout.get().bounds?;
        let right = f32::from(bounds.origin.x + bounds.size.width) - padding().right;
        let left = right - scrollbar_width();
        let top = f32::from(bounds.origin.y) + padding().top;
        let (visible, _, _) = self.scroll_dimensions();
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        (x >= left && x < right && y >= top && y < top + visible).then_some(y - top)
    }

    /// Scroll the viewport to a scroll position in px, rounded to a whole row.
    fn scroll_to_position(&mut self, position: f32) {
        let (visible, scroll_size, _) = self.scroll_dimensions();
        let line = line_for_position(position, visible, scroll_size, self.cell.height);
        if line != self.emulator.viewport_top() {
            self.emulator.scroll_to_line(line);
        }
        self.scrolled_at = Some(Instant::now());
    }

    /// A left press on the scrollbar: on the slider it starts a drag; on the track it jumps
    /// the slider's middle to the pointer and drags on from there (VS Code's scrollbar).
    fn press_scrollbar(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) -> bool {
        let (Some(offset), Some(mut state)) = (
            self.scrollbar_offset(event.position),
            self.scrollbar_state(),
        ) else {
            return false;
        };
        if !state.on_slider(offset) {
            self.scroll_to_position(state.position_for_offset(offset));
            state = self.scrollbar_state().unwrap_or(state);
        }
        self.scrollbar_drag = Some(ScrollbarDrag {
            press: event.position,
            state,
            start: self.scroll_dimensions().2,
        });
        self.schedule_tick(cx);
        cx.notify();
        true
    }

    fn drag_scrollbar(&mut self, drag: ScrollbarDrag, position: Point<Pixels>) {
        // Windows snaps a slider back when the pointer strays far from it sideways.
        let strayed = f32::from(position.x - drag.press.x).abs() > css(POINTER_DRAG_RESET_DISTANCE);
        let target = if cfg!(windows) && strayed {
            drag.start
        } else {
            drag.state
                .position_for_delta(f32::from(position.y - drag.press.y))
        };
        self.scroll_to_position(target);
    }

    /// Whether the pointer is over the slider (it lights up as xterm's does).
    fn over_slider(&self, position: Point<Pixels>) -> bool {
        match (self.scrollbar_offset(position), self.scrollbar_state()) {
            (Some(offset), Some(state)) => state.on_slider(offset),
            _ => false,
        }
    }

    /// The arrow keys that take the shell's cursor to the clicked cell (Alt+click).
    fn move_cursor_sequence(&self, position: Point<Pixels>) -> Option<String> {
        // Only while the viewport shows the bottom (xterm's `ybase === ydisp`).
        if self.emulator.display_offset() != 0 {
            return None;
        }
        let (row, col, _, _) = self.cell_at(position, false)?;
        let base = self.emulator.scrollback_len();
        let cursor = self.emulator.cursor();
        let state = MoveToCell {
            base,
            rows: self.emulator.rows(),
            cursor: (cursor.col, cursor.line.saturating_sub(base)),
            has_scrollback: !self.emulator.is_alt_screen() && self.emulator.scrollback_limit() > 0,
            application_cursor: self.emulator.application_cursor(),
        };
        Some(move_to_cell_sequence(&self.emulator, state, (col, row)))
    }

    /// The cell under a window position: `(viewport row, column, x, y)` with pixels relative to the
    /// grid. Selection rounds to the nearer cell edge, as xterm does.
    fn cell_at(
        &self,
        position: Point<Pixels>,
        for_selection: bool,
    ) -> Option<(usize, usize, f32, f32)> {
        let origin = self.grid_origin()?;
        let x = f32::from(position.x - origin.x);
        let y = f32::from(position.y - origin.y);
        let cols = self.emulator.cols();
        let rows = self.emulator.rows();
        let adjusted = if for_selection {
            x + self.cell.width / 2.0
        } else {
            x
        };
        let col = (adjusted / self.cell.width).floor().clamp(
            0.0,
            if for_selection {
                cols as f32
            } else {
                cols as f32 - 1.0
            },
        ) as usize;
        let row = (y / self.cell.height).floor().clamp(0.0, rows as f32 - 1.0) as usize;
        Some((row, col, x.max(0.0), y.max(0.0)))
    }

    fn buffer_point(&self, position: Point<Pixels>, for_selection: bool) -> Option<BufferPoint> {
        let (row, col, _, y) = self.cell_at(position, for_selection)?;
        let mut line = self.emulator.viewport_top() + row;
        // Dragging above or below the grid selects into the scrollback.
        if y <= 0.0 && for_selection {
            line = self.emulator.viewport_top();
        }
        Some(BufferPoint::new(
            line.min(self.emulator.length().saturating_sub(1)),
            col,
        ))
    }

    /// Whether a program that reads the mouse gets this click or movement (`programOwnsClick`):
    /// it does unless the modifier that keeps the pointer for the terminal's own selection is
    /// held, which is Shift on Windows and Linux.
    fn mouse_reporting(&self, modifiers: &gpui_kit::Modifiers) -> bool {
        right_click_owned_by_program(RightClickContext {
            mouse_tracking: protocol_active(self.emulator.mouse_protocol()),
            shift: modifiers.shift,
            alt: modifiers.alt,
            is_mac: self.settings.is_mac,
            // xterm's `macOptionClickForcesSelection`, which Muxus leaves off.
            mac_option_click_forces_selection: false,
        })
    }

    /// The clipboard holds a picture and no text, so a program that pastes on a right click
    /// would find nothing in it.
    fn clipboard_holds_only_image(cx: &App) -> bool {
        cx.read_from_clipboard().is_some_and(|item| {
            item.text().is_none_or(|text| text.is_empty())
                && item
                    .entries()
                    .iter()
                    .any(|entry| matches!(entry, ClipboardEntry::Image(_)))
        })
    }

    fn report_mouse(
        &mut self,
        position: Point<Pixels>,
        button: ReportButton,
        action: MouseAction,
        modifiers: &gpui_kit::Modifiers,
    ) -> bool {
        let Some((row, col, x, y)) = self.cell_at(position, false) else {
            return false;
        };
        let report = MouseReport {
            col,
            row,
            x: x.round() as usize,
            y: y.round() as usize,
            button,
            action,
            ctrl: modifiers.control,
            alt: modifiers.alt,
            shift: modifiers.shift,
        };
        let protocol = self.emulator.mouse_protocol();
        let encoding = self.emulator.mouse_encoding();
        if let Some(bytes) = self.mouse.report(
            protocol,
            encoding,
            report,
            self.emulator.cols(),
            self.emulator.rows(),
        ) && !self.closed
        {
            let _ = self.input.try_send(TransportInput::Data(bytes));
        }
        true
    }

    fn link_click(event_button: MouseButton, modifiers: &gpui_kit::Modifiers) -> LinkClick {
        LinkClick {
            button: match event_button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                _ => 2,
            },
            alt: modifiers.alt,
            ctrl: modifiers.control,
            meta: modifiers.platform,
            shift: modifiers.shift,
        }
    }

    /// The link under a cell, and what hovering it says: an OSC 8 hyperlink first, as xterm
    /// asks its own link provider first, then web and file links.
    fn link_under(&self, point: BufferPoint) -> Option<(BufferLink, Option<SharedString>)> {
        // The last line of an ended session is always the one above the cursor.
        if let Some(words) = &self.line_actions
            && let Some(prompt) = self.emulator.cursor().line.checked_sub(1)
            && let Some((link, hint)) =
                action_links_at(&self.emulator, prompt, point.line, |text| words(text))
                    .into_iter()
                    .find(|(link, _)| link.contains(point))
        {
            return Some((link, Some(hint.into())));
        }
        if let Some(link) = self.hyperlink_under(point) {
            // An OSC 8 label can be unrelated to its destination: the hint is the real target.
            let hint = SharedString::from(link.text.clone());
            return Some((link, Some(hint)));
        }
        let mouse_tracking = protocol_active(self.emulator.mouse_protocol());
        let link = link_at(
            &self.emulator,
            point,
            self.settings.file_links,
            mouse_tracking,
        )?;
        let hint = terminal_link_hint(self.settings.link_activation, self.settings.is_mac);
        Some((link, hint.map(SharedString::from)))
    }

    /// An OSC 8 hyperlink under a cell. It leads to a file when its target names one this
    /// session's editor could open, and to the web otherwise.
    fn hyperlink_under(&self, point: BufferPoint) -> Option<BufferLink> {
        let cells = self.emulator.styled_line(point.line)?;
        let id = cells.get(point.col)?.hyperlink?;
        let url = self.emulator.hyperlink_url(id)?;
        let start = (0..=point.col)
            .rev()
            .take_while(|c| cells[*c].hyperlink == Some(id))
            .last()?;
        let end = (point.col..cells.len())
            .take_while(|c| cells[*c].hyperlink == Some(id))
            .last()?;
        Some(BufferLink {
            target: match terminal_file_target(&url) {
                Some(file) => LinkTarget::File(file),
                None => LinkTarget::Web(url.clone()),
            },
            start: BufferPoint::new(point.line, start),
            end: BufferPoint::new(point.line, end),
            text: url,
        })
    }

    /// Whether the click is the gesture that opens the link (`terminalLinkActivationMatches`):
    /// the one of the preference, and a plain click for words that act.
    fn link_gesture(
        &self,
        link: &BufferLink,
        button: MouseButton,
        modifiers: &gpui_kit::Modifiers,
    ) -> bool {
        let activation = match link.target {
            LinkTarget::Action(_) => LinkActivation::Direct,
            _ => link_activation_for_platform(self.settings.link_activation, self.settings.is_mac),
        };
        link_activation_matches(Self::link_click(button, modifiers), activation)
    }

    /// Whether the link can be opened here: a web address, a file where this session's files
    /// can be opened, or words that act.
    fn link_opens(&self, link: &BufferLink) -> bool {
        match &link.target {
            LinkTarget::Web(url) => web_link_target(url).is_some(),
            LinkTarget::File(_) => self.settings.file_links,
            LinkTarget::Action(_) => true,
        }
    }

    /// Make words of the line above the cursor do something with a plain click
    /// ([`TerminalViewEvent::LineAction`]), as the last line of an ended session offers what its
    /// keys do. `words` finds them in that line's text; the older lines further up stay text.
    pub fn set_line_actions(&mut self, words: Option<LineActions>, cx: &mut Context<Self>) {
        self.line_actions = words;
        self.hovered_link = None;
        self.link_hint = None;
        cx.notify();
    }

    /// Open the link under the pointer when the click is the gesture for it.
    fn activate_link(
        &mut self,
        position: Point<Pixels>,
        button: MouseButton,
        modifiers: &gpui_kit::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some((link, _)) = self
            .buffer_point(position, false)
            .and_then(|point| self.link_under(point))
        else {
            return;
        };
        if !self.link_gesture(&link, button, modifiers) || !self.link_opens(&link) {
            return;
        }
        match link.target {
            // A drag that ends on the words has selected text.
            LinkTarget::Action(_) if self.has_selection() => {}
            LinkTarget::Action(action) => cx.emit(TerminalViewEvent::LineAction(action)),
            LinkTarget::Web(url) => {
                if let Some(url) = web_link_target(&url) {
                    self.selection = None;
                    cx.emit(TerminalViewEvent::OpenUrl(url));
                }
            }
            LinkTarget::File(file) => cx.emit(TerminalViewEvent::OpenFile {
                path: file.path,
                position: file.position,
            }),
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus, cx);
        // The scrollbar takes its presses before the terminal or the program sees them.
        if event.button == MouseButton::Left && self.press_scrollbar(event, cx) {
            return;
        }
        let owned = self.mouse_reporting(&event.modifiers);
        if event.button == MouseButton::Right {
            let had_selection = self.has_selection();
            // A program that reads the mouse and pastes on a right click reads the clipboard as
            // text. A copied picture is kept from it and pasted here, as its path.
            let intent =
                terminal_right_click_intent(self.settings.right_click, &self.selection_text());
            let taken = right_click_taken_from_program(
                owned,
                &intent,
                owned
                    && matches!(intent, RightClickIntent::Paste)
                    && Self::clipboard_holds_only_image(cx),
            );
            // macOS selects the word under the pointer for the context menu (xterm's
            // `rightClickSelectsWord`), only when the menu would otherwise have no selection.
            if right_click_selects_word(
                self.settings.is_mac,
                self.settings.right_click,
                had_selection,
                owned,
            ) && let Some(point) = self.buffer_point(event.position, false)
            {
                self.selection = Selection::begin(&self.emulator, SelectionMode::Word, point);
                cx.notify();
            }
            if !owned || taken {
                self.on_right_click(event, cx);
            } else if !had_selection {
                // The click is the program's alone: acting on it here as well would paste
                // twice. A right click on a selection is not sent to it either, as in xterm.
                self.reporting_button = Some(ReportButton::Right);
                self.report_mouse(
                    event.position,
                    ReportButton::Right,
                    MouseAction::Down,
                    &event.modifiers,
                );
            }
            return;
        }
        let button = match event.button {
            MouseButton::Left => ReportButton::Left,
            MouseButton::Middle => ReportButton::Middle,
            _ => return,
        };
        // A press on a link with the gesture that opens it is kept from the program, which
        // would otherwise get a button down without the release that opening the link takes.
        if event.button == MouseButton::Left
            && protocol_active(self.emulator.mouse_protocol())
            && self
                .buffer_point(event.position, false)
                .and_then(|point| self.link_under(point))
                .is_some_and(|(link, _)| {
                    self.link_gesture(&link, event.button, &event.modifiers)
                        && self.link_opens(&link)
                })
        {
            self.link_press = true;
            return;
        }
        if owned {
            self.reporting_button = Some(button);
            self.report_mouse(event.position, button, MouseAction::Down, &event.modifiers);
            return;
        }
        if event.button == MouseButton::Middle {
            // Its release pastes ([`Self::on_middle_click`]).
            self.middle_press = true;
            return;
        }
        let Some(point) = self.buffer_point(event.position, true) else {
            return;
        };
        if event.modifiers.shift
            && let Some(selection) = &mut self.selection
        {
            // Shift+click extends the selection.
            selection.extend(&self.emulator, point);
            self.selecting = true;
            cx.notify();
            return;
        }
        let mode = match event.click_count {
            2 => SelectionMode::Word,
            n if n >= 3 => SelectionMode::Line,
            _ if event.modifiers.alt && !self.settings.is_mac => SelectionMode::Column,
            _ => SelectionMode::Normal,
        };
        let anchor = if mode == SelectionMode::Normal || mode == SelectionMode::Column {
            point
        } else {
            self.buffer_point(event.position, false).unwrap_or(point)
        };
        self.selection = Selection::begin(&self.emulator, mode, anchor);
        self.selecting = true;
        self.mouse_down_at = Some(Instant::now());
        cx.notify();
    }

    fn on_right_click(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let selection = self.selection_text();
        match terminal_right_click_intent(self.settings.right_click, &selection) {
            RightClickIntent::Copy { selection } => {
                cx.write_to_clipboard(ClipboardItem::new_string(selection));
                self.selection = None;
                cx.notify();
            }
            RightClickIntent::Paste => self.paste_clipboard(cx),
            RightClickIntent::Menu { selection } => {
                cx.emit(TerminalViewEvent::ContextMenu {
                    position: event.position,
                    selection,
                });
            }
        }
    }

    /// A middle click that was not a program's: it pastes the clipboard, or on Linux the text
    /// that was last selected, unless the preference turns it off. Both go the way of any
    /// other paste, so several lines are shown first.
    fn on_middle_click(&mut self, modifiers: &gpui_kit::Modifiers, cx: &mut Context<Self>) {
        match terminal_middle_click(
            self.settings.middle_click,
            self.mouse_reporting(modifiers),
            self.settings.primary_selection,
        ) {
            TerminalMiddleClick::Paste => self.paste_clipboard(cx),
            TerminalMiddleClick::Selection => {
                // With nothing selected anywhere, nothing is pasted.
                let Some(text) = primary_selection_text(cx).filter(|text| !text.is_empty()) else {
                    return;
                };
                if self.app_pastes {
                    cx.emit(TerminalViewEvent::PasteTextRequested(text));
                } else {
                    self.paste(&text, cx);
                }
            }
            TerminalMiddleClick::Nothing => {}
        }
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if let Some(drag) = self.scrollbar_drag {
            if event.pressed_button == Some(MouseButton::Left) {
                self.drag_scrollbar(drag, event.position);
                cx.notify();
                return;
            }
            // The button came up outside the window.
            self.end_scrollbar_drag(cx);
        }
        let over_slider = self.over_slider(event.position);
        if over_slider != self.slider_hovered {
            self.slider_hovered = over_slider;
            cx.notify();
        }
        if let Some(button) = self.reporting_button {
            self.report_mouse(event.position, button, MouseAction::Move, &event.modifiers);
            return;
        }
        if self.selecting && event.pressed_button == Some(MouseButton::Left) {
            if let Some(origin) = self.grid_origin() {
                // Dragging past the top or bottom scrolls.
                let y = f32::from(event.position.y - origin.y);
                let grid_height = self.emulator.rows() as f32 * self.cell.height;
                if y < 0.0 {
                    self.emulator.scroll_lines(-1);
                } else if y > grid_height {
                    self.emulator.scroll_lines(1);
                }
            }
            if let Some(point) = self.buffer_point(event.position, true) {
                let point = match self.selection.as_ref().map(|s| s.mode) {
                    Some(SelectionMode::Word | SelectionMode::Line) => {
                        self.buffer_point(event.position, false).unwrap_or(point)
                    }
                    _ => point,
                };
                if let Some(selection) = &mut self.selection {
                    selection.extend(&self.emulator, point);
                }
            }
            cx.notify();
            return;
        }
        if event.pressed_button.is_none() && self.mouse_reporting(&event.modifiers) {
            self.report_mouse(
                event.position,
                ReportButton::None,
                MouseAction::Move,
                &event.modifiers,
            );
        }
        let inside = self.over_pane(event.position);
        let (link, hint) = if inside {
            self.buffer_point(event.position, false)
                .and_then(|p| self.link_under(p))
                .unzip()
        } else {
            (None, None)
        };
        let hint = hint.flatten();
        if link != self.hovered_link || hint != self.link_hint {
            self.hovered_link = link;
            self.link_hint = hint;
            cx.notify();
        }
    }

    fn end_scrollbar_drag(&mut self, cx: &mut Context<Self>) {
        if self.scrollbar_drag.take().is_some() {
            if !self.hovered {
                self.left_at = Some(Instant::now());
            }
            self.schedule_tick(cx);
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.scrollbar_drag.is_some() {
            self.end_scrollbar_drag(cx);
            return;
        }
        if let Some(button) = self.reporting_button.take() {
            self.report_mouse(event.position, button, MouseAction::Up, &event.modifiers);
            return;
        }
        let inside = self.over_pane(event.position);
        if event.button == MouseButton::Middle && std::mem::take(&mut self.middle_press) {
            // Only a middle click of the terminal's own pastes into it.
            if inside {
                self.on_middle_click(&event.modifiers, cx);
            }
            return;
        }
        if event.button == MouseButton::Left && std::mem::take(&mut self.link_press) {
            if inside {
                self.activate_link(event.position, event.button, &event.modifiers, cx);
                cx.notify();
            }
            return;
        }
        if event.button != MouseButton::Left || !self.selecting {
            return;
        }
        self.selecting = false;
        let quick = self
            .mouse_down_at
            .take()
            .is_some_and(|at| at.elapsed() < ALT_CLICK_MOVE_CURSOR_TIME);
        // A quick Alt+click without a selection moves the shell's cursor there with arrow keys
        // (xterm's `altClickMovesCursor`, off while Alt is the link gesture).
        if quick
            && event.modifiers.alt
            && alt_click_moves_cursor(self.settings.link_activation, self.settings.is_mac)
            && self.selection_text().encode_utf16().count() <= 1
        {
            if !self.has_selection() {
                self.selection = None;
            }
            if let Some(sequence) = self.move_cursor_sequence(event.position) {
                self.user_input(sequence.into_bytes(), cx);
            }
            cx.notify();
            return;
        }
        if !self.has_selection() {
            self.selection = None;
            // A click without a drag: open a link under the configured gesture.
            self.activate_link(event.position, event.button, &event.modifiers, cx);
        } else {
            // Linux pastes the text that was last selected on a middle click.
            if self.settings.primary_selection {
                write_primary_selection(self.selection_text(), cx);
            }
            if self.settings.copy_on_select {
                self.copy_selection(cx);
            }
        }
        cx.notify();
    }

    /// The wheel over the terminal. False where the terminal leaves it to the pane around
    /// it, which scrolls while the server keeps the grid larger than the pane.
    fn on_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) -> bool {
        // GPUI turns Shift+wheel into a horizontal scroll. The terminal has none, so Shift+wheel
        // scrolls vertically like the plain wheel (and still bypasses mouse reporting).
        let vertical = |x: f32, y: f32| {
            if event.modifiers.shift && y == 0.0 {
                x
            } else {
                y
            }
        };
        let (across, down) = match event.delta {
            ScrollDelta::Lines(delta) => (delta.x, delta.y),
            ScrollDelta::Pixels(delta) => (
                f32::from(delta.x) / self.cell.height,
                f32::from(delta.y) / self.cell.height,
            ),
        };
        let lines = vertical(across, down);
        if event.modifiers.control {
            // Ctrl+wheel zoom, the convention every terminal user tries first.
            if lines > 0.0 {
                self.zoom_in(cx);
            } else if lines < 0.0 {
                self.zoom_out(cx);
            }
            return true;
        }
        // xterm keeps a wheel event from the box around it only when it did something with
        // it: the rest scrolls that box, where it scrolls.
        if self.pane_scrolls() && !self.takes_wheel(event, lines, across.abs() > down.abs()) {
            return false;
        }
        self.scroll_remainder += lines;
        let whole = self.scroll_remainder.trunc();
        self.scroll_remainder -= whole;
        let amount = whole as isize;
        if amount == 0 {
            return true;
        }
        let up = amount > 0;
        if self.mouse_reporting(&event.modifiers)
            && self.emulator.mouse_protocol() != muxus_term::mouse::MouseProtocol::X10
        {
            for _ in 0..amount.unsigned_abs() {
                // xterm's wheel up is button 4 (code 64), wheel down button 5 (code 65).
                let action = if up {
                    MouseAction::Up
                } else {
                    MouseAction::Down
                };
                self.report_mouse(
                    event.position,
                    ReportButton::Wheel,
                    action,
                    &event.modifiers,
                );
            }
            return true;
        }
        if self.emulator.is_alt_screen() {
            // No scrollback in full-screen programs: the wheel becomes arrow keys.
            let prefix = if self.emulator.application_cursor() {
                "\x1bO"
            } else {
                "\x1b["
            };
            let key = format!("{prefix}{}", if up { 'A' } else { 'B' });
            if !self.closed {
                let _ = self.input.try_send(TransportInput::Data(
                    key.repeat(amount.unsigned_abs()).into_bytes(),
                ));
            }
            return true;
        }
        self.emulator.scroll_lines(-amount);
        self.scrolled_at = Some(Instant::now());
        self.schedule_tick(cx);
        cx.notify();
        true
    }

    /// Whether xterm keeps a wheel event to itself (it cancels the event) or lets the box
    /// around it have it. A program that reads the wheel gets every event. Without a
    /// scrollback, on the alternate screen, every one that goes up or down becomes arrow
    /// keys. Otherwise xterm's scrollable element keeps the ones that moved the scrollback:
    /// it follows the larger of the two directions, and has nothing that scrolls sideways.
    fn takes_wheel(&self, event: &ScrollEvent, lines: f32, sideways: bool) -> bool {
        if self.mouse_reporting(&event.modifiers)
            && self.emulator.mouse_protocol() != muxus_term::mouse::MouseProtocol::X10
        {
            return true;
        }
        if lines == 0.0 {
            return false;
        }
        if self.emulator.is_alt_screen() {
            return true;
        }
        if sideways && !event.modifiers.shift {
            return false;
        }
        let top = self.emulator.viewport_top();
        if lines > 0.0 {
            top > 0
        } else {
            top < self.emulator.scrollback_len()
        }
    }

    // ---- keyboard ------------------------------------------------------------------------

    fn key_context(&self) -> KeyEncodeContext {
        KeyEncodeContext {
            application_cursor: self.emulator.application_cursor(),
            kitty_flags: self.emulator.kitty_keyboard_flags(),
            is_mac: self.settings.is_mac,
            mac_option_is_meta: self.settings.is_mac && {
                let (left, right) = muxus_os::keys::held_option_keys();
                option_is_meta(
                    self.settings.mac_option_as_meta,
                    HeldOptionKeys { left, right },
                )
            },
            is_windows: cfg!(windows),
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let ev = keyboard_event(keystroke, event.is_held);
        match key_down(
            &ev,
            keystroke.key_char.as_deref(),
            &self.key_context(),
            true,
        ) {
            KeyAction::Send(data) => {
                cx.stop_propagation();
                self.user_input(data.into_bytes(), cx);
            }
            KeyAction::ScrollPage { up } => {
                cx.stop_propagation();
                let rows = self.emulator.rows() as isize - 1;
                self.emulator.scroll_lines(if up { -rows } else { rows });
                self.scrolled_at = Some(Instant::now());
                self.schedule_tick(cx);
                cx.notify();
            }
            KeyAction::SelectAll => {
                cx.stop_propagation();
                self.select_all(cx);
            }
            // Text arrives through the input handler (IME, dead keys, plain typing).
            KeyAction::Text | KeyAction::Ignored => {}
        }
    }

    // ---- actions -------------------------------------------------------------------------

    fn action_copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.copy_selection(cx) {
            // The next right click pastes again; the match Find is on stays for it to go on from.
            self.clear_selection_unless_found(cx);
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn action_paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        self.paste_clipboard(cx);
    }

    fn action_select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all(cx);
    }

    fn action_find(&mut self, _: &FindAction, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
    }

    fn action_find_older(&mut self, _: &FindOlder, _: &mut Window, cx: &mut Context<Self>) {
        self.find_older(cx);
    }

    fn action_find_newer(&mut self, _: &FindNewer, _: &mut Window, cx: &mut Context<Self>) {
        self.find_newer(cx);
    }

    fn action_close_find(&mut self, _: &CloseFind, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
    }

    fn action_clear(&mut self, _: &ClearScrollback, _: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
    }

    fn action_zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_in(cx);
    }

    fn action_zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_out(cx);
    }

    fn action_zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_reset(cx);
    }

    fn action_page_up(&mut self, _: &ScrollPageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator
            .scroll_lines(-(self.emulator.rows() as isize - 1));
        cx.notify();
    }

    fn action_page_down(&mut self, _: &ScrollPageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator
            .scroll_lines(self.emulator.rows() as isize - 1);
        cx.notify();
    }

    fn action_top(&mut self, _: &ScrollToTop, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator.scroll_to_top();
        cx.notify();
    }

    fn action_bottom(&mut self, _: &ScrollToBottom, _: &mut Window, cx: &mut Context<Self>) {
        self.emulator.scroll_to_bottom();
        cx.notify();
    }

    // ---- frame ---------------------------------------------------------------------------

    /// The image as a GPUI sprite for its painted size `target` in device pixels, and whether it
    /// has a border to paint outside that size. Painted larger than its pixels, it stays at its
    /// own size and the GPU stretches it: sprites are sampled bilinearly, as the canvas the
    /// image addon draws on, and a one-pixel border repeating its edge keeps the atlas
    /// neighbours out of its edge. Painted smaller, it is scaled down here, with a filter that
    /// averages the pixels it drops. The sprite is made again when the pixels change (a frame
    /// of an animation) or the size does.
    fn render_image(
        &mut self,
        id: u64,
        pixels: &Arc<Vec<u8>>,
        width: usize,
        height: usize,
        target: (u32, u32),
    ) -> Option<(Arc<RenderImage>, bool)> {
        let own = (width as u32, height as u32);
        let stretched = target.0 >= own.0 && target.1 >= own.1 && target != own;
        let size = if stretched {
            (own.0 + 2, own.1 + 2)
        } else {
            target
        };
        if let Some(cached) = self.images.get(&id)
            && cached.size == size
            && Arc::ptr_eq(&cached.pixels, pixels)
        {
            return Some((cached.image.clone(), stretched));
        }
        if width == 0
            || height == 0
            || target.0 == 0
            || target.1 == 0
            || pixels.len() < width * height * 4
        {
            return None;
        }
        let mut sprite = if stretched {
            image::RgbaImage::from_raw(size.0, size.1, with_edge_border(pixels, width, height))?
        } else {
            let source =
                image::RgbaImage::from_raw(own.0, own.1, pixels[..width * height * 4].to_vec())?;
            if own == target {
                source
            } else {
                image::imageops::resize(
                    &source,
                    target.0,
                    target.1,
                    image::imageops::FilterType::Triangle,
                )
            }
        };
        // GPUI's sprites are BGRA.
        for pixel in sprite.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(sprite)]));
        let cached = CachedImage {
            pixels: pixels.clone(),
            size,
            image: image.clone(),
        };
        if let Some(old) = self.images.insert(id, cached) {
            self.retired_images.push(old.image);
        }
        Some((image, stretched))
    }

    /// The pictures in the rows of the viewport, run by run as xterm.js's image addon draws them
    /// (`ImageStorage.render`): the pattern first where a picture was that the terminal holds
    /// no more, then the pictures, those with the lower z-index first.
    fn frame_pictures(&mut self, top: usize, rows: usize) -> Vec<FrameImage> {
        let cell = self.emulator.cell_size();
        let logical = |(x, y): (f64, f64)| (x as f32, y as f32);
        let frame_image = |at: RunBox, sprite: &PictureSprite| FrameImage {
            origin: logical(at.origin),
            corner: logical(at.corner),
            shown: logical(at.size),
            image: sprite.image.clone(),
            width: sprite.size.0 as f32,
            height: sprite.size.1 as f32,
            border: sprite.border,
            layer: sprite.layer,
        };
        // `None` for a picture that is gone, and for one no sprite can be made of.
        let mut sprites: HashMap<u64, Option<PictureSprite>> = HashMap::new();
        let mut pattern = None;
        let mut patterns = Vec::new();
        let mut pictures: Vec<(f64, FrameImage)> = Vec::new();
        for row in 0..rows {
            let tiles = self.emulator.picture_tiles(top + row);
            for run in tile_runs(&tiles) {
                let Some(picture) = self.emulator.picture(run.picture) else {
                    if pattern.is_none() {
                        pattern = self.placeholder_sprite(cell);
                    }
                    if let Some(sprite) = &pattern {
                        patterns.push(frame_image(placeholder_box(cell, &run, row), sprite));
                    }
                    continue;
                };
                let sprite = sprites
                    .entry(run.picture)
                    .or_insert_with(|| self.picture_sprite(&picture, cell));
                if let Some(sprite) = sprite
                    && let Some(at) = run_box(cell, sprite.size, picture.columns, &run, row)
                {
                    pictures.push((picture.z, frame_image(at, sprite)));
                }
            }
        }
        pictures.sort_by(|(a, _), (b, _)| a.total_cmp(b));
        patterns
            .into_iter()
            .chain(pictures.into_iter().map(|(_, image)| image))
            .collect()
    }

    /// The sprite of a picture at the size the addon draws it in at this cell size.
    fn picture_sprite(&mut self, picture: &Picture, cell: (f64, f64)) -> Option<PictureSprite> {
        let size = drawn_size(picture, cell);
        let scale = f64::from(self.scale_factor);
        let target = (
            (size.0 * scale).round() as u32,
            (size.1 * scale).round() as u32,
        );
        let (width, height) = (picture.width as usize, picture.height as usize);
        let (image, bordered) =
            self.render_image(picture.id, &picture.pixels, width, height, target)?;
        // The border is one of the picture's pixels wide, as stretched.
        let border = if bordered {
            (
                (size.0 / f64::from(picture.width)) as f32,
                (size.1 / f64::from(picture.height)) as f32,
            )
        } else {
            (0.0, 0.0)
        };
        Some(PictureSprite {
            image,
            size,
            border,
            layer: ImageLayer::of(picture.z as i32),
        })
    }

    /// The addon's pattern for pictures that are gone, as wide as the text area. The GPU
    /// stretches it to the display's pixels, as the browser does the addon's canvas.
    fn placeholder_sprite(&mut self, cell: (f64, f64)) -> Option<PictureSprite> {
        let size = placeholder_size(self.emulator.canvas_size().0, cell.1);
        if self.placeholder.as_ref().map(|cached| cached.size) != Some(size) {
            // Black and white: the same bytes in the BGRA of GPUI's sprites.
            let pixels = placeholder_pixels(size.0, size.1);
            let sprite = image::RgbaImage::from_raw(size.0, size.1, pixels)?;
            let cached = CachedImage {
                pixels: Arc::default(),
                size,
                image: Arc::new(RenderImage::new(vec![image::Frame::new(sprite)])),
            };
            if let Some(old) = self.placeholder.replace(cached) {
                self.retired_images.push(old.image);
            }
        }
        let cached = self.placeholder.as_ref()?;
        Some(PictureSprite {
            image: cached.image.clone(),
            size: (f64::from(size.0), f64::from(size.1)),
            border: (0.0, 0.0),
            layer: ImageLayer::OverText,
        })
    }

    /// The size the server holds the terminal to, in the pane's corner, where it differs
    /// enough from the pane's to say so.
    fn render_pinned_note(
        &self,
        pinned: PinnedSize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let p = cx.theme().palette;
        // `<Typography variant="caption" sx={{ fontSize: 11, ... }}>`: the variant's line
        // height of 1.66 on the smaller size.
        let variant = caption().size(11.0).line_height(11.0 * 1.66);
        div()
            .id("terminal-pinned-size")
            .absolute()
            .right(px(14.0))
            .bottom(px(6.0))
            .px(px(6.0))
            .rounded(px(8.0))
            .border(px(1.0))
            .border_color(p.divider)
            .bg(p.background_paper)
            .opacity(0.85)
            .cursor_default()
            .occlude()
            .debug_selector(|| "terminal-pinned-size".into())
            .tooltip(Tooltip::text(PINNED_SIZE_HINT))
            .child(text(pinned_size_text(pinned), variant, p.text.secondary))
    }

    /// The "Find in terminal" box: an elevated Paper at the top right with the query field (search
    /// icon, "3/12", "1000+", "No matches" or "Invalid pattern"), the case/word/regex toggles and
    /// the older/newer/close buttons.
    fn render_search_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = *cx.theme();
        let p = theme.palette;
        let result = self.find.result();
        let can_search = self.can_search();
        let count_label = (!self.search_term.is_empty()).then(|| {
            if !can_search {
                "Invalid pattern".to_string()
            } else if result.count == 0 {
                "No matches".to_string()
            } else if result.count < MAX_FIND_MATCHES {
                // A current match that is not among the counted ones reads "0/n", as in the client.
                format!(
                    "{}/{}",
                    result.index.map_or(0, |index| index + 1),
                    result.count
                )
            } else {
                format!("{MAX_FIND_MATCHES}+")
            }
        });
        let options = self.search_options;
        // `<ToggleButton size="small" sx={{ px: 0.75, py: 0.25, fontSize: 12, border: 0 }}>`
        // with the theme's 550 weight, in a tooltip.
        let toggle = |id: &'static str,
                      text: &'static str,
                      tooltip: &'static str,
                      selected: bool,
                      cx: &mut Context<Self>,
                      apply: fn(&mut FindOptions)| {
            let selected_bg = alpha(p.text.primary, p.action.selected_opacity);
            let hover = alpha(
                p.text.primary,
                p.action.hover_opacity
                    + if selected {
                        p.action.selected_opacity
                    } else {
                        0.0
                    },
            );
            div()
                .id(id)
                .flex_none()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(theme.radius))
                .cursor(CursorStyle::PointingHand)
                .when(selected, |el| el.bg(selected_bg))
                .hover(move |el| el.bg(hover))
                .tooltip(Tooltip::text(tooltip))
                .child(
                    label(text)
                        .size(12.0)
                        .weight(TOGGLE_WEIGHT)
                        .line_height(12.0 * 1.75)
                        .color(if selected {
                            p.text.primary
                        } else {
                            p.action.active
                        })
                        .no_truncate(),
                )
                .on_click(cx.listener(move |view, _: &gpui_kit::ClickEvent, _, cx| {
                    view.toggle_search_option(apply, cx)
                }))
        };
        let weak = cx.entity().downgrade();
        let button = |id: &'static str,
                      icon: &'static str,
                      tooltip: Option<&'static str>,
                      enabled: bool,
                      action: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let weak = weak.clone();
            let mut button = IconButton::new(id, icon)
                .disabled(!enabled)
                .skip_tab()
                .on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |view, cx| action(view, window, cx));
                });
            if let Some(tooltip) = tooltip {
                button = button.tooltip(tooltip);
            }
            button
        };
        let caption = theme.typography.caption;
        let mut field = TextField::new("terminal-search-field", &self.search_input_state())
            .placeholder("Find in terminal")
            .start(muxus_ui::icon::icon("Search", 17.0, p.action.active))
            .full_width();
        if let Some(count_label) = count_label {
            field = field.end(
                label(count_label)
                    .size(caption.size)
                    .line_height(caption.line_height)
                    .color(p.text.secondary)
                    .no_truncate(),
            );
        }
        let paper = div()
            .id("terminal-search")
            // `maxWidth: 'calc(100% - 24px)'`: the room between the two margins.
            .max_w(gpui_kit::relative(1.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.0))
            .p(px(4.0))
            .bg(p.background_paper)
            .border_1()
            .border_color(p.divider)
            .rounded(px(theme.radius))
            .shadow(elevation(8, &theme))
            .font_family(muxus_ui::theme::fonts::UI)
            .text_color(p.text.primary)
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.close_search(window, cx);
                }
            }))
            // `sx={{ width: 240, flexGrow: 1 }}`
            .child(div().w(px(240.0)).flex_grow(1.0).child(field))
            // A pane too narrow for one row has these below the field.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .items_center()
                    .gap(px(2.0))
                    .ml_auto()
                    .child(toggle(
                        "search-case",
                        "Aa",
                        "Match case",
                        options.case_sensitive,
                        cx,
                        |o| o.case_sensitive = !o.case_sensitive,
                    ))
                    .child(toggle(
                        "search-word",
                        "W",
                        "Whole word",
                        options.whole_word,
                        cx,
                        |o| o.whole_word = !o.whole_word,
                    ))
                    .child(toggle(
                        "search-regex",
                        ".*",
                        "Regular expression",
                        options.regex,
                        cx,
                        |o| o.regex = !o.regex,
                    ))
                    .child(button(
                        "search-older",
                        "KeyboardArrowUp",
                        Some("Older match (Enter)"),
                        can_search,
                        |view, _, cx| view.find_older(cx),
                    ))
                    .child(button(
                        "search-newer",
                        "KeyboardArrowDown",
                        Some("Newer match (Shift+Enter)"),
                        can_search,
                        |view, _, cx| view.find_newer(cx),
                    ))
                    .child(button(
                        "search-close",
                        "Close",
                        None,
                        true,
                        |view, window, cx| view.close_search(window, cx),
                    )),
            );
        // `top: 8, right: 12`; the Paper is as wide as what is in it.
        div()
            .absolute()
            .top(px(8.0))
            .left(px(12.0))
            .right(px(12.0))
            .flex()
            .justify_end()
            .child(paper)
    }

    /// The composition at the cursor, while the cursor's line is in view (xterm's
    /// `updateCompositionElements`).
    fn frame_preedit(&self) -> Option<FramePreedit> {
        let text = self.preedit.text()?.to_owned();
        let cursor = self.emulator.cursor();
        let top = self.emulator.viewport_top();
        let rows = self.emulator.rows();
        if cursor.line < top || cursor.line >= top + rows {
            return None;
        }
        let cols = self.emulator.cols();
        let col = cursor.col.min(cols.saturating_sub(1));
        Some(FramePreedit {
            text,
            row: cursor.line - top,
            col,
            cols_left: cols - col,
        })
    }

    /// The search field's input (created when search first opens).
    fn search_input_state(&self) -> Entity<InputState> {
        self.search_input
            .clone()
            .expect("the search input exists while search is open")
    }

    /// What the painted rows are built from. The cursor is drawn on its own,
    /// so a blink of the cursor (the only change while a terminal idles) reuses
    /// the rows instead of resolving every cell again.
    fn rows_key(&self) -> RowsKey {
        RowsKey {
            content: self.emulator.content_generation(),
            top: self.emulator.viewport_top(),
            rows: self.emulator.rows(),
            cols: self.emulator.cols(),
            alt: self.emulator.is_alt_screen(),
            colors: self.emulator.colors(),
            selection: self.selection.clone(),
            find: self.find.is_open().then_some(self.find_version),
            hovered: self.hovered_link.clone(),
            focused: self.focused,
            blink: None,
            settings: self.settings_version,
        }
    }

    /// The frame to paint. While the program holds a synchronized update open
    /// (`CSI ? 2026 h`) it is still putting the screen together: the frame from before the
    /// update stays, as xterm.js keeps its renderer back until the update ends or has been open
    /// for a second. A frame built for another size or other settings is not kept.
    fn frame(&mut self, cx: &mut Context<Self>) -> Frame {
        let key = HeldKey {
            rows: self.emulator.rows(),
            cols: self.emulator.cols(),
            cell: self.cell,
            settings: self.settings_version,
        };
        if self.emulator.synchronized_update()
            && let Some((held, frame)) = &self.held_frame
            && *held == key
        {
            let frame = frame.clone();
            self.wake_after_update(cx);
            return frame;
        }
        let frame = self.build_frame();
        self.held_frame = Some((key, frame.clone()));
        frame
    }

    /// Draw again when the synchronized update that holds the frame has run out of time, in
    /// case the program says nothing more.
    fn wake_after_update(&mut self, cx: &mut Context<Self>) {
        if self.update_wake.is_some() {
            return;
        }
        self.update_wake = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UPDATE_TIMEOUT).await;
            let _ = this.update(cx, |view, cx| {
                view.update_wake = None;
                cx.notify();
            });
        }));
    }

    /// The visible rows, resolved for painting; from the cache when nothing
    /// they depend on changed. When the cells alone changed, the rows the emulator names
    /// are built again and the others kept: a full-screen program that redraws in place
    /// changes a few rows a write.
    fn frame_rows(&mut self) -> FrameRows {
        let mut key = self.rows_key();
        if let Some(cached) = &self.rows_cache {
            if cached.has_blink() {
                key.blink = Some(self.blink_visible);
            }
            if cached.key == key {
                return cached.rows.clone();
            }
        }
        // Asked with every build: the answer is what changed since the kept rows were built.
        let changed = self.emulator.take_changed_rows();
        let stand_alone = self.rows_stand_alone();
        let kept = self.rows_cache.take().filter(|cached| {
            let content = std::mem::replace(&mut key.content, cached.key.content);
            let same = stand_alone && cached.key == key;
            key.content = content;
            same
        });
        let paint = self.row_paint();
        let (rows, blinks) = match (kept, changed) {
            (Some(cached), ChangedRows::Rows(changed)) => {
                let mut rows = (*cached.rows).clone();
                let mut blinks = cached.blinks;
                let first = self.emulator.scrollback_len();
                for row in changed {
                    // A row of the screen, which the viewport shows unless it is scrolled away.
                    if let Some(row) = (first + row).checked_sub(paint.top)
                        && row < rows.len()
                    {
                        let (cells, blink) = self.build_row(&paint, row);
                        rows[row] = Rc::new(cells);
                        blinks[row] = blink;
                    }
                }
                (rows, blinks)
            }
            _ => (0..self.emulator.rows())
                .map(|row| {
                    let (cells, blink) = self.build_row(&paint, row);
                    (Rc::new(cells), blink)
                })
                .unzip(),
        };
        key.blink = blinks.contains(&true).then_some(self.blink_visible);
        let rows = Rc::new(rows);
        self.rows_cache = Some(RowsCache {
            key,
            rows: rows.clone(),
            blinks,
        });
        rows
    }

    /// Whether every row is painted from its own cells alone. A selection, Find's marks and
    /// the keyword highlights are laid over the rows together, and a change to one row can
    /// move them on another.
    fn rows_stand_alone(&self) -> bool {
        self.selection.is_none()
            && !self.find.is_open()
            && (self.emulator.is_alt_screen() || self.settings.keyword_rules.is_empty())
    }

    /// What the visible cells are resolved with: colors, search matches, keyword highlights.
    fn row_paint(&self) -> RowPaint {
        let rows = self.emulator.rows();
        let top = self.emulator.viewport_top();
        let decorations: Vec<KeywordDecoration> =
            if self.emulator.is_alt_screen() || self.settings.keyword_rules.is_empty() {
                Vec::new()
            } else {
                keyword_decorations(&self.emulator, top, rows, &self.settings.keyword_rules)
            };
        // Only the marks in the viewport are looked at per cell.
        let marks: Vec<find::FindMark> = self
            .find
            .marks(&self.emulator)
            .into_iter()
            .filter(|mark| mark.row >= top && mark.row < top + rows)
            .collect();
        RowPaint {
            colors: self.emulator.colors(),
            cols: self.emulator.cols(),
            top,
            decorations,
            marks,
            match_bg: parse_color(MATCH_BACKGROUND),
            current_bg: parse_color(CURRENT_MATCH_BACKGROUND),
        }
    }

    /// Resolve the cells of one visible row: colors, selection, search matches, keyword
    /// highlights, hovered link. Also says whether any cell blinks.
    fn build_row(&self, paint: &RowPaint, row: usize) -> (Vec<PaintCell>, bool) {
        #[cfg(test)]
        self.rows_built.set(self.rows_built.get() + 1);
        let line = paint.top + row;
        let cells = self.emulator.styled_line(line).unwrap_or_default();
        let mut painted = Vec::with_capacity(paint.cols);
        let mut has_blink = false;
        for (col, cell) in cells.iter().enumerate().take(paint.cols) {
            let point = BufferPoint::new(line, col);
            let selected = self
                .selection
                .as_ref()
                .is_some_and(|s| s.contains(&self.emulator, point));
            let keyword = paint
                .decorations
                .iter()
                .rev()
                .find(|d| d.line == line && col >= d.col && col < d.col + d.width);
            let mut context = CellContext {
                selected,
                focused: self.focused,
                decoration_fg: keyword.map(|d| parse_color(&d.foreground)),
                decoration_bg: keyword.and_then(|d| d.background.as_deref().map(parse_color)),
                decoration_top: false,
                minimum_contrast_ratio: self.settings.minimum_contrast_ratio,
            };
            let mut marked = paint.marks.iter().filter(|mark| {
                mark.row == line && col >= mark.column && col < mark.column + mark.width
            });
            // The current match is drawn over the others.
            match marked.clone().find(|mark| mark.current).or(marked.next()) {
                Some(mark) if mark.current => {
                    context.decoration_bg = Some(paint.current_bg);
                    context.decoration_top = true;
                }
                Some(_) => context.decoration_bg = Some(paint.match_bg),
                None => {}
            }
            let resolved = resolve_cell(cell, &paint.colors, &context);
            let link = self
                .hovered_link
                .as_ref()
                .is_some_and(|l| l.contains(point));
            has_blink |= cell.style.blink;
            let blink_hidden = cell.style.blink && !self.blink_visible;
            let text = if cell.text.is_empty() || cell.style.invisible || blink_hidden {
                " ".to_string()
            } else {
                cell.text.clone()
            };
            painted.push(PaintCell {
                text,
                width: cell.width,
                fg: hsla(resolved.fg),
                bg: resolved.bg.map(hsla),
                underline: cell.style.underline,
                underline_color: hsla(resolved.underline),
                bold: cell.style.bold,
                italic: cell.style.italic,
                strikethrough: cell.style.strikethrough,
                overline: cell.style.overline,
                link,
            });
        }
        while painted.len() < paint.cols {
            painted.push(PaintCell {
                text: " ".into(),
                width: 1,
                fg: hsla(paint.colors.foreground),
                bg: None,
                underline: muxus_term::style::UnderlineStyle::None,
                underline_color: hsla(paint.colors.foreground),
                bold: false,
                italic: false,
                strikethrough: false,
                overline: false,
                link: false,
            });
        }
        (painted, has_blink)
    }

    fn build_frame(&mut self) -> Frame {
        let colors = self.emulator.colors();
        let rows = self.emulator.rows();
        let top = self.emulator.viewport_top();
        let focused = self.focused;
        let frame_rows = self.frame_rows();
        let state = self.emulator.cursor();
        let cursor =
            (state.visible && !self.closed && state.line >= top && state.line < top + rows).then(
                || {
                    let under = self
                        .emulator
                        .styled_line(state.line)
                        .and_then(|cells| cells.get(state.col).cloned())
                        .unwrap_or_default();
                    FrameCursor {
                        row: state.line - top,
                        col: state.col,
                        width: under.width.max(1),
                        shape: state.shape.unwrap_or(self.settings.cursor_style),
                        focused,
                        hidden: !self.blink_visible,
                        color: hsla(colors.cursor),
                        accent: hsla(colors.cursor_accent),
                        text: if under.text.is_empty() {
                            " ".into()
                        } else {
                            under.text.clone()
                        },
                        bold: under.style.bold,
                        italic: under.style.italic,
                    }
                },
            );

        let images = if self.emulator.has_pictures() {
            self.frame_pictures(top, rows)
        } else {
            Vec::new()
        };
        // The sprites of pictures the terminal holds no more leave the atlas.
        let (emulator, retired) = (&self.emulator, &mut self.retired_images);
        self.images.retain(|id, cached| {
            let keep = emulator.picture(*id).is_some();
            if !keep {
                retired.push(cached.image.clone());
            }
            keep
        });

        let length = self.emulator.length();
        let opacity = self.scrollbar_opacity();
        // xterm's slider colors: the foreground at 20%, 40% under the pointer, 50% while dragged.
        let slider_alpha = if self.scrollbar_drag.is_some() {
            0.5
        } else if self.slider_hovered {
            0.4
        } else {
            0.2
        };
        let scrollbar = self
            .scrollbar_state()
            .filter(|_| opacity > 0.0)
            .map(|state| Scrollbar {
                top: state.slider_position,
                height: state.slider_size,
                color: hsla(
                    colors
                        .foreground
                        .with_alpha((slider_alpha * 255.0 * opacity).round() as u8),
                ),
            });

        let mut ruler = Vec::new();
        if !self.emulator.is_alt_screen() && length > 0 {
            let fraction = |line: usize| line as f32 / length as f32;
            for line in self.emulator.failed_command_lines() {
                ruler.push(RulerMark {
                    start: fraction(line),
                    end: fraction(line),
                    lane: RulerLane::Left,
                    color: hsla(parse_color(ERROR_MARK_COLOR)),
                });
            }
            // The current match comes last, so it is drawn over the others.
            for mark in self.find.marks(&self.emulator) {
                if !mark.in_ruler {
                    continue;
                }
                ruler.push(RulerMark {
                    start: fraction(mark.row),
                    end: fraction(mark.row),
                    lane: RulerLane::Center,
                    color: hsla(parse_color(if mark.current {
                        CURRENT_MATCH_OVERVIEW_RULER
                    } else {
                        MATCH_OVERVIEW_RULER
                    })),
                });
            }
        }

        Frame {
            rows: frame_rows,
            cell: self.cell,
            fonts: self.fonts.clone(),
            cursor,
            images,
            scrollbar,
            ruler,
            buffer_lines: length,
            preedit: self.frame_preedit(),
        }
    }
}

/// The text that was last selected anywhere, which Linux pastes on a middle click. Other systems
/// have no such selection.
fn primary_selection_text(cx: &App) -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        cx.read_from_primary().and_then(|item| item.text())
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = cx;
        None
    }
}

/// Make the terminal's selection the text Linux pastes on a middle click, as Chromium does for
/// the text xterm selects.
fn write_primary_selection(text: String, cx: &mut App) {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    if !text.is_empty() {
        cx.write_to_primary(ClipboardItem::new_string(text));
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = (text, cx);
    }
}

fn line_ending() -> &'static str {
    if cfg!(windows) { "\r\n" } else { "\n" }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.update_metrics(window);
        // Focus is read at paint time: focus events that fire before the view is first drawn
        // would otherwise be missed. An inactive window shows the inactive cursor, as a blurred
        // xterm does.
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if focused != self.focused {
            self.focused = focused;
            self.restart_blink();
            self.schedule_tick(cx);
        }
        // Images the last frame replaced: no painted frame shows them any more.
        for image in self.retired_images.drain(..) {
            cx.drop_image(image, Some(window));
        }
        let frame = self.frame(cx);
        // The frame may have brought a blinking cursor or blinking text into view.
        self.schedule_tick(cx);
        // A frame of the scrollback, or with Find's marks, read rows that were packed.
        if self.find.is_open() || self.emulator.viewport_top() < self.emulator.scrollback_len() {
            self.compact_after_rest(cx);
        }
        let link_hint = self.link_hint.clone();
        let colors = self.emulator.colors();
        let background = hsla(colors.background);
        let layout = self.layout.clone();
        let painted_layout = self.layout.clone();
        let entity = cx.entity();
        let weak = entity.downgrade();
        let focus = self.focus.clone();
        let frames = self.frames.clone();
        let painted_frames = self.frames.clone();
        let pane_scroll = self.pane_scroll.clone();
        // A pane the server keeps larger than this tab has room for is scrolled to, not cut
        // off: it has the scrollbars of a box with `overflow: auto`, which take their
        // thickness from its inside.
        let pinned = self.pinned;
        let extent = self.grid_extent();
        let bar = pane_scrollbar_size();
        let (bar_across, bar_down) = self.pane_bars();
        let bars = size(
            layout_px(if bar_down { bar } else { 0.0 }),
            layout_px(if bar_across { bar } else { 0.0 }),
        );
        // How far the pane scrolls, as the frame before this one laid it out: the thumbs of
        // its scrollbars are drawn for that.
        let scroll_max = self.pane_scroll.max_offset();
        let refit = std::mem::take(&mut self.fit_asked);
        let mouse_cursor = if self.hovered_link.is_some() {
            CursorStyle::PointingHand
        } else if protocol_active(self.emulator.mouse_protocol()) {
            CursorStyle::Arrow
        } else {
            CursorStyle::IBeam
        };

        let grid = canvas(
            move |bounds, window, cx| {
                // The inside of the pane as this frame lays it out, and the pane around the
                // scrollbars it was given.
                let pane = pane_scroll.bounds();
                let container = pane.size + bars;
                let before = layout.replace(Layout {
                    bounds: Some(Bounds::new(bounds.origin, pane.size)),
                    pane: Some(pane),
                    container: Some(container),
                });
                // The client's `ResizeObserver`: the pane has another size, or is back from
                // behind another tab, where it had none.
                let resized = frames.get() == 0 || before.container != Some(container);
                // The scrollbars this frame has are those of the size the pane had before, and
                // their thumbs those of what it scrolled by then.
                let room = (f32::from(container.width), f32::from(container.height));
                let bars_differ = pinned.is_some()
                    && (overflow_auto(room, extent, bar) != (bar_across, bar_down)
                        || pane_scroll.max_offset() != scroll_max);
                if resized || refit || bars_differ {
                    let weak = weak.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            if resized {
                                view.pane_resized(cx);
                            }
                            if refit {
                                view.fit_terminal(cx);
                            }
                            if bars_differ {
                                cx.notify();
                            }
                        });
                    });
                }
            },
            move |bounds, _, window, cx| {
                // The `.xterm` box is as large as the inside of the pane. A grid the server
                // keeps larger is drawn past its edge, as far as the pane scrolls.
                let xterm = painted_layout.get().bounds.unwrap_or(bounds);
                paint_frame(&frame, xterm, bounds, window, cx);
                window.handle_input(&focus, ElementInputHandler::new(xterm, entity.clone()), cx);
                let view = entity.clone();
                // Dropped with the frame: the view knows while it is in one.
                let in_frame = InFrame::new(&painted_frames);
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    let _ = &in_frame;
                    if phase == DispatchPhase::Bubble {
                        view.update(cx, |view, cx| view.on_mouse_move(event, cx));
                    }
                });
                let view = entity.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        view.update(cx, |view, cx| view.on_mouse_up(event, cx));
                    }
                });
            },
        )
        .size_full()
        .min_w(layout_px(extent.0))
        .min_h(layout_px(extent.1));

        let search_bar =
            (self.search_open && self.search_input.is_some()).then(|| self.render_search_bar(cx));
        let pinned_note = pinned
            .filter(|pinned| pinned.noted)
            .map(|pinned| self.render_pinned_note(pinned, cx));
        let theme = *cx.theme();
        // The inside of the pane: what the pane scrolls, where it scrolls.
        let inside = div()
            .id("terminal-pane")
            .absolute()
            .top_0()
            .left_0()
            .right(bars.width)
            .bottom(bars.height)
            .overflow_hidden()
            .track_scroll(&self.pane_scroll)
            .child(grid);
        let scrollbar_down = bar_down.then(|| {
            div()
                .absolute()
                .top_0()
                .right_0()
                .bottom(bars.height)
                .w(bars.width)
                .child(
                    pane_scrollbar::vertical(&self.pane_scroll, &theme)
                        .id("terminal-pane-scrollbar"),
                )
        });
        let scrollbar_across = bar_across.then(|| {
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .right(bars.width)
                .h(bars.height)
                .child(
                    pane_scrollbar::horizontal(&self.pane_scroll, &theme)
                        .id("terminal-pane-scrollbar-across"),
                )
        });
        // No frame of its own: the pane's sheet is the terminal's edge.
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("terminal")
                    .key_context("Terminal")
                    .track_focus(&self.focus)
                    .size_full()
                    .bg(background)
                    .overflow_hidden()
                    .cursor(mouse_cursor)
                    // How the link under the pointer opens, or where an OSC 8 link leads
                    // (the `title` the client sets on the terminal).
                    .when_some(link_hint, |el, hint| el.tooltip(Tooltip::text(hint)))
                    .on_action(cx.listener(Self::action_copy))
                    .on_action(cx.listener(Self::action_paste))
                    .on_action(cx.listener(Self::action_select_all))
                    .on_action(cx.listener(Self::action_find))
                    .on_action(cx.listener(Self::action_find_older))
                    .on_action(cx.listener(Self::action_find_newer))
                    .on_action(cx.listener(Self::action_close_find))
                    .on_action(cx.listener(Self::action_clear))
                    .on_action(cx.listener(Self::action_zoom_in))
                    .on_action(cx.listener(Self::action_zoom_out))
                    .on_action(cx.listener(Self::action_zoom_reset))
                    .on_action(cx.listener(Self::action_page_up))
                    .on_action(cx.listener(Self::action_page_down))
                    .on_action(cx.listener(Self::action_top))
                    .on_action(cx.listener(Self::action_bottom))
                    .on_key_down(cx.listener(Self::on_key_down))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
                    .on_scroll(cx.listener(|view, event: &ScrollEvent, window, cx| {
                        if !view.on_scroll(event, cx) {
                            view.scroll_pane(event.delta.pixel_delta(window.line_height()), cx);
                        }
                    }))
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        view.hovered = *hovered;
                        if !*hovered {
                            view.left_at = Some(Instant::now());
                            view.schedule_tick(cx);
                        }
                        cx.notify();
                    }))
                    .child(inside)
                    .children(scrollbar_down)
                    .children(scrollbar_across),
            )
            .children(pinned_note)
            .children(search_bar)
    }
}

/// The IME sees what xterm's hidden textarea holds while composing: the composition, with the
/// caret at its end (see [`Composition`]). Committed text goes to the session and leaves
/// nothing behind.
impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        self.preedit.text_for_range(range, adjusted)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(self.preedit.selection())
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.preedit.marked_range()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit.clear();
        self.user_input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        new_text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.preedit.set(new_text);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The IME window opens at the cursor.
        let cursor = self.emulator.cursor();
        let row = cursor.line.checked_sub(self.emulator.viewport_top())?;
        let origin = element_bounds.origin
            + point(
                layout_px(padding().left + cursor.col as f32 * self.cell.width),
                layout_px(padding().top + row as f32 * self.cell.height),
            );
        Some(Bounds::new(
            origin,
            gpui_kit::size(layout_px(self.cell.width), layout_px(self.cell.height)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

/// Open a terminal view in an entity.
pub fn new_terminal_view(
    channels: TransportChannels,
    settings: TerminalSettings,
    window: &mut Window,
    cx: &mut App,
) -> Entity<TerminalView> {
    cx.new(|cx| TerminalView::new(channels, settings, window, cx))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use muxus_core::stream::TransportEnds;
    use muxus_term::middle_click::MiddleClickAction;
    use muxus_term::right_click::RightClickAction;

    use super::*;

    /// A terminal in a headless window, laid out at a known place with 10×20px cells.
    fn terminal(
        cx: &mut TestAppContext,
        settings: TerminalSettings,
        cols: u16,
        rows: u16,
    ) -> (Entity<TerminalView>, TransportEnds, &mut VisualTestContext) {
        cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
        let (channels, ends) = TransportChannels::pair(256);
        let (view, cx) =
            cx.add_window_view(|window, cx| TerminalView::new(channels, settings, window, cx));
        cx.run_until_parked();
        place(&view, cx, cols, rows);
        (view, ends, cx)
    }

    /// 10×20px cells (whatever the test fonts measure) on a grid of `cols` × `rows`. The grid
    /// stays where the window drew it.
    fn place(view: &Entity<TerminalView>, cx: &mut VisualTestContext, cols: u16, rows: u16) {
        view.update(cx, |view, _| {
            view.cell = CellSize {
                width: 10.0,
                height: 20.0,
                baseline_shift: 0.0,
            };
            view.emulator.resize(cols, rows);
        });
    }

    /// The window position of the middle of a cell.
    fn cell(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        col: usize,
        row: usize,
    ) -> Point<Pixels> {
        let origin = view.read_with(cx, |view, _| view.grid_origin().expect("laid out"));
        origin
            + point(
                layout_px(col as f32 * 10.0 + 5.0),
                layout_px(row as f32 * 20.0 + 10.0),
            )
    }

    /// The window position just inside a cell's left edge, where a selection begins or ends
    /// with that cell.
    fn cell_edge(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        col: usize,
        row: usize,
    ) -> Point<Pixels> {
        cell(view, cx, col, row) - point(layout_px(4.0), layout_px(0.0))
    }

    /// The window position `y` px down the scrollbar's track.
    fn track(view: &Entity<TerminalView>, cx: &mut VisualTestContext, y: f32) -> Point<Pixels> {
        view.read_with(cx, |view, _| {
            let bounds = view.layout.get().bounds.expect("laid out");
            point(
                bounds.origin.x + bounds.size.width
                    - layout_px(padding().right + scrollbar_width() / 2.0),
                bounds.origin.y + layout_px(padding().top + y),
            )
        })
    }

    fn down(position: Point<Pixels>, button: MouseButton, modifiers: Modifiers) -> MouseDownEvent {
        MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }
    }

    fn up(position: Point<Pixels>, button: MouseButton, modifiers: Modifiers) -> MouseUpEvent {
        MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }
    }

    fn moved(position: Point<Pixels>, pressed: Option<MouseButton>) -> MouseMoveEvent {
        MouseMoveEvent {
            position,
            pressed_button: pressed,
            modifiers: Modifiers::default(),
        }
    }

    fn press(view: &Entity<TerminalView>, cx: &mut VisualTestContext, event: MouseDownEvent) {
        cx.update(|window, cx| view.update(cx, |view, cx| view.on_mouse_down(&event, window, cx)));
    }

    fn click(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        position: Point<Pixels>,
        modifiers: Modifiers,
    ) {
        press(view, cx, down(position, MouseButton::Left, modifiers));
        view.update(cx, |view, cx| {
            view.on_mouse_up(&up(position, MouseButton::Left, modifiers), cx)
        });
    }

    fn write(view: &Entity<TerminalView>, cx: &mut VisualTestContext, text: &str) {
        view.update(cx, |view, cx| view.write_output(text.as_bytes(), cx));
    }

    /// What the view sent to the session as data since the last call.
    fn sent(ends: &TransportEnds, cx: &mut VisualTestContext) -> String {
        cx.run_until_parked();
        let mut data = Vec::new();
        while let Ok(input) = ends.input.try_recv() {
            if let TransportInput::Data(bytes) = input {
                data.extend(bytes);
            }
        }
        String::from_utf8(data).unwrap()
    }

    fn alt() -> Modifiers {
        Modifiers {
            alt: true,
            ..Modifiers::default()
        }
    }

    #[gpui::test]
    fn an_alt_click_moves_the_shell_cursor_with_arrow_keys(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            link_activation: LinkActivation::Ctrl,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(&view, cx, "$ echo hi");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        let at = cell(&view, cx, 2, 0);
        click(&view, cx, at, alt());
        assert_eq!(sent(&ends, cx), "\x1b[D".repeat(7));
        // A plain click sends nothing.
        let at = cell(&view, cx, 5, 0);
        click(&view, cx, at, Modifiers::default());
        assert_eq!(sent(&ends, cx), "");
        // Alt is the link gesture: Alt+click leaves the cursor alone.
        view.update(cx, |view, cx| {
            let settings = TerminalSettings {
                link_activation: LinkActivation::Alt,
                ..view.settings().clone()
            };
            view.set_settings(settings, cx);
        });
        place(&view, cx, 40, 5);
        let at = cell(&view, cx, 2, 0);
        click(&view, cx, at, alt());
        assert_eq!(sent(&ends, cx), "");
    }

    #[gpui::test]
    fn find_starts_at_the_newest_match_and_enter_goes_up(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 6);
        write(&view, cx, "error 1\r\nerror 2\r\nerror 3\r\n$ ");
        // The window fits the grid to itself a moment after it drew: let that pass first.
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        place(&view, cx, 40, 6);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.set_search_query("error", FindOptions::default(), window, cx)
            })
        });
        cx.run_until_parked();
        let result = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            let result = view.read_with(cx, |view, _| view.search_result());
            (result.index, result.count)
        };
        let selected = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let range = view.selection.as_ref()?.range(&view.emulator)?;
                Some((range.0.line, view.selection_text()))
            })
        };
        assert_eq!(result(&view, cx), (Some(2), 3));
        assert_eq!(selected(&view, cx), Some((2, "error".to_string())));
        // Enter goes up, Shift+Enter back down; after the oldest comes the newest.
        view.update(cx, |view, cx| view.find_older(cx));
        assert_eq!(result(&view, cx), (Some(1), 3));
        view.update(cx, |view, cx| view.find_newer(cx));
        assert_eq!(result(&view, cx), (Some(2), 3));
        view.update(cx, |view, cx| {
            view.find_older(cx);
            view.find_older(cx);
            view.find_older(cx);
        });
        assert_eq!(result(&view, cx), (Some(2), 3));
        // What is printed later is marked once the output rests.
        write(&view, cx, "error 4\r\n");
        assert_eq!(result(&view, cx), (Some(2), 3));
        cx.executor().advance_clock(find::SETTLE * 2);
        cx.run_until_parked();
        assert_eq!(result(&view, cx), (Some(2), 4));
        // A pattern that is not finished is not searched for.
        view.update(cx, |view, cx| {
            view.set_search(
                "err(",
                FindOptions {
                    regex: true,
                    ..FindOptions::default()
                },
                cx,
            )
        });
        assert_eq!(result(&view, cx), (None, 0));
        view.update(cx, |view, cx| {
            view.set_search("error", FindOptions::default(), cx)
        });
        assert_eq!(result(&view, cx).1, 4);
        // Closing takes the marks and the match's selection away.
        cx.update(|window, cx| view.update(cx, |view, cx| view.close_search(window, cx)));
        assert_eq!(result(&view, cx), (None, 0));
        assert_eq!(selected(&view, cx), None);
        assert!(view.read_with(cx, |view, _| view.find.marks(&view.emulator).is_empty()));
    }

    #[gpui::test]
    fn a_right_click_on_macos_selects_the_word_for_the_menu(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            right_click: RightClickAction::Menu,
            is_mac: true,
            ..TerminalSettings::default()
        };
        let (view, _ends, cx) = terminal(cx, settings, 40, 5);
        let menus = Rc::new(RefCell::new(Vec::<String>::new()));
        let seen = menus.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &TerminalViewEvent, _| {
                if let TerminalViewEvent::ContextMenu { selection, .. } = event {
                    seen.borrow_mut().push(selection.clone());
                }
            })
        });
        write(&view, cx, "hello world");
        place(&view, cx, 40, 5);
        let right_click = |view: &Entity<TerminalView>, cx: &mut VisualTestContext, col| {
            let at = cell(view, cx, col, 0);
            press(view, cx, down(at, MouseButton::Right, Modifiers::default()));
            cx.run_until_parked();
        };
        right_click(&view, cx, 8);
        assert_eq!(menus.borrow().as_slice(), ["world"]);
        // A selection that exists is kept for the menu.
        right_click(&view, cx, 1);
        assert_eq!(menus.borrow().last().unwrap(), "world");
        // Elsewhere than macOS the menu gets only what was already selected.
        view.update(cx, |view, cx| {
            view.clear_selection(cx);
            let settings = TerminalSettings {
                is_mac: false,
                ..view.settings().clone()
            };
            view.set_settings(settings, cx);
        });
        place(&view, cx, 40, 5);
        right_click(&view, cx, 1);
        assert_eq!(menus.borrow().last().unwrap(), "");
    }

    #[gpui::test]
    fn a_right_click_paste_goes_to_the_app_when_it_paces_pastes(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            right_click: RightClickAction::Paste,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        let requests = Rc::new(Cell::new(0));
        let seen = requests.clone();
        let _subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &TerminalViewEvent, _| {
                if matches!(event, TerminalViewEvent::PasteRequested) {
                    seen.set(seen.get() + 1);
                }
            })
        });
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ls".into())));
        let right_click = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            let at = cell(view, cx, 1, 0);
            press(view, cx, down(at, MouseButton::Right, Modifiers::default()));
            cx.run_until_parked();
        };
        // On its own the view pastes, unpaced, as xterm does.
        right_click(&view, cx);
        assert_eq!(sent(&ends, cx), "ls");
        assert_eq!(requests.get(), 0);
        // In the app the paste goes through the app's paste command instead.
        view.update(cx, |view, _| view.set_app_pastes(true));
        right_click(&view, cx);
        assert_eq!(sent(&ends, cx), "");
        assert_eq!(requests.get(), 1);
    }

    #[gpui::test]
    fn a_reported_right_press_is_reported_released(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            right_click: RightClickAction::Menu,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        // Button-event tracking with SGR coordinates.
        write(&view, cx, "\x1b[?1002h\x1b[?1006h");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        let at = cell(&view, cx, 2, 1);
        press(
            &view,
            cx,
            down(at, MouseButton::Right, Modifiers::default()),
        );
        view.update(cx, |view, cx| {
            view.on_mouse_up(&up(at, MouseButton::Right, Modifiers::default()), cx)
        });
        assert_eq!(sent(&ends, cx), "\x1b[<2;3;2M\x1b[<2;3;2m");
    }

    fn shift() -> Modifiers {
        Modifiers {
            shift: true,
            ..Modifiers::default()
        }
    }

    /// Every event the view emits from here on, as its debug text.
    fn record(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
    ) -> (Rc<RefCell<Vec<String>>>, gpui::Subscription) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(view, move |_, event: &TerminalViewEvent, _| {
                seen.borrow_mut().push(format!("{event:?}"));
            })
        });
        (events, subscription)
    }

    fn release(
        view: &Entity<TerminalView>,
        cx: &mut VisualTestContext,
        position: Point<Pixels>,
        button: MouseButton,
    ) {
        view.update(cx, |view, cx| {
            view.on_mouse_up(&up(position, button, Modifiers::default()), cx)
        });
    }

    #[gpui::test]
    fn a_right_click_is_the_programs_alone_when_it_reads_the_mouse(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            right_click: RightClickAction::Paste,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(&view, cx, "\x1b[?1000h\x1b[?1006h");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ls".into())));
        let at = cell(&view, cx, 2, 1);
        // It used to paste twice: once here and once by the program.
        press(
            &view,
            cx,
            down(at, MouseButton::Right, Modifiers::default()),
        );
        release(&view, cx, at, MouseButton::Right);
        assert_eq!(sent(&ends, cx), "\x1b[<2;3;2M\x1b[<2;3;2m");
        // Shift gives the click to Muxus, which pastes and reports nothing.
        press(&view, cx, down(at, MouseButton::Right, shift()));
        release(&view, cx, at, MouseButton::Right);
        assert_eq!(sent(&ends, cx), "ls");
    }

    #[gpui::test]
    fn a_right_click_with_a_copied_picture_is_kept_from_the_program(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(&view, cx, "\x1b[?1000h\x1b[?1006h");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        view.update(cx, |view, _| view.set_app_pastes(true));
        let (events, _subscription) = record(&view, cx);
        let picture = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1, 2, 3]);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_image(&picture)));
        let at = cell(&view, cx, 2, 1);
        press(
            &view,
            cx,
            down(at, MouseButton::Right, Modifiers::default()),
        );
        release(&view, cx, at, MouseButton::Right);
        // The app pastes the picture's path; the program, which reads text, gets no click.
        assert_eq!(sent(&ends, cx), "");
        assert_eq!(*events.borrow(), ["PasteRequested"]);
    }

    #[gpui::test]
    fn a_right_click_on_a_selection_is_not_sent_to_the_program(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(&view, cx, "hello world\x1b[?1003h\x1b[?1006h");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        // Shift selects in a program that reads the mouse.
        let (from, to) = (cell_edge(&view, cx, 0, 0), cell_edge(&view, cx, 5, 0));
        press(&view, cx, down(from, MouseButton::Left, shift()));
        view.update(cx, |view, cx| {
            view.on_mouse_move(&moved(to, Some(MouseButton::Left)), cx);
            view.on_mouse_up(&up(to, MouseButton::Left, shift()), cx);
        });
        assert_eq!(view.read_with(cx, |view, _| view.selection_text()), "hello");
        sent(&ends, cx);
        // The pointer moving on is reported, and the text stays selected.
        view.update(cx, |view, cx| view.on_mouse_move(&moved(from, None), cx));
        assert_eq!(sent(&ends, cx), "\x1b[<35;1;1M");
        assert_eq!(view.read_with(cx, |view, _| view.selection_text()), "hello");
        press(
            &view,
            cx,
            down(to, MouseButton::Right, Modifiers::default()),
        );
        release(&view, cx, to, MouseButton::Right);
        assert_eq!(sent(&ends, cx), "");
        // With Shift the click is Muxus's, which copies the selection.
        press(&view, cx, down(to, MouseButton::Right, shift()));
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some("hello"));
    }

    #[gpui::test]
    fn a_middle_click_pastes_unless_the_setting_turns_it_off(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            primary_selection: false,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings.clone(), 40, 5);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ls".into())));
        let at = cell(&view, cx, 2, 1);
        let middle_click =
            |view: &Entity<TerminalView>, cx: &mut VisualTestContext, to: Point<Pixels>| {
                press(
                    view,
                    cx,
                    down(at, MouseButton::Middle, Modifiers::default()),
                );
                release(view, cx, to, MouseButton::Middle);
            };
        middle_click(&view, cx, at);
        assert_eq!(sent(&ends, cx), "ls");
        // Only a click of the terminal's own pastes: one that ends elsewhere does not, and
        // neither does a release whose press was somewhere else.
        middle_click(&view, cx, point(layout_px(-50.0), layout_px(-50.0)));
        release(&view, cx, at, MouseButton::Middle);
        assert_eq!(sent(&ends, cx), "");
        // Several lines go the way of any other paste and are shown first.
        let (events, _subscription) = record(&view, cx);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("a\nb".into())));
        middle_click(&view, cx, at);
        assert_eq!(sent(&ends, cx), "");
        assert_eq!(*events.borrow(), ["ConfirmPaste(\"a\\nb\")"]);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ls".into())));
        // A program that reads the mouse gets the click, and nothing is pasted.
        write(&view, cx, "\x1b[?1000h\x1b[?1006h");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        middle_click(&view, cx, at);
        assert_eq!(sent(&ends, cx), "\x1b[<1;3;2M\x1b[<1;3;2m");
        write(&view, cx, "\x1b[?1000l");
        place(&view, cx, 40, 5);
        view.update(cx, |view, cx| {
            let settings = TerminalSettings {
                middle_click: MiddleClickAction::None,
                ..settings
            };
            view.set_settings(settings, cx);
        });
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        middle_click(&view, cx, at);
        assert_eq!(sent(&ends, cx), "");
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[gpui::test]
    fn a_middle_click_on_linux_pastes_the_text_that_was_last_selected(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            primary_selection: true,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(&view, cx, "hello world");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("ls".into())));
        let at = cell(&view, cx, 2, 1);
        // With nothing selected anywhere, nothing is pasted.
        press(
            &view,
            cx,
            down(at, MouseButton::Middle, Modifiers::default()),
        );
        release(&view, cx, at, MouseButton::Middle);
        assert_eq!(sent(&ends, cx), "");
        // What is selected in the terminal is what the next middle click pastes.
        let (from, to) = (cell_edge(&view, cx, 0, 0), cell_edge(&view, cx, 5, 0));
        press(
            &view,
            cx,
            down(from, MouseButton::Left, Modifiers::default()),
        );
        view.update(cx, |view, cx| {
            view.on_mouse_move(&moved(to, Some(MouseButton::Left)), cx);
            view.on_mouse_up(&up(to, MouseButton::Left, Modifiers::default()), cx);
        });
        press(
            &view,
            cx,
            down(at, MouseButton::Middle, Modifiers::default()),
        );
        release(&view, cx, at, MouseButton::Middle);
        assert_eq!(sent(&ends, cx), "hello");
    }

    #[gpui::test]
    fn a_link_press_is_kept_from_a_program_that_reads_the_mouse(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            link_activation: LinkActivation::Direct,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings, 40, 5);
        write(
            &view,
            cx,
            "see https://example.com/x here\x1b[?1000h\x1b[?1006h",
        );
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        let (events, _subscription) = record(&view, cx);
        // The program would get a button down without the release that opening the link takes.
        let at = cell(&view, cx, 8, 0);
        click(&view, cx, at, Modifiers::default());
        assert_eq!(sent(&ends, cx), "");
        assert_eq!(*events.borrow(), ["OpenUrl(\"https://example.com/x\")"]);
        // Beside the link the click is the program's.
        let at = cell(&view, cx, 1, 0);
        click(&view, cx, at, Modifiers::default());
        assert_eq!(sent(&ends, cx), "\x1b[<0;2;1M\x1b[<0;2;1m");
        assert_eq!(events.borrow().len(), 1);
    }

    #[gpui::test]
    fn hovering_a_link_says_how_it_opens_or_where_it_leads(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            link_activation: LinkActivation::Alt,
            file_links: true,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, _ends, cx) = terminal(cx, settings, 60, 5);
        write(
            &view,
            cx,
            "https://example.com \x1b]8;;file:///srv/app/main.rs#L12\x1b\\the source\x1b]8;;\x1b\\ end",
        );
        place(&view, cx, 60, 5);
        let hint = |view: &Entity<TerminalView>, cx: &mut VisualTestContext, col: usize| {
            let at = cell(view, cx, col, 0);
            view.update(cx, |view, cx| view.on_mouse_move(&moved(at, None), cx));
            view.read_with(cx, |view, _| view.link_hint.clone())
        };
        assert_eq!(
            hint(&view, cx, 3).as_deref(),
            Some("Alt + left click to open")
        );
        // An OSC 8 label can be unrelated to its destination: the hint is the real target.
        assert_eq!(
            hint(&view, cx, 22).as_deref(),
            Some("file:///srv/app/main.rs#L12")
        );
        assert_eq!(hint(&view, cx, 32), None);
        // Its file opens at the line it names.
        let (events, _subscription) = record(&view, cx);
        let at = cell(&view, cx, 22, 0);
        click(&view, cx, at, alt());
        let events = events.borrow();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].starts_with("OpenFile"), "{events:?}");
        assert!(
            events[0].contains("path: \"/srv/app/main.rs\""),
            "{events:?}"
        );
        assert!(events[0].contains("line_number: 12"), "{events:?}");
    }

    #[gpui::test]
    fn the_words_of_the_line_above_the_cursor_act_on_a_plain_click(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            link_activation: LinkActivation::Alt,
            is_mac: false,
            ..TerminalSettings::default()
        };
        let (view, _ends, cx) = terminal(cx, settings, 40, 6);
        write(
            &view,
            cx,
            "press any key to go\r\nthe report\r\npress any key to go\r\n",
        );
        place(&view, cx, 40, 6);
        let words: LineActions = Rc::new(|line: &str| {
            line.find("any key")
                .map(|start| ActionWords {
                    action: "go".into(),
                    hint: "Click to go".into(),
                    start,
                    end: line.len(),
                })
                .into_iter()
                .collect()
        });
        view.update(cx, |view, cx| view.set_line_actions(Some(words), cx));
        let (events, _subscription) = record(&view, cx);
        // The older line further up stays text.
        let older = cell(&view, cx, 8, 0);
        click(&view, cx, older, Modifiers::default());
        assert!(events.borrow().is_empty());
        let at = cell(&view, cx, 8, 2);
        view.update(cx, |view, cx| view.on_mouse_move(&moved(at, None), cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.link_hint.clone())
                .as_deref(),
            Some("Click to go")
        );
        // Another key held is not the plain click the words take.
        click(&view, cx, at, shift());
        click(&view, cx, at, alt());
        assert!(events.borrow().is_empty());
        click(&view, cx, at, Modifiers::default());
        assert_eq!(*events.borrow(), ["LineAction(\"go\")"]);
        // Before the words the line is text as well.
        let before = cell(&view, cx, 2, 2);
        click(&view, cx, before, Modifiers::default());
        assert_eq!(events.borrow().len(), 1);
    }

    #[gpui::test]
    fn a_hidden_cursor_leaves_the_blink_timer_off(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            cursor_blink: true,
            ..TerminalSettings::default()
        };
        let (view, _ends, cx) = terminal(cx, settings, 40, 5);
        // The window of a test is not the active one, so the view is told it has the keyboard.
        let ticks = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.update(cx, |view, _| {
                view.focused = true;
                view.next_tick_delay().is_some()
            })
        };
        assert!(ticks(&view, cx));
        // A full-screen program hides the cursor: nothing blinks, so no frame is drawn.
        write(&view, cx, "\x1b[?25l");
        assert!(!ticks(&view, cx));
        write(&view, cx, "\x1b[?25h");
        assert!(ticks(&view, cx));
        // An ended session shows no cursor either.
        view.update(cx, |view, _| view.closed = true);
        assert!(!ticks(&view, cx));
    }

    #[gpui::test]
    fn shift_wheel_scrolls_although_it_arrives_horizontal(cx: &mut TestAppContext) {
        let (view, ends, cx) = terminal(cx, TerminalSettings::default(), 40, 10);
        let lines: String = (0..100).map(|i| format!("line {i}\r\n")).collect();
        write(&view, cx, &lines);
        place(&view, cx, 40, 10);
        let top = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.emulator.viewport_top())
        };
        assert_eq!(top(&view, cx), 91);
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let wheel = |view: &Entity<TerminalView>, cx: &mut VisualTestContext, x: f32| {
            let event = ScrollEvent {
                position: cell(view, cx, 2, 2),
                delta: ScrollDelta::Lines(point(x, 0.0)),
                modifiers: shift,
                ..ScrollEvent::default()
            };
            view.update(cx, |view, cx| view.on_scroll(&event, cx));
        };
        // GPUI hands Shift+wheel up over as a horizontal delta.
        wheel(&view, cx, 3.0);
        assert_eq!(top(&view, cx), 88);
        // Shift still bypasses a program reading the mouse: the wheel scrolls the scrollback.
        write(&view, cx, "\x1b[?1000h\x1b[?1006h");
        sent(&ends, cx);
        wheel(&view, cx, 2.0);
        assert_eq!(top(&view, cx), 86);
        assert_eq!(sent(&ends, cx), "");
    }

    #[gpui::test]
    fn the_scrollbar_drags_and_jumps_to_a_press_on_its_track(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 10);
        let lines: String = (0..100).map(|i| format!("line {i}\r\n")).collect();
        write(&view, cx, &lines);
        place(&view, cx, 40, 10);
        let top = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.emulator.viewport_top())
        };
        let bottom = top(&view, cx);
        assert_eq!(bottom, 91);
        // 200px of track over 101 lines: the 20px minimum slider, at the bottom.
        let state = view.read_with(cx, |view, _| view.scrollbar_state().unwrap());
        assert_eq!(state.slider_size, 20.0);
        assert_eq!(state.slider_position, 180.0);
        // A press on the track centres the slider on the pointer (and does not select).
        let at = track(&view, cx, 60.0);
        press(&view, cx, down(at, MouseButton::Left, Modifiers::default()));
        let jumped = top(&view, cx);
        let expected = (((60.0 - 10.0) / state.slider_ratio).round() / 20.0).round() as usize;
        assert_eq!(jumped, expected);
        // The press goes on as a drag.
        let at = track(&view, cx, 100.0);
        view.update(cx, |view, cx| {
            view.on_mouse_move(&moved(at, Some(MouseButton::Left)), cx);
        });
        let dragged = top(&view, cx);
        assert!(dragged > jumped, "{dragged} > {jumped}");
        assert!(view.read_with(cx, |view, _| view.selection.is_none()));
        // Past the end it stops at the bottom; the release ends the drag.
        let at = track(&view, cx, 1000.0);
        view.update(cx, |view, cx| {
            view.on_mouse_move(&moved(at, Some(MouseButton::Left)), cx);
            view.on_mouse_up(&up(at, MouseButton::Left, Modifiers::default()), cx);
        });
        assert_eq!(top(&view, cx), bottom);
        assert!(view.read_with(cx, |view, _| view.scrollbar_drag.is_none()));
        // A press on the slider itself does not jump.
        let slider_middle = view.read_with(cx, |view, _| {
            let state = view.scrollbar_state().unwrap();
            state.slider_position + state.slider_size / 2.0
        });
        let at = track(&view, cx, slider_middle);
        press(&view, cx, down(at, MouseButton::Left, Modifiers::default()));
        assert_eq!(top(&view, cx), bottom);
    }

    #[gpui::test]
    fn an_ime_composition_shows_at_the_cursor_and_is_sent_when_committed(cx: &mut TestAppContext) {
        let (view, ends, cx) = terminal(cx, TerminalSettings::default(), 40, 5);
        write(&view, cx, "$ ");
        place(&view, cx, 40, 5);
        sent(&ends, cx);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "にほ", None, window, cx);
                assert_eq!(view.marked_text_range(window, cx), Some(0..2));
                let mut adjusted = None;
                assert_eq!(
                    view.text_for_range(1..9, &mut adjusted, window, cx)
                        .as_deref(),
                    Some("ほ")
                );
                assert_eq!(adjusted, Some(1..2));
                assert_eq!(
                    view.selected_text_range(false, window, cx).map(|s| s.range),
                    Some(2..2)
                );
                let preedit = view.frame_preedit().expect("shown");
                assert_eq!(
                    (
                        preedit.text.as_str(),
                        preedit.row,
                        preedit.col,
                        preedit.cols_left
                    ),
                    ("にほ", 0, 2, 38)
                );
            })
        });
        // Nothing reaches the session while composing.
        assert_eq!(sent(&ends, cx), "");
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "にほん", None, window, cx);
                view.replace_text_in_range(None, "日本", window, cx);
                assert_eq!(view.marked_text_range(window, cx), None);
                assert!(view.frame_preedit().is_none());
            })
        });
        assert_eq!(sent(&ends, cx), "日本");
    }

    #[gpui::test]
    fn the_scrollback_size_and_image_storage_follow_the_settings(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 10);
        // New settings measure the font again, and other cells are fitted: the grid is the
        // one that fits the window with the cells of the font.
        view.update(cx, |view, cx| {
            view.metrics_key = None;
            cx.notify();
        });
        cx.run_until_parked();
        let lines: String = (0..100).map(|i| format!("line {i}\r\n")).collect();
        write(&view, cx, &lines);
        view.update(cx, |view, cx| {
            let settings = TerminalSettings {
                scrollback: 20,
                ..view.settings().clone()
            };
            view.set_settings(settings, cx);
        });
        view.read_with(cx, |view, _| {
            assert_eq!(view.emulator.scrollback_len(), 20);
            assert_eq!(view.emulator.scrollback_limit(), 20);
        });
        view.update(cx, |view, _| view.set_active(false));
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.emulator.image_storage_limit(),
                BACKGROUND_IMAGE_STORAGE_MB
            );
        });
        view.update(cx, |view, _| view.set_active(true));
        view.read_with(cx, |view, _| {
            assert_eq!(view.emulator.image_storage_limit(), ACTIVE_IMAGE_STORAGE_MB);
        });
    }

    /// Output leaves the scrollback's rows as they were written; once the terminal has rested
    /// they are packed, and the task that does it is gone until there is output again.
    #[gpui::test]
    fn the_scrollback_is_packed_once_the_terminal_has_rested(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 5);
        let rest = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(COMPACT_AFTER);
            cx.run_until_parked();
            // A pause follows every packed block.
            for _ in 0..64 {
                cx.executor().advance_clock(COMPACT_PAUSE);
                cx.run_until_parked();
            }
        };
        let lines: String = (0..1000).map(|line| format!("line {line}\r\n")).collect();
        write(&view, cx, &lines);
        view.read_with(cx, |view, _| assert!(view.compact_task.is_some()));
        // Output before the rest is over starts it again.
        cx.executor().advance_clock(COMPACT_AFTER / 2);
        cx.run_until_parked();
        write(&view, cx, "more\r\n");
        cx.executor()
            .advance_clock(COMPACT_AFTER / 2 + COMPACT_PAUSE);
        cx.run_until_parked();
        view.read_with(cx, |view, _| assert!(view.compact_task.is_some()));
        rest(cx);
        view.update(cx, |view, _| {
            assert!(view.compact_task.is_none());
            assert!(
                !view.emulator.compact_scrollback(1),
                "nothing was left to pack"
            );
            assert!(view.emulator.scrollback_len() > 900);
        });
        write(&view, cx, "again\r\n");
        view.read_with(cx, |view, _| assert!(view.compact_task.is_some()));
        rest(cx);
        view.read_with(cx, |view, _| assert!(view.compact_task.is_none()));
    }

    /// A full-screen program that redraws in place changes a few rows a write: those are
    /// resolved again and the others kept, and the frame is the one that building every row
    /// gives.
    #[gpui::test]
    fn the_rows_a_write_did_not_change_are_kept(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 10);
        let screen: String = (1..=10)
            .map(|row| format!("\x1b[{row};1H\x1b[3{}mrow {row}\x1b[0m", row % 8))
            .collect();
        write(
            &view,
            cx,
            &format!("\x1b[?1049h{screen}\x1b[5;20H\x1b[5mblinks\x1b[0m"),
        );
        // The rows resolved since this was last asked, whether a frame of the window or the
        // one taken here resolved them; and each row of the frame is held against one built
        // now.
        let built = |view: &mut TerminalView, cx: &mut Context<TerminalView>| {
            let frame = view.frame(cx);
            let built = view.rows_built.get();
            let paint = view.row_paint();
            for (row, cells) in frame.rows.iter().enumerate() {
                assert_eq!(**cells, view.build_row(&paint, row).0, "row {row}");
            }
            view.rows_built.set(0);
            built
        };
        view.update(cx, |view, _| {
            view.rows_cache = None;
            view.rows_built.set(0);
        });
        assert_eq!(view.update(cx, built), 10);
        assert_eq!(view.update(cx, built), 0, "nothing changed");

        // The row that was written and the row the cursor left.
        write(&view, cx, "\x1b[3;1Hchanged");
        assert_eq!(view.update(cx, built), 2);
        write(&view, cx, "\x1b[3;9H, twice\x1b[9;1H\x1b[2Kand this one");
        assert_eq!(view.update(cx, built), 2);

        // What every row is drawn with changed: the blink phase, the focus.
        view.update(cx, |view, _| view.blink_visible = !view.blink_visible);
        assert_eq!(view.update(cx, built), 10);
        view.update(cx, |view, _| view.focused = !view.focused);
        assert_eq!(view.update(cx, built), 10);
        // A scroll moves every row, and so does the other screen.
        write(&view, cx, "\x1b[10;1H\r\nscrolled");
        assert_eq!(view.update(cx, built), 10);
        write(&view, cx, "\x1b[?1049l");
        assert_eq!(view.update(cx, built), 10);
        // On the primary screen too, with nothing laid over the rows.
        write(&view, cx, "prompt");
        assert_eq!(view.update(cx, built), 1);
    }

    #[gpui::test]
    fn a_program_that_asks_for_focus_reports_hears_at_once_who_has_the_focus(
        cx: &mut TestAppContext,
    ) {
        let (view, ends, cx) = terminal(cx, TerminalSettings::default(), 20, 4);
        view.update(cx, |view, cx| view.set_focused(true, cx));
        assert_eq!(sent(&ends, cx), "");
        write(&view, cx, "\x1b[?1004h");
        assert_eq!(sent(&ends, cx), "\x1b[I");
        // The changes are reported as before.
        view.update(cx, |view, cx| view.set_focused(false, cx));
        assert_eq!(sent(&ends, cx), "\x1b[O");
        write(&view, cx, "\x1b[?1004l\x1b[?1004h");
        assert_eq!(sent(&ends, cx), "\x1b[O");
        write(&view, cx, "\x1b[?1004l");
        view.update(cx, |view, cx| view.set_focused(true, cx));
        assert_eq!(sent(&ends, cx), "");
    }

    /// A program that opens a synchronized update is still putting the screen together: the
    /// frame from before it stays until the update ends, as xterm.js holds its renderer back.
    #[gpui::test]
    fn a_synchronized_update_shows_the_frame_from_before_it_until_it_ends(cx: &mut TestAppContext) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 20, 4);
        let shown = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| {
                let frame = view.frame(cx);
                let text: String = frame.rows[0]
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect();
                (text.trim_end().to_string(), frame.cursor.map(|c| c.col))
            })
        };
        write(&view, cx, "one");
        assert_eq!(shown(&view, cx), ("one".to_string(), Some(3)));
        write(&view, cx, "\x1b[?2026h\rtwo and more");
        assert_eq!(shown(&view, cx), ("one".to_string(), Some(3)));
        write(&view, cx, " still");
        assert_eq!(shown(&view, cx), ("one".to_string(), Some(3)));
        write(&view, cx, "\x1b[?2026l");
        assert_eq!(
            shown(&view, cx),
            ("two and more still".to_string(), Some(18))
        );
        // Another size is another frame, update or not.
        write(&view, cx, "\x1b[?2026h");
        place(&view, cx, 30, 4);
        let cols = view.update(cx, |view, cx| view.frame(cx).rows[0].len());
        assert_eq!(cols, 30);
    }

    /// New pixels for a picture (sent again under its number) are a new picture: it gets a
    /// sprite of its own, and the sprite of the one it replaced leaves the atlas. A sprite the
    /// GPU stretches carries a border one of the picture's pixels wide.
    #[gpui::test]
    fn new_pixels_for_an_image_replace_its_sprite_and_retire_the_old_one(cx: &mut TestAppContext) {
        const ST: &str = "\x1b\\";
        // 2×2 RGB pixels of 1s and of 2s.
        const ONES: &str = "AQEBAQEBAQEBAQEB";
        const TWOS: &str = "AgICAgICAgICAgIC";
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 40, 10);
        // Over 4×2 cells: the picture the terminal keeps is as large as they are.
        write(
            &view,
            cx,
            &format!("\x1b_Ga=T,i=3,p=1,f=24,s=2,v=2,q=2,c=4,r=2,C=1;{ONES}{ST}"),
        );
        let sprite = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.update(cx, |view, _| {
                view.scale_factor = 2.0;
                let (width, height) = view.emulator.cell_size();
                let frame = view.build_frame();
                // A run for each of its two rows, of one sprite.
                assert_eq!(frame.images.len(), 2);
                assert!(Arc::ptr_eq(&frame.images[0].image, &frame.images[1].image));
                let size = ((4.0 * width) as f32, (2.0 * height) as f32);
                for (row, image) in frame.images.iter().enumerate() {
                    assert_eq!((image.width, image.height), size);
                    assert_eq!(image.origin, (0.0, 0.0));
                    assert_eq!(image.corner, (0.0, (row as f64 * height) as f32));
                    assert_eq!(image.shown, (size.0, height as f32));
                }
                (frame.images[0].image.clone(), frame.images[0].border, size)
            })
        };
        let (first, border, size) = sprite(&view, cx);
        assert_eq!(border, (1.0, 1.0));
        assert_eq!(
            first.size(0),
            gpui::size(
                gpui::DevicePixels(size.0 as i32 + 2),
                gpui::DevicePixels(size.1 as i32 + 2)
            ),
            "the picture's own pixels and their border"
        );
        let (again, ..) = sprite(&view, cx);
        assert!(Arc::ptr_eq(&first, &again));
        view.read_with(cx, |view, _| assert!(view.retired_images.is_empty()));

        write(
            &view,
            cx,
            &format!("\x1b[H\x1b_Ga=T,i=3,p=1,f=24,s=2,v=2,q=2,c=4,r=2,C=1;{TWOS}{ST}"),
        );
        let (second, ..) = sprite(&view, cx);
        assert!(!Arc::ptr_eq(&first, &second));
        view.read_with(cx, |view, _| {
            assert_eq!(view.images.len(), 1);
            assert_eq!(view.retired_images.len(), 1);
            assert!(Arc::ptr_eq(&view.retired_images[0], &first));
        });
    }

    /// The frames of `hack/terminal-graphics.test.mjs` at a display scale of 125%: a picture a
    /// full-screen program crops and moves covers the cells it asked for, those alone, and
    /// leaves nothing behind where it was.
    #[gpui::test]
    fn a_picture_that_is_cropped_and_moved_covers_the_cells_it_asked_for(cx: &mut TestAppContext) {
        let graphics = |command: &str, data: &str| format!("\x1b_G{command},q=2;{data}\x1b\\");
        let place = |rows: usize, send: bool| {
            if send {
                graphics(&format!("a=T,i=1,C=1,c=60,r={rows},f=24,s=1,v=1"), "/wAA")
            } else {
                graphics(&format!("a=p,i=1,C=1,c=60,r={rows}"), "")
            }
        };
        let remove = |selector: &str| graphics(&format!("a=d,d={selector},i=1"), "");
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 100, 25);
        let frame =
            |cx: &mut VisualTestContext, name: &str, top: usize, rows: usize, data: String| {
                write(
                    &view,
                    cx,
                    &format!("\x1b[?2026h\x1b[{};3H{data}\x1b[?2026l", top + 1),
                );
                view.update(cx, |view, _| {
                    view.scale_factor = 1.25;
                    let (width, height) = view.emulator.cell_size();
                    let frame = view.build_frame();
                    // A run for each row, 60 cells from the third column.
                    let shown: Vec<_> = frame
                        .images
                        .iter()
                        .map(|image| (image.corner, image.shown))
                        .collect();
                    let expected: Vec<_> = (top..top + rows)
                        .map(|row| {
                            (
                                ((2.0 * width) as f32, (row as f64 * height) as f32),
                                ((60.0 * width) as f32, height as f32),
                            )
                        })
                        .collect();
                    assert_eq!(shown, expected, "{name}");
                    // Only the picture that is shown keeps a sprite.
                    assert_eq!(view.images.len(), usize::from(rows > 0), "{name}");
                });
            };
        frame(
            cx,
            "initial",
            0,
            17,
            format!("\x1b[?1049h\x1b[1;3H{}", place(17, true)),
        );
        frame(cx, "crop", 0, 14, remove("I") + &place(14, true));
        frame(cx, "move down", 4, 14, remove("i") + &place(14, false));
        frame(cx, "move up", 1, 14, remove("a") + &place(14, false));
        frame(cx, "release", 0, 0, remove("I") + &place(14, false));
    }

    /// At 125 % a cell is 18.4 CSS pixels high. The rows and columns a picture takes are the
    /// image addon's at that cell, and its rows are drawn as the addon rounds them, each for
    /// itself. Text written into one of its cells takes that cell from it, and where a picture
    /// was that the terminal holds no more the addon's pattern shows.
    #[gpui::test]
    fn a_picture_is_drawn_as_the_image_addon_draws_it_where_a_cell_is_not_whole_pixels(
        cx: &mut TestAppContext,
    ) {
        let (view, _ends, cx) = terminal(cx, TerminalSettings::default(), 200, 30);
        view.update(cx, |view, _| {
            view.emulator.set_pixel_ratio(1.25);
            view.emulator.set_cell_size(8.0, 23.0 / 1.25);
        });
        // 16 by 40 pixels, from the second row: 2 columns, and 3 rows of 18.4 pixels.
        let sixel = format!(
            "\r\n\x1bPq\"1;1;16;40#0;2;100;0;0{}#0!16N\x1b\\",
            "#0!16~-".repeat(6)
        );
        write(&view, cx, &sixel);
        let runs = |view: &mut TerminalView| -> Vec<_> {
            view.scale_factor = 1.25;
            view.build_frame()
                .images
                .iter()
                .map(|image| (image.origin, image.corner, image.shown))
                .collect()
        };
        view.update(cx, |view, _| {
            let picture = &view.emulator.pictures()[0];
            assert_eq!((picture.columns, picture.rows), (2, 3));
            assert_eq!(
                runs(view),
                [
                    ((0.0, 18.0), (0.0, 18.0), (16.0, 19.0)),
                    ((0.0, 18.0), (0.0, 36.0), (16.0, 19.0)),
                    // A pixel further down than the rows before, with the 3.2 that are left.
                    ((0.0, 19.0), (0.0, 55.0), (16.0, 4.0)),
                ]
            );
            let frame = view.build_frame();
            let image = &frame.images[0];
            assert_eq!((image.width, image.height), (16.0, 40.0));
            assert_eq!(image.layer, ImageLayer::OverText);
            // Stretched to the display's pixels by the GPU, with a border to sample.
            assert_eq!(image.border, (1.0, 1.0));
            assert_eq!(
                image.image.size(0),
                gpui::size(gpui::DevicePixels(18), gpui::DevicePixels(42))
            );
        });
        // Text in the second cell of its second row.
        write(&view, cx, "\x1b[3;2HX");
        view.update(cx, |view, _| {
            assert_eq!(runs(view)[1], ((0.0, 18.0), (0.0, 36.0), (8.0, 19.0)));
            view.emulator.set_image_storage_limit(0.5);
        });
        // A picture of 1600 by 80 pixels further down needs all the room there is: the first
        // one goes, and the cells that keep naming it show the pattern, which is drawn first.
        let large = format!(
            "\x1b[8;1H\x1bPq\"1;1;1600;80#0;2;0;100;0{}#0!1600B\x1b\\",
            "#0!1600~-".repeat(13)
        );
        write(&view, cx, &large);
        view.update(cx, |view, _| {
            view.scale_factor = 1.25;
            let frame = view.build_frame();
            let pattern = view.placeholder.as_ref().unwrap().image.clone();
            assert_eq!(
                pattern.size(0),
                gpui::size(gpui::DevicePixels(1600), gpui::DevicePixels(24))
            );
            assert_eq!(frame.images.len(), 3 + 5);
            for (at, image) in frame.images.iter().enumerate() {
                assert_eq!(Arc::ptr_eq(&image.image, &pattern), at < 3);
                assert_eq!(image.layer, ImageLayer::OverText);
            }
            let row = |row: f64| (row * (23.0 / 1.25)) as f32;
            assert_eq!(frame.images[1].corner, (0.0, row(2.0)));
            assert_eq!(frame.images[1].shown, (8.0, row(1.0)));
            assert_eq!(frame.images[2].shown, (16.0, row(1.0)));
            assert_eq!(view.images.len(), 1);
            assert_eq!(view.retired_images.len(), 1);
        });
    }

    /// xterm.js answers for the cursor with its options, the cursor the user chose, and tells
    /// a program that asked (`CSI ? 2031 h`) of a theme that turns the colors light or dark.
    #[gpui::test]
    fn programs_are_answered_with_the_cursor_and_the_theme_the_user_chose(cx: &mut TestAppContext) {
        let settings = TerminalSettings {
            cursor_style: muxus_term::terminal::CursorShape::Bar,
            cursor_blink: false,
            ..TerminalSettings::default()
        };
        let (view, ends, cx) = terminal(cx, settings.clone(), 40, 10);
        sent(&ends, cx);
        write(&view, cx, "\x1b[?12$p\x1bP$q q\x1b\\\x1b[?2031h");
        assert_eq!(sent(&ends, cx), "\x1b[?12;2$y\x1bP1$r6 q\x1b\\");
        let mut light = settings;
        light.cursor_blink = true;
        (light.theme.background, light.theme.foreground) = ("#ffffff".into(), "#000000".into());
        view.update(cx, |view, cx| view.set_settings(light, cx));
        write(&view, cx, "\x1b[?12$p");
        assert_eq!(sent(&ends, cx), "\x1b[?997;2n\x1b[?12;1$y");
    }

    // ---- the size a server gives (`applyServerSize`) -------------------------------------

    /// The window as large as `cols` × `rows` cells of 10×20px need and no larger.
    fn resize_window(cx: &mut VisualTestContext, cols: u16, rows: u16) {
        let padding = padding();
        cx.simulate_resize(size(
            layout_px(f32::from(cols) * 10.0 + padding.left + padding.right + scrollbar_width()),
            layout_px(f32::from(rows) * 20.0 + padding.top + padding.bottom),
        ));
        cx.run_until_parked();
    }

    /// The pane held still for as long as a fit waits.
    fn settle(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(RESIZE_SETTLE);
        cx.run_until_parked();
    }

    /// A window that `cols` × `rows` cells fit, with the fit that follows.
    fn fit_window(cx: &mut VisualTestContext, cols: u16, rows: u16) {
        resize_window(cx, cols, rows);
        settle(cx);
    }

    /// The sizes the view asked the session for since the last call.
    fn asked(ends: &TransportEnds, cx: &mut VisualTestContext) -> Vec<(u16, u16)> {
        cx.run_until_parked();
        let mut sizes = Vec::new();
        while let Ok(input) = ends.input.try_recv() {
            if let TransportInput::Resize(size) = input {
                sizes.push((size.cols, size.rows));
            }
        }
        sizes
    }

    fn grid(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> (usize, usize) {
        view.read_with(cx, |view, _| (view.emulator.cols(), view.emulator.rows()))
    }

    fn pinned(view: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<(u16, u16, bool)> {
        view.read_with(cx, |view, _| {
            view.pinned_size()
                .map(|pinned| (pinned.cols, pinned.rows, pinned.noted))
        })
    }

    fn serve(view: &Entity<TerminalView>, cx: &mut VisualTestContext, cols: u32, rows: u32) {
        view.update(cx, |view, cx| view.apply_server_size(cols, rows, cx));
        cx.run_until_parked();
    }

    /// The tab became the active one.
    fn activate(view: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        view.update(cx, |view, _| {
            view.set_active(false);
            view.set_active(true);
        });
        cx.run_until_parked();
    }

    /// An 80×24 terminal in a window it fits, on a connection that was asked nothing yet.
    fn fitted_terminal(
        cx: &mut TestAppContext,
    ) -> (Entity<TerminalView>, TransportEnds, &mut VisualTestContext) {
        let (view, ends, cx) = terminal(cx, TerminalSettings::default(), 80, 24);
        fit_window(cx, 80, 24);
        assert_eq!(grid(&view, cx), (80, 24));
        assert_eq!(
            view.read_with(cx, |view, _| view.fitting_size()),
            Some((80, 24))
        );
        view.update(cx, |view, cx| view.reset_size(cx));
        asked(&ends, cx);
        (view, ends, cx)
    }

    #[gpui::test]
    fn the_size_its_server_gives_is_taken_and_not_asked_for(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let events = events.clone();
            cx.subscribe(&view, move |_, event: &TerminalViewEvent, _| {
                if let TerminalViewEvent::Resized(size) = event {
                    events.borrow_mut().push((size.cols, size.rows));
                }
            })
            .detach();
        });
        // tmux gives the pane another size than fits: the grid takes it and is held to it.
        serve(&view, cx, 100, 30);
        assert_eq!(grid(&view, cx), (100, 30));
        let size = view.read_with(cx, |view, _| view.size());
        assert_eq!(
            (size.cols, size.rows, size.pixel_width, size.pixel_height),
            (100, 30, 1000, 600)
        );
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        assert_eq!(*events.borrow(), vec![(100, 30)]);
        // The pin is there before the grid takes the size: it is not asked for as this
        // window's own.
        assert_eq!(asked(&ends, cx), vec![]);
        // Frames that follow leave the grid as the server has it.
        settle(cx);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(asked(&ends, cx), vec![]);
        // The same size again changes nothing.
        serve(&view, cx, 100, 30);
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        assert_eq!(*events.borrow(), vec![(100, 30)]);
        // Sizes past what a grid can have are held to its limit, and xterm's minimum applies
        // to the grid while the pin is what the server said.
        serve(&view, cx, 1, 0);
        assert_eq!(grid(&view, cx), (2, 1));
        assert_eq!(pinned(&view, cx), Some((1, 0, true)));
        let size = view.read_with(cx, |view, _| view.size());
        assert_eq!((size.cols, size.rows), (2, 1));
        serve(&view, cx, 70_000, 30);
        assert_eq!(pinned(&view, cx), Some((u16::MAX, 30, true)));
        assert_eq!(asked(&ends, cx), vec![]);
    }

    #[gpui::test]
    fn a_fit_of_a_pinned_terminal_tells_the_server_what_would_fit_once_per_size(
        cx: &mut TestAppContext,
    ) {
        let (view, ends, cx) = fitted_terminal(cx);
        serve(&view, cx, 100, 30);
        // The pane changes: nothing is said while it is still moving.
        resize_window(cx, 90, 24);
        assert_eq!(asked(&ends, cx), vec![]);
        cx.executor()
            .advance_clock(RESIZE_SETTLE - Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(asked(&ends, cx), vec![]);
        // Once it holds still the server hears what would fit, and the grid stays as it is.
        cx.executor().advance_clock(Duration::from_millis(1));
        assert_eq!(asked(&ends, cx), vec![(90, 24)]);
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        // Another fit that measures the same asks nothing again.
        activate(&view, cx);
        assert_eq!(asked(&ends, cx), vec![]);
        resize_window(cx, 90, 24);
        settle(cx);
        assert_eq!(asked(&ends, cx), vec![]);
        // Another size is asked for.
        fit_window(cx, 96, 28);
        assert_eq!(asked(&ends, cx), vec![(96, 28)]);
        assert_eq!(grid(&view, cx), (100, 30));
        // A pane that comes to fit the size the server gives is no longer held to it: the
        // server hears the size, and the next fit is the window's own again.
        fit_window(cx, 100, 30);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(asked(&ends, cx), vec![(100, 30)]);
        assert_eq!(grid(&view, cx), (100, 30));
        fit_window(cx, 80, 24);
        assert_eq!(grid(&view, cx), (80, 24));
        assert_eq!(asked(&ends, cx), vec![(80, 24)]);
    }

    #[gpui::test]
    fn the_tab_coming_to_the_front_the_zoom_and_the_font_fit_a_pinned_terminal(
        cx: &mut TestAppContext,
    ) {
        let (view, ends, cx) = fitted_terminal(cx);
        serve(&view, cx, 100, 30);
        assert_eq!(asked(&ends, cx), vec![]);
        // The tab becomes the active one: the first fit since the server said its size.
        activate(&view, cx);
        assert_eq!(asked(&ends, cx), vec![(80, 24)]);
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        activate(&view, cx);
        assert_eq!(asked(&ends, cx), vec![]);
        // Zoom: other cells, and so another size that fits, in the frame that has them.
        let fits = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.fitting_size())
                .expect("the pane is measured")
        };
        view.update(cx, |view, cx| view.zoom_in(cx));
        cx.run_until_parked();
        let zoomed = fits(&view, cx);
        assert_ne!(zoomed, (80, 24));
        assert_eq!(asked(&ends, cx), vec![zoomed]);
        assert_eq!(grid(&view, cx), (100, 30));
        view.update(cx, |view, cx| view.zoom_reset(cx));
        cx.run_until_parked();
        let reset = fits(&view, cx);
        assert_ne!(reset, zoomed);
        assert_eq!(asked(&ends, cx), vec![reset]);
        // A preference the client fits for: the line height.
        view.update(cx, |view, cx| {
            let settings = TerminalSettings {
                line_height: 1.5,
                ..view.settings().clone()
            };
            view.set_settings(settings, cx);
        });
        cx.run_until_parked();
        let spaced = fits(&view, cx);
        assert_ne!(spaced, reset);
        assert_eq!(asked(&ends, cx), vec![spaced]);
        // One it does not fit for asks nothing, and neither does a fit of the same size.
        view.update(cx, |view, cx| {
            let settings = TerminalSettings {
                copy_on_select: true,
                ..view.settings().clone()
            };
            view.set_settings(settings, cx);
        });
        assert_eq!(asked(&ends, cx), vec![]);
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(
            pinned(&view, cx).map(|pinned| (pinned.0, pinned.1)),
            Some((100, 30))
        );
    }

    #[gpui::test]
    fn the_zoom_fits_a_terminal_at_once(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        // Not held to a size: the grid takes what fits the larger cells without the wait a
        // dragged pane gets.
        view.update(cx, |view, cx| view.zoom_in(cx));
        cx.run_until_parked();
        let fits = view
            .read_with(cx, |view, _| view.fitting_size())
            .expect("the pane is measured");
        assert_ne!(fits, (80, 24));
        assert_eq!(grid(&view, cx), (usize::from(fits.0), usize::from(fits.1)));
        assert_eq!(asked(&ends, cx), vec![fits]);
    }

    #[gpui::test]
    fn other_cells_are_fitted_whatever_gave_them(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        // The scale of the display or of the interface changed: the font is measured again.
        view.update(cx, |view, cx| {
            view.metrics_key = None;
            cx.notify();
        });
        cx.run_until_parked();
        let fits = view
            .read_with(cx, |view, _| view.fitting_size())
            .expect("the pane is measured");
        assert_ne!(fits, (80, 24));
        assert_eq!(grid(&view, cx), (usize::from(fits.0), usize::from(fits.1)));
        assert_eq!(asked(&ends, cx), vec![fits]);
        // The same cells measured again are not.
        view.update(cx, |view, cx| {
            view.metrics_key = None;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(!view.read_with(cx, |view, _| view.fit_asked));
        assert_eq!(asked(&ends, cx), vec![]);
    }

    #[gpui::test]
    fn a_server_size_that_fits_lets_go_of_the_terminal(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        // What fits is no pin, and with the grid at that size nothing happens at all.
        serve(&view, cx, 80, 24);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(asked(&ends, cx), vec![]);
        serve(&view, cx, 100, 30);
        fit_window(cx, 90, 24);
        assert_eq!(asked(&ends, cx), vec![(90, 24)]);
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        // The server gives what it was asked: the grid takes it as its own, and the size is
        // not asked for again.
        serve(&view, cx, 90, 24);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(grid(&view, cx), (90, 24));
        assert_eq!(asked(&ends, cx), vec![]);
        // From here the window decides again.
        fit_window(cx, 80, 24);
        assert_eq!(grid(&view, cx), (80, 24));
        assert_eq!(asked(&ends, cx), vec![(80, 24)]);
        // A size that fits and was never asked for on this connection is asked for as the
        // grid takes it, as any size of the window's own is.
        serve(&view, cx, 100, 30);
        view.update(cx, |view, cx| view.reset_size(cx));
        serve(&view, cx, 80, 24);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(grid(&view, cx), (80, 24));
        assert_eq!(asked(&ends, cx), vec![(80, 24)]);
    }

    #[gpui::test]
    fn a_new_connection_forgets_the_pin_and_what_was_asked_without_a_fit(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        serve(&view, cx, 100, 30);
        fit_window(cx, 90, 24);
        assert_eq!(asked(&ends, cx), vec![(90, 24)]);
        view.update(cx, |view, cx| view.reset_size(cx));
        cx.run_until_parked();
        // Nothing is held any more, and nothing was fitted or said.
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(asked(&ends, cx), vec![]);
        settle(cx);
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(asked(&ends, cx), vec![]);
        // The next fit is the window's own, and the size asked of the connection before is
        // asked of this one.
        activate(&view, cx);
        assert_eq!(grid(&view, cx), (90, 24));
        assert_eq!(asked(&ends, cx), vec![(90, 24)]);
    }

    /// A window that shows a terminal, or hides it as a tab behind another one is hidden.
    struct Tabs {
        terminal: Entity<TerminalView>,
        front: bool,
    }

    impl Render for Tabs {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .when(self.front, |el| el.child(self.terminal.clone()))
        }
    }

    #[gpui::test]
    fn a_tab_behind_another_one_has_nothing_to_measure(cx: &mut TestAppContext) {
        cx.update(|cx| muxus_ui::init(muxus_ui::theme::Mode::Light, cx));
        let (channels, ends) = TransportChannels::pair(256);
        let (tabs, cx) = cx.add_window_view(|window, cx| Tabs {
            terminal: cx
                .new(|cx| TerminalView::new(channels, TerminalSettings::default(), window, cx)),
            front: true,
        });
        cx.run_until_parked();
        let view = tabs.read_with(cx, |tabs, _| tabs.terminal.clone());
        place(&view, cx, 80, 24);
        fit_window(cx, 80, 24);
        view.update(cx, |view, cx| view.reset_size(cx));
        asked(&ends, cx);
        let front = |cx: &mut VisualTestContext, front: bool| {
            tabs.update(cx, |tabs, cx| {
                tabs.front = front;
                cx.notify();
            });
            cx.run_until_parked();
        };
        front(cx, false);
        assert_eq!(view.read_with(cx, |view, _| view.fitting_size()), None);
        // Even the size that would fit is a pin, and says so: nothing tells it is close.
        serve(&view, cx, 80, 24);
        assert_eq!(pinned(&view, cx), Some((80, 24, true)));
        // A fit behind another tab does nothing.
        view.update(cx, |view, cx| view.fit_terminal(cx));
        settle(cx);
        assert_eq!(pinned(&view, cx), Some((80, 24, true)));
        assert_eq!(asked(&ends, cx), vec![]);
        // The tab becomes the active one: it is fitted in the frame that shows it, without
        // the wait of a pane that is dragged, and the pin fits.
        activate(&view, cx);
        assert_eq!(pinned(&view, cx), Some((80, 24, true)));
        front(cx, true);
        assert_eq!(
            view.read_with(cx, |view, _| view.fitting_size()),
            Some((80, 24))
        );
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(asked(&ends, cx), vec![(80, 24)]);
        // Behind another tab again, the window changes and the server gives a size. Back in
        // front the pane is one that changed its size: the server hears what fits once it
        // holds still, and the grid is the server's.
        front(cx, false);
        resize_window(cx, 90, 24);
        settle(cx);
        serve(&view, cx, 100, 30);
        assert_eq!(asked(&ends, cx), vec![]);
        front(cx, true);
        assert_eq!(asked(&ends, cx), vec![]);
        settle(cx);
        assert_eq!(pinned(&view, cx), Some((100, 30, true)));
        assert_eq!(grid(&view, cx), (100, 30));
        assert_eq!(asked(&ends, cx), vec![(90, 24)]);
    }

    #[gpui::test]
    fn a_pinned_grid_stays_in_the_corner_and_the_pane_scrolls_to_what_it_cannot_show(
        cx: &mut TestAppContext,
    ) {
        let (view, _ends, cx) = fitted_terminal(cx);
        let origin = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            let origin = view.read_with(cx, |view, _| view.grid_origin().expect("laid out"));
            (f32::from(origin.x), f32::from(origin.y))
        };
        let scroll = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| {
                let (at, max) = (view.pane_scroll.offset(), view.pane_scroll.max_offset());
                (
                    (f32::from(at.x), f32::from(at.y)),
                    (f32::from(max.x), f32::from(max.y)),
                )
            })
        };
        let bars = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.pane_bars())
        };
        let wheel = |view: &Entity<TerminalView>, cx: &mut VisualTestContext, x: f32, y: f32| {
            let position = view.read_with(cx, |view, _| {
                view.layout.get().pane.expect("laid out").center()
            });
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(layout_px(x), layout_px(y))),
                ..ScrollEvent::default()
            });
            cx.run_until_parked();
        };
        assert_eq!(origin(&view, cx), (10.0, 8.0));
        // Smaller than the pane: where it was, with the room beside and below it left to the
        // pane's background, and nothing to scroll.
        serve(&view, cx, 60, 10);
        assert_eq!(pinned(&view, cx), Some((60, 10, true)));
        assert_eq!(origin(&view, cx), (10.0, 8.0));
        assert_eq!(bars(&view, cx), (false, false));
        assert_eq!(scroll(&view, cx), ((0.0, 0.0), (0.0, 0.0)));
        view.read_with(cx, |view, _| {
            let layout = view.layout.get();
            // The pane is the window, 830 by 494, and the terminal's box fills it.
            assert_eq!(layout.pane, layout.bounds);
            let pane = layout.pane.expect("laid out");
            assert_eq!(
                (f32::from(pane.size.width), f32::from(pane.size.height)),
                (830.0, 494.0)
            );
        });
        wheel(&view, cx, 0.0, -40.0);
        assert_eq!(origin(&view, cx), (10.0, 8.0));
        // Wider than the pane: a scrollbar along the bottom, which takes 10px of the height.
        serve(&view, cx, 100, 20);
        assert_eq!(bars(&view, cx), (true, false));
        // 10px of padding and 1000px of cells in 830px; 8px and 400px in 484px.
        assert_eq!(scroll(&view, cx), ((0.0, 0.0), (180.0, 0.0)));
        // Larger both ways: both scrollbars, each taking its thickness from the other's room.
        serve(&view, cx, 100, 30);
        assert_eq!(bars(&view, cx), (true, true));
        assert_eq!(scroll(&view, cx), ((0.0, 0.0), (190.0, 124.0)));
        assert_eq!(origin(&view, cx), (10.0, 8.0));
        view.read_with(cx, |view, _| {
            let layout = view.layout.get();
            let (pane, xterm) = (
                layout.pane.expect("laid out"),
                layout.bounds.expect("laid out"),
            );
            assert_eq!(
                (f32::from(pane.size.width), f32::from(pane.size.height)),
                (820.0, 484.0)
            );
            // The terminal's own scrollbar is at the edge of its box, which is the pane's
            // inside, not the grid's.
            assert_eq!(xterm.size, pane.size);
            assert_eq!(
                layout.container.map(|size| f32::from(size.width)),
                Some(830.0)
            );
        });
        // The wheel moves the pane where the terminal has nothing to scroll, and the grid
        // with it; the pointer is mapped to the cells where they are now.
        wheel(&view, cx, 0.0, -50.0);
        assert_eq!(scroll(&view, cx).0, (0.0, -50.0));
        assert_eq!(origin(&view, cx), (10.0, -42.0));
        wheel(&view, cx, -500.0, 0.0);
        assert_eq!(scroll(&view, cx).0, (-190.0, -50.0));
        assert_eq!(origin(&view, cx), (-180.0, -42.0));
        let at = cell(&view, cx, 30, 10);
        assert_eq!(
            view.read_with(cx, |view, _| view
                .buffer_point(at, false)
                .map(|point| (point.col, point.line))),
            Some((30, 10))
        );
        wheel(&view, cx, 0.0, -500.0);
        assert_eq!(scroll(&view, cx).0, (-190.0, -124.0));
        wheel(&view, cx, 500.0, 500.0);
        assert_eq!(scroll(&view, cx).0, (0.0, 0.0));
        // Let go of, the pane scrolls no more.
        wheel(&view, cx, 0.0, -50.0);
        serve(&view, cx, 80, 24);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(bars(&view, cx), (false, false));
        assert_eq!(scroll(&view, cx), ((0.0, 0.0), (0.0, 0.0)));
        assert_eq!(origin(&view, cx), (10.0, 8.0));
    }

    #[gpui::test]
    fn the_scrollbars_of_a_pane_that_scrolls_are_worked_as_any_scrollbar(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        serve(&view, cx, 100, 30);
        let scrolled = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            let at = view.read_with(cx, |view, _| view.pane_scroll.offset());
            (-f32::from(at.x), -f32::from(at.y))
        };
        let at = |x: f32, y: f32| point(layout_px(x), layout_px(y));
        let none = Modifiers::default();
        // The inside of the pane is 820 by 484 and has 1010 by 608 to show. A press on the
        // track beside the thumb pages toward it: by most of the pane, which is to the end.
        cx.simulate_click(at(815.0, 489.0), none);
        assert_eq!(scrolled(&view, cx), (190.0, 0.0));
        cx.simulate_click(at(5.0, 489.0), none);
        assert_eq!(scrolled(&view, cx), (0.0, 0.0));
        cx.simulate_click(at(825.0, 480.0), none);
        assert_eq!(scrolled(&view, cx), (0.0, 124.0));
        cx.simulate_click(at(825.0, 5.0), none);
        assert_eq!(scrolled(&view, cx), (0.0, 0.0));
        // The thumb is dragged: it is the pane's share of the grid long, and the grid moves
        // as much further as it is larger than the thumb's track.
        cx.simulate_mouse_down(at(100.0, 489.0), MouseButton::Left, none);
        cx.simulate_mouse_move(at(120.0, 489.0), MouseButton::Left, none);
        cx.simulate_mouse_move(at(150.0, 489.0), MouseButton::Left, none);
        let thumb = 820.0 * 820.0 / 1010.0;
        let moved = scrolled(&view, cx);
        assert!(
            (moved.0 - 50.0 / (820.0 - thumb) * 190.0).abs() < 0.01,
            "{moved:?}"
        );
        assert_eq!(moved.1, 0.0);
        cx.simulate_mouse_up(at(150.0, 489.0), MouseButton::Left, none);
        // None of it is the terminal's: nothing is selected, and its program hears nothing.
        assert!(view.read_with(cx, |view, _| view.selection.is_none()));
        assert_eq!(sent(&ends, cx), "");
    }

    #[gpui::test]
    fn the_wheel_is_the_terminals_before_it_is_the_panes(cx: &mut TestAppContext) {
        let (view, ends, cx) = fitted_terminal(cx);
        let lines: String = (0..40).map(|i| format!("line {i}\r\n")).collect();
        write(&view, cx, &lines);
        serve(&view, cx, 100, 30);
        let top = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            view.read_with(cx, |view, _| view.emulator.viewport_top())
        };
        let scrolled = |view: &Entity<TerminalView>, cx: &mut VisualTestContext| {
            let at = view.read_with(cx, |view, _| view.pane_scroll.offset());
            (f32::from(at.x), f32::from(at.y))
        };
        let wheel = |view: &Entity<TerminalView>, cx: &mut VisualTestContext, x: f32, y: f32| {
            let position = view.read_with(cx, |view, _| {
                view.layout.get().pane.expect("laid out").center()
            });
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(layout_px(x), layout_px(y))),
                ..ScrollEvent::default()
            });
            cx.run_until_parked();
        };
        let bottom = top(&view, cx);
        assert!(bottom > 2, "{bottom}");
        // Down at the bottom of the scrollback: nothing for the terminal to do, so the pane's.
        wheel(&view, cx, 0.0, -40.0);
        assert_eq!(
            (top(&view, cx), scrolled(&view, cx)),
            (bottom, (0.0, -40.0))
        );
        // Up: the scrollback has lines above, and takes it.
        wheel(&view, cx, 0.0, 40.0);
        assert_eq!(
            (top(&view, cx), scrolled(&view, cx)),
            (bottom - 2, (0.0, -40.0))
        );
        // Sideways is never the terminal's.
        wheel(&view, cx, -30.0, 0.0);
        assert_eq!(
            (top(&view, cx), scrolled(&view, cx)),
            (bottom - 2, (-30.0, -40.0))
        );
        // At the top of the scrollback, up is the pane's too.
        view.update(cx, |view, cx| {
            view.emulator.scroll_to_line(0);
            cx.notify();
        });
        wheel(&view, cx, 0.0, 25.0);
        assert_eq!((top(&view, cx), scrolled(&view, cx)), (0, (-30.0, -15.0)));
        // A program that reads the wheel gets every turn of it.
        write(&view, cx, "\x1b[?1000h\x1b[?1006h");
        sent(&ends, cx);
        wheel(&view, cx, 0.0, 20.0);
        assert_eq!(scrolled(&view, cx), (-30.0, -15.0));
        assert!(sent(&ends, cx).starts_with("\x1b[<64;"));
        wheel(&view, cx, -20.0, 0.0);
        assert_eq!(scrolled(&view, cx), (-30.0, -15.0));
        // On the alternate screen the wheel is arrow keys, and only sideways is the pane's.
        write(&view, cx, "\x1b[?1000l\x1b[?1006l\x1b[?1049h");
        sent(&ends, cx);
        wheel(&view, cx, 0.0, -20.0);
        assert_eq!(sent(&ends, cx), "\x1b[B");
        assert_eq!(scrolled(&view, cx), (-30.0, -15.0));
        wheel(&view, cx, 20.0, 0.0);
        assert_eq!(scrolled(&view, cx), (-10.0, -15.0));
        assert_eq!(sent(&ends, cx), "");
    }

    #[gpui::test]
    fn the_pinned_size_is_noted_in_the_corner_only_where_it_differs_enough(
        cx: &mut TestAppContext,
    ) {
        let (view, _ends, cx) = fitted_terminal(cx);
        assert_eq!(cx.debug_bounds("terminal-pinned-size"), None);
        // A few cells short, as a pane beside two stacked ones is: held, and nothing said.
        serve(&view, cx, 80, 21);
        assert_eq!(pinned(&view, cx), Some((80, 21, false)));
        assert_eq!(cx.debug_bounds("terminal-pinned-size"), None);
        // Much of the pane empty: said.
        serve(&view, cx, 80, 19);
        assert_eq!(pinned(&view, cx), Some((80, 19, true)));
        let note = cx.debug_bounds("terminal-pinned-size").expect("the note");
        // `right: 14, bottom: 6` in the 830 by 494 pane; a line of 11px × 1.66 in a 1px border.
        assert_eq!(f32::from(note.right()), 830.0 - 14.0);
        assert_eq!(f32::from(note.bottom()), 494.0 - 6.0);
        assert!(
            (f32::from(note.size.height) - (11.0 * 1.66 + 2.0)).abs() < 0.5,
            "{note:?}"
        );
        // Larger than the pane, in either direction: said.
        serve(&view, cx, 81, 24);
        assert_eq!(pinned(&view, cx), Some((81, 24, true)));
        assert!(cx.debug_bounds("terminal-pinned-size").is_some());
        // The pane changes and the difference with it.
        fit_window(cx, 80, 28);
        serve(&view, cx, 80, 24);
        assert_eq!(pinned(&view, cx), Some((80, 24, false)));
        assert_eq!(cx.debug_bounds("terminal-pinned-size"), None);
        fit_window(cx, 80, 40);
        assert_eq!(pinned(&view, cx), Some((80, 24, true)));
        assert!(cx.debug_bounds("terminal-pinned-size").is_some());
        // Let go of, nothing is said.
        serve(&view, cx, 80, 40);
        assert_eq!(pinned(&view, cx), None);
        assert_eq!(cx.debug_bounds("terminal-pinned-size"), None);
    }

    #[test]
    fn the_note_of_a_pinned_size_reads_as_in_the_client() {
        let pinned = PinnedSize {
            cols: 132,
            rows: 43,
            noted: true,
        };
        assert_eq!(pinned_size_text(pinned), "132\u{d7}43");
        assert_eq!(
            PINNED_SIZE_HINT,
            "tmux decides how large this pane is: another client of its session, or the panes beside it, have a say. It takes the size of this tab when it can."
        );
    }

    #[test]
    fn a_box_that_scrolls_has_the_scrollbars_its_content_calls_for() {
        // Content that fits has none.
        assert_eq!(
            overflow_auto((800.0, 400.0), (800.0, 400.0), 10.0),
            (false, false)
        );
        // Wider: the one along the bottom, which leaves 390px of height.
        assert_eq!(
            overflow_auto((800.0, 400.0), (801.0, 390.0), 10.0),
            (true, false)
        );
        // That can be what makes it too tall as well.
        assert_eq!(
            overflow_auto((800.0, 400.0), (801.0, 391.0), 10.0),
            (true, true)
        );
        // The same the other way round.
        assert_eq!(
            overflow_auto((800.0, 400.0), (790.0, 401.0), 10.0),
            (false, true)
        );
        assert_eq!(
            overflow_auto((800.0, 400.0), (791.0, 401.0), 10.0),
            (true, true)
        );
        assert_eq!(
            overflow_auto((800.0, 400.0), (900.0, 500.0), 10.0),
            (true, true)
        );
    }

    #[test]
    fn a_pane_is_fitted_without_its_padding_and_the_scrollbar() {
        let cell = CellSize {
            width: 10.0,
            height: 20.0,
            baseline_shift: 0.0,
        };
        let pane = |width: f32, height: f32| size(layout_px(width), layout_px(height));
        // 830 − 10 − 6 − 14 and 494 − 8 − 6.
        assert_eq!(
            fit_container(pane(830.0, 494.0), cell, 1000),
            Some((80, 24))
        );
        assert_eq!(
            fit_container(pane(829.0, 493.0), cell, 1000),
            Some((79, 23))
        );
        // Without a scrollback there is no scrollbar to leave room for.
        assert_eq!(fit_container(pane(830.0, 494.0), cell, 0), Some((81, 24)));
        // A pane that is not laid out has no size to fit.
        assert_eq!(fit_container(pane(0.0, 0.0), cell, 1000), None);
        assert_eq!(fit_container(pane(16.0, 494.0), cell, 1000), None);
    }

    #[test]
    fn the_edge_border_repeats_the_edge_pixels() {
        // 2×1: pixels a and b become a 4×3 sprite of rows "a a b b".
        let (a, b) = ([1, 2, 3, 4], [5, 6, 7, 8]);
        let row = [a, a, b, b].concat();
        assert_eq!(
            with_edge_border(&[a, b].concat(), 2, 1),
            [row.clone(), row.clone(), row].concat()
        );
    }
}
