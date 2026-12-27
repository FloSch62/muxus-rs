//! The pictures of the preview page, decoded as the engine shows them: one that moves (GIF,
//! APNG, WebP) with all its pictures and their times, a cursor file as the icon file it is
//! but for one number, and a picture enlarged without smoothing (`imageRendering:
//! pixelated`), which the renderer cannot do itself.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, Delay, Frame, ImageFormat, RgbaImage, imageops};
use muxus_ui::gpui_kit::RenderImage;

use super::avif;

/// The pictures of one file are kept up to so many bytes; one that moves and has more
/// stops moving where they are reached, and none larger is enlarged without smoothing.
const KEPT: usize = 256 << 20;
/// A picture that asks for less time than this between two of its pictures gets a tenth of
/// a second, as the engine gives it.
const SHORTEST: Duration = Duration::from_millis(11);
const INSTEAD: Duration = Duration::from_millis(100);

/// A picture ready to draw.
pub struct Decoded {
    pub image: Arc<RenderImage>,
    pub size: (u32, u32),
    /// Some of it lets through what is behind it.
    pub transparent: bool,
}

/// The pictures of a file that moves, if it is one and has more than one.
fn moving(bytes: &[u8]) -> Option<Vec<Frame>> {
    let frames = match image::guess_format(bytes).ok()? {
        ImageFormat::Gif => GifDecoder::new(Cursor::new(bytes)).ok()?.into_frames(),
        ImageFormat::Png => {
            let decoder = PngDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.is_apng().ok()? {
                return None;
            }
            decoder.apng().ok()?.into_frames()
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            if !decoder.has_animation() {
                return None;
            }
            decoder.into_frames()
        }
        _ => return None,
    };
    let (mut kept, mut held) = (Vec::new(), 0);
    for frame in frames {
        // One that is damaged ends the film where it is, as it does in the engine.
        let Ok(frame) = frame else { break };
        held += frame.buffer().len();
        if held > KEPT && !kept.is_empty() {
            break;
        }
        kept.push(frame);
    }
    (kept.len() > 1).then_some(kept)
}

/// A cursor file read as the icon file it is: the same but for its kind, and for the two
/// numbers of each picture that say where a cursor points.
fn cursor_as_icon(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.get(..4) != Some(&[0, 0, 2, 0]) {
        return None;
    }
    let mut icon = bytes.to_vec();
    icon[2] = 1;
    let count = usize::from(u16::from_le_bytes([*bytes.get(4)?, *bytes.get(5)?]));
    for entry in 0..count {
        let at = 6 + entry * 16 + 4;
        icon.get_mut(at..at + 4)?.fill(0);
    }
    Some(icon)
}

/// The renderer reads blue first; says whether anything of the picture lets light through.
fn blue_first(pixels: &mut RgbaImage) -> bool {
    let mut transparent = false;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        transparent |= pixel[3] < u8::MAX;
    }
    transparent
}

/// The time a picture of one that moves stays: what its file says, or the engine's tenth of
/// a second where that is next to none.
fn stays(said: Duration) -> Delay {
    Delay::from_saturating_duration(if said < SHORTEST { INSTEAD } else { said })
}

/// A picture file decoded: every picture of one that moves, with the time each stays.
pub fn decoded_picture(bytes: &[u8]) -> Option<Decoded> {
    if let Some(frames) = moving(bytes) {
        let mut transparent = false;
        let mut size = (0, 0);
        let frames: Vec<Frame> = frames
            .into_iter()
            .map(|frame| {
                let (left, top) = (frame.left(), frame.top());
                let stays = stays(Duration::from(frame.delay()));
                let mut pixels = frame.into_buffer();
                size = pixels.dimensions();
                transparent |= blue_first(&mut pixels);
                Frame::from_parts(pixels, left, top, stays)
            })
            .collect();
        return Some(Decoded {
            image: Arc::new(RenderImage::new(frames)),
            size,
            transparent,
        });
    }
    if avif::is_avif(bytes) {
        // One that is pictures following one another before all else, as the engine has it;
        // its picture that stands still where they cannot be read.
        if avif::moves(bytes)
            && let Some((frames, transparent)) = avif::pictures(bytes, KEPT)
            && let [(first, _), _, ..] = &frames[..]
        {
            let size = first.dimensions();
            let frames: Vec<Frame> = frames
                .into_iter()
                .map(|(pixels, said)| Frame::from_parts(pixels, 0, 0, stays(said)))
                .collect();
            return Some(Decoded {
                image: Arc::new(RenderImage::new(frames)),
                size,
                transparent,
            });
        }
        let (pixels, transparent) = avif::picture(bytes)?;
        return Some(Decoded {
            size: pixels.dimensions(),
            image: Arc::new(RenderImage::new(vec![Frame::new(pixels)])),
            transparent,
        });
    }
    let decoded = match cursor_as_icon(bytes) {
        Some(icon) => image::load_from_memory_with_format(&icon, ImageFormat::Ico),
        None => image::load_from_memory(bytes),
    };
    let mut pixels = decoded.ok()?.into_rgba8();
    let size = pixels.dimensions();
    let transparent = blue_first(&mut pixels);
    Some(Decoded {
        image: Arc::new(RenderImage::new(vec![Frame::new(pixels)])),
        size,
        transparent,
    })
}

/// `image` with each of its pixels as a block of the nearest ones, `to` pixels large:
/// what `imageRendering: pixelated` shows of a picture that is enlarged. Nothing where
/// that would be more than is kept of one file.
pub fn enlarged(image: &RenderImage, to: (u32, u32)) -> Option<Arc<RenderImage>> {
    let count = image.frame_count();
    let bytes = (to.0 as usize)
        .checked_mul(to.1 as usize)?
        .checked_mul(4)?
        .checked_mul(count)?;
    if to.0 == 0 || to.1 == 0 || bytes > KEPT {
        return None;
    }
    let frames: Option<Vec<Frame>> = (0..count)
        .map(|at| {
            let size = image.size(at);
            let from = RgbaImage::from_raw(
                u32::try_from(size.width.0).ok()?,
                u32::try_from(size.height.0).ok()?,
                image.as_bytes(at)?.to_vec(),
            )?;
            let pixels = imageops::resize(&from, to.0, to.1, imageops::FilterType::Nearest);
            Some(Frame::from_parts(pixels, 0, 0, image.delay(at)))
        })
        .collect();
    Some(Arc::new(RenderImage::new(frames?)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Rgba, codecs::ico::IcoEncoder};

    fn gif(delays: &[u64]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for (at, delay) in delays.iter().enumerate() {
                let shade = if at % 2 == 0 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                let frame = Frame::from_parts(
                    RgbaImage::from_pixel(4, 3, Rgba(shade)),
                    0,
                    0,
                    Delay::from_saturating_duration(Duration::from_millis(*delay)),
                );
                encoder.encode_frame(frame).unwrap();
            }
        }
        bytes
    }

    /// No test of the client's: the engine shows a picture that moves moving.
    #[test]
    fn a_picture_that_moves_keeps_all_its_pictures_and_their_times() {
        let decoded = decoded_picture(&gif(&[200, 50, 0])).expect("the picture");
        assert_eq!(decoded.size, (4, 3));
        assert!(!decoded.transparent);
        assert_eq!(decoded.image.frame_count(), 3);
        let stays = |at| Duration::from(decoded.image.delay(at));
        assert_eq!(stays(0), Duration::from_millis(200));
        assert_eq!(stays(1), Duration::from_millis(50));
        // No time at all is a tenth of a second.
        assert_eq!(stays(2), Duration::from_millis(100));
        // Blue first: the red picture, then the blue one.
        assert_eq!(&decoded.image.as_bytes(0).unwrap()[..4], [0, 0, 255, 255]);
        assert_eq!(&decoded.image.as_bytes(1).unwrap()[..4], [255, 0, 0, 255]);
        // One picture alone does not move.
        let still = decoded_picture(&gif(&[100])).expect("the picture");
        assert_eq!(still.image.frame_count(), 1);
    }

    #[test]
    fn a_picture_that_moves_in_a_png_or_a_webp_moves_too() {
        for name in ["moving.png", "moving.webp"] {
            let path = format!(
                "{}/tests/fixtures/previews/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            let decoded = decoded_picture(&std::fs::read(path).unwrap()).expect("the picture");
            assert_eq!(decoded.size, (8, 6), "{name}");
            assert!(decoded.image.frame_count() > 1, "{name}");
            assert_eq!(decoded.image.delay(0).numer_denom_ms(), (200, 1), "{name}");
        }
    }

    #[test]
    fn an_avif_file_is_read_still_or_moving() {
        let read = |name: &str| {
            let path = format!(
                "{}/tests/fixtures/previews/{name}",
                env!("CARGO_MANIFEST_DIR")
            );
            decoded_picture(&std::fs::read(path).unwrap()).expect("the picture")
        };
        let still = read("still.avif");
        assert_eq!((still.size, still.image.frame_count()), ((12, 9), 1));
        assert!(still.transparent);
        let moving = read("moving.avif");
        assert_eq!((moving.size, moving.image.frame_count()), ((16, 12), 3));
        assert_eq!(moving.image.delay(1).numer_denom_ms(), (200, 1));
    }

    #[test]
    fn a_cursor_file_is_read_as_the_icon_file_it_is() {
        let mut bytes = Vec::new();
        let pixels = RgbaImage::from_pixel(16, 16, Rgba([10, 20, 30, 128]));
        pixels
            .write_with_encoder(IcoEncoder::new(&mut bytes))
            .unwrap();
        // A cursor: its kind, and where it points in place of planes and depth.
        bytes[2] = 2;
        bytes[10..14].copy_from_slice(&[3, 0, 5, 0]);
        assert!(image::load_from_memory(&bytes).is_err());
        let decoded = decoded_picture(&bytes).expect("the cursor");
        assert_eq!(decoded.size, (16, 16));
        assert!(decoded.transparent);
        assert_eq!(&decoded.image.as_bytes(0).unwrap()[..4], [30, 20, 10, 128]);
    }

    #[test]
    fn an_enlarged_picture_keeps_its_pixels_as_blocks() {
        let mut pixels = RgbaImage::from_pixel(2, 1, Rgba([1, 2, 3, 255]));
        pixels.put_pixel(1, 0, Rgba([9, 8, 7, 255]));
        let image = RenderImage::new(vec![Frame::new(pixels)]);
        let large = enlarged(&image, (4, 2)).expect("the larger one");
        assert_eq!(
            large.as_bytes(0).unwrap(),
            [
                [1, 2, 3, 255],
                [1, 2, 3, 255],
                [9, 8, 7, 255],
                [9, 8, 7, 255]
            ]
            .concat()
            .repeat(2)
        );
        assert!(enlarged(&image, (0, 2)).is_none());
        assert!(enlarged(&image, (100_000, 100_000)).is_none());
    }
}
