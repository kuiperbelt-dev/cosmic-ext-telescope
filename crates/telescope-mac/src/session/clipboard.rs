// Ported from pippin, https://github.com/jonesy827/pippin, commit f8e5454, AGPL-3.0-or-later.

//! Text and pictures copied on either side.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Cursor;

use telescope_session::Copied;

use super::{Shared, lock};
use crate::proto::clipboard::{self, Content};

/// The largest text and picture sent to the Mac.
const MOST_TEXT: usize = 8 << 20;
const MOST_PICTURE: usize = 32 << 20;
/// The largest picture taken apart, each way.
const MOST_SIDE: u32 = 16384;

fn fingerprint(copied: &Copied) -> u64 {
    let mut hasher = DefaultHasher::new();
    match copied {
        Copied::Text(text) => (0u8, text.replace("\r\n", "\n")).hash(&mut hasher),
        Copied::Picture(png) => (1u8, png).hash(&mut hasher),
    }
    hasher.finish()
}

/// Something was copied here: the message that hands it to the Mac. `None` for what is too large,
/// and for what the Mac itself last gave.
pub fn outbound(shared: &Shared, copied: &Copied) -> Option<Vec<u8>> {
    let print = fingerprint(copied);
    if lock(&shared.copied).replace(print) == Some(print) {
        return None;
    }
    match copied {
        Copied::Text(text) if text.len() <= MOST_TEXT => Some(clipboard::send_text(text)),
        Copied::Picture(png) if png.len() <= MOST_PICTURE => Some(clipboard::send_png(png)),
        _ => {
            tracing::warn!("something too large for the Mac's clipboard was not sent");
            None
        }
    }
}

/// The Mac's TIFF as a PNG.
fn png_of(tiff: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::with_format(Cursor::new(tiff), image::ImageFormat::Tiff);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MOST_SIDE);
    limits.max_image_height = Some(MOST_SIDE);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    let mut png = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// What a whole pasteboard message from the Mac puts on the clipboard here.
pub fn inbound(shared: &Shared, message: &[u8]) -> Option<Copied> {
    let copied = match clipboard::content_from_message(message)? {
        Content::Text(text) => Copied::Text(text.replace("\r\n", "\n")),
        Content::Image { tiff: false, data } => Copied::Picture(data),
        Content::Image { tiff: true, data } => Copied::Picture(png_of(&data)?),
    };
    let print = fingerprint(&copied);
    (lock(&shared.copied).replace(print) != Some(print)).then_some(copied)
}
