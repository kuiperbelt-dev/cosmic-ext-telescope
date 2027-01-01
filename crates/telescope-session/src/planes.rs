//! A picture that comes as video planes (luma and two chroma) rather than as pixels of red, green
//! and blue: the window converts them on the graphics card. BT.709, full range.

use std::sync::Arc;

use crate::{Picture, Rect, Screen};

/// How a picture's samples are laid out in its planes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Y, U (Cb) and V (Cr) planes of one byte per sample.
    Planar,
    /// A Y plane and an interleaved U/V plane (NV12, NV24).
    SemiPlanar,
    /// One plane of V, U, Y, X bytes per pixel.
    Vuyx,
}

/// One plane: rows of `stride` bytes, of which the first `width` texels are the picture. The last
/// row may be only that long.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: u32,
    /// Size in texels.
    pub width: u32,
    pub height: u32,
}

/// Decoded planes, kept where the decoder put them.
pub trait Planes: Send + Sync {
    fn layout(&self) -> Layout;
    /// Plane 0 holds the luma. `None` past the last.
    fn plane(&self, i: usize) -> Option<Plane<'_>>;
}

/// A part of the picture: the whole width, from row `y` down.
#[derive(Clone)]
pub struct Tile {
    pub y: u32,
    pub planes: Arc<dyn Planes>,
}

impl Tile {
    pub fn height(&self) -> u32 {
        self.planes.plane(0).map_or(0, |p| p.height)
    }

    /// The red, green and blue at `x` of its row `row`.
    fn rgb(&self, x: u32, row: u32) -> Option<[u8; 3]> {
        let luma = self.planes.plane(0)?;
        if x >= luma.width || row >= luma.height {
            return None;
        }
        let at = |plane: Plane<'_>, x: u32, y: u32, texel: u32, byte: u32| {
            let at = y as usize * plane.stride as usize + (x * texel + byte) as usize;
            plane.data.get(at).copied()
        };
        // Chroma may be half the size of the luma, each way.
        let chroma = |plane: Plane<'_>, texel, byte| {
            let cx = x * plane.width / luma.width;
            let cy = row * plane.height / luma.height;
            at(plane, cx, cy, texel, byte)
        };
        let (y, u, v) = match self.planes.layout() {
            Layout::Planar => (
                at(luma, x, row, 1, 0)?,
                chroma(self.planes.plane(1)?, 1, 0)?,
                chroma(self.planes.plane(2)?, 1, 0)?,
            ),
            Layout::SemiPlanar => (
                at(luma, x, row, 1, 0)?,
                chroma(self.planes.plane(1)?, 2, 0)?,
                chroma(self.planes.plane(1)?, 2, 1)?,
            ),
            Layout::Vuyx => (
                at(luma, x, row, 4, 2)?,
                at(luma, x, row, 4, 1)?,
                at(luma, x, row, 4, 0)?,
            ),
        };
        Some(rgb_of(y, u, v))
    }
}

/// Neutral chroma is 128.
pub fn rgb_of(y: u8, u: u8, v: u8) -> [u8; 3] {
    let y = f32::from(y);
    let (cb, cr) = (f32::from(u) - 128.0, f32::from(v) - 128.0);
    [
        y + 1.5748 * cr,
        y - 0.187324 * cb - 0.468124 * cr,
        y + 1.8556 * cb,
    ]
    .map(|c| c.round().clamp(0.0, 255.0) as u8)
}

impl Picture {
    /// Whether there is anything to show.
    pub fn has_pixels(&self) -> bool {
        let bytes = (self.width as usize).saturating_mul(self.height as usize) * 4;
        self.width > 0 && self.height > 0 && (!self.tiles.is_empty() || self.rgbx.len() >= bytes)
    }

    /// The red, green and blue of one pixel; black where there is nothing.
    pub fn rgb(&self, x: u32, y: u32) -> [u8; 3] {
        let found = if self.tiles.is_empty() {
            let at = (y as usize * self.width as usize + x as usize) * 4;
            let three = self.rgbx.get(at..at + 3).filter(|_| x < self.width);
            three.and_then(|c| c.try_into().ok())
        } else {
            let tile = self.tiles.iter().flatten().rfind(|t| t.y <= y);
            tile.and_then(|t| t.rgb(x, y - t.y))
        };
        found.unwrap_or_default()
    }

    /// The picture as it is now, to work on away from the lock. Planes are shared, not copied.
    pub fn snapshot(&self) -> Picture {
        Picture {
            width: self.width,
            height: self.height,
            rgbx: self.rgbx.clone(),
            changed: Vec::new(),
            tiles: self.tiles.clone(),
        }
    }
}

impl Screen {
    /// Puts decoded tiles, by their number from the top, into a picture of `width` by `height`.
    /// Returns whether the window has to be told, as [`Screen::update`] does.
    pub fn put_tiles(
        &self,
        width: u32,
        height: u32,
        tiles: impl IntoIterator<Item = (usize, Tile)>,
    ) -> bool {
        let mut picture = self.lock();
        let waiting = !picture.changed.is_empty();
        if (picture.width, picture.height) != (width, height) || !picture.rgbx.is_empty() {
            (picture.width, picture.height) = (width, height);
            picture.rgbx = Vec::new();
            picture.tiles.clear();
            picture.changed.clear();
        }
        for (number, tile) in tiles {
            if number >= crate::MOST_TILES || tile.y >= height {
                continue;
            }
            if picture.tiles.len() <= number {
                picture.tiles.resize(number + 1, None);
            }
            let rect = Rect {
                x: 0,
                y: tile.y,
                width,
                height: tile.height().min(height - tile.y),
            };
            picture.tiles[number] = Some(tile);
            if !picture.changed.contains(&rect) {
                picture.changed.push(rect);
            }
        }
        picture.tighten();
        !waiting && !picture.changed.is_empty()
    }
}
