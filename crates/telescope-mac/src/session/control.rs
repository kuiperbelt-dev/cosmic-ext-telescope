// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! The encrypted control connection: what is written to it, and what arrives on it (pointer
//! shapes, the display's layout, the clipboard, media answers).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use telescope_session::{Event, Pointer};

use super::{Feedback, Shared, lock};
use crate::proto::clipboard::{self, Reassembler};
use crate::proto::messages::{self, CursorRect, DisplayLayout, Rect};
use crate::proto::offers::{MediaOffer, parse_answer};
use crate::proto::record::{MAX_MESSAGE, Opened, RecordOpener, RecordSealer};

const MAX_CACHED_CURSORS: usize = 64;
/// No pointer is larger each way.
const MOST_CURSOR: u16 = 512;

/// The writer of the control connection. The lock keeps record sequence numbers in wire order
/// across threads.
pub struct Control {
    writer: Mutex<(TcpStream, RecordSealer)>,
    /// The same connection, to close it while somebody writes.
    socket: TcpStream,
    /// A record was not written whole, so nothing after it could be read.
    broken: AtomicBool,
    /// Pointer events are encrypted with it.
    pub record_key: [u8; 16],
    /// Our video SSRC, the one our reports are sent as.
    pub video_ssrc: u32,
    /// The media offer, sent again after a resize.
    offer: Mutex<MediaOffer>,
}

impl Control {
    pub fn new(
        stream: TcpStream,
        sealer: RecordSealer,
        record_key: [u8; 16],
        offer: MediaOffer,
    ) -> std::io::Result<Self> {
        Ok(Control {
            socket: stream.try_clone()?,
            broken: AtomicBool::new(false),
            writer: Mutex::new((stream, sealer)),
            record_key,
            video_ssrc: offer.video_ssrc,
            offer: Mutex::new(offer),
        })
    }

    /// Whether the connection was given up because a message could not be written.
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::SeqCst)
    }

    pub fn send(&self, message: &[u8]) {
        self.write(&mut lock(&self.writer), message);
    }

    /// Writes one record. After one that failed the connection is closed, which ends the session:
    /// the records are one chain, and the Mac could read none that follow.
    fn write(&self, writer: &mut (TcpStream, RecordSealer), message: &[u8]) -> bool {
        let record = match writer.1.seal(message) {
            Ok(record) => record,
            Err(e) => {
                tracing::warn!("a control message was not sent: {e}");
                return false;
            }
        };
        if let Err(e) = writer.0.write_all(&record) {
            tracing::debug!("control send failed: {e}");
            self.broken.store(true, Ordering::SeqCst);
            self.close();
            return false;
        }
        true
    }

    /// Sends a message of any length, in as many records as it takes, with nothing between them.
    pub fn send_long(&self, message: &[u8]) {
        let mut writer = lock(&self.writer);
        for part in message.chunks(MAX_MESSAGE) {
            if !self.write(&mut writer, part) {
                return;
            }
        }
    }

    pub fn reoffer(&self) {
        let message = lock(&self.offer).message();
        self.send(&message);
    }

    /// Resets rather than closes, so that the host ends the session at once instead of waiting out
    /// its own time limits. Waits for nobody who is writing.
    pub fn close(&self) {
        let _ = socket2::SockRef::from(&self.socket).set_linger(Some(std::time::Duration::ZERO));
        let _ = self.socket.shutdown(Shutdown::Both);
    }
}

/// A pointer shape as sent: zlib (sync flush) BGRA pixels followed by an alpha mask.
fn decode_cursor(rect: &CursorRect) -> Option<Pointer> {
    let (width, height) = rect.size;
    if width == 0 || height == 0 || width > MOST_CURSOR || height > MOST_CURSOR {
        return None;
    }
    let pixels = usize::from(width) * usize::from(height);
    let mut raw = Vec::with_capacity(pixels * 5);
    let mut z = flate2::read::ZlibDecoder::new(rect.compressed).take(pixels as u64 * 5);
    // Sync-flushed streams end without a trailer; what inflated is kept.
    let _ = z.read_to_end(&mut raw);
    if raw.len() != pixels * 5 {
        return None;
    }
    let (bgra, mask) = raw.split_at(pixels * 4);
    let mut rgba = Vec::with_capacity(pixels * 4);
    for (p, &a) in bgra.as_chunks::<4>().0.iter().zip(mask) {
        rgba.extend_from_slice(&[p[2], p[1], p[0], a]);
    }
    Some(Pointer::Image {
        width: width.into(),
        height: height.into(),
        hot_x: rect.hotspot.0.into(),
        hot_y: rect.hotspot.1.into(),
        rgba,
    })
}

/// Points and pixels of a display layout.
type Backing = ((u16, u16), (u16, u16));

pub struct ControlReader {
    shared: Arc<Shared>,
    control: Arc<Control>,
    feedback: Sender<Feedback>,
    cursors: HashMap<u32, Pointer>,
    backing: Option<Backing>,
    /// A pasteboard that comes in several records.
    pasteboard: Reassembler,
}

impl ControlReader {
    pub fn new(shared: Arc<Shared>, control: Arc<Control>, feedback: Sender<Feedback>) -> Self {
        Self {
            shared,
            control,
            feedback,
            cursors: HashMap::new(),
            backing: None,
            pasteboard: Reassembler::default(),
        }
    }

    /// Reads until the connection ends.
    pub fn run(&mut self, stream: &mut TcpStream, mut opener: RecordOpener) -> std::io::Result<()> {
        loop {
            match opener.read(stream)? {
                Opened::Message(message) => self.dispatch(&message),
                Opened::BadMac => tracing::debug!("dropped a control record with a wrong MAC"),
            }
        }
    }

    pub fn dispatch(&mut self, message: &[u8]) {
        // The records after a pasteboard's first one carry no type.
        if self.pasteboard.in_progress() || message.first() == Some(&0x1f) {
            if let Some(whole) = self.pasteboard.feed(message)
                && self.shared.is_connected()
                && let Some(copied) = super::clipboard::inbound(&self.shared, &whole)
            {
                self.shared.emit(Event::Copied(copied));
            }
            return;
        }
        match message.first() {
            Some(0x00) => self.framebuffer_update(message),
            // Something was copied there.
            Some(0x14) if message.get(6..8) == Some(&[0, 2]) => {
                self.control.send(&clipboard::request_pasteboard());
            }
            _ => {}
        }
    }

    fn framebuffer_update(&mut self, message: &[u8]) {
        let mut saw_cursor = false;
        for rect in messages::parse_fbu(message) {
            match rect {
                Rect::Cursor(c) => {
                    saw_cursor = true;
                    self.cursor(&c);
                }
                Rect::Layout(l) => self.layout(l),
                Rect::MediaBlob(data) => {
                    if let Some(c) = parse_answer(data).filter(|c| !c.is_degenerate()) {
                        self.shared.set_answer(c);
                    }
                }
                Rect::RecordKeys(_) | Rect::Skipped(_) => {}
            }
        }
        if saw_cursor {
            // The host re-arms its cursor sender per request; a 1x1 region keeps pointer shapes
            // coming without pulling video over TCP.
            self.control.send(&messages::fbu_request(true, 0, 0, 1, 1));
        }
    }

    fn cursor(&mut self, c: &CursorRect) {
        let shape = if c.compressed.is_empty() {
            // Already sent: only the number comes.
            self.cursors.get(&c.cache_id).cloned()
        } else {
            let shape = decode_cursor(c);
            if let Some(shape) = &shape {
                if self.cursors.len() >= MAX_CACHED_CURSORS {
                    self.cursors.clear();
                }
                self.cursors.insert(c.cache_id, shape.clone());
            }
            shape
        };
        self.shared
            .emit(Event::Pointer(shape.unwrap_or(Pointer::Normal)));
    }

    fn layout(&mut self, l: DisplayLayout) {
        tracing::info!(
            "display layout: {}x{} points, {}x{} pixels",
            l.scaled.0,
            l.scaled.1,
            l.backing.0,
            l.backing.1
        );
        // Re-arm the cursor sender at every change of layout.
        self.control
            .send(&messages::fbu_request(false, 0, 0, 0xffff, 0xffff));
        if l.backing.0 == 0 || l.backing.1 == 0 {
            return;
        }
        // A new mode with the same pixels (1920x1080 at 2x to 3840x2160 at 1x) stops the
        // encoder too, so the points count.
        let now = (l.scaled, l.backing);
        let changed = self.backing.is_some_and(|before| before != now);
        self.backing = Some(now);
        if changed {
            // The encoder stops after a change of geometry until media is offered again.
            self.shared.touch(&self.shared.renegotiated);
            self.shared.awaiting_idr.store(true, Ordering::Relaxed);
            self.control.reoffer();
            let _ = self.feedback.send(Feedback::Keyframe(None));
        }
        self.shared
            .set_canvas(l.backing.0.into(), l.backing.1.into());
    }
}
