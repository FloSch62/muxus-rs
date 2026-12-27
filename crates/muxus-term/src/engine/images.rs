//! Images the engine holds, as the view paints them.
//!
//! rio-vt keeps where images are, not what they look like: it hands the pixels of Sixel and
//! iTerm2 images to its frontend once, and keeps those of kitty images only to hand them out
//! again. The pixels live here, once, and every placement of an image shares them. Where text
//! or an erase took a part of a Sixel or iTerm2 image the engine splits its placement, and each
//! piece is painted from a crop of the pixels.
//!
//! The store is bounded as xterm.js's image addon bounds its own (`ImageStorage._evictOldest`):
//! by the pixels held, the oldest image going first and the newest always staying. The engine's
//! own bound counts bytes and spares what is on screen, so it is switched off.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use rio_vt::ansi::graphics::{UpdateQueues, VirtualPlacement, resolve_source_rect};
use rio_vt::ansi::kitty_virtual::{
    IncompletePlacement, PlaceholderRun, compute_run_geometry, resolve_virtual_placement,
};
use rio_vt::crosswords::pos::Line;
use rio_vt::crosswords::{Crosswords, Mode};
use rio_vt::event::EventListener;
use rio_vt::time::Instant;

use super::IMAGE_PLACEHOLDER;

/// The engine's keys for Sixel and iTerm2 images start here, above every kitty image id.
const ATLAS_KEYS: u64 = 1 << 32;

/// An image on the buffer.
#[derive(Debug, Clone)]
pub(crate) struct ImageData {
    /// Tells the images apart, and the older from the newer: an image sent later has a higher
    /// one.
    pub id: u64,
    /// Absolute line of the image's top edge.
    pub line: i64,
    pub col: usize,
    /// How far into that cell the image starts, in cells.
    pub offset: (f32, f32),
    /// RGBA pixels.
    pub pixels: Arc<Vec<u8>>,
    pub width: usize,
    pub height: usize,
    /// The cells the image is stretched over; `None` paints it at the size of its pixels.
    pub cells: Option<(f32, f32)>,
    pub z_index: i32,
}

/// One image a program sent.
struct Picture {
    /// Counts up with every image: the lower, the older.
    age: u64,
    width: usize,
    height: usize,
    /// RGBA.
    pixels: Arc<Vec<u8>>,
}

impl Picture {
    /// `pixels` are RGBA or RGB.
    fn new(age: u64, width: usize, height: usize, pixels: Vec<u8>) -> Option<Self> {
        let count = width.checked_mul(height).filter(|count| *count > 0)?;
        let pixels = if pixels.len() >= count * 4 {
            pixels
        } else if pixels.len() >= count * 3 {
            let mut rgba = Vec::with_capacity(count * 4);
            for [red, green, blue] in pixels[..count * 3].as_chunks::<3>().0 {
                rgba.extend_from_slice(&[*red, *green, *blue, 255]);
            }
            rgba
        } else {
            return None;
        };
        Some(Self {
            age,
            width,
            height,
            pixels: Arc::new(pixels),
        })
    }
}

/// A part of an image: its age and the rectangle (x, y, width, height) in its pixels.
type CropKey = (u64, [usize; 4]);

#[derive(Default)]
pub(super) struct Store {
    /// Images received so far.
    count: u64,
    /// Sixel and iTerm2 images, by the engine's key.
    atlas: HashMap<u64, Picture>,
    /// kitty images by screen (the alternate one or not) and id, with the transmission they
    /// are from.
    kitty: HashMap<(bool, u32), (Instant, Picture)>,
    /// The parts of images the placements of the last [`Store::placements`] were painted from.
    crops: Mutex<HashMap<CropKey, Arc<Vec<u8>>>>,
}

/// The images of one call of [`Store::placements`].
struct Placed<'a> {
    images: Vec<ImageData>,
    crops: &'a mut HashMap<CropKey, Arc<Vec<u8>>>,
    used: HashSet<CropKey>,
    /// Placements so far of each image, by its age.
    counts: HashMap<u64, u64>,
}

impl Placed<'_> {
    /// The pixels of a rectangle of an image: the image's own when it is all of it.
    fn crop(&mut self, picture: &Picture, rect: [usize; 4]) -> Arc<Vec<u8>> {
        let [x, y, width, height] = rect;
        if (x, y, width, height) == (0, 0, picture.width, picture.height) {
            return picture.pixels.clone();
        }
        let key = (picture.age, rect);
        self.used.insert(key);
        self.crops
            .entry(key)
            .or_insert_with(|| {
                let mut pixels = Vec::with_capacity(width * height * 4);
                for row in y..y + height {
                    let start = (row * picture.width + x) * 4;
                    pixels.extend_from_slice(&picture.pixels[start..start + width * 4]);
                }
                Arc::new(pixels)
            })
            .clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn push(
        &mut self,
        picture: &Picture,
        rect: [usize; 4],
        line: i64,
        col: usize,
        offset: (f32, f32),
        cells: Option<(f32, f32)>,
        z_index: i32,
    ) {
        let count = self.counts.entry(picture.age).or_default();
        let id = picture.age << 16 | (*count & 0xFFFF);
        *count += 1;
        let pixels = self.crop(picture, rect);
        self.images.push(ImageData {
            id,
            line,
            col,
            offset,
            pixels,
            width: rect[2],
            height: rect[3],
            cells,
            z_index,
        });
    }
}

impl Store {
    fn picture(&mut self, width: usize, height: usize, pixels: Vec<u8>) -> Option<Picture> {
        self.count += 1;
        Picture::new(self.count, width, height, pixels)
    }

    /// What the engine hands its frontend: the pixels of new Sixel and iTerm2 images, and the
    /// keys of those that lost their last placement.
    pub fn update(&mut self, queues: UpdateQueues) {
        for data in queues.pending {
            let key = ATLAS_KEYS + data.id.0;
            if let Some(picture) = self.picture(data.width, data.height, data.pixels) {
                self.atlas.insert(key, picture);
            }
        }
        for key in queues.remove_queue {
            self.atlas.remove(&key);
        }
        // The pixels of kitty images are taken from the engine's store, see `sync`.
    }

    /// Take the pixels of the kitty images the engine stored since the last call, and forget
    /// the images it dropped.
    pub fn sync<L: EventListener>(&mut self, term: &mut Crosswords<L>) {
        let alternate = term.mode().contains(Mode::ALT_SCREEN);
        for screen in [alternate, !alternate] {
            let images = if screen == alternate {
                &mut term.graphics.kitty_images
            } else {
                &mut term.graphics.kitty_inactive_screen.kitty_images
            };
            let mut new = Vec::new();
            for (id, stored) in images.iter_mut() {
                if !stored.data.pixels.is_empty() {
                    // The engine needs the size of an image it placed, not its pixels.
                    let pixels = std::mem::take(&mut stored.data.pixels);
                    new.push((
                        *id,
                        stored.transmission_time,
                        stored.data.width,
                        stored.data.height,
                        pixels,
                    ));
                }
            }
            // In the order they were sent, so the older has the lower age.
            new.sort_by_key(|(_, time, ..)| *time);
            for (id, time, width, height, pixels) in new {
                match self.picture(width, height, pixels) {
                    Some(picture) => self.kitty.insert((screen, id), (time, picture)),
                    None => self.kitty.remove(&(screen, id)),
                };
            }
        }
        let graphics = &term.graphics;
        self.kitty.retain(|(screen, id), (time, _)| {
            let images = if *screen == alternate {
                &graphics.kitty_images
            } else {
                &graphics.kitty_inactive_screen.kitty_images
            };
            images
                .get(id)
                .is_some_and(|stored| stored.transmission_time == *time)
        });
    }

    /// Pixels the stored images hold.
    pub fn stored_pixels(&self) -> usize {
        let pictures = self
            .atlas
            .values()
            .chain(self.kitty.values().map(|(_, picture)| picture));
        pictures.map(|picture| picture.width * picture.height).sum()
    }

    /// Drop the oldest images until the rest hold at most `limit` pixels; the newest stays.
    /// Whether any went.
    pub fn evict<L: EventListener>(&mut self, term: &mut Crosswords<L>, limit: usize) -> bool {
        let mut stored = self.stored_pixels();
        if stored <= limit {
            return false;
        }
        enum Key {
            Atlas(u64),
            Kitty(bool, u32),
        }
        let atlas = self.atlas.iter().map(|(key, picture)| {
            (
                picture.age,
                picture.width * picture.height,
                Key::Atlas(*key),
            )
        });
        let kitty = self.kitty.iter().map(|((screen, id), (_, picture))| {
            (
                picture.age,
                picture.width * picture.height,
                Key::Kitty(*screen, *id),
            )
        });
        let mut pictures: Vec<(u64, usize, Key)> = atlas.chain(kitty).collect();
        pictures.sort_by_key(|(age, ..)| *age);
        pictures.pop();
        let alternate = term.mode().contains(Mode::ALT_SCREEN);
        let graphics = &mut term.graphics;
        for (_, pixels, key) in pictures {
            if stored <= limit {
                break;
            }
            stored -= pixels;
            match key {
                Key::Atlas(key) => {
                    self.atlas.remove(&key);
                    graphics.atlas_placements.retain(|p| p.image_key != key);
                    let other = &mut graphics.kitty_inactive_screen;
                    other.atlas_placements.retain(|p| p.image_key != key);
                }
                Key::Kitty(screen, id) => {
                    self.kitty.remove(&(screen, id));
                    if screen == alternate {
                        graphics.delete_kitty_images(|image, _| *image == id);
                    } else {
                        let other = &mut graphics.kitty_inactive_screen;
                        other.kitty_images.remove(&id);
                        other.kitty_image_numbers.retain(|_, image| *image != id);
                        other.kitty_placements.retain(|(image, _), _| *image != id);
                        other
                            .kitty_virtual_placements
                            .retain(|(image, _), _| *image != id);
                    }
                }
            }
        }
        graphics.recount_atlas_keys();
        graphics.recount_inactive_atlas_keys();
        graphics.kitty_graphics_dirty = true;
        true
    }

    /// The Sixel or iTerm2 image with the engine's number `id`, when it is painted at the
    /// size of its pixels: all of it, in its own pixels.
    pub fn natural<L: EventListener>(&self, term: &Crosswords<L>, id: u64) -> Option<Natural> {
        let key = ATLAS_KEYS + id;
        let picture = self.atlas.get(&key)?;
        let pieces = &term.graphics.atlas_placements;
        let piece = pieces.iter().rev().find(|piece| piece.image_key == key)?;
        let total = (piece.total_width, piece.total_height);
        let whole = (piece.src_x, piece.src_y) == (0, 0)
            && (piece.src_width, piece.src_height) == total
            && (total.0 as usize, total.1 as usize) == (picture.width, picture.height);
        whole.then_some(Natural {
            line: piece.abs_row,
            col: piece.col,
            width: total.0,
            height: total.1,
            columns: piece.columns,
            rows: piece.rows,
        })
    }

    /// The images on the active screen and its scrollback. `cell` is the size of a cell as
    /// it is drawn.
    pub fn placements<L: EventListener>(
        &self,
        term: &Crosswords<L>,
        cell: (f32, f32),
    ) -> Vec<ImageData> {
        let graphics = &term.graphics;
        if graphics.kitty_placements.is_empty()
            && graphics.atlas_placements.is_empty()
            && graphics.kitty_virtual_placements.is_empty()
        {
            return Vec::new();
        }
        let alternate = term.mode().contains(Mode::ALT_SCREEN);
        // The cell the engine counts with, in whole pixels.
        let engine_cell = (graphics.cell_width.max(1.0), graphics.cell_height.max(1.0));
        let mut crops = self.crops.lock().unwrap_or_else(PoisonError::into_inner);
        let mut placed = Placed {
            images: Vec::new(),
            crops: &mut crops,
            used: HashSet::new(),
            counts: HashMap::new(),
        };

        // kitty images placed at a cell.
        let mut direct: Vec<_> = graphics.kitty_placements.iter().collect();
        direct.sort_by_key(|(key, _)| **key);
        for ((image, _), placement) in direct {
            let Some((_, picture)) = self.kitty.get(&(alternate, *image)) else {
                continue;
            };
            let Some((x, y, width, height)) = resolve_source_rect(
                placement.source_x,
                placement.source_y,
                placement.source_width,
                placement.source_height,
                picture.width,
                picture.height,
            ) else {
                continue;
            };
            // A size in cells stretches the image over them, as the image addon does; without
            // one the image keeps the size of its pixels.
            let sized = placement.requested_columns > 0 || placement.requested_rows > 0;
            let cells = sized.then_some((placement.columns as f32, placement.rows as f32));
            let offset = (
                (placement.cell_x_offset as f32).min(cell.0 - 1.0) / cell.0,
                (placement.cell_y_offset as f32).min(cell.1 - 1.0) / cell.1,
            );
            placed.push(
                picture,
                [x, y, width, height],
                placement.dest_row,
                placement.dest_col,
                offset,
                cells,
                placement.z_index,
            );
        }

        // Sixel and iTerm2 images, and what is left of them.
        let mut pieces: Vec<_> = graphics.atlas_placements.iter().collect();
        pieces.sort_by_key(|p| (p.image_key, p.abs_row, p.col, p.src_y, p.src_x));
        for piece in pieces {
            let Some(picture) = self.atlas.get(&piece.image_key) else {
                continue;
            };
            let total = (piece.total_width as usize, piece.total_height as usize);
            if total.0 == 0 || total.1 == 0 || piece.src_width == 0 || piece.src_height == 0 {
                continue;
            }
            // The piece is given in the pixels the image was shown at; the image may hold
            // more or fewer.
            let scale = |value: u32, own: usize, shown: usize, up: bool| {
                let scaled = value as usize * own;
                if up {
                    scaled.div_ceil(shown).min(own)
                } else {
                    (scaled / shown).min(own)
                }
            };
            let x0 = scale(piece.src_x, picture.width, total.0, false);
            let y0 = scale(piece.src_y, picture.height, total.1, false);
            let x1 = scale(piece.src_x + piece.src_width, picture.width, total.0, true);
            let y1 = scale(
                piece.src_y + piece.src_height,
                picture.height,
                total.1,
                true,
            );
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let insert_cell = (
                f32::from(piece.insert_cell_w.max(1)),
                f32::from(piece.insert_cell_h.max(1)),
            );
            // A whole image in its own pixels, at the cell size it came at, is painted pixel
            // for pixel. A piece, or an image after the cells changed size, covers its cells.
            let whole = (x0, y0, x1, y1) == (0, 0, picture.width, picture.height)
                && total == (picture.width, picture.height)
                && insert_cell == engine_cell;
            let cells = (!whole).then_some((
                piece.src_width as f32 / insert_cell.0,
                piece.src_height as f32 / insert_cell.1,
            ));
            placed.push(
                picture,
                [x0, y0, x1 - x0, y1 - y0],
                piece.abs_row,
                piece.col,
                (0.0, 0.0),
                cells,
                0,
            );
        }

        // kitty images shown through placeholder characters.
        if !graphics.kitty_virtual_placements.is_empty() {
            for block in placeholder_blocks(term) {
                let run = &block.first;
                let Some((_, picture)) = self.kitty.get(&(alternate, run.image_id)) else {
                    continue;
                };
                let Some(placement) = resolve_virtual_placement(
                    &graphics.kitty_virtual_placements,
                    run.image_id,
                    run.placement_id,
                ) else {
                    continue;
                };
                if let Some(shown) = block.shown(placement, picture, cell) {
                    placed.push(
                        picture,
                        shown.rect,
                        block.line + shown.line,
                        block.col + shown.col,
                        shown.offset,
                        Some(shown.cells),
                        0,
                    );
                }
            }
        }

        let Placed { images, used, .. } = placed;
        crops.retain(|key, _| used.contains(key));
        images
    }
}

/// An image painted at the size of its pixels, as the engine placed it.
pub(super) struct Natural {
    /// Absolute line and column of its first cell.
    pub line: i64,
    pub col: usize,
    /// The pixels it covers, from the top-left corner of that cell.
    pub width: u32,
    pub height: u32,
    /// The cells the engine took it to cover.
    pub columns: usize,
    pub rows: usize,
}

/// The kitty image without a size in cells that the engine left the cursor at: on its last row,
/// `line`, in the column `col` after it (the last one when the image reaches it).
pub(super) fn natural_kitty<L: EventListener>(
    term: &Crosswords<L>,
    line: i64,
    col: usize,
    cell: (f32, f32),
) -> Option<Natural> {
    let last_column = term.columns() - 1;
    term.graphics
        .kitty_placements
        .values()
        .filter(|placement| {
            placement.requested_columns == 0
                && placement.requested_rows == 0
                && placement.rows > 0
                && placement.dest_row + i64::from(placement.rows) - 1 == line
                && (placement.dest_col + placement.columns as usize).min(last_column) == col
        })
        // The one a program sent last, should two end in the same cell.
        .max_by_key(|placement| (placement.transmit_time, placement.placement_id))
        .map(|placement| Natural {
            line: placement.dest_row,
            col: placement.dest_col,
            // `KittyGraphicsHandler`: the image starts `X`, `Y` pixels into its first cell.
            width: placement.pixel_width + placement.cell_x_offset.min((cell.0 - 1.0) as u32),
            height: placement.pixel_height + placement.cell_y_offset.min((cell.1 - 1.0) as u32),
            columns: placement.columns as usize,
            rows: placement.rows as usize,
        })
}

/// Rows of placeholder cells below each other that show one rectangle of an image.
struct Block {
    /// Absolute line of the first row, and its first column.
    line: i64,
    col: usize,
    /// The run of placeholders in the first row.
    first: PlaceholderRun,
    rows: u32,
}

/// What a block of placeholders shows.
struct Shown {
    /// Where it starts, from the block's first cell: whole cells and the part of one.
    line: i64,
    col: usize,
    offset: (f32, f32),
    /// The cells it covers.
    cells: (f32, f32),
    /// The rectangle of the image's pixels.
    rect: [usize; 4],
}

impl Block {
    /// The image is fitted into the cells of its placement, keeping its proportions; the block
    /// shows what of it lies in the block's cells.
    fn shown(
        &self,
        placement: &VirtualPlacement,
        picture: &Picture,
        cell: (f32, f32),
    ) -> Option<Shown> {
        let source = (placement.x, placement.y, placement.width, placement.height);
        let row = |index: u32| {
            let run = PlaceholderRun {
                row: self.first.row + index,
                ..self.first
            };
            compute_run_geometry(
                &run,
                placement.columns,
                placement.rows,
                picture.width as u32,
                picture.height as u32,
                source,
                cell.0,
                cell.1,
                0.0,
                0.0,
                index as usize,
                0,
            )
        };
        // Rows above and below the fitted image show nothing.
        let top = (0..self.rows).find_map(row)?;
        let bottom = (0..self.rows).rev().find_map(row)?;
        let (x, y) = (top.x, top.y);
        let (width, height) = (top.width, bottom.y + bottom.height - top.y);
        let (pixels_x, pixels_y) = (picture.width as f32, picture.height as f32);
        let x0 = (top.source_rect[0] * pixels_x).floor().max(0.0) as usize;
        let y0 = (top.source_rect[1] * pixels_y).floor().max(0.0) as usize;
        let x1 = ((top.source_rect[2] * pixels_x).ceil() as usize).min(picture.width);
        let y1 = ((bottom.source_rect[3] * pixels_y).ceil() as usize).min(picture.height);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let (col, line) = ((x / cell.0).floor(), (y / cell.1).floor());
        Some(Shown {
            line: line as i64,
            col: col as usize,
            offset: (x / cell.0 - col, y / cell.1 - line),
            cells: (width / cell.0, height / cell.1),
            rect: [x0, y0, x1 - x0, y1 - y0],
        })
    }
}

/// The placeholder cells of the buffer, as blocks.
fn placeholder_blocks<L: EventListener>(term: &Crosswords<L>) -> Vec<Block> {
    let grid = &term.grid;
    let history = term.history_size() as i32;
    let first_line = term.lines_evicted() as i64;
    let mut done = Vec::new();
    // The blocks the row above ended in.
    let mut open: Vec<Block> = Vec::new();
    for index in -history..term.screen_lines() as i32 {
        let row = grid.row(Line(index));
        let mut runs: Vec<(usize, IncompletePlacement)> = Vec::new();
        if row.kitty_virtual_placeholder() {
            let marks = row.marks();
            for (col, square) in row.iter().enumerate() {
                if square.c() != IMAGE_PLACEHOLDER {
                    continue;
                }
                let style = grid.style_of(square);
                let cell =
                    IncompletePlacement::from_cell(style.fg, style.underline_color, marks.get(col));
                match runs.last_mut() {
                    Some((start, run))
                        if *start + run.width as usize == col && run.can_append(&cell) =>
                    {
                        run.append();
                    }
                    _ => runs.push((col, cell)),
                }
            }
        }
        let line = first_line + i64::from(index + history);
        let mut next = Vec::with_capacity(runs.len());
        for (col, run) in runs {
            let run = run.complete();
            let above = open.iter().position(|block| {
                block.col == col
                    && block.first.image_id == run.image_id
                    && block.first.placement_id == run.placement_id
                    && block.first.col == run.col
                    && block.first.width == run.width
                    && block.first.row + block.rows == run.row
            });
            match above {
                Some(above) => {
                    let mut block = open.swap_remove(above);
                    block.rows += 1;
                    next.push(block);
                }
                None => next.push(Block {
                    line,
                    col,
                    first: run,
                    rows: 1,
                }),
            }
        }
        done.append(&mut open);
        open = next;
    }
    done.append(&mut open);
    done
}
