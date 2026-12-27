//! GPUI terminal view widget: the native counterpart of Muxus's xterm.js terminal
//! (`client/src/components/TerminalViewImpl.tsx` and its addons).
//!
//! [`TerminalView`] paints a [`muxus_term::terminal::Emulator`] on the cell grid and drives it
//! from any transport that speaks [`muxus_core::stream::TransportChannels`]: program output is
//! read from the channels, keystrokes, pastes, mouse reports, BREAK and resizes are written back.
//! It reproduces xterm's behaviour as Muxus configures it — key encoding (kitty keyboard
//! included), selection, search with overview-ruler marks, web/file/OSC 8 links, keyword
//! highlighting, kitty/Sixel/iTerm2 images, the bell, the scrollbar and the WCAG contrast floor —
//! and the look of the pane around it.
//!
//! The app embeds a view in a tab or split pane with [`new_terminal_view`], keeps its settings in
//! sync with [`TerminalView::set_settings`] and reacts to [`TerminalViewEvent`]s. Keyboard
//! shortcuts are the app's: bind the [actions](crate#actions) in the `Terminal` key context.

mod box_drawing;
mod keys;
mod paint;
mod pictures;
mod powerline;
mod scrollbar;
mod view;

pub use muxus_term;
pub use view::{LineActions, PinnedSize, TerminalView, new_terminal_view};

use muxus_core::input_modes::TerminalInputModes;
use muxus_core::stream::TerminalSize;
use muxus_term::keywords::KeywordHighlightRule;
use muxus_term::links::{EditorPosition, LinkActivation};
use muxus_term::mac_option_key::MacOptionAsMeta;
use muxus_term::middle_click::MiddleClickAction;
use muxus_term::palette::{TERMINAL_MINIMUM_CONTRAST_RATIO, TerminalTheme, terminal_scheme};
use muxus_term::right_click::RightClickAction;
use muxus_term::terminal::CursorShape;

gpui_kit::actions!(
    terminal,
    [
        /// Copy the selection (propagates when nothing is selected, so the key reaches the shell).
        Copy,
        /// Paste the clipboard.
        Paste,
        SelectAll,
        /// Open find in terminal.
        Find,
        /// The match above the current one (Enter in the search box).
        FindOlder,
        /// The match below the current one (Shift+Enter).
        FindNewer,
        CloseFind,
        /// Clear the screen and scrollback, keeping the prompt line.
        ClearScrollback,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        ScrollPageUp,
        ScrollPageDown,
        ScrollToTop,
        ScrollToBottom,
    ]
);

/// The preferences a terminal reads (`PrefsState` in `client/src/state/prefs.ts`, resolved for one
/// tab: the scheme and colors with host overrides applied, the effective keyword rules).
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalSettings {
    pub font_family: String,
    /// Base font size; zoom is added on top per view.
    pub font_size: f32,
    /// Line height multiplier (1.0 = font metrics).
    pub line_height: f32,
    pub cursor_style: CursorShape,
    pub cursor_blink: bool,
    /// Scrollback lines; a running terminal drops its oldest lines when it shrinks.
    pub scrollback: usize,
    /// The resolved theme (`themeWithColorOverrides(terminalScheme(..))`).
    pub theme: TerminalTheme,
    /// The scheme reads as light (selection and border handling differ).
    pub theme_is_light: bool,
    /// The application chrome is dark: the pane border disappears on dark schemes.
    pub app_dark: bool,
    pub copy_on_select: bool,
    pub right_click: RightClickAction,
    /// What a middle click does (`middleClickAction`).
    pub middle_click: MiddleClickAction,
    /// The system pastes the text that was last selected on a middle click (Linux).
    pub primary_selection: bool,
    /// Which Option key sends Meta instead of the layout's characters (`macOptionAsMeta`).
    pub mac_option_as_meta: MacOptionAsMeta,
    pub link_activation: LinkActivation,
    /// File paths are clickable (local shells, SSH sessions with SFTP).
    pub file_links: bool,
    pub allow_osc52_write: bool,
    /// Programs' OSC 7501 status reports are passed on and the protocol's query is answered
    /// (`showProgramStatus`).
    pub program_status: bool,
    /// Ask before pasting text with line breaks ([`TerminalViewEvent::ConfirmPaste`]).
    pub paste_warn_multiline: bool,
    /// Ask before pasting text with invisible or look-alike characters, even a single line.
    pub paste_warn_lookalikes: bool,
    /// What the host's Backspace and Enter keys send, its implicit CR and local echo.
    pub input_modes: TerminalInputModes,
    /// The effective keyword-highlighting rules (global, profile and host rules resolved).
    pub keyword_rules: Vec<KeywordHighlightRule>,
    pub minimum_contrast_ratio: f64,
    pub is_mac: bool,
}

impl Default for TerminalSettings {
    /// Muxus's default preferences: JetBrains Mono 14, line height 1.0, blinking block cursor,
    /// 10 000 lines of scrollback, the VS Code dark scheme.
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono".into(),
            font_size: 14.0,
            line_height: 1.0,
            cursor_style: CursorShape::Block,
            cursor_blink: true,
            scrollback: 10_000,
            theme: terminal_scheme(None, &[]).theme.clone(),
            theme_is_light: false,
            app_dark: true,
            copy_on_select: false,
            right_click: RightClickAction::CopyPaste,
            middle_click: MiddleClickAction::Paste,
            primary_selection: cfg!(any(target_os = "linux", target_os = "freebsd")),
            mac_option_as_meta: MacOptionAsMeta::Off,
            link_activation: LinkActivation::Alt,
            file_links: false,
            allow_osc52_write: true,
            program_status: true,
            paste_warn_multiline: true,
            paste_warn_lookalikes: true,
            input_modes: TerminalInputModes::default(),
            keyword_rules: Vec::new(),
            minimum_contrast_ratio: TERMINAL_MINIMUM_CONTRAST_RATIO,
            is_mac: cfg!(target_os = "macos"),
        }
    }
}

/// What a terminal view tells the app.
#[derive(Debug, Clone, PartialEq)]
pub enum TerminalViewEvent {
    /// The program set the window title (OSC 0/2).
    TitleChanged(String),
    Bell,
    /// The shell reported its working directory.
    CwdChanged(String),
    /// Open an http(s) URL in the browser (the configured link gesture on a web or OSC 8 link).
    OpenUrl(String),
    /// Open a file path as displayed, at the place its link names; resolve the path with
    /// `muxus_term::links::resolve_terminal_file_path`.
    OpenFile {
        path: String,
        position: Option<EditorPosition>,
    },
    /// Right click in context-menu mode: show the menu at this window position. The selection is
    /// the one that existed at the click.
    ContextMenu {
        position: gpui_kit::Point<gpui_kit::Pixels>,
        selection: String,
    },
    /// A multi-line paste, or one with invisible or look-alike characters, waits for the app's
    /// confirmation; call [`TerminalView::paste_confirmed`] with the (possibly edited) text.
    ConfirmPaste(String),
    /// The user pasted this text, already sent to the session (multi-execution pastes it into the
    /// mirrored terminals, each with its own host's keys).
    Pasted(String),
    /// The clipboard held no text (an image, or nothing): the app may upload an image and paste
    /// its path.
    ClipboardWithoutText,
    /// Words that act were clicked ([`TerminalView::set_line_actions`]): the action they name.
    LineAction(String),
    /// The user asked to paste the clipboard (a right or a middle click, or the view's paste
    /// action) and the app pastes it ([`TerminalView::set_app_pastes`]).
    PasteRequested,
    /// The user asked to paste this text (the selection Linux pastes on a middle click) and the
    /// app pastes it as its paste command pastes text ([`TerminalView::set_app_pastes`]).
    PasteTextRequested(String),
    /// The grid changed size: sent to the transport as well, unless its server gave it
    /// ([`TerminalView::apply_server_size`]).
    Resized(TerminalSize),
    /// The user typed this, already sent to the session with the host's keys; the bytes are the
    /// keystrokes as typed (multi-execution mirrors them through
    /// [`TerminalView::send_keyboard_input`], so each host applies its own keys).
    Input(Vec<u8>),
    /// The user typed into an ended session (the app offers to reconnect).
    InputAfterExit(Vec<u8>),
    /// Find was opened (the app shows its search box).
    SearchOpened,
    /// The session ended.
    Exited {
        code: Option<i32>,
        signal: Option<String>,
    },
    /// The transport failed.
    Failed(String),
    /// A program reported its status (OSC 7501), or a new prompt or a reset ended what
    /// programs reported (`attachProgramStatus`).
    ProgramStatus(muxus_term::program_status::ProgramStatusSignal),
}
