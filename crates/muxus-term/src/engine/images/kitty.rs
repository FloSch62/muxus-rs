//! kitty's graphics protocol as the image addon speaks it (`kitty/KittyGraphicsHandler.ts` and
//! `kitty/KittyImageStorage.ts`): pictures are sent (`a=t`), shown (`a=p`), both at once
//! (`a=T`), asked about (`a=q`) and deleted (`a=d`, by all or by id only). A picture that is
//! shown goes into the same store as a Sixel one, cut into tiles; kitty's own placements,
//! animations, Unicode placeholders and the other ways to delete are not there.
//!
//! What a program can tell apart is kept as the addon has it, corners included: an id the
//! program gave and one the terminal counted are the same numbers, showing a picture again
//! leaves the earlier one on the screen with nothing that deletes it, and sending a picture
//! under an id that is shown takes the shown one away.

use std::collections::HashMap;
use std::io::Read;

use rio_vt::crosswords::Mode as TermMode;

use super::base64::Decoder;
use super::{Add, Bitmap, Pictures, Protocol, decode_image, js_number, scaled};
use crate::engine::hooks::Hooks;

/// The most characters before the `;` of a command.
const CONTROL_MOST: usize = 512;
/// The most pictures kept as sent.
const STORED_MOST: usize = 256;

/// A number as JavaScript's `parseInt` reads it: the digits at the start, and NaN without any,
/// which is still a value the key was given.
fn parse_int(text: &str) -> f64 {
    let text = text.trim_start();
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let end = digits
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(digits.len());
    if end == 0 {
        return f64::NAN;
    }
    let value: f64 = digits[..end].parse().unwrap_or(f64::NAN);
    if negative { -value } else { value }
}

/// A number as the key of a map: JavaScript's maps take NaN for one key and both zeros for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key(u64);

impl Key {
    pub fn of(number: f64) -> Self {
        Self(if number.is_nan() {
            f64::NAN.to_bits()
        } else if number == 0.0 {
            0
        } else {
            number.to_bits()
        })
    }

    pub fn number(self) -> f64 {
        f64::from_bits(self.0)
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
struct Command {
    action: Option<String>,
    compression: Option<String>,
    transmission: Option<String>,
    delete: Option<String>,
    format: Option<f64>,
    id: Option<f64>,
    number: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
    x: Option<f64>,
    y: Option<f64>,
    source_width: Option<f64>,
    source_height: Option<f64>,
    x_offset: Option<f64>,
    y_offset: Option<f64>,
    columns: Option<f64>,
    rows: Option<f64>,
    more: Option<f64>,
    quiet: Option<f64>,
    cursor: Option<f64>,
    z: Option<f64>,
    placement: Option<f64>,
}

impl Command {
    fn parse(control: &str) -> Self {
        let mut command = Self::default();
        for part in control.split(',') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            let text = || Some(value.to_owned());
            let number = || Some(parse_int(value));
            match key {
                "a" => command.action = text(),
                "o" => command.compression = text(),
                "t" => command.transmission = text(),
                "d" => command.delete = text(),
                "f" => command.format = number(),
                "i" => command.id = number(),
                "I" => command.number = number(),
                "s" => command.width = number(),
                "v" => command.height = number(),
                "x" => command.x = number(),
                "y" => command.y = number(),
                "w" => command.source_width = number(),
                "h" => command.source_height = number(),
                "X" => command.x_offset = number(),
                "Y" => command.y_offset = number(),
                "c" => command.columns = number(),
                "r" => command.rows = number(),
                "m" => command.more = number(),
                "q" => command.quiet = number(),
                "C" => command.cursor = number(),
                "z" => command.z = number(),
                "p" => command.placement = number(),
                _ => {}
            }
        }
        command
    }

    fn action(&self) -> &str {
        self.action.as_deref().unwrap_or("t")
    }

    fn quiet(&self) -> f64 {
        self.quiet.unwrap_or(0.0)
    }

    fn direct(&self) -> bool {
        self.transmission.as_deref().unwrap_or("d") == "d"
    }
}

/// A picture as it was sent.
pub(super) struct Stored {
    pub data: Vec<u8>,
    pub width: f64,
    pub height: f64,
    pub format: f64,
    pub compression: String,
}

/// A picture that comes in several commands (`m=1`).
struct Pending {
    command: Command,
    decoder: Decoder,
    encoded: usize,
    error: bool,
}

/// The decoder the command that is read feeds.
#[derive(Default)]
enum Active {
    #[default]
    None,
    Own(Decoder),
    /// The one of a picture that comes in several commands.
    Pending(Key),
}

pub(super) struct Kitty {
    /// The next id the terminal gives a picture sent without one.
    next_id: f64,
    /// The pictures as sent, in the order they came.
    images: Vec<(Key, Stored)>,
    /// The picture in the store that shows each of them, and the other way round.
    pub(super) shown: HashMap<Key, u64>,
    pub(super) kitty_of: HashMap<u64, Key>,
    pending: HashMap<Key, Pending>,
    last_pending: Option<Key>,
    /// The most encoded bytes of one picture.
    most: usize,
    // The command that is read.
    aborted: bool,
    decode_error: bool,
    in_control: bool,
    control: String,
    control_length: usize,
    command: Option<Command>,
    encoded: usize,
    active: Active,
}

impl Kitty {
    /// `size_limit` is the addon's `kittySizeLimit`, in bytes of a picture.
    pub fn new(size_limit: usize) -> Self {
        Self {
            next_id: 1.0,
            images: Vec::new(),
            shown: HashMap::new(),
            kitty_of: HashMap::new(),
            pending: HashMap::new(),
            last_pending: None,
            most: (size_limit * 4).div_ceil(3),
            aborted: false,
            decode_error: false,
            in_control: true,
            control: String::new(),
            control_length: 0,
            command: None,
            encoded: 0,
            active: Active::None,
        }
    }

    /// The addon's reset, on RIS and DECSTR.
    pub fn reset(&mut self) {
        self.pending.clear();
        self.last_pending = None;
        self.active = Active::None;
        self.next_id = 1.0;
        self.images.clear();
        self.shown.clear();
        self.kitty_of.clear();
    }

    /// The pictures as sent, by id: format, size as sent, bytes, whether packed, and the
    /// picture in the store that shows it.
    pub fn stored(&self) -> Vec<(f64, &Stored, Option<u64>)> {
        let mut stored: Vec<_> = self
            .images
            .iter()
            .map(|(key, image)| (key.number(), image, self.shown.get(key).copied()))
            .collect();
        stored.sort_by(|a, b| a.0.total_cmp(&b.0));
        stored
    }

    /// For a picture of the store, the id it shows and whether it is still the one that
    /// shows it. `noted` is the id it was put on the screen for, which counts where a later
    /// showing of that id has taken its place.
    pub fn shown_as(&self, storage: u64, noted: Option<f64>) -> Option<(f64, bool)> {
        let id = self
            .kitty_of
            .get(&storage)
            .map(|key| key.number())
            .or(noted)?;
        Some((id, self.shown.get(&Key::of(id)) == Some(&storage)))
    }

    fn image(&self, key: Key) -> Option<&Stored> {
        self.images
            .iter()
            .find(|(id, _)| *id == key)
            .map(|(_, image)| image)
    }

    fn forget(&mut self, key: Key) {
        self.images.retain(|(id, _)| *id != key);
    }

    /// A picture of the store is gone: so is what was sent for it.
    pub fn dropped(&mut self, storage: u64) {
        if let Some(key) = self.kitty_of.remove(&storage) {
            self.shown.remove(&key);
            self.forget(key);
        }
    }

    fn remove_pending(&mut self, key: Key) {
        self.pending.remove(&key);
        if self.last_pending == Some(key) {
            self.last_pending = None;
        }
        if matches!(self.active, Active::Pending(active) if active == key) {
            self.active = Active::None;
        }
    }

    fn pending_key(&self) -> Key {
        self.command
            .as_ref()
            .and_then(|command| command.id)
            .map(Key::of)
            .or(self.last_pending)
            .unwrap_or(Key::of(0.0))
    }

    fn start(&mut self) {
        self.aborted = false;
        self.decode_error = false;
        self.in_control = true;
        self.control.clear();
        self.control_length = 0;
        self.command = None;
        self.encoded = 0;
        self.active = Active::None;
    }

    /// The payload, base64 in pieces.
    fn stream(&mut self, data: &[u8]) {
        // What a command that deletes carries is not looked at.
        let deletes = self
            .command
            .as_ref()
            .is_some_and(|command| command.action() == "d");
        if self.aborted || deletes || data.is_empty() {
            return;
        }
        let key = self.pending_key();
        let before = self.pending.get(&key).map_or(0, |pending| pending.encoded);
        self.encoded += data.len();
        if before + self.encoded > self.most {
            self.active = Active::None;
            if self.pending.contains_key(&key) {
                self.remove_pending(key);
            }
            self.aborted = true;
            return;
        }
        if self.decode_error {
            return;
        }
        if matches!(self.active, Active::None) {
            self.active = if self.pending.contains_key(&key) {
                Active::Pending(key)
            } else {
                Active::Own(Decoder::new(self.most))
            };
        }
        let put = match &mut self.active {
            Active::Own(decoder) => decoder.put(data),
            Active::Pending(key) => match self.pending.get_mut(key) {
                Some(pending) => pending.decoder.put(data),
                None => Ok(()),
            },
            Active::None => Ok(()),
        };
        if put.is_err() {
            self.active = Active::None;
            self.decode_error = true;
            if self.pending.contains_key(&key) {
                self.remove_pending(key);
            }
        }
    }
}

/// What a command answers.
struct Reply {
    id: f64,
    message: &'static str,
    quiet: f64,
    placement: Option<f64>,
}

const OK: &str = "OK";
const BOTH_IDS: &str = "EINVAL:cannot specify both i and I keys";
const UNSUPPORTED_ACTION: &str = "EINVAL:unsupported action";
const INVALID_BASE64: &str = "EINVAL:invalid base64 data";
const UNSUPPORTED_MEDIUM: &str = "EINVAL:unsupported transmission medium";
const NO_SIZE: &str = "EINVAL:width and height required for raw pixel data";
const TOO_FEW_PIXELS: &str = "EINVAL:insufficient pixel data";
const NOT_FOUND: &str = "ENOENT:image not found";
const NOT_RENDERED: &str = "EINVAL:image rendering failed";

impl Pictures {
    /// `KittyImageStorage.storeImage`.
    fn kitty_store(&mut self, id: Option<f64>, image: Stored) {
        let key = match id {
            Some(id) => Key::of(id),
            None => {
                self.kitty.next_id += 1.0;
                Key::of(self.kitty.next_id - 1.0)
            }
        };
        if let Some(&old) = self.kitty.shown.get(&key) {
            self.delete_image(old);
            self.kitty.shown.remove(&key);
            self.kitty.kitty_of.remove(&old);
        }
        let kitty = &mut self.kitty;
        if kitty.image(key).is_none() && kitty.images.len() >= STORED_MOST {
            // The ones that are not shown go, oldest first, down to half.
            let mut index = 0;
            while index < kitty.images.len() && kitty.images.len() > STORED_MOST / 2 {
                if kitty.shown.contains_key(&kitty.images[index].0) {
                    index += 1;
                } else {
                    kitty.images.remove(index);
                }
            }
        }
        match kitty.images.iter_mut().find(|(id, _)| *id == key) {
            Some(slot) => slot.1 = image,
            None => kitty.images.push((key, image)),
        }
    }

    /// `KittyImageStorage.deleteById`.
    fn kitty_delete(&mut self, key: Key, free: bool) {
        if free {
            self.kitty.forget(key);
        }
        if let Some(storage) = self.kitty.shown.remove(&key) {
            self.kitty.kitty_of.remove(&storage);
            self.delete_image(storage);
        }
    }

    /// `KittyImageStorage.deleteAll`. A picture that was shown again left its earlier showing
    /// behind, which this does not reach.
    fn kitty_delete_all(&mut self, free: bool) {
        if free {
            self.kitty.images.clear();
        }
        self.kitty.kitty_of.clear();
        let shown: Vec<u64> = self
            .kitty
            .shown
            .drain()
            .map(|(_, storage)| storage)
            .collect();
        for storage in shown {
            self.delete_image(storage);
        }
    }
}

/// The pixels of a picture as sent.
fn bitmap_of(image: &Stored) -> Option<Bitmap> {
    let unpacked;
    let mut bytes = image.data.as_slice();
    if image.compression == "z" {
        unpacked = inflate(bytes)?;
        bytes = &unpacked;
    }
    if image.format == 100.0 {
        return decode_image(bytes);
    }
    let (width, height) = (image.width, image.height);
    if !(width >= 1.0 && height >= 1.0) || width.fract() != 0.0 || height.fract() != 0.0 {
        return None;
    }
    let channels = if image.format == 32.0 { 4 } else { 3 };
    let pixels = width * height;
    if (bytes.len() as f64) < pixels * channels as f64 {
        return None;
    }
    let (width, height) = (width as u32, height as u32);
    let pixels = pixels as usize;
    let rgba = if channels == 4 {
        bytes[..pixels * 4].to_vec()
    } else {
        let mut rgba = Vec::with_capacity(pixels * 4);
        for pixel in bytes[..pixels * 3].as_chunks::<3>().0 {
            rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 0xff]);
        }
        rgba
    };
    Some(Bitmap {
        width,
        height,
        pixels: rgba,
    })
}

/// zlib, or else bare deflate.
fn inflate(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    if flate2::read::ZlibDecoder::new(bytes)
        .read_to_end(&mut out)
        .is_ok()
    {
        return Some(out);
    }
    out.clear();
    flate2::read::DeflateDecoder::new(bytes)
        .read_to_end(&mut out)
        .ok()
        .map(|_| out)
}

impl Hooks<'_> {
    /// A command starts: what follows `ESC _ G`.
    pub(super) fn kitty_start(&mut self) {
        self.pictures.kitty.start();
    }

    /// A piece of the command, with nothing in it the parser of xterm.js leaves out.
    pub(super) fn kitty_put(&mut self, data: &[u8]) {
        let kitty = &mut self.pictures.kitty;
        if kitty.aborted {
            return;
        }
        if !kitty.in_control {
            return kitty.stream(data);
        }
        let end = data.iter().position(|byte| *byte == b';');
        let control = &data[..end.unwrap_or(data.len())];
        // The addon counts characters, and the pieces come in bytes.
        let text = String::from_utf8_lossy(control);
        let length = text.chars().count();
        if kitty.control_length + length > CONTROL_MOST {
            kitty.aborted = true;
            return;
        }
        kitty.control.push_str(&text);
        kitty.control_length += length;
        let Some(end) = end else {
            return;
        };
        kitty.in_control = false;
        let command = Command::parse(&kitty.control);
        kitty.command = Some(command.clone());
        if let (Some(id), Some(_)) = (command.id, command.number) {
            kitty.aborted = true;
            return self.kitty_reply(Reply {
                id,
                message: BOTH_IDS,
                quiet: command.quiet(),
                placement: None,
            });
        }
        kitty.stream(&data[end + 1..]);
    }

    /// The command is over.
    pub(super) fn kitty_end(&mut self, success: bool) {
        let kitty = &mut self.pictures.kitty;
        if kitty.aborted || !success {
            // What a picture in several commands had gathered is gone with it.
            if let Active::Pending(key) = std::mem::take(&mut kitty.active)
                && let Some(pending) = kitty.pending.get_mut(&key)
            {
                pending.decoder = Decoder::new(kitty.most);
            }
            return;
        }
        if kitty.in_control {
            let command = Command::parse(&kitty.control);
            return self.kitty_bare(command);
        }
        let Some(command) = kitty.command.clone() else {
            return;
        };
        if command.action() == "d" {
            return self.kitty_deletes(&command);
        }
        let key = kitty.pending_key();
        let active = std::mem::take(&mut kitty.active);
        if command.more == Some(1.0) {
            match active {
                Active::None => return,
                Active::Pending(_) => {
                    if let Some(pending) = kitty.pending.get_mut(&key) {
                        pending.encoded += kitty.encoded;
                        pending.error |= kitty.decode_error;
                    }
                }
                Active::Own(decoder) => {
                    kitty.pending.insert(
                        key,
                        Pending {
                            command,
                            decoder,
                            encoded: kitty.encoded,
                            error: kitty.decode_error,
                        },
                    );
                }
            }
            kitty.last_pending = Some(key);
            return;
        }
        let mut error = kitty.decode_error;
        let mut last = command;
        let mut decoder = match active {
            Active::Own(decoder) => Some(decoder),
            _ => None,
        };
        if let Some(pending) = kitty.pending.remove(&key) {
            kitty.last_pending = None;
            last = pending.command;
            decoder = Some(pending.decoder);
            error |= pending.error;
        }
        let mut bytes = Vec::new();
        if let Some(decoder) = decoder {
            match decoder.end() {
                Ok(decoded) => bytes = decoded,
                Err(_) => error = true,
            }
        }
        self.kitty_command(&last, bytes, error);
    }

    fn kitty_reply(&mut self, reply: Reply) {
        let ok = reply.message == OK;
        if (ok && reply.quiet >= 1.0) || (!ok && reply.quiet >= 2.0) {
            return;
        }
        let placement = match reply.placement {
            Some(placement) if placement != 0.0 && !placement.is_nan() => {
                format!(",p={}", js_number(placement))
            }
            _ => String::new(),
        };
        let text = format!(
            "\x1b_Gi={}{placement};{}\x1b\\",
            js_number(reply.id),
            reply.message
        );
        self.listener
            .outbox()
            .replies
            .extend_from_slice(text.as_bytes());
    }

    fn kitty_says(&mut self, command: &Command, id: f64, message: &'static str) {
        self.kitty_reply(Reply {
            id,
            message,
            quiet: command.quiet(),
            placement: None,
        });
    }

    /// A command without a payload.
    fn kitty_bare(&mut self, command: Command) {
        if let (Some(id), Some(_)) = (command.id, command.number) {
            return self.kitty_says(&command, id, BOTH_IDS);
        }
        match command.action() {
            "d" => self.kitty_deletes(&command),
            "q" => self.kitty_says(&command, command.id.unwrap_or(0.0), OK),
            "p" => self.kitty_places(&command),
            _ => {
                if let Some(id) = command.id {
                    self.kitty_says(&command, id, UNSUPPORTED_ACTION);
                }
            }
        }
    }

    /// A command with its payload.
    fn kitty_command(&mut self, command: &Command, bytes: Vec<u8>, error: bool) {
        match command.action() {
            "t" => {
                let any = !bytes.is_empty();
                self.kitty_transmits(command, bytes, error);
                if command.direct()
                    && let Some(id) = command.id
                {
                    if error {
                        self.kitty_says(command, id, INVALID_BASE64);
                    } else if any {
                        self.kitty_says(command, id, OK);
                    }
                }
            }
            "T" => {
                if error {
                    if let Some(id) = command.id {
                        self.kitty_says(command, id, INVALID_BASE64);
                    }
                    return;
                }
                self.kitty_transmits(command, bytes, error);
                // Without an id it is the picture the terminal last counted one for.
                let id = command.id.unwrap_or(self.pictures.kitty.next_id - 1.0);
                if self.pictures.kitty.image(Key::of(id)).is_some() {
                    let shown = self.kitty_shows(Key::of(id), command);
                    if command.id.is_some() {
                        self.kitty_says(command, id, if shown { OK } else { NOT_RENDERED });
                    }
                }
            }
            "q" => {
                let id = command.id.unwrap_or(0.0);
                let message = if !command.direct() {
                    UNSUPPORTED_MEDIUM
                } else if error {
                    INVALID_BASE64
                } else if bytes.is_empty() || command.format.unwrap_or(32.0) == 100.0 {
                    OK
                } else {
                    let width = command.width.unwrap_or(0.0);
                    let height = command.height.unwrap_or(0.0);
                    let channels = if command.format.unwrap_or(32.0) == 32.0 {
                        4.0
                    } else {
                        3.0
                    };
                    if width == 0.0 || height == 0.0 || width.is_nan() || height.is_nan() {
                        NO_SIZE
                    } else if (bytes.len() as f64) < width * height * channels {
                        TOO_FEW_PIXELS
                    } else {
                        OK
                    }
                };
                self.kitty_says(command, id, message);
            }
            "p" => self.kitty_places(command),
            _ => {
                if let Some(id) = command.id {
                    self.kitty_says(command, id, UNSUPPORTED_ACTION);
                }
            }
        }
    }

    fn kitty_transmits(&mut self, command: &Command, bytes: Vec<u8>, error: bool) {
        if !command.direct() {
            if let Some(id) = command.id {
                self.kitty_says(command, id, UNSUPPORTED_MEDIUM);
            }
            return;
        }
        if error || bytes.is_empty() {
            return;
        }
        self.pictures.kitty_store(
            command.id,
            Stored {
                data: bytes,
                width: command.width.unwrap_or(0.0),
                height: command.height.unwrap_or(0.0),
                format: command.format.unwrap_or(32.0),
                compression: command.compression.clone().unwrap_or_default(),
            },
        );
    }

    fn kitty_places(&mut self, command: &Command) {
        let Some(id) = command.id else {
            return;
        };
        let message = if self.pictures.kitty.image(Key::of(id)).is_none() {
            NOT_FOUND
        } else if self.kitty_shows(Key::of(id), command) {
            OK
        } else {
            NOT_RENDERED
        };
        self.kitty_reply(Reply {
            id,
            message,
            quiet: command.quiet(),
            placement: command.placement,
        });
    }

    fn kitty_deletes(&mut self, command: &Command) {
        match command.delete.as_deref().unwrap_or("a") {
            selector @ ("a" | "A") => {
                let kitty = &mut self.pictures.kitty;
                kitty.pending.clear();
                kitty.last_pending = None;
                self.pictures.kitty_delete_all(selector == "A");
            }
            selector @ ("i" | "I") => {
                if let Some(id) = command.id {
                    self.pictures.kitty.remove_pending(Key::of(id));
                    self.pictures.kitty_delete(Key::of(id), selector == "I");
                }
            }
            _ => {}
        }
    }

    /// Show a picture that was sent, at the cursor (`_decodeAndDisplay`). False when it
    /// cannot be drawn.
    fn kitty_shows(&mut self, key: Key, command: &Command) -> bool {
        let Some(mut bitmap) = self.pictures.kitty.image(key).and_then(bitmap_of) else {
            return false;
        };
        // A number that is none makes sizes that are none.
        let given = [
            command.x,
            command.y,
            command.source_width,
            command.source_height,
            command.columns,
            command.rows,
            command.x_offset,
            command.y_offset,
        ];
        if given.iter().flatten().any(|number| number.is_nan()) {
            return false;
        }
        let (width, height) = (f64::from(bitmap.width), f64::from(bitmap.height));
        let crop_x = command.x.unwrap_or(0.0).max(0.0);
        let crop_y = command.y.unwrap_or(0.0).max(0.0);
        let or_rest = |given: Option<f64>, rest: f64| match given {
            Some(given) if given != 0.0 => given,
            _ => rest,
        };
        let crop_width = or_rest(command.source_width, width - crop_x)
            .min((width - crop_x).max(0.0))
            .max(0.0);
        let crop_height = or_rest(command.source_height, height - crop_y)
            .min((height - crop_y).max(0.0))
            .max(0.0);
        if crop_width == 0.0 || crop_height == 0.0 {
            return false;
        }
        if (crop_x, crop_y, crop_width, crop_height) != (0.0, 0.0, width, height) {
            bitmap = bitmap.cropped(
                crop_x as u32,
                crop_y as u32,
                crop_width as u32,
                crop_height as u32,
            );
        }
        let (cell_width, cell_height) = self.pictures.cell;
        let (width, height) = (f64::from(bitmap.width), f64::from(bitmap.height));
        let (mut columns, mut rows) = match (command.columns, command.rows) {
            (Some(columns), Some(rows)) => (columns, rows),
            (Some(columns), None) => (
                columns,
                ((height / width) * (columns * cell_width) / cell_height)
                    .ceil()
                    .max(1.0),
            ),
            (None, Some(rows)) => (
                ((width / height) * (rows * cell_height) / cell_width)
                    .ceil()
                    .max(1.0),
                rows,
            ),
            (None, None) => ((width / cell_width).ceil(), (height / cell_height).ceil()),
        };
        let sized = command.columns.is_some() || command.rows.is_some();
        let (mut wide, mut high) = (width, height);
        if sized {
            wide = (columns * cell_width).round();
            high = (rows * cell_height).round();
        }
        let limit = self.pictures.options.pixel_limit as f64;
        if wide * high > limit {
            return false;
        }
        let cursor = &self.term.grid.cursor;
        let saved_x = cursor.pos.col.0 + usize::from(cursor.should_wrap);
        let saved_y = cursor.pos.row.0;
        let saved_base = self.scrollback_length();
        if (wide, high) != (width, height) {
            if wide < 1.0 || high < 1.0 {
                return false;
            }
            bitmap = scaled(&bitmap, wide as u32, high as u32);
        }
        let x_offset = command
            .x_offset
            .unwrap_or(0.0)
            .max(0.0)
            .min(cell_width - 1.0);
        let y_offset = command
            .y_offset
            .unwrap_or(0.0)
            .max(0.0)
            .min(cell_height - 1.0);
        if x_offset != 0.0 || y_offset != 0.0 {
            // A canvas takes whole pixels, and so does where the picture goes on it here;
            // the browser blends a picture set down between pixels.
            let canvas_width = match command.columns {
                Some(_) => (columns * cell_width).round(),
                None => (f64::from(bitmap.width) + x_offset).floor(),
            };
            let canvas_height = match command.rows {
                Some(_) => (rows * cell_height).round(),
                None => (f64::from(bitmap.height) + y_offset).floor(),
            };
            if canvas_width < 1.0 || canvas_height < 1.0 {
                return false;
            }
            bitmap = bitmap.padded(
                x_offset as u32,
                y_offset as u32,
                canvas_width as u32,
                canvas_height as u32,
            );
            if f64::from(bitmap.width) * f64::from(bitmap.height) > limit {
                return false;
            }
            if command.columns.is_none() {
                columns = (f64::from(bitmap.width) / cell_width).ceil();
            }
            if command.rows.is_none() {
                rows = (f64::from(bitmap.height) / cell_height).ceil();
            }
        }
        let z = command.z.unwrap_or(0.0);
        // `KittyImageStorage.addImage`: an earlier showing of it is on its own from here.
        if let Some(old) = self.pictures.kitty.shown.get(&key) {
            self.pictures.kitty.kitty_of.remove(old);
        }
        let storage = self.add_picture(
            bitmap,
            Add {
                scrolling: true,
                bottom: z < 0.0,
                z,
                columns: Some(columns as i64),
                rows: Some(rows as i64),
                protocol: Protocol::Kitty,
                kitty: Some(key.number()),
            },
        );
        self.pictures.kitty.shown.insert(key, storage);
        self.pictures.kitty.kitty_of.insert(storage, key);
        let term_columns = self.term.columns();
        if command.cursor == Some(1.0) {
            // Back where it was, up by what scrolled into the scrollback.
            let scrolled = self.scrollback_length() as i32 - saved_base as i32;
            self.term.grid.cursor.pos.row.0 = (saved_y - scrolled).max(0);
            self.set_x(saved_x);
        } else {
            let after = (saved_x as i64 + columns as i64).clamp(0, term_columns as i64);
            self.set_x(after as usize);
        }
        true
    }

    /// The lines of scrollback there are, xterm.js's `ybase`.
    fn scrollback_length(&self) -> usize {
        let limit = if self.term.mode().contains(TermMode::ALT_SCREEN) {
            0
        } else {
            self.marks.scrollback
        };
        self.term.history_size().min(limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_read_as_parse_int_reads_them() {
        assert_eq!(parse_int("12"), 12.0);
        assert_eq!(parse_int("12abc"), 12.0);
        assert_eq!(parse_int("-5"), -5.0);
        assert_eq!(parse_int("+5"), 5.0);
        assert_eq!(parse_int(" 7"), 7.0);
        assert_eq!(parse_int("1e3"), 1.0);
        assert!(parse_int("").is_nan());
        assert!(parse_int("x1").is_nan());
        assert!(parse_int("-").is_nan());
    }

    #[test]
    fn a_command_is_keys_and_values_and_the_last_of_a_key_counts() {
        let command = Command::parse("a=T,i=3,i=4,zz=1,q,f=100,o=z,d=I,C=1,z=-2");
        assert_eq!(command.action(), "T");
        assert_eq!(command.id, Some(4.0));
        assert_eq!(command.format, Some(100.0));
        assert_eq!(command.compression.as_deref(), Some("z"));
        assert_eq!(command.delete.as_deref(), Some("I"));
        assert_eq!(command.cursor, Some(1.0));
        assert_eq!(command.z, Some(-2.0));
        assert_eq!(command.quiet(), 0.0);
        assert_eq!(Command::parse("").action(), "t");
    }

    #[test]
    fn keys_tell_no_zero_from_the_other_and_know_one_nan() {
        assert_eq!(Key::of(0.0), Key::of(-0.0));
        assert_eq!(Key::of(f64::NAN), Key::of(-f64::NAN));
        assert_ne!(Key::of(1.0), Key::of(2.0));
    }

    #[test]
    fn raw_pixels_need_their_size_and_enough_bytes() {
        let stored = |data: Vec<u8>, width: f64, height: f64, format: f64| Stored {
            data,
            width,
            height,
            format,
            compression: String::new(),
        };
        let rgba = bitmap_of(&stored(vec![7; 16], 2.0, 2.0, 32.0)).unwrap();
        assert_eq!((rgba.width, rgba.height, rgba.pixels.len()), (2, 2, 16));
        let rgb = bitmap_of(&stored(vec![7; 12], 2.0, 2.0, 24.0)).unwrap();
        assert_eq!(rgb.pixels, [7, 7, 7, 255].repeat(4));
        assert!(bitmap_of(&stored(vec![7; 15], 2.0, 2.0, 32.0)).is_none());
        assert!(bitmap_of(&stored(vec![7; 16], 0.0, 2.0, 32.0)).is_none());
        // More than enough is cut.
        let long = bitmap_of(&stored(vec![7; 40], 2.0, 2.0, 32.0)).unwrap();
        assert_eq!(long.pixels.len(), 16);
    }

    #[test]
    fn packed_pixels_are_unpacked_with_or_without_the_zlib_header() {
        use std::io::Write;
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        zlib.write_all(&[9; 16]).unwrap();
        assert_eq!(inflate(&zlib.finish().unwrap()).unwrap(), [9; 16]);
        let mut bare = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        bare.write_all(&[9; 16]).unwrap();
        assert_eq!(inflate(&bare.finish().unwrap()).unwrap(), [9; 16]);
        assert!(inflate(b"not packed").is_none());
    }
}
