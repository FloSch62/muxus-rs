//! Where the pieces of a picture go, as xterm.js's image addon draws them
//! (`ImageStorage.render`, `ImageRenderer.draw`): a cell names a picture and one tile of it,
//! the neighbours in a row are drawn together, and the arithmetic is the addon's, in CSS
//! pixels, with cells that need not be whole ones.

use muxus_term::terminal::{Picture, PictureTile};

/// Neighbouring cells of one row that show one picture, tile after tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileRun {
    pub col: usize,
    /// The picture, which the terminal may hold no more.
    pub picture: u64,
    /// The tile in the first of the cells.
    pub tile: u32,
    pub count: usize,
}

/// The runs of a row, from its tiles by column. A cell whose picture kitty's protocol deleted
/// shows nothing and ends a run.
pub(crate) fn tile_runs(tiles: &[PictureTile]) -> Vec<TileRun> {
    let mut runs: Vec<TileRun> = Vec::new();
    for tile in tiles {
        let Some(picture) = tile.picture else {
            continue;
        };
        if let Some(run) = runs.last_mut()
            && run.picture == picture
            && run.col + run.count == tile.col
            && run.tile as usize + run.count == tile.tile as usize
        {
            run.count += 1;
        } else {
            runs.push(TileRun {
                col: tile.col,
                picture,
                tile: tile.tile,
                count: 1,
            });
        }
    }
    runs
}

/// The size a picture is drawn in (`ImageRenderer._rescaleImage`): its own while the cell is
/// the one it came at, and stretched with the cell after that, to whole pixels.
pub(crate) fn drawn_size(picture: &Picture, cell: (f64, f64)) -> (f64, f64) {
    let (width, height) = (f64::from(picture.width), f64::from(picture.height));
    let (came_width, came_height) = picture.cell;
    if cell == picture.cell || came_width <= 0.0 || came_height <= 0.0 {
        return (width, height);
    }
    (
        (width * cell.0 / came_width).ceil(),
        (height * cell.1 / came_height).ceil(),
    )
}

/// Where a run is drawn, in CSS pixels from the corner of the viewport's first cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RunBox {
    /// Where the top left corner of the whole picture (or pattern) comes to lie.
    pub origin: (f64, f64),
    /// The part of the canvas the run covers: its corner and its size.
    pub corner: (f64, f64),
    pub size: (f64, f64),
}

/// A run of a picture drawn at `drawn` pixels that is `columns` cells wide, in the row `row`
/// of the viewport (`ImageRenderer.draw`). The picture's pixels go one to one onto CSS pixels;
/// where a cell is not whole pixels the offsets are rounded down and the sizes up, each run for
/// itself, so that no stripe opens between two rows. `None` for a run past the picture's edge.
pub(crate) fn run_box(
    cell: (f64, f64),
    drawn: (f64, f64),
    columns: usize,
    run: &TileRun,
    row: usize,
) -> Option<RunBox> {
    let (width, height) = cell;
    let columns = columns.max(1);
    let source_x = (run.tile as usize % columns) as f64 * width;
    let source_y = (run.tile as usize / columns) as f64 * height;
    let (x, y) = (run.col as f64 * width, row as f64 * height);
    // The source never reaches outside the picture.
    let wide = run.count as f64 * width;
    let final_width = if wide + source_x > drawn.0 {
        drawn.0 - source_x
    } else {
        wide
    };
    let final_height = if source_y + height > drawn.1 {
        drawn.1 - source_y
    } else {
        height
    };
    if final_width <= 0.0 || final_height <= 0.0 {
        return None;
    }
    let corner = (x.floor(), y.floor());
    Some(RunBox {
        origin: (corner.0 - source_x.floor(), corner.1 - source_y.floor()),
        corner,
        size: (final_width.ceil(), final_height.ceil()),
    })
}

/// The pattern the addon shows where a picture was that it holds no more
/// (`ImageRenderer._createPlaceHolder`): black, every other pixel white, each row shifted
/// against the one above. RGBA.
pub(crate) fn placeholder_pixels(width: u32, height: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for y in 0..height {
        for x in 0..width {
            let shade = if (x + y) % 2 == 0 { u8::MAX } else { 0 };
            pixels.extend_from_slice(&[shade, shade, shade, u8::MAX]);
        }
    }
    pixels
}

/// The size of the pattern for a canvas `canvas_width` CSS pixels wide: as wide in whole
/// blocks of 32 pixels, and a pixel higher than a cell (at least 24).
pub(crate) fn placeholder_size(canvas_width: f64, cell_height: f64) -> (u32, u32) {
    let width = (canvas_width.max(1.0).ceil() as u32).div_ceil(32) * 32;
    (width, (cell_height.ceil() as u32 + 1).max(24))
}

/// Where the pattern is drawn for a run (`ImageRenderer.drawPlaceholder`): it lies on the
/// canvas from its left edge, and starts a pixel in on rows that begin on an even pixel, so
/// that it goes on from row to row.
pub(crate) fn placeholder_box(cell: (f64, f64), run: &TileRun, row: usize) -> RunBox {
    let (width, height) = cell;
    let (x, y) = (run.col as f64 * width, row as f64 * height);
    let skipped = if y % 2.0 != 0.0 { 0.0 } else { 1.0 };
    RunBox {
        origin: (0.0, y - skipped),
        corner: (x, y),
        size: (run.count as f64 * width, height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tile(col: usize, picture: Option<u64>, tile: u32) -> PictureTile {
        PictureTile { col, picture, tile }
    }

    fn run(col: usize, picture: u64, tile: u32, count: usize) -> TileRun {
        TileRun {
            col,
            picture,
            tile,
            count,
        }
    }

    /// `ImageStorage.render` joins a cell to the one before it when it shows the next tile
    /// of the same picture.
    #[test]
    fn neighbours_with_tiles_in_sequence_are_one_run() {
        let tiles = [
            tile(2, Some(1), 4),
            tile(3, Some(1), 5),
            tile(4, Some(1), 6),
            // Text was written over column 5.
            tile(6, Some(1), 8),
            // Another picture, the same picture out of sequence, and a deleted one.
            tile(7, Some(2), 9),
            tile(8, Some(2), 0),
            tile(9, None, 1),
            tile(10, Some(2), 2),
        ];
        assert_eq!(
            tile_runs(&tiles),
            [
                run(2, 1, 4, 3),
                run(6, 1, 8, 1),
                run(7, 2, 9, 1),
                run(8, 2, 0, 1),
                run(10, 2, 2, 1),
            ]
        );
        assert_eq!(tile_runs(&[]), []);
    }

    /// With whole cells a run lies on its cells and the picture's pixels on the display's.
    #[test]
    fn a_run_lies_on_its_cells() {
        // 20 by 40 pixels at a cell of 8 by 18: 3 columns, 3 rows; the second row from column 5
        // in row 7 of the viewport.
        let rows = run_box((8.0, 18.0), (20.0, 40.0), 3, &run(5, 1, 3, 3), 7).unwrap();
        assert_eq!(
            rows,
            RunBox {
                origin: (40.0, 108.0),
                corner: (40.0, 126.0),
                // The picture ends inside the third column.
                size: (20.0, 18.0),
            }
        );
        // The last row has the 4 pixels that are left, and a run that was cut starts inside.
        let last = run_box((8.0, 18.0), (20.0, 40.0), 3, &run(6, 1, 7, 2), 8).unwrap();
        assert_eq!(
            last,
            RunBox {
                origin: (40.0, 108.0),
                corner: (48.0, 144.0),
                size: (12.0, 4.0),
            }
        );
        assert_eq!(
            run_box((8.0, 18.0), (20.0, 40.0), 3, &run(0, 1, 9, 1), 0),
            None
        );
    }

    /// At 125 % a cell is 18.4 CSS pixels high. The addon rounds every run for itself, the
    /// offsets down and the sizes up: the rows of a picture lie up to a pixel apart from where
    /// the row before would put them, and overlap rather than leave a stripe.
    #[test]
    fn runs_are_rounded_each_for_itself_where_a_cell_is_not_whole_pixels() {
        let cell = (8.0, 23.0 / 1.25);
        // 16 by 40 pixels: 2 columns, 3 rows, from row 1 of the viewport.
        let boxes: Vec<RunBox> = (0..3)
            .map(|row| {
                run_box(
                    cell,
                    (16.0, 40.0),
                    2,
                    &run(0, 1, row * 2, 2),
                    1 + row as usize,
                )
            })
            .map(Option::unwrap)
            .collect();
        assert_eq!(
            boxes,
            [
                RunBox {
                    origin: (0.0, 18.0),
                    corner: (0.0, 18.0),
                    size: (16.0, 19.0),
                },
                // From pixel 18 of the picture (18.4) at pixel 36 of the canvas (36.8).
                RunBox {
                    origin: (0.0, 18.0),
                    corner: (0.0, 36.0),
                    size: (16.0, 19.0),
                },
                // From pixel 36 (36.8) at pixel 55 (55.2): a pixel further down than the rows
                // before, with the 3.2 pixels that are left.
                RunBox {
                    origin: (0.0, 19.0),
                    corner: (0.0, 55.0),
                    size: (16.0, 4.0),
                },
            ]
        );
    }

    /// A picture came at one cell size and is drawn at another: it is stretched with the
    /// cell, and its tiles are those of the new cell.
    #[test]
    fn a_picture_is_stretched_with_the_cell() {
        let picture = Picture {
            id: 1,
            pixels: Default::default(),
            width: 20,
            height: 40,
            columns: 3,
            rows: 3,
            cell: (8.0, 18.0),
            tiles: 9,
            line: 0,
            alternate: false,
            bottom: false,
            z: 0.0,
            protocol: muxus_term::terminal::PictureProtocol::Sixel,
            kitty: None,
        };
        assert_eq!(drawn_size(&picture, (8.0, 18.0)), (20.0, 40.0));
        // 20 * 9 / 8 = 22.5 and 40 * 20 / 18 = 44.4: rounded up.
        let drawn = drawn_size(&picture, (9.0, 20.0));
        assert_eq!(drawn, (23.0, 45.0));
        let last = run_box((9.0, 20.0), drawn, 3, &run(0, 1, 6, 3), 2).unwrap();
        assert_eq!(
            last,
            RunBox {
                origin: (0.0, 0.0),
                corner: (0.0, 40.0),
                size: (23.0, 5.0),
            }
        );
    }

    #[test]
    fn the_pattern_goes_on_from_row_to_row() {
        // Black with every other pixel white, the rows shifted.
        let pixels = placeholder_pixels(4, 2);
        let shades: Vec<u8> = pixels.chunks(4).map(|pixel| pixel[0]).collect();
        assert_eq!(shades, [255, 0, 255, 0, 0, 255, 0, 255]);
        assert!(pixels.chunks(4).all(|pixel| pixel[3] == 255));
        assert_eq!(placeholder_size(640.0, 18.0), (640, 24));
        assert_eq!(placeholder_size(641.0, 30.4), (672, 32));
        // Rows of 18 pixels begin on even pixels, and the pattern starts a pixel in.
        let even = placeholder_box((8.0, 18.0), &run(3, 9, 0, 2), 2);
        assert_eq!(
            even,
            RunBox {
                origin: (0.0, 35.0),
                corner: (24.0, 36.0),
                size: (16.0, 18.0),
            }
        );
        // Rows of 19 begin on an odd pixel every other time.
        assert_eq!(
            placeholder_box((8.0, 19.0), &run(0, 9, 0, 1), 1).origin,
            (0.0, 19.0)
        );
        assert_eq!(
            placeholder_box((8.0, 19.0), &run(0, 9, 0, 1), 2).origin,
            (0.0, 37.0)
        );
    }
}
