//! Copies what changed into the shared [`Screen`], and turns pointer pictures into the session's.

use ironrdp_graphics::pointer::DecodedPointer;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_session::image::DecodedImage;
use telescope_session::{Pointer, Rect, Screen};

/// Returns whether the window has to be told.
pub fn update(screen: &Screen, image: &DecodedImage, damage: &[InclusiveRectangle]) -> bool {
    let damage: Vec<Rect> = damage
        .iter()
        .filter(|r| r.left <= r.right && r.top <= r.bottom)
        .map(|r| Rect {
            x: r.left.into(),
            y: r.top.into(),
            width: u32::from(r.right) - u32::from(r.left) + 1,
            height: u32::from(r.bottom) - u32::from(r.top) + 1,
        })
        .collect();
    let (width, height) = (image.width().into(), image.height().into());
    screen.update(width, height, image.data(), &damage)
}

pub fn pointer(decoded: &DecodedPointer) -> Pointer {
    let (width, height) = (u32::from(decoded.width), u32::from(decoded.height));
    if width == 0 || height == 0 {
        return Pointer::Hidden;
    }
    if decoded.bitmap_data.len() != width as usize * height as usize * 4 {
        return Pointer::Normal;
    }
    Pointer::Image {
        width,
        height,
        hot_x: u32::from(decoded.hotspot_x).min(width - 1),
        hot_y: u32::from(decoded.hotspot_y).min(height - 1),
        rgba: decoded.bitmap_data.clone(),
    }
}
