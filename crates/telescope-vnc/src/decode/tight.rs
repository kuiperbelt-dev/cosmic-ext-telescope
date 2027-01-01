//! Tight, as the community protocol document describes it: a rectangle of one color, a JPEG
//! picture, or pixels (plain, by palette or as differences) in one of four zlib streams. Pixels are
//! three bytes: red, green, blue.

use std::io::{self, Read};

use flate2::Decompress;
use telescope_session::Rect;
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use super::{Framebuffer, compressed_most, inflate};
use crate::wire::{Wire as _, broken};

/// The widest rectangle the encoding allows.
const WIDEST: u32 = 2048;
/// Shorter data than this is not compressed.
const PLAIN: usize = 12;

/// A length in one to three bytes, seven bits each.
fn length(from: &mut impl Read) -> io::Result<usize> {
    let mut length = 0;
    for shift in [0, 7, 14] {
        let byte = from.u8()?;
        let bits = if shift == 14 { byte } else { byte & 127 };
        length |= usize::from(bits) << shift;
        if byte & 128 == 0 {
            break;
        }
    }
    Ok(length)
}

/// `size` bytes, compressed in one of the streams unless there are only a few.
fn data(stream: &mut Decompress, from: &mut impl Read, size: usize) -> io::Result<Vec<u8>> {
    if size < PLAIN {
        return from.limited(size, PLAIN);
    }
    let length = length(from)?;
    let compressed = from.limited(length, compressed_most(size))?;
    let data = inflate(stream, &compressed, size)?;
    if data.len() == size {
        Ok(data)
    } else {
        Err(broken("less data than the rectangle holds"))
    }
}

pub fn decode(
    streams: &mut [Decompress; 4],
    from: &mut impl Read,
    to: &mut Framebuffer,
    rect: Rect,
) -> io::Result<()> {
    let control = from.u8()?;
    for (i, stream) in streams.iter_mut().enumerate() {
        if control & (1 << i) != 0 {
            stream.reset(true);
        }
    }
    if rect.width > WIDEST {
        return Err(broken("a rectangle too wide for its encoding"));
    }
    match control >> 4 {
        8 => to.fill(rect, from.array()?),
        9 => jpeg(from, to, rect)?,
        kind @ 0..8 => {
            let stream = &mut streams[usize::from(kind & 3)];
            let filter = if kind & 4 != 0 { from.u8()? } else { 0 };
            let (width, height) = (rect.width as usize, rect.height as usize);
            match filter {
                0 => {
                    let pixels = data(stream, from, width * height * 3)?;
                    to.put(rect, &pixels, 3);
                }
                1 => palette(stream, from, to, rect)?,
                2 => {
                    let mut pixels = data(stream, from, width * height * 3)?;
                    gradient(&mut pixels, width);
                    to.put(rect, &pixels, 3);
                }
                _ => return Err(broken("an unknown filter")),
            }
        }
        _ => return Err(broken("an unknown way of packing")),
    }
    Ok(())
}

fn palette(
    stream: &mut Decompress,
    from: &mut impl Read,
    to: &mut Framebuffer,
    rect: Rect,
) -> io::Result<()> {
    let colors = usize::from(from.u8()?) + 1;
    let palette = from.limited(colors * 3, 256 * 3)?;
    let (width, height) = (rect.width as usize, rect.height as usize);
    let row = if colors == 2 {
        width.div_ceil(8)
    } else {
        width
    };
    let indexes = data(stream, from, row * height)?;
    let mut pixels = Vec::with_capacity(width * height * 3);
    for line in indexes.chunks_exact(row.max(1)) {
        for x in 0..width {
            let index = if colors == 2 {
                (line[x / 8] >> (7 - x % 8)) & 1
            } else {
                line[x]
            };
            let at = usize::from(index) * 3;
            let pixel = palette
                .get(at..at + 3)
                .ok_or_else(|| broken("no such color"))?;
            pixels.extend_from_slice(pixel);
        }
    }
    to.put(rect, &pixels, 3);
    Ok(())
}

/// Each value is sent as its difference from what its neighbors lead to expect.
fn gradient(pixels: &mut [u8], width: usize) {
    let row = width * 3;
    for at in 0..pixels.len() {
        let left = if at % row >= 3 {
            i16::from(pixels[at - 3])
        } else {
            0
        };
        let above = if at >= row {
            i16::from(pixels[at - row])
        } else {
            0
        };
        let corner = if at % row >= 3 && at >= row {
            i16::from(pixels[at - row - 3])
        } else {
            0
        };
        let expected = (left + above - corner).clamp(0, 255) as u8;
        pixels[at] = pixels[at].wrapping_add(expected);
    }
}

fn jpeg(from: &mut impl Read, to: &mut Framebuffer, rect: Rect) -> io::Result<()> {
    let size = rect.width as usize * rect.height as usize * 3;
    let length = length(from)?;
    let file = from.limited(length, size * 2 + 64 * 1024)?;
    // The picture's own header cannot ask for more than the rectangle.
    let options = DecoderOptions::default()
        .set_max_width(rect.width as usize)
        .set_max_height(rect.height as usize)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    let pixels = decoder.decode().map_err(|_| broken("a bad JPEG picture"))?;
    if pixels.len() != size {
        return Err(broken("a JPEG picture of the wrong size"));
    }
    to.put(rect, &pixels, 3);
    Ok(())
}
