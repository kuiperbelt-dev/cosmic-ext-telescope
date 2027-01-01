//! Hextile (RFC 6143 7.7.4): tiles of 16 by 16, plain or as colored boxes on a background.

use std::io::{self, Read};

use telescope_session::Rect;

use super::{Framebuffer, tiles};
use crate::wire::{Wire as _, broken};

const RAW: u8 = 1;
const BACKGROUND: u8 = 2;
const FOREGROUND: u8 = 4;
const BOXES: u8 = 8;
const COLORED: u8 = 16;

fn color(from: &mut impl Read) -> io::Result<[u8; 3]> {
    let [r, g, b, _] = from.array()?;
    Ok([r, g, b])
}

pub fn decode(from: &mut impl Read, to: &mut Framebuffer, rect: Rect) -> io::Result<()> {
    // Both carry over from one tile to the next.
    let (mut background, mut foreground) = ([0; 3], [0; 3]);
    let mut raw = [0; 16 * 16 * 4];
    for tile in tiles(rect, 16) {
        let kind = from.u8()?;
        if kind & RAW != 0 {
            let pixels = &mut raw[..(tile.width * tile.height * 4) as usize];
            from.read_exact(pixels)?;
            to.put(tile, pixels, 4);
            continue;
        }
        if kind & BACKGROUND != 0 {
            background = color(from)?;
        }
        if kind & FOREGROUND != 0 {
            foreground = color(from)?;
        }
        to.fill(tile, background);
        if kind & BOXES == 0 {
            continue;
        }
        for _ in 0..from.u8()? {
            let fill = if kind & COLORED != 0 {
                color(from)?
            } else {
                foreground
            };
            let [at, size] = from.array()?;
            let (x, y) = (u32::from(at >> 4), u32::from(at & 15));
            let (width, height) = (u32::from(size >> 4) + 1, u32::from(size & 15) + 1);
            if x + width > tile.width || y + height > tile.height {
                return Err(broken("a box outside its tile"));
            }
            let inside = Rect {
                x: tile.x + x,
                y: tile.y + y,
                width,
                height,
            };
            to.fill(inside, fill);
        }
    }
    Ok(())
}
