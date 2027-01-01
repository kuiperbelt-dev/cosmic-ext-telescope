//! What the server says once signed in (RFC 6143 7.6, and the community document for the rest),
//! turned into the picture and events.

use std::io::{self, Read as _};
use std::sync::atomic::Ordering;

use telescope_session::{Copied, End, Event, Pointer, Rect};

use crate::connect::{Connected, checked_size};
use crate::decode::{self, Decoder, Framebuffer};
use crate::link::{Reader, lock};
use crate::wire::{Wire as _, broken};
use crate::{Screens, Shared, clipboard};

pub const DESKTOP_SIZE: i32 = -223;
pub const LAST_RECT: i32 = -224;
pub const CURSOR_POSITION: i32 = -232;
pub const CURSOR: i32 = -239;
pub const QEMU_KEY: i32 = -258;
pub const LED_STATE: i32 = -261;
pub const EXTENDED_DESKTOP_SIZE: i32 = -308;
pub const DESKTOP_NAME: i32 = -307;
pub const FENCE: i32 = -312;
pub const CONTINUOUS_UPDATES: i32 = -313;
pub const EXTENDED_MOUSE: i32 = -316;

/// The largest pointer picture taken.
const LARGEST_CURSOR: u32 = 1024;

pub fn update_request(incremental: bool, width: u32, height: u32) -> [u8; 10] {
    let [w0, w1] = (width as u16).to_be_bytes();
    let [h0, h1] = (height as u16).to_be_bytes();
    [3, u8::from(incremental), 0, 0, 0, 0, w0, w1, h0, h1]
}

fn enable_continuous(width: u32, height: u32) -> [u8; 10] {
    let mut message = update_request(true, width, height);
    message[0] = 150;
    message
}

struct Running<'a> {
    shared: &'a Shared,
    reader: Reader,
    picture: Framebuffer,
    decoder: Decoder,
    /// The server sends updates by itself; none are asked for.
    continuous: bool,
}

pub fn run(shared: &Shared, connected: Connected) -> End {
    let mut picture = Framebuffer::default();
    picture.resize(connected.width, connected.height);
    let mut running = Running {
        shared,
        reader: connected.reader,
        picture,
        decoder: Decoder::default(),
        continuous: false,
    };
    loop {
        if let Err(error) = running.message() {
            tracing::info!(%error, "connection");
            return match error.kind() {
                io::ErrorKind::InvalidData => End::Failed(error.to_string()),
                _ => End::Lost,
            };
        }
    }
}

impl Running<'_> {
    fn send(&self, data: &[u8]) -> io::Result<()> {
        let link = lock(&self.shared.link).clone();
        match link {
            Some(link) => link.send(data),
            None => Err(io::ErrorKind::NotConnected.into()),
        }
    }

    fn message(&mut self) -> io::Result<()> {
        match self.reader.u8()? {
            0 => self.update()?,
            // A color map, which true color does not use.
            1 => {
                let _: [u8; 3] = self.reader.array()?;
                let count = self.reader.u16()?;
                self.reader.skip(u64::from(count) * 6)?;
            }
            // The bell.
            2 => {}
            3 => {
                let _: [u8; 3] = self.reader.array()?;
                let length = self.reader.i32()?;
                // Read whole before the clipboard is locked: the input thread takes that lock
                // too. A message past the limit is passed over, so that the session goes on.
                let size = length.unsigned_abs() as usize;
                if size > clipboard::MOST {
                    return self.reader.skip(size as u64);
                }
                let body = self.reader.limited(size, clipboard::MOST)?;
                let (reply, copied) = lock(&self.shared.clipboard).server_cut(length, &body)?;
                if let Some(reply) = reply {
                    self.send(&reply)?;
                }
                // x11vnc can send an empty text, which must not clear the clipboard here.
                if let Some(copied) = copied.filter(|c| *c != Copied::Text(String::new())) {
                    self.shared.emit(Event::Copied(copied));
                }
            }
            // The end of continuous updates, which a server also sends to say it has them.
            150 => {
                if !self.continuous {
                    self.continuous = true;
                    let message = enable_continuous(self.picture.width, self.picture.height);
                    self.send(&message)?;
                }
            }
            // A fence, answered in turn: all before it has been taken in by now.
            248 => {
                let _: [u8; 3] = self.reader.array()?;
                let flags = self.reader.u32()?;
                let length = self.reader.u8()?;
                let payload = self.reader.limited(length.into(), 64)?;
                if flags & (1 << 31) != 0 {
                    let mut reply = vec![248, 0, 0, 0];
                    reply.extend((flags & 7).to_be_bytes());
                    reply.push(length);
                    reply.extend(payload);
                    self.send(&reply)?;
                }
            }
            // xvp: power buttons, which we do not offer.
            250 => {
                let _: [u8; 3] = self.reader.array()?;
            }
            _ => return Err(broken("an unknown message")),
        }
        Ok(())
    }

    fn update(&mut self) -> io::Result<()> {
        let _padding = self.reader.u8()?;
        let count = self.reader.u16()?;
        // Asked for ahead of reading, so that the next one is on its way.
        if !self.continuous {
            self.send(&update_request(
                true,
                self.picture.width,
                self.picture.height,
            ))?;
        }
        let mut damage: Vec<Rect> = Vec::new();
        let mut resized = false;
        let mut codec = None;
        for _ in 0..count {
            // A few bytes can ask for much work, and closing the window ends it.
            if self.shared.canceled() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let (x, y) = (self.reader.u16()?, self.reader.u16()?);
            let (width, height) = (self.reader.u16()?, self.reader.u16()?);
            let encoding = self.reader.i32()?;
            let rect = Rect {
                x: x.into(),
                y: y.into(),
                width: width.into(),
                height: height.into(),
            };
            match encoding {
                LAST_RECT => break,
                DESKTOP_SIZE => resized |= self.resize(rect.width, rect.height)?,
                EXTENDED_DESKTOP_SIZE => resized |= self.screens(rect)?,
                CURSOR => self.cursor(rect)?,
                CURSOR_POSITION => {}
                QEMU_KEY => lock(&self.shared.offered).qemu_keys = true,
                EXTENDED_MOUSE => lock(&self.shared.offered).extended_mouse = true,
                LED_STATE => {
                    let state = self.reader.u8()?;
                    lock(&self.shared.offered).leds = Some(state);
                }
                DESKTOP_NAME => {
                    let length = self.reader.u32()?;
                    self.reader.skip(length.into())?;
                }
                _ => {
                    self.decoder
                        .rectangle(&mut self.reader, &mut self.picture, rect, encoding)?;
                    damage.push(rect);
                    if encoding != decode::COPY_RECT {
                        codec = Some(decode::name(encoding));
                    }
                }
            }
        }
        if resized {
            // All of the new size is wanted, and continuously for all of it.
            let (width, height) = (self.picture.width, self.picture.height);
            self.send(&update_request(false, width, height))?;
            if self.continuous {
                self.send(&enable_continuous(width, height))?;
            }
        }
        self.show(damage, resized, codec);
        Ok(())
    }

    fn show(&mut self, damage: Vec<Rect>, resized: bool, codec: Option<&str>) {
        if damage.is_empty() && !resized {
            return;
        }
        let picture = &self.picture;
        let told = self
            .shared
            .screen
            .update(picture.width, picture.height, &picture.data, &damage);
        if told {
            self.shared.emit(Event::Picture);
        }
        let link = lock(&self.shared.link).clone();
        let mut stats = lock(&self.shared.stats);
        stats.frames += u64::from(!damage.is_empty());
        if let Some(link) = link {
            stats.bytes = link.received.load(Ordering::Relaxed);
        }
        if let Some(codec) = codec.filter(|c| stats.codec != *c) {
            stats.codec = codec.to_owned();
        }
    }

    fn resize(&mut self, width: u32, height: u32) -> io::Result<bool> {
        if (width, height) == (self.picture.width, self.picture.height) {
            return Ok(false);
        }
        checked_size(width, height)?;
        self.picture.resize(width, height);
        lock(&self.shared.offered).size = (width, height);
        Ok(true)
    }

    /// The screens and their size. A refusal of a size we asked for comes the same way.
    fn screens(&mut self, rect: Rect) -> io::Result<bool> {
        let count = self.reader.u8()?;
        let _: [u8; 3] = self.reader.array()?;
        let mut first = None;
        for _ in 0..count {
            let screen: [u8; 16] = self.reader.array()?;
            first.get_or_insert(screen);
        }
        // `y` is the answer to a request of ours; anything but 0 is a no.
        if rect.x == 1 && rect.y != 0 {
            tracing::info!(status = rect.y, "the server keeps its size");
            return Ok(false);
        }
        if let Some(screen) = first {
            let id = u32::from_be_bytes([screen[0], screen[1], screen[2], screen[3]]);
            let flags = u32::from_be_bytes([screen[12], screen[13], screen[14], screen[15]]);
            lock(&self.shared.offered).screens = Some(Screens { id, flags });
        }
        self.resize(rect.width, rect.height)
    }

    /// The pointer's picture: pixels, then a mask with a bit for each that shows.
    fn cursor(&mut self, rect: Rect) -> io::Result<()> {
        let (width, height) = (rect.width, rect.height);
        if width > LARGEST_CURSOR || height > LARGEST_CURSOR {
            return Err(broken("a pointer past its limit"));
        }
        let mut rgba = vec![0; (width * height * 4) as usize];
        self.reader.read_exact(&mut rgba)?;
        let row = width.div_ceil(8) as usize;
        let mut mask = vec![0; row * height as usize];
        self.reader.read_exact(&mut mask)?;
        let pointer = if width == 0 || height == 0 {
            Pointer::Hidden
        } else {
            for (i, pixel) in rgba.chunks_exact_mut(4).enumerate() {
                let (x, y) = (i % width as usize, i / width as usize);
                let shows = mask[y * row + x / 8] & (0x80 >> (x % 8)) != 0;
                pixel[3] = if shows { 255 } else { 0 };
            }
            Pointer::Image {
                width,
                height,
                hot_x: rect.x.min(width - 1),
                hot_y: rect.y.min(height - 1),
                rgba,
            }
        };
        self.shared.emit(Event::Pointer(pointer));
        Ok(())
    }
}
