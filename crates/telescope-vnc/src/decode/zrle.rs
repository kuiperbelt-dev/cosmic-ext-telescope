//! ZRLE (RFC 6143 7.7.6): tiles of 64 by 64 with palettes and runs, inside one zlib stream that
//! lasts for the whole session. Pixels are three bytes: red, green, blue.

use std::io::{self, Read};

use flate2::Decompress;
use telescope_session::Rect;

use super::{Framebuffer, compressed_most, inflate, take, tiles};
use crate::wire::{Wire as _, broken};

fn color(data: &mut &[u8]) -> io::Result<[u8; 3]> {
    let pixel = take(data, 3)?;
    Ok([pixel[0], pixel[1], pixel[2]])
}

/// The length of a run: one, plus every byte up to and including the first that is not 255.
fn run(data: &mut &[u8], most: usize) -> io::Result<usize> {
    let mut length = 1;
    loop {
        let byte = take(data, 1)?[0];
        length += usize::from(byte);
        if length > most {
            return Err(broken("a run past the end of its tile"));
        }
        if byte != 255 {
            return Ok(length);
        }
    }
}

pub fn decode(
    stream: &mut Decompress,
    from: &mut impl Read,
    to: &mut Framebuffer,
    rect: Rect,
) -> io::Result<()> {
    // At worst every pixel is a run of one (four bytes), and every tile has a full palette.
    let pixels = rect.width as usize * rect.height as usize;
    let count = rect.width.div_ceil(64) as usize * rect.height.div_ceil(64) as usize;
    let most = pixels * 4 + count * (1 + 127 * 3);
    let length = from.u32()? as usize;
    let compressed = from.limited(length, compressed_most(most))?;
    let data = inflate(stream, &compressed, most)?;
    let mut data = data.as_slice();

    let mut out = Vec::with_capacity(64 * 64 * 3);
    for tile in tiles(rect, 64) {
        let size = (tile.width * tile.height) as usize;
        let kind = take(&mut data, 1)?[0];
        out.clear();
        match kind {
            0 => out.extend_from_slice(take(&mut data, size * 3)?),
            1 => {
                to.fill(tile, color(&mut data)?);
                continue;
            }
            2..=16 => {
                let palette = take(&mut data, usize::from(kind) * 3)?;
                let bits = match kind {
                    2 => 1,
                    3 | 4 => 2,
                    _ => 4,
                };
                for _ in 0..tile.height {
                    let row = take(&mut data, (tile.width as usize * bits).div_ceil(8))?;
                    for x in 0..tile.width as usize {
                        let shift = 8 - bits - (x * bits) % 8;
                        let index = (row[x * bits / 8] >> shift) & ((1 << bits) - 1);
                        let at = usize::from(index) * 3;
                        let pixel = palette.get(at..at + 3);
                        out.extend_from_slice(pixel.ok_or_else(|| broken("no such color"))?);
                    }
                }
            }
            128 => {
                while out.len() < size * 3 {
                    let pixel = color(&mut data)?;
                    for _ in 0..run(&mut data, size - out.len() / 3)? {
                        out.extend_from_slice(&pixel);
                    }
                }
            }
            130..=255 => {
                let palette = take(&mut data, usize::from(kind - 128) * 3)?;
                while out.len() < size * 3 {
                    let index = take(&mut data, 1)?[0];
                    let at = usize::from(index & 127) * 3;
                    let pixel = palette.get(at..at + 3);
                    let pixel = pixel.ok_or_else(|| broken("no such color"))?;
                    let times = if index & 128 == 0 {
                        1
                    } else {
                        run(&mut data, size - out.len() / 3)?
                    };
                    for _ in 0..times {
                        out.extend_from_slice(pixel);
                    }
                }
            }
            _ => return Err(broken("a kind of tile that does not exist")),
        }
        to.put(tile, &out, 3);
    }
    Ok(())
}
