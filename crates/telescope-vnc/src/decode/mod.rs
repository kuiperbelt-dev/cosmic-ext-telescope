//! Turns the rectangles of a framebuffer update into the picture. Every size and length the server
//! names is checked before anything is read or taken for it.

mod hextile;
mod tight;
mod zrle;

use std::io::{self, Read};

use flate2::{Decompress, FlushDecompress, Status};
use telescope_session::Rect;

use crate::wire::{Wire as _, broken};

pub const RAW: i32 = 0;
pub const COPY_RECT: i32 = 1;
pub const HEXTILE: i32 = 5;
pub const TIGHT: i32 = 7;
pub const ZRLE: i32 = 16;

pub fn name(encoding: i32) -> &'static str {
    match encoding {
        TIGHT => "Tight",
        ZRLE => "ZRLE",
        HEXTILE => "Hextile",
        _ => "Raw",
    }
}

/// The session's own picture: red, green, blue and one byte without meaning.
#[derive(Default)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Framebuffer {
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width;
        self.height = height;
        self.data.clear();
        self.data.resize(width as usize * height as usize * 4, 0);
    }

    pub fn holds(&self, rect: Rect) -> bool {
        rect.x + rect.width <= self.width && rect.y + rect.height <= self.height
    }

    fn row(&mut self, rect: Rect, y: u32) -> &mut [u8] {
        let at = ((rect.y + y) as usize * self.width as usize + rect.x as usize) * 4;
        &mut self.data[at..at + rect.width as usize * 4]
    }

    /// `rect` must lie inside, as for every method that draws.
    fn fill(&mut self, rect: Rect, color: [u8; 3]) {
        for y in 0..rect.height {
            for pixel in self.row(rect, y).chunks_exact_mut(4) {
                pixel[..3].copy_from_slice(&color);
            }
        }
    }

    /// `pixels` is the rectangle's, row by row, at `each` bytes of which the first three count.
    fn put(&mut self, rect: Rect, pixels: &[u8], each: usize) {
        let row = rect.width as usize * each;
        for (y, from) in (0..rect.height).zip(pixels.chunks_exact(row.max(1))) {
            let to = self.row(rect, y).chunks_exact_mut(4);
            for (to, from) in to.zip(from.chunks_exact(each)) {
                to[..3].copy_from_slice(&from[..3]);
            }
        }
    }

    fn copy(&mut self, from_x: u32, from_y: u32, to: Rect) {
        let width = self.width as usize;
        let row = to.width as usize * 4;
        // Rows are taken in the order that never reads one already written.
        for i in 0..to.height {
            let y = if from_y < to.y { to.height - 1 - i } else { i };
            let from = ((from_y + y) as usize * width + from_x as usize) * 4;
            let at = ((to.y + y) as usize * width + to.x as usize) * 4;
            self.data.copy_within(from..from + row, at);
        }
    }
}

/// Inflates a piece of one of the server's zlib streams, to no more than `most` bytes.
pub fn inflate(stream: &mut Decompress, input: &[u8], most: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let start = stream.total_in();
    loop {
        if out.len() == out.capacity() {
            // One byte more than allowed shows that there is too much.
            out.reserve_exact((most + 1 - out.len()).min(out.len().max(64 * 1024)));
        }
        let used = usize::try_from(stream.total_in() - start).unwrap_or(usize::MAX);
        let (before_in, before_out) = (stream.total_in(), out.len());
        let status = stream
            .decompress_vec(
                &input[used.min(input.len())..],
                &mut out,
                FlushDecompress::Sync,
            )
            .map_err(|_| broken("bad compressed data"))?;
        if out.len() > most {
            return Err(broken("more data than the rectangle holds"));
        }
        let done = stream.total_in() - start == input.len() as u64 && out.len() < out.capacity();
        if done || status == Status::StreamEnd {
            return Ok(out);
        }
        if stream.total_in() == before_in && out.len() == before_out && out.len() < out.capacity() {
            return Err(broken("compressed data that leads nowhere"));
        }
    }
}

/// The longest that `size` bytes can get when compressed.
pub fn compressed_most(size: usize) -> usize {
    size + size / 1000 + 1024
}

fn take<'a>(data: &mut &'a [u8], n: usize) -> io::Result<&'a [u8]> {
    let (head, tail) = data
        .split_at_checked(n)
        .ok_or_else(|| broken("data ends early"))?;
    *data = tail;
    Ok(head)
}

/// What the compressed encodings carry over from one rectangle to the next.
pub struct Decoder {
    zrle: Decompress,
    tight: [Decompress; 4],
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            zrle: Decompress::new(true),
            tight: std::array::from_fn(|_| Decompress::new(true)),
        }
    }
}

impl Decoder {
    /// Reads one rectangle of pixels into the picture.
    pub fn rectangle(
        &mut self,
        from: &mut impl Read,
        to: &mut Framebuffer,
        rect: Rect,
        encoding: i32,
    ) -> io::Result<()> {
        if !to.holds(rect) {
            return Err(broken("a rectangle outside the picture"));
        }
        match encoding {
            RAW => {
                let mut row = vec![0; rect.width as usize * 4];
                for y in 0..rect.height {
                    from.read_exact(&mut row)?;
                    let line = Rect {
                        y: rect.y + y,
                        height: 1,
                        ..rect
                    };
                    to.put(line, &row, 4);
                }
            }
            COPY_RECT => {
                let (x, y) = (u32::from(from.u16()?), u32::from(from.u16()?));
                if !to.holds(Rect { x, y, ..rect }) {
                    return Err(broken("a copy from outside the picture"));
                }
                to.copy(x, y, rect);
            }
            HEXTILE => hextile::decode(from, to, rect)?,
            TIGHT => tight::decode(&mut self.tight, from, to, rect)?,
            ZRLE => zrle::decode(&mut self.zrle, from, to, rect)?,
            _ => return Err(broken("an encoding that was not asked for")),
        }
        Ok(())
    }
}

/// The tiles of a rectangle, left to right and top to bottom.
fn tiles(rect: Rect, size: u32) -> impl Iterator<Item = Rect> {
    (0..rect.height.div_ceil(size)).flat_map(move |row| {
        (0..rect.width.div_ceil(size)).map(move |column| Rect {
            x: rect.x + column * size,
            y: rect.y + row * size,
            width: size.min(rect.width - column * size),
            height: size.min(rect.height - row * size),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What TigerVNC sent for the same 256 by 232 piece of one screen, asked for in one encoding
    /// each (`fixtures`, everything it sent after the request).
    fn decoded(mut sent: &[u8]) -> Framebuffer {
        let mut picture = Framebuffer::default();
        picture.resize(288, 264);
        let mut decoder = Decoder::default();
        let _: [u8; 2] = sent.array().unwrap();
        for _ in 0..sent.u16().unwrap() {
            let mut number = || u32::from(sent.u16().unwrap());
            let rect = Rect {
                x: number(),
                y: number(),
                width: number(),
                height: number(),
            };
            let encoding = sent.i32().unwrap();
            decoder
                .rectangle(&mut sent, &mut picture, rect, encoding)
                .unwrap();
        }
        assert!(sent.is_empty(), "{} bytes left over", sent.len());
        picture
    }

    #[test]
    fn every_encoding_gives_the_picture_the_server_has() {
        let raw = inflate(
            &mut Decompress::new(true),
            include_bytes!("fixtures/raw.bin.zz"),
            1 << 20,
        )
        .unwrap();
        let screen = decoded(&raw).data;
        // The screen holds colored squares, text and a gradient.
        let colors: std::collections::HashSet<&[u8]> = screen.chunks_exact(4).collect();
        assert!(colors.len() > 60, "{}", colors.len());

        let exact: [(&str, &[u8]); 3] = [
            ("ZRLE", include_bytes!("fixtures/zrle.bin")),
            ("Hextile", include_bytes!("fixtures/hextile.bin")),
            ("Tight", include_bytes!("fixtures/tight.bin")),
        ];
        for (name, sent) in exact {
            assert!(decoded(sent).data == screen, "{name} differs");
        }
        // JPEG is not exact.
        let jpeg = decoded(include_bytes!("fixtures/jpeg.bin")).data;
        let off: u64 = jpeg
            .iter()
            .zip(&screen)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        assert!(off < screen.len() as u64 * 3, "Tight with JPEG differs");
    }

    #[test]
    fn a_server_that_lies_about_sizes_is_refused() {
        let mut picture = Framebuffer::default();
        picture.resize(64, 64);
        let whole = Rect {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        };
        let mut refused = |sent: &[u8], rect, encoding| {
            let mut sent = sent;
            Decoder::default()
                .rectangle(&mut sent, &mut picture, rect, encoding)
                .is_err()
        };
        // Outside the picture, and a copy from outside it.
        assert!(refused(&[0; 16], Rect { x: 1, ..whole }, RAW));
        assert!(refused(&[0, 1, 0, 0], whole, COPY_RECT));
        // Four gigabytes of compressed data announced.
        assert!(refused(&[0xFF; 8], whole, ZRLE));
        // A few bytes that inflate to far more than the rectangle holds.
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut zlib, &vec![0; 1 << 20]).unwrap();
        let bomb = zlib.finish().unwrap();
        let mut sent = u32::try_from(bomb.len()).unwrap().to_be_bytes().to_vec();
        sent.extend(bomb);
        assert!(refused(&sent, whole, ZRLE));
        // A Hextile box that leaves its tile.
        assert!(refused(
            &[14, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0xF0, 0x10],
            whole,
            HEXTILE
        ));
    }
}
