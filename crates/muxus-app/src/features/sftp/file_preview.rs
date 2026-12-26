//! Files the editor's place shows as themselves instead of as text (port of
//! `client/src/file-preview.ts`). Everything else is text for the editor, or a file for one of
//! the user's own programs.

/// How a file is shown as itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilePreviewKind {
    Image,
    Audio,
    Video,
    Pdf,
    Font,
}

impl FilePreviewKind {
    /// What the header calls a file shown this way (`filePreviewKindName`).
    pub fn name(self) -> &'static str {
        match self {
            Self::Image => "Image",
            Self::Audio => "Audio",
            Self::Video => "Video",
            Self::Pdf => "PDF",
            Self::Font => "Font",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilePreviewFormat {
    pub kind: FilePreviewKind,
    /// The type the bytes are handed over as; a download carries none.
    pub mime: &'static str,
    /// Text underneath, so the editor opens it as well.
    pub text: bool,
}

/// The most a preview fetches. A file is held whole while it is shown, so one larger than this
/// goes to a program that reads it from disk.
pub const MAX_PREVIEW_BYTES: u64 = 256 * 1024 * 1024;

const fn format(kind: FilePreviewKind, mime: &'static str) -> FilePreviewFormat {
    FilePreviewFormat {
        kind,
        mime,
        text: false,
    }
}

fn format_of(extension: &str) -> Option<FilePreviewFormat> {
    use FilePreviewKind::{Audio, Font, Image, Pdf, Video};
    Some(match extension {
        "apng" => format(Image, "image/apng"),
        "avif" => format(Image, "image/avif"),
        "bmp" => format(Image, "image/bmp"),
        "cur" | "ico" => format(Image, "image/x-icon"),
        "gif" => format(Image, "image/gif"),
        "jfif" | "jpeg" | "jpg" => format(Image, "image/jpeg"),
        "png" => format(Image, "image/png"),
        "svg" => FilePreviewFormat {
            kind: Image,
            mime: "image/svg+xml",
            text: true,
        },
        "webp" => format(Image, "image/webp"),

        "aac" => format(Audio, "audio/aac"),
        "flac" => format(Audio, "audio/flac"),
        "m4a" => format(Audio, "audio/mp4"),
        "mp3" => format(Audio, "audio/mpeg"),
        "oga" | "ogg" | "opus" => format(Audio, "audio/ogg"),
        "wav" => format(Audio, "audio/wav"),
        "weba" => format(Audio, "audio/webm"),

        // A QuickTime file is laid out like an MP4, and is played as one.
        "m4v" | "mov" | "mp4" => format(Video, "video/mp4"),
        "webm" => format(Video, "video/webm"),

        "pdf" => format(Pdf, "application/pdf"),

        "otf" => format(Font, "font/otf"),
        "ttf" => format(Font, "font/ttf"),
        "woff" => format(Font, "font/woff"),
        "woff2" => format(Font, "font/woff2"),
        _ => return None,
    })
}

/// How a file of this name, or at this path, is shown as itself; `None` for one that is not.
pub fn file_preview_format(name: &str) -> Option<FilePreviewFormat> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    // A dotfile's name is not an extension: `.png` is a hidden file, not a picture.
    let dot = base.rfind('.').filter(|dot| *dot > 0)?;
    format_of(&base[dot + 1..].to_lowercase())
}

/// Why the editor turned a file down, from the code its refusal carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditorRefusal {
    Binary,
    Encoding,
    TooLarge,
}

/// The refusal a failed load stands for; `None` for a failure worth trying again.
pub fn editor_refusal(code: Option<&str>) -> Option<EditorRefusal> {
    match code? {
        "EDITOR_BINARY_FILE" => Some(EditorRefusal::Binary),
        "EDITOR_NOT_UTF8" => Some(EditorRefusal::Encoding),
        "EDITOR_FILE_TOO_LARGE" => Some(EditorRefusal::TooLarge),
        _ => None,
    }
}

/// Why a file is not shown: the editor turned it down, or its preview did not work out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileFallbackReason {
    Editor(EditorRefusal),
    PreviewTooLarge,
    PreviewFailed,
    /// Nothing in this app plays or reads the kind: sound, video and PDFs. The client has no
    /// such page, it shows them itself.
    LeftToPrograms,
}

/// What a page says where a file is not shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFallbackText {
    pub title: String,
    pub detail: String,
}

fn unreadable(kind: FilePreviewKind) -> &'static str {
    match kind {
        FilePreviewKind::Image => "It could not be read as an image.",
        FilePreviewKind::Audio | FilePreviewKind::Video => {
            "It could not be played. Its format may be one Muxus has no decoder for."
        }
        FilePreviewKind::Pdf => "It could not be read as a PDF.",
        FilePreviewKind::Font => "It could not be read as a font.",
    }
}

fn mebibytes(bytes: u64) -> String {
    format!("{} MiB", (bytes as f64 / (1024. * 1024.)).round())
}

/// What to say where a file is not shown. `server_message` is the editor's own refusal, which
/// names the size it stops at.
pub fn file_fallback_text(
    name: &str,
    reason: FileFallbackReason,
    kind: Option<FilePreviewKind>,
    server_message: Option<&str>,
) -> FileFallbackText {
    let (title, detail) = match reason {
        FileFallbackReason::Editor(EditorRefusal::Binary) => (
            format!("{name} is not a text file"),
            "The editor shows text only.".to_string(),
        ),
        FileFallbackReason::Editor(EditorRefusal::Encoding) => (
            format!("{name} is not UTF-8 text"),
            "The editor reads UTF-8 text only.".to_string(),
        ),
        FileFallbackReason::Editor(EditorRefusal::TooLarge) => {
            let message = server_message.map(str::trim).unwrap_or_default();
            let mut letters = message.chars();
            let detail = match letters.next() {
                Some(first) => format!("{}{}.", first.to_uppercase(), letters.as_str()),
                None => "The editor opens smaller files only.".to_string(),
            };
            (format!("{name} is too large for the editor"), detail)
        }
        FileFallbackReason::PreviewTooLarge => (
            format!("{name} is too large to show here"),
            format!(
                "Files of more than {} are left to your own programs.",
                mebibytes(MAX_PREVIEW_BYTES)
            ),
        ),
        FileFallbackReason::PreviewFailed => (
            format!("{name} cannot be shown here"),
            kind.map_or("It could not be read.", unreadable).to_string(),
        ),
        FileFallbackReason::LeftToPrograms => (
            format!("{name} cannot be shown here"),
            match kind {
                Some(FilePreviewKind::Pdf) => "PDFs are left to your own programs.",
                _ => "Sound and video are left to your own programs.",
            }
            .to_string(),
        ),
    };
    FileFallbackText { title, detail }
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/file-preview.test.ts.

    use super::*;

    fn shown(name: &str) -> Option<(FilePreviewKind, &'static str)> {
        file_preview_format(name).map(|format| (format.kind, format.mime))
    }

    #[test]
    fn knows_pictures_sound_video_pdfs_and_fonts_by_their_extension() {
        assert_eq!(
            shown("shot.png"),
            Some((FilePreviewKind::Image, "image/png"))
        );
        assert_eq!(
            shown("photo.JPG"),
            Some((FilePreviewKind::Image, "image/jpeg"))
        );
        assert_eq!(
            shown("song.flac"),
            Some((FilePreviewKind::Audio, "audio/flac"))
        );
        assert_eq!(
            shown("clip.webm"),
            Some((FilePreviewKind::Video, "video/webm"))
        );
        assert_eq!(
            shown("manual.pdf"),
            Some((FilePreviewKind::Pdf, "application/pdf"))
        );
        assert_eq!(
            shown("Inter.woff2"),
            Some((FilePreviewKind::Font, "font/woff2"))
        );
    }

    #[test]
    fn plays_a_quicktime_file_as_the_mp4_it_is_laid_out_as() {
        assert_eq!(
            shown("screen.mov"),
            Some((FilePreviewKind::Video, "video/mp4"))
        );
    }

    #[test]
    fn leaves_out_formats_the_engine_has_no_decoder_for() {
        for name in [
            "clip.ogv",
            "clip.avi",
            "clip.mkv",
            "scan.tiff",
            "photo.heic",
            "raw.psd",
        ] {
            assert_eq!(file_preview_format(name), None, "{name}");
        }
    }

    #[test]
    fn marks_an_svg_as_text_underneath_so_the_editor_opens_it_too() {
        assert_eq!(
            file_preview_format("logo.svg"),
            Some(FilePreviewFormat {
                kind: FilePreviewKind::Image,
                mime: "image/svg+xml",
                text: true
            })
        );
        assert!(!file_preview_format("shot.png").unwrap().text);
    }

    #[test]
    fn reads_the_name_at_the_end_of_a_path_of_either_kind() {
        assert_eq!(
            file_preview_format("/tmp/shots/j4-mid.png").map(|format| format.kind),
            Some(FilePreviewKind::Image)
        );
        assert_eq!(
            file_preview_format("C:\\Users\\me\\Pictures\\j4-mid.png").map(|format| format.kind),
            Some(FilePreviewKind::Image)
        );
        // The folder's name is not the file's.
        assert_eq!(file_preview_format("/srv/archive.png/README"), None);
    }

    #[test]
    fn takes_text_unknown_files_and_dotfiles_for_what_they_are() {
        for name in [
            "notes.txt",
            "archive.tar.gz",
            "report.docx",
            "Makefile",
            ".png",
            ".gitignore",
            "trailing.",
            "odd.constructor",
            "odd.toString",
        ] {
            assert_eq!(file_preview_format(name), None, "{name}");
        }
    }

    #[test]
    fn names_each_kind_for_the_header() {
        assert_eq!(FilePreviewKind::Image.name(), "Image");
        assert_eq!(FilePreviewKind::Pdf.name(), "PDF");
    }

    #[test]
    fn reads_the_refusals_of_the_editor_from_their_codes() {
        assert_eq!(
            editor_refusal(Some("EDITOR_BINARY_FILE")),
            Some(EditorRefusal::Binary)
        );
        assert_eq!(
            editor_refusal(Some("EDITOR_NOT_UTF8")),
            Some(EditorRefusal::Encoding)
        );
        assert_eq!(
            editor_refusal(Some("EDITOR_FILE_TOO_LARGE")),
            Some(EditorRefusal::TooLarge)
        );
    }

    #[test]
    fn takes_every_other_failure_for_one_worth_trying_again() {
        assert_eq!(editor_refusal(None), None);
        assert_eq!(editor_refusal(Some("SFTP_STATUS")), None);
        assert_eq!(editor_refusal(Some("toString")), None);
    }

    #[test]
    fn says_what_the_file_is_instead_of_what_went_wrong() {
        let binary = file_fallback_text(
            "j4-mid.bin",
            FileFallbackReason::Editor(EditorRefusal::Binary),
            None,
            None,
        );
        assert_eq!(binary.title, "j4-mid.bin is not a text file");
        assert_eq!(binary.detail, "The editor shows text only.");
        let encoding = file_fallback_text(
            "latin1.txt",
            FileFallbackReason::Editor(EditorRefusal::Encoding),
            None,
            None,
        );
        assert_eq!(encoding.title, "latin1.txt is not UTF-8 text");
    }

    #[test]
    fn passes_on_the_size_the_editor_stops_at() {
        let too_large = FileFallbackReason::Editor(EditorRefusal::TooLarge);
        let told = file_fallback_text(
            "big.log",
            too_large,
            None,
            Some("files larger than 8 MiB cannot be opened in the editor"),
        );
        assert_eq!(told.title, "big.log is too large for the editor");
        assert_eq!(
            told.detail,
            "Files larger than 8 MiB cannot be opened in the editor."
        );
        assert_eq!(
            file_fallback_text("big.log", too_large, None, None).detail,
            "The editor opens smaller files only."
        );
    }

    #[test]
    fn names_the_limit_of_a_preview() {
        assert_eq!(MAX_PREVIEW_BYTES, 256 * 1024 * 1024);
        assert_eq!(
            file_fallback_text("film.mp4", FileFallbackReason::PreviewTooLarge, None, None).detail,
            "Files of more than 256 MiB are left to your own programs."
        );
    }

    #[test]
    fn says_what_a_preview_could_not_do_by_the_kind_of_file() {
        let failed = FileFallbackReason::PreviewFailed;
        let image = file_fallback_text("broken.png", failed, Some(FilePreviewKind::Image), None);
        assert_eq!(image.title, "broken.png cannot be shown here");
        assert_eq!(image.detail, "It could not be read as an image.");
        assert!(
            file_fallback_text("hevc.mp4", failed, Some(FilePreviewKind::Video), None)
                .detail
                .contains("no decoder")
        );
        assert_eq!(
            file_fallback_text("odd", failed, None, None).detail,
            "It could not be read."
        );
    }

    /// No test of the client's: it plays sound and video and reads PDFs itself.
    #[test]
    fn says_of_sound_video_and_pdfs_that_other_programs_show_them() {
        let left = FileFallbackReason::LeftToPrograms;
        let pdf = file_fallback_text("manual.pdf", left, Some(FilePreviewKind::Pdf), None);
        assert_eq!(pdf.title, "manual.pdf cannot be shown here");
        assert_eq!(pdf.detail, "PDFs are left to your own programs.");
        for kind in [FilePreviewKind::Audio, FilePreviewKind::Video] {
            assert_eq!(
                file_fallback_text("clip.webm", left, Some(kind), None).detail,
                "Sound and video are left to your own programs."
            );
        }
    }
}
