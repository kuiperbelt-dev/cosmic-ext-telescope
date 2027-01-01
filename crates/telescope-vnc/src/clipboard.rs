//! Text copied on either side: the protocol's cut text, which is Latin-1, and the extended
//! clipboard of the community document, which is UTF-8. Pictures do not travel over VNC.

use std::io::{self, Write as _};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use telescope_session::Copied;

use crate::wire::{Wire as _, broken};

/// The pseudo-encoding that asks for the extended clipboard.
pub const EXTENDED: i32 = 0xC0A1_E5CE_u32 as i32;
/// The largest thing taken from the other computer.
pub const MOST: usize = 16 * 1024 * 1024;

const TEXT: u32 = 1;
const CAPS: u32 = 1 << 24;
const REQUEST: u32 = 1 << 25;
const PEEK: u32 = 1 << 26;
const NOTIFY: u32 = 1 << 27;
const PROVIDE: u32 = 1 << 28;

#[derive(Default)]
pub struct Clipboard {
    /// The server's capabilities, once it has the extended clipboard.
    theirs: Option<u32>,
    /// What was last copied here.
    ours: Option<String>,
}

/// A client cut text message. A negative length marks the extended form.
fn cut(length: i32, body: &[u8]) -> Vec<u8> {
    let mut message = vec![6, 0, 0, 0];
    message.extend(length.to_be_bytes());
    message.extend(body);
    message
}

fn extended(flags: u32, rest: &[u8]) -> Vec<u8> {
    let length = i32::try_from(4 + rest.len()).unwrap_or(i32::MAX);
    cut(-length, &[&flags.to_be_bytes()[..], rest].concat())
}

/// The text as the extended clipboard sends it: lines ending in CR and LF, a null at the end,
/// its length before it, all compressed.
fn provide(text: &str) -> io::Result<Vec<u8>> {
    let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
    let length = u32::try_from(text.len() + 1).map_err(|_| broken("too much text"))?;
    let mut zlib = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    zlib.write_all(&length.to_be_bytes())?;
    zlib.write_all(text.as_bytes())?;
    zlib.write_all(&[0])?;
    Ok(extended(PROVIDE | TEXT, &zlib.finish()?))
}

fn provided(data: &[u8]) -> Option<String> {
    let mut zlib = ZlibDecoder::new(data);
    let length = zlib.u32().ok()? as usize;
    let mut text = zlib.limited(length, MOST).ok()?;
    if text.last() == Some(&0) {
        text.pop();
    }
    Some(String::from_utf8(text).ok()?.replace("\r\n", "\n"))
}

impl Clipboard {
    /// Something was copied here: the message that says so.
    pub fn copied(&mut self, copied: Copied) -> Option<Vec<u8>> {
        let Copied::Text(text) = copied else {
            return self.uncopied();
        };
        if text.len() >= MOST {
            tracing::warn!("text too long for the clipboard there was not sent");
            return None;
        }
        match self.theirs {
            // It asks for the text when it is wanted.
            Some(theirs) if theirs & NOTIFY != 0 => {
                self.ours = Some(text);
                Some(extended(NOTIFY | TEXT, &[]))
            }
            Some(_) => provide(&text).ok(),
            None => {
                // Offered again should the server turn out to have the extended clipboard.
                self.ours = Some(text.clone());
                let text = text.replace("\r\n", "\n");
                let latin: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(c).ok()).collect();
                let Some(latin) = latin else {
                    tracing::warn!("text with letters the computer cannot take was not sent");
                    return None;
                };
                let length = i32::try_from(latin.len()).ok()?;
                Some(cut(length, &latin))
            }
        }
    }

    pub fn uncopied(&mut self) -> Option<Vec<u8>> {
        self.ours.take()?;
        self.theirs.map(|_| extended(NOTIFY, &[]))
    }

    /// Takes a server's cut text message, `body` being what followed its length. Returns what
    /// to send back, and what was copied there.
    pub fn server_cut(
        &mut self,
        length: i32,
        body: &[u8],
    ) -> io::Result<(Option<Vec<u8>>, Option<Copied>)> {
        if length >= 0 {
            // Latin-1: each byte is its letter.
            let text: String = body.iter().map(|&b| char::from(b)).collect();
            return Ok((None, Some(Copied::Text(text.replace("\r\n", "\n")))));
        }
        let mut body = body;
        let flags = body.u32()?;
        if flags & CAPS != 0 {
            self.theirs = Some(flags);
            // We take text, and none of it unasked.
            let ours = CAPS | REQUEST | PEEK | NOTIFY | PROVIDE | TEXT;
            let mut reply = extended(ours, &0u32.to_be_bytes());
            if self.ours.is_some() && flags & NOTIFY != 0 {
                reply.extend(extended(NOTIFY | TEXT, &[]));
            }
            return Ok((Some(reply), None));
        }
        let text = flags & TEXT != 0;
        Ok(match flags & (REQUEST | PEEK | NOTIFY | PROVIDE) {
            REQUEST if text => (self.ours.as_deref().and_then(|t| provide(t).ok()), None),
            PEEK => {
                let have = if self.ours.is_some() { TEXT } else { 0 };
                (Some(extended(NOTIFY | have, &[])), None)
            }
            NOTIFY if text => (Some(extended(REQUEST | TEXT, &[])), None),
            PROVIDE if text => (None, provided(body).map(Copied::Text)),
            _ => (None, None),
        })
    }
}
