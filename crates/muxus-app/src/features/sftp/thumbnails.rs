//! Small pictures of image files for the icon views (port of `client/src/sftp-thumbnails.ts`).
//! An image is fetched like any download, scaled down once and kept as a small picture, so a
//! folder of photos costs little memory however long it is scrolled.
//!
//! [`Thumbnails`] holds the rules: which pictures are kept, which are fetched next and how
//! many at once. Fetching and drawing are the panel's.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use muxus_core::api::{SftpEntry, SftpEntryType};
use muxus_ui::gpui_kit::RenderImage;

use super::avif;

/// A larger image is shown by its icon: fetching it for a thumbnail would cost more than it
/// shows.
pub const MAX_THUMBNAIL_SOURCE_BYTES: u64 = 4 * 1024 * 1024;
/// Drawings are shown as they are, so only small ones.
const MAX_VECTOR_SOURCE_BYTES: u64 = 512 * 1024;
/// Width of the kept picture: enough for the large view on a dense screen.
pub const THUMBNAIL_WIDTH: u32 = 256;
pub const MAX_KEPT_THUMBNAILS: usize = 400;
pub const CONCURRENT_LOADS: usize = 3;

const RASTER_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "ico"];

fn extension(name: &str) -> String {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// Whether the picture of `name` is a drawing, shown as it is.
pub fn is_vector(name: &str) -> bool {
    extension(name) == "svg"
}

/// Whether the icon views show `entry` as a picture of itself.
pub fn has_thumbnail(entry: &SftpEntry) -> bool {
    let Some(size) = entry.size.filter(|size| *size > 0) else {
        return false;
    };
    if entry.kind != SftpEntryType::File {
        return false;
    }
    if is_vector(&entry.name) {
        return size <= MAX_VECTOR_SOURCE_BYTES;
    }
    RASTER_EXTENSIONS.contains(&extension(&entry.name).as_str())
        && size <= MAX_THUMBNAIL_SOURCE_BYTES
}

/// What tells one version of a file from the next, so a changed image is fetched again.
pub fn thumbnail_key(conn_id: &str, path: &str, entry: &SftpEntry) -> String {
    let part = |value: Option<String>| value.unwrap_or_default();
    format!(
        "{conn_id}\0{path}\0{}\0{}",
        part(entry.size.map(|size| size.to_string())),
        part(entry.mtime_ms.map(|time| time.to_string()))
    )
}

/// The size a picture of `width` by `height` is kept at: never larger than it is.
pub fn thumbnail_size(width: u32, height: u32) -> (u32, u32) {
    let scale = (f64::from(THUMBNAIL_WIDTH) / f64::from(width.max(height).max(1))).min(1.);
    let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (scaled(width), scaled(height))
}

/// An image to fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThumbnailJob {
    pub key: String,
    pub conn_id: String,
    pub path: String,
    pub vector: bool,
    /// The pass over the cells on screen that asked for it last.
    wanted_in: u64,
}

/// The pictures kept, and the ones on their way.
pub struct Thumbnails<P> {
    /// Kept pictures, oldest first; a picture read again moves to the end.
    kept: VecDeque<(String, P)>,
    /// Images that could not be drawn are not fetched again.
    failed: HashSet<String>,
    /// Waiting to be fetched, the one asked for last first.
    queue: VecDeque<ThumbnailJob>,
    running: HashSet<String>,
    pass: u64,
}

impl<P> Default for Thumbnails<P> {
    fn default() -> Self {
        Self {
            kept: VecDeque::new(),
            failed: HashSet::new(),
            queue: VecDeque::new(),
            running: HashSet::new(),
            pass: 0,
        }
    }
}

impl<P: Clone> Thumbnails<P> {
    /// The cells on screen are about to ask for their pictures: what only earlier passes asked
    /// for is on screen no more, and is dropped before it starts.
    pub fn begin_pass(&mut self) {
        self.pass += 1;
    }

    /// The picture, once it is there. Until then it is put in line, unless it failed before.
    pub fn picture(&mut self, key: &str, conn_id: &str, path: &str) -> Option<P> {
        if let Some(at) = self.kept.iter().position(|(kept, _)| kept == key) {
            // Read again: it is the last to go.
            let entry = self.kept.remove(at)?;
            let picture = entry.1.clone();
            self.kept.push_back(entry);
            return Some(picture);
        }
        if self.failed.contains(key) || self.running.contains(key) {
            return None;
        }
        match self.queue.iter_mut().find(|job| job.key == key) {
            Some(job) => job.wanted_in = self.pass,
            // The cells asking last are the ones on screen now.
            None => self.queue.push_front(ThumbnailJob {
                key: key.to_string(),
                conn_id: conn_id.to_string(),
                path: path.to_string(),
                vector: is_vector(path),
                wanted_in: self.pass,
            }),
        }
        None
    }

    /// The next image to fetch, while fewer than [`CONCURRENT_LOADS`] are on their way.
    pub fn next_job(&mut self) -> Option<ThumbnailJob> {
        while self.running.len() < CONCURRENT_LOADS {
            let job = self.queue.pop_front()?;
            if job.wanted_in < self.pass {
                continue;
            }
            self.running.insert(job.key.clone());
            return Some(job);
        }
        None
    }

    /// An image arrived, or could not be drawn.
    pub fn done(&mut self, key: &str, picture: Option<P>) {
        self.running.remove(key);
        match picture {
            Some(picture) => {
                self.kept.push_back((key.to_string(), picture));
                while self.kept.len() > MAX_KEPT_THUMBNAILS {
                    self.kept.pop_front();
                }
            }
            None => {
                self.failed.insert(key.to_string());
            }
        }
    }

    pub fn kept(&self) -> usize {
        self.kept.len()
    }
}

/// The picture kept of a raster image: scaled down, in the byte order the window draws.
pub fn scaled_picture(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    // An AVIF picture is read here, and comes in the byte order the window draws.
    let (decoded, drawn) = if avif::is_avif(bytes) {
        (
            image::DynamicImage::ImageRgba8(avif::picture(bytes)?.0),
            true,
        )
    } else {
        (image::load_from_memory(bytes).ok()?, false)
    };
    let (width, height) = thumbnail_size(decoded.width(), decoded.height());
    let mut picture = decoded
        .resize_exact(width, height, image::imageops::FilterType::Triangle)
        .into_rgba8();
    // GPUI draws BGRA.
    if !drawn {
        for pixel in picture.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/sftp-thumbnails.test.ts, and the rules of the queue, which
    //! the client keeps in a hook.

    use super::*;

    fn entry(name: &str, kind: SftpEntryType, size: Option<u64>) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            kind,
            size,
            mtime_ms: None,
            mode: None,
            owner: None,
            group: None,
            target: None,
            download_ticket: None,
        }
    }

    fn file(name: &str, size: u64) -> SftpEntry {
        entry(name, SftpEntryType::File, Some(size))
    }

    #[test]
    fn pictures_are_images_whatever_the_case_of_their_extension() {
        assert!(has_thumbnail(&file("photo.JPG", 200_000)));
        assert!(has_thumbnail(&file("shot.png", 1)));
        assert!(has_thumbnail(&file("logo.svg", 16_000)));
        assert!(!has_thumbnail(&file("notes.txt", 100)));
        assert!(!has_thumbnail(&file("png", 100)));
        assert!(!has_thumbnail(&file(".png", 100)));
    }

    #[test]
    fn pictures_are_not_folders_or_links_even_with_the_name_of_an_image() {
        assert!(!has_thumbnail(&entry(
            "photos.png",
            SftpEntryType::Dir,
            Some(4096)
        )));
        assert!(!has_thumbnail(&entry(
            "latest.png",
            SftpEntryType::Link,
            Some(12)
        )));
    }

    #[test]
    fn pictures_are_not_empty_files_or_files_too_large_to_be_worth_fetching() {
        assert!(!has_thumbnail(&file("empty.png", 0)));
        assert!(!has_thumbnail(&entry(
            "unknown.png",
            SftpEntryType::File,
            None
        )));
        assert!(has_thumbnail(&file("scan.png", MAX_THUMBNAIL_SOURCE_BYTES)));
        assert!(!has_thumbnail(&file(
            "scan.png",
            MAX_THUMBNAIL_SOURCE_BYTES + 1
        )));
        // A drawing is shown as it is, so the limit is lower.
        assert!(!has_thumbnail(&file("map.svg", 600 * 1024)));
    }

    #[test]
    fn the_key_changes_with_the_file_its_size_its_time_and_whose_file_it_is() {
        let version = |size: u64, mtime_ms: i64| SftpEntry {
            mtime_ms: Some(mtime_ms),
            ..file("a.png", size)
        };
        let base = thumbnail_key("local", "/home/me/a.png", &version(10, 1_000));
        assert_eq!(
            thumbnail_key("local", "/home/me/a.png", &version(10, 1_000)),
            base
        );
        assert_ne!(
            thumbnail_key("local", "/home/me/a.png", &version(11, 1_000)),
            base
        );
        assert_ne!(
            thumbnail_key("local", "/home/me/a.png", &version(10, 2_000)),
            base
        );
        assert_ne!(
            thumbnail_key("local", "/home/me/b.png", &version(10, 1_000)),
            base
        );
        assert_ne!(
            thumbnail_key("conn-1", "/home/me/a.png", &version(10, 1_000)),
            base
        );
    }

    #[test]
    fn a_picture_is_kept_no_larger_than_the_large_view_needs_and_never_enlarged() {
        assert_eq!(thumbnail_size(1024, 512), (256, 128));
        assert_eq!(thumbnail_size(300, 4000), (19, 256));
        assert_eq!(thumbnail_size(64, 48), (64, 48));
        assert_eq!(thumbnail_size(4000, 1), (256, 1));
    }

    fn ask(thumbnails: &mut Thumbnails<u32>, key: &str) -> Option<u32> {
        thumbnails.picture(key, "conn-1", &format!("/pictures/{key}.png"))
    }

    #[test]
    fn fetches_three_at_once_the_cells_asked_for_last_first() {
        let mut thumbnails = Thumbnails::<u32>::default();
        thumbnails.begin_pass();
        for key in ["a", "b", "c", "d", "e"] {
            assert_eq!(ask(&mut thumbnails, key), None);
        }
        let started: Vec<String> = std::iter::from_fn(|| thumbnails.next_job())
            .map(|job| job.key)
            .collect();
        assert_eq!(started, ["e", "d", "c"]);
        thumbnails.done("d", Some(4));
        assert_eq!(
            thumbnails.next_job().map(|job| job.key).as_deref(),
            Some("b")
        );
        assert_eq!(ask(&mut thumbnails, "d"), Some(4));
    }

    #[test]
    fn asks_once_for_an_image_on_its_way_and_never_again_for_one_that_failed() {
        let mut thumbnails = Thumbnails::<u32>::default();
        thumbnails.begin_pass();
        ask(&mut thumbnails, "a");
        ask(&mut thumbnails, "a");
        assert_eq!(
            thumbnails.next_job().map(|job| job.key).as_deref(),
            Some("a")
        );
        ask(&mut thumbnails, "a");
        assert_eq!(thumbnails.next_job(), None);
        thumbnails.done("a", None);
        ask(&mut thumbnails, "a");
        assert_eq!(thumbnails.next_job(), None);
    }

    #[test]
    fn drops_what_is_on_screen_no_more_before_it_starts() {
        let mut thumbnails = Thumbnails::<u32>::default();
        thumbnails.begin_pass();
        for key in ["a", "b", "c", "d"] {
            ask(&mut thumbnails, key);
        }
        // Scrolled on: only these two are still on screen.
        thumbnails.begin_pass();
        ask(&mut thumbnails, "b");
        ask(&mut thumbnails, "x");
        let started: Vec<String> = std::iter::from_fn(|| thumbnails.next_job())
            .map(|job| job.key)
            .collect();
        assert_eq!(started, ["x", "b"]);
    }

    #[test]
    fn keeps_the_pictures_read_last_and_lets_the_oldest_go() {
        let mut thumbnails = Thumbnails::<u32>::default();
        thumbnails.begin_pass();
        for n in 0..MAX_KEPT_THUMBNAILS as u32 {
            thumbnails.done(&n.to_string(), Some(n));
        }
        // Read again, the first is the last to go.
        assert_eq!(ask(&mut thumbnails, "0"), Some(0));
        thumbnails.done("new", Some(9_999));
        assert_eq!(thumbnails.kept(), MAX_KEPT_THUMBNAILS);
        assert_eq!(ask(&mut thumbnails, "0"), Some(0));
        assert_eq!(ask(&mut thumbnails, "1"), None);
    }

    #[test]
    fn scales_a_picture_down_and_turns_down_what_is_no_image() {
        let mut source = image::RgbaImage::new(512, 128);
        for pixel in source.pixels_mut() {
            *pixel = image::Rgba([255, 0, 0, 255]);
        }
        let mut png = std::io::Cursor::new(Vec::new());
        source.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let picture = scaled_picture(png.get_ref()).expect("a picture");
        let size = picture.size(0);
        assert_eq!((size.width.0, size.height.0), (256, 64));
        // Red arrives as the window draws it: blue first.
        assert_eq!(&picture.as_bytes(0).unwrap()[..4], [0, 0, 255, 255]);
        assert!(scaled_picture(b"not an image").is_none());
        // An AVIF picture, which the client's engine reads itself: the one that stands
        // still of a file whose pictures follow one another.
        for (name, size) in [("grid.avif", (120, 64)), ("moving.avif", (16, 12))] {
            let path = format!(
                "{}/tests/fixtures/previews/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            let picture = scaled_picture(&std::fs::read(path).unwrap()).expect("a picture");
            let drawn = picture.size(0);
            assert_eq!((drawn.width.0, drawn.height.0), size, "{name}");
            // Red, blue first.
            let middle = (size.1 / 2 * size.0 + size.0 / 4) as usize * 4;
            let [blue, _, red, _] = picture.as_bytes(0).unwrap()[middle..middle + 4] else {
                unreachable!()
            };
            assert!(red > 150 && blue < 100, "{name}");
        }
    }
}
