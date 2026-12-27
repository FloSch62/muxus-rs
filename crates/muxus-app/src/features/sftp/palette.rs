//! The file browser's content colors (not chrome): each file and folder kind's badge
//! color, glyph or label (`FILE_VISUALS` and `FOLDER_VISUALS` of `file-icons.tsx`).

use super::icons::{FileIconKind, FileVisual, FolderIconKind};

/// A badge label's ink unless its kind names one.
pub const LABEL_INK: &str = "#fff";
/// A symbolic link's icon.
pub const LINK_COLOR: &str = "#78909c";
/// The squares behind a picture, so what is transparent reads as transparent: the two
/// colors in a light window and in a dark one (`ImageViewer` of `FilePreview.tsx`).
pub const PICTURE_SQUARES_LIGHT: (&str, &str) = ("#ffffff", "#e9ebee");
pub const PICTURE_SQUARES_DARK: (&str, &str) = ("#2b2f36", "#23262c");
/// How wide one square is.
pub const PICTURE_SQUARE: f32 = 8.;

/// Chromium's controls of a media element, as Electron draws them for a sound file: of each
/// pair the first is for the light app theme and the second for the dark one (the engine's
/// `light-dark()`).
pub mod media_controls {
    /// The panel, and what is drawn on it: icons, the time, the sliders.
    pub const PANEL: [(&str, f32); 2] = [("#f1f3f4", 1.), ("#3b3b3b", 0.9)];
    pub const INK: [&str; 2] = ["#000000", "#ffffff"];
    /// The time, the played part of the timeline and a slider's thumb; what is loaded of
    /// the sound and the volume set; the rest of a slider; a button that does nothing now.
    pub const STRONG: f32 = 0.87;
    pub const LOADED: f32 = 0.54;
    pub const TRACK: f32 = 0.2;
    pub const DISABLED: f32 = 0.3;
    /// Behind a button under the pointer or with the keyboard, and behind the open volume.
    pub const POINTED: (&str, f32) = ("#202124", 0.06);
    /// The glow around a slider's thumb.
    pub const THUMB_GLOW: [&str; 2] = ["#ffffff", "#000000"];
    /// The ring of what has the keyboard, and the line outside it.
    pub const RING: [&str; 2] = ["#e59700", "#eeeeee"];
    pub const RING_EDGE: [&str; 2] = ["#ffffff", "#101010"];
    /// The menu behind the three dots and the list of speeds, the row that has the focus,
    /// and the mark of the speed set.
    pub const MENU: [&str; 2] = ["#ffffff", "#3b3b3b"];
    pub const MENU_FOCUSED: [&str; 2] = ["#e0e0e0", "#545454"];
    pub const MENU_SHADOW: (&str, f32) = ("#000000", 0.4);
    pub const CHECK: &str = "#4285f4";
    pub const SCROLL_THUMB: [&str; 2] = ["#d1d1d1", "#5e5e5e"];
    /// A film's controls are white; the circle behind a button the pointer is on.
    pub const FILM_POINTED: (&str, f32) = ("#202124", 0.71);
    pub const FILM_TRACK: f32 = 0.3;
    /// The room around a film, and the shade at the foot of its picture: how far down the
    /// shade (of 1) it is how dark.
    pub const FILM_ROOM: &str = "#000000";
    /// What a film that plays in its small window says where it was, and that window: the
    /// shade under its controls and what more of it lies at the window's head and foot,
    /// the disc of a film that waits with its sign and that of one that plays, what is
    /// played of the timeline with its thumb, and the rest of it and all of it while the
    /// film waits, the time.
    pub const PIP_MESSAGE: (&str, f32) = ("#ffffff", 0.8);
    pub const PIP_INK: &str = "#ffffff";
    pub const PIP_SCRIM: f32 = 0.758;
    pub const PIP_EDGE: f32 = 0.5;
    pub const PIP_DISC: &str = "#004a77";
    pub const PIP_DISC_SIGN: &str = "#c2e7ff";
    pub const PIP_DISC_PLAYING: f32 = 0.2;
    pub const PIP_PLAYED: &str = "#a8c7fa";
    pub const PIP_TRACK: f32 = 0.32;
    pub const PIP_TIME: f32 = 0.8;
    pub const FILM_SHADE: [(f32, f32); 16] = [
        (0., 0.),
        (0.081, 0.01),
        (0.155, 0.047),
        (0.225, 0.106),
        (0.29, 0.176),
        (0.353, 0.26),
        (0.412, 0.353),
        (0.471, 0.45),
        (0.529, 0.55),
        (0.588, 0.647),
        (0.647, 0.74),
        (0.71, 0.824),
        (0.775, 0.894),
        (0.845, 0.953),
        (0.919, 0.99),
        (1., 1.),
    ];
}

/// Chromium's PDF reader, which the client leaves a PDF to (`PdfViewer` of
/// `FilePreview.tsx`): its own colors, the same in a light window and in a dark one.
pub mod pdf_reader {
    /// The toolbar, its text and its icons.
    pub const TOOLBAR: &str = "#3c3c3c";
    pub const TEXT: &str = "#ffffff";
    pub const ICON: &str = "#f1f1f1";
    /// An icon that does nothing now.
    pub const DISABLED: f32 = 0.38;
    /// Behind a button under the pointer, and behind the one whose menu is open.
    pub const HOVER: (&str, f32) = ("#ffffff", 0.08);
    pub const PRESSED: (&str, f32) = ("#ffffff", 0.24);
    /// The page number and the zoom, and what is selected in a field.
    pub const FIELD: (&str, f32) = ("#000000", 0.5);
    pub const SELECTED: &str = "#2a5ec8";
    pub const SELECTED_TEXT: &str = "#ffffff";
    pub const SEPARATOR: (&str, f32) = ("#ffffff", 0.3);
    /// Behind the pages and the thumbnails, and the line between them.
    pub const ROOM: &str = "#28292a";
    /// What is behind the pages (the plugin's own background).
    pub const PAGES: &str = "#282828";
    pub const BORDER: &str = "#5e5e5e";
    pub const PAPER: &str = "#ffffff";
    /// Around the thumbnail of the page in view.
    pub const CURRENT: &str = "#8ab4f8";
    /// The menu behind the three dots.
    pub const MENU: &str = "#202124";
    pub const MENU_TEXT: &str = "#e8eaed";
    pub const MENU_POINTED: &str = "#5f6368";
    pub const MENU_LINE: (&str, f32) = ("#ffffff", 0.1);
    pub const MENU_SHADOWS: [(&str, f32); 2] = [("#000000", 0.3), ("#000000", 0.15)];
    /// A dialog of the reader (what the document says of itself, its password, that it
    /// could not be read), light whatever the window: its paper over the darkened reader,
    /// its title, its text, the lines of its table and its two shadows.
    pub const BACKDROP: (&str, f32) = ("#000000", 0.6);
    pub const DIALOG: &str = "#ffffff";
    pub const DIALOG_TITLE: &str = "#1f1f1f";
    pub const DIALOG_TEXT: &str = "#444746";
    pub const DIALOG_LINE: &str = "#dadce0";
    pub const DIALOG_SHADOWS: [(&str, f32); 2] = [("#000000", 0.12), ("#000000", 0.24)];
    /// The dialog's button, and the same under the pointer (a veil of `#fdfcfb` at 8%).
    pub const ACTION: &str = "#0b57d0";
    pub const ACTION_TEXT: &str = "#ffffff";
    pub const ACTION_POINTED: &str = "#1e64d3";
    /// Where the password is typed, the same under the pointer, and a password that was
    /// turned down.
    pub const ENTRY: &str = "#e1e3e1";
    pub const ENTRY_POINTED: &str = "#d1d3d1";
    pub const WRONG: &str = "#b3261e";
    /// Chromium's own scrollbars.
    pub const SCROLL_TRACK: &str = "#fcfcfc";
    pub const SCROLL_THUMB: &str = "#8b8b8b";
}

impl FileIconKind {
    /// Badge color, glyph or label (`FILE_VISUALS`).
    pub fn visual(self) -> FileVisual {
        match self {
            Self::Archive => FileVisual::new("#c49a6c", Some("ArchiveRounded"), None, None),
            Self::Audio => FileVisual::new("#66bb6a", Some("AudioFileRounded"), None, None),
            Self::Binary => FileVisual::new("#78909c", None, Some("01"), None),
            Self::Build => FileVisual::new("#ffb74d", None, Some("⚒"), Some("#4a2b00")),
            Self::C => FileVisual::new("#5c6bc0", None, Some("C"), None),
            Self::Certificate => {
                FileVisual::new("#4db6ac", Some("VerifiedUserRounded"), None, None)
            }
            Self::Code => FileVisual::new("#90a4ae", None, Some("<>"), None),
            Self::Config => FileVisual::new("#90a4ae", Some("SettingsRounded"), None, None),
            Self::Cpp => FileVisual::new("#5c6bc0", None, Some("C+"), None),
            Self::Csharp => FileVisual::new("#9b4f96", None, Some("C#"), None),
            Self::Css => FileVisual::new("#42a5f5", None, Some("#"), None),
            Self::Csv => FileVisual::new("#66bb6a", None, Some("CSV"), Some("#143a17")),
            Self::Database => FileVisual::new("#ab47bc", Some("StorageRounded"), None, None),
            Self::Docker => FileVisual::new("#2496ed", None, Some("DK"), None),
            Self::Env => FileVisual::new("#ecd53f", None, Some("ENV"), Some("#3b3400")),
            Self::Font => FileVisual::new("#ab47bc", Some("FontDownloadRounded"), None, None),
            Self::Git => FileVisual::new("#f05032", None, Some("◆"), None),
            Self::Go => FileVisual::new("#00add8", None, Some("GO"), Some("#00313d")),
            Self::Graphql => FileVisual::new("#e535ab", None, Some("GQ"), None),
            Self::Html => FileVisual::new("#e44d26", None, Some("5"), None),
            Self::Image => FileVisual::new("#ba68c8", Some("ImageRounded"), None, None),
            Self::Java => FileVisual::new("#e76f00", None, Some("JV"), None),
            Self::Javascript => FileVisual::new("#f7df1e", None, Some("JS"), Some("#332f00")),
            Self::Json => {
                FileVisual::new("#e9c46a", Some("DataObjectRounded"), None, Some("#443600"))
            }
            Self::Key => FileVisual::new("#f5c451", Some("KeyRounded"), None, None),
            Self::Kotlin => FileVisual::new("#7f52ff", None, Some("KT"), None),
            Self::License => FileVisual::new("#d4a72c", None, Some("§"), Some("#3e2d00")),
            Self::Lock => FileVisual::new("#e0a84b", Some("LockRounded"), None, None),
            Self::Log => FileVisual::new("#9e9e9e", None, Some("LOG"), Some("#292929")),
            Self::Markdown => FileVisual::new("#519aba", None, Some("M↓"), None),
            Self::Npm => FileVisual::new("#cb3837", None, Some("N"), None),
            Self::Pdf => FileVisual::new("#ef5350", Some("PictureAsPdfRounded"), None, None),
            Self::Php => FileVisual::new("#777bb4", None, Some("PHP"), None),
            Self::Pnpm => FileVisual::new("#f69220", None, Some("PN"), Some("#442300")),
            Self::Powershell => FileVisual::new("#2671be", None, Some(">_"), None),
            Self::Proto => FileVisual::new("#f1b44c", None, Some("PB"), Some("#3d2a00")),
            Self::Python => FileVisual::new("#3776ab", None, Some("PY"), None),
            Self::React => FileVisual::new("#61dafb", None, Some("⚛"), Some("#073642")),
            Self::Ruby => FileVisual::new("#cc342d", None, Some("RB"), None),
            Self::Rust => FileVisual::new("#dea584", None, Some("RS"), Some("#3d251b")),
            Self::Sass => FileVisual::new("#cd6799", None, Some("S"), None),
            Self::Shell => FileVisual::new("#66bb6a", Some("TerminalRounded"), None, None),
            Self::Sql => FileVisual::new("#ec6f9e", None, Some("SQL"), Some("#491729")),
            Self::Svelte => FileVisual::new("#ff3e00", None, Some("SV"), None),
            Self::Swift => FileVisual::new("#f05138", None, Some("SW"), None),
            Self::Terraform => FileVisual::new("#7b42bc", None, Some("TF"), None),
            Self::Text => FileVisual::new("#90a4ae", Some("ArticleRounded"), None, None),
            Self::Toml => FileVisual::new("#9c6b53", None, Some("T"), None),
            Self::Typescript => FileVisual::new("#3178c6", None, Some("TS"), None),
            Self::Video => FileVisual::new("#ec6f9e", Some("VideoFileRounded"), None, None),
            Self::Vue => FileVisual::new("#42b883", None, Some("V"), Some("#123a2d")),
            Self::Xml => FileVisual::new("#ef8d47", None, Some("<>"), None),
            Self::Yaml => FileVisual::new("#cb171e", None, Some("YML"), None),
            Self::Yarn => FileVisual::new("#2c8ebb", None, Some("Y"), None),
            Self::File => FileVisual::new("#90a4ae", Some("DescriptionRounded"), None, None),
        }
    }
}

impl FolderIconKind {
    /// Folder color and label (`FOLDER_VISUALS`).
    pub fn visual(self) -> FileVisual {
        match self {
            Self::Assets => FileVisual::new("#ba68c8", None, Some("◇"), None),
            Self::Build => FileVisual::new("#ffb74d", None, Some("□"), Some("#4a2b00")),
            Self::Cloud => FileVisual::new("#4fc3f7", None, Some("☁"), Some("#063745")),
            Self::Config => FileVisual::new("#90a4ae", None, Some("⚙"), Some("#263238")),
            Self::Database => FileVisual::new("#ab47bc", None, Some("DB"), None),
            Self::Dependencies => FileVisual::new("#66bb6a", None, Some("N"), Some("#143a17")),
            Self::Docker => FileVisual::new("#2496ed", None, Some("DK"), None),
            Self::Docs => FileVisual::new("#5c9ded", None, Some("¶"), None),
            Self::Git => FileVisual::new("#f0785a", None, Some("◆"), Some("#4a160a")),
            Self::Public => FileVisual::new("#4dd0e1", None, Some("◎"), Some("#073b42")),
            Self::Scripts => FileVisual::new("#e4bd4b", None, Some(">_"), Some("#3b3100")),
            Self::Secure => FileVisual::new("#e0a84b", None, Some("●"), Some("#4a3000")),
            Self::Source => FileVisual::new("#64b5f6", None, Some("</>"), Some("#0a3554")),
            Self::Tests => FileVisual::new("#4db6ac", None, Some("✓"), Some("#0b3b37")),
            Self::Folder => FileVisual::new("#d7a84d", None, None, None),
        }
    }
}
